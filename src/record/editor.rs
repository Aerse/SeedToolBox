//! Preview a finished recording, trim it, edit GIF frames and export.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::export::{self, Action, Edit, Progress, Source, edit_at};
use super::mp4::SECOND;
use super::preview::Preview;
use super::session::{Clip, time_text};
use crate::screen;

/// The shortest range that can be kept.
const MIN_KEPT: i64 = SECOND / 10;
const GIF_RATES: [u32; 5] = [5, 10, 15, 20, 25];
const GIF_SCALES: [u32; 4] = [100, 75, 50, 33];

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Start,
    End,
    Head,
}

struct Export {
    progress: Arc<Progress>,
    result: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

struct Editor {
    clip: Clip,
    preview: Preview,
    image: Option<Arc<RenderImage>>,
    start: i64,
    end: i64,
    position: i64,
    /// Wall clock and position when playback started.
    playing: Option<(Instant, i64)>,
    gif: bool,
    gif_fps: u32,
    gif_scale: u32,
    edits: Vec<Edit>,
    selection: (Option<i64>, Option<i64>),
    delay: Entity<InputState>,
    status: String,
    /// The save dialog is open.
    choosing: bool,
    exported: Option<PathBuf>,
    export: Option<Export>,
    close_when_done: bool,
    grab: Option<Grab>,
    track: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

/// Editors still holding a recording.
static OPEN: AtomicUsize = AtomicUsize::new(0);

pub fn open_count() -> usize {
    OPEN.load(SeqCst)
}

impl Drop for Editor {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, SeqCst);
        // The preview holds the file open; let it go first.
        self.preview = Preview::new(PathBuf::new(), 0, 0);
        let _ = std::fs::remove_file(&self.clip.path);
    }
}

pub fn open(clip: Clip, warning: Option<String>, cx: &mut App) {
    let title = format!(
        "录屏 - {}×{}，{}",
        clip.width,
        clip.height,
        time_text(clip.duration)
    );
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(900.), px(640.)),
            cx,
        ))),
        window_min_size: Some(size(px(640.), px(420.))),
        focus: true,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| Editor::new(clip, warning, window, cx))
    });
    cx.spawn(async move |_| drop(opened.await)).detach();
}

fn videos_folder() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Videos")
}

fn reveal(path: &Path) {
    drop(crate::win::reveal(path));
}

impl Editor {
    fn new(
        clip: Clip,
        warning: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        OPEN.fetch_add(1, SeqCst);
        let settings = screen::settings().record;
        let preview = Preview::new(clip.path.clone(), clip.width, clip.height);
        let delay = cx.new(|cx| InputState::new(window, cx).placeholder("毫秒"));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(30))
                    .await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            end: clip.duration,
            clip,
            preview,
            image: None,
            start: 0,
            position: 0,
            playing: None,
            gif: false,
            gif_fps: settings.gif_fps,
            gif_scale: settings.gif_scale,
            edits: Vec::new(),
            selection: (None, None),
            delay,
            status: warning.unwrap_or_default(),
            choosing: false,
            exported: None,
            export: None,
            close_when_done: false,
            grab: None,
            track: Rc::default(),
            focus,
        }
    }

    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(export) = &self.export {
            export.progress.cancel.store(true, SeqCst);
            self.close_when_done = true;
            return false;
        }
        if self.exported.is_some() {
            return true;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "录屏还没有导出，关闭后将丢弃。确定关闭？",
            None,
            &["关闭", "取消"],
            cx,
        );
        cx.spawn_in(window, async move |_, cx| {
            if answer.await == Ok(0) {
                let _ = cx.update(|window, _| window.remove_window());
            }
        })
        .detach();
        false
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((since, from)) = self.playing {
            let mut at = from + (since.elapsed().as_nanos() / 100) as i64;
            // The preview jumps over frames removed from the GIF.
            let mut skipped = false;
            while self.gif && at < self.end && edit_at(&self.edits, at) == Some(Action::Delete) {
                at += self.frame_length();
                skipped = true;
            }
            if at >= self.end {
                at = self.end;
                self.pause();
            } else if skipped {
                self.playing = Some((Instant::now(), at));
            }
            self.position = at;
            cx.notify();
        }
        self.preview
            .show(self.position.min(self.clip.duration - 1).max(0));
        if let Some(mut bgra) = self.preview.frame() {
            let size = (self.clip.width, self.clip.height);
            bgra.resize((size.0 * size.1 * 4) as usize, 0);
            if let Some(buffer) = image::RgbaImage::from_raw(size.0, size.1, bgra) {
                let image = RenderImage::new(vec![image::Frame::new(buffer)]);
                if let Some(old) = self.image.replace(Arc::new(image)) {
                    let _ = window.drop_image(old);
                }
                cx.notify();
            }
        }
        self.poll_export(window, cx);
    }

    fn pause(&mut self) {
        self.playing = None;
        self.preview.stop();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.playing.is_some() {
            self.pause();
        } else {
            if self.position < self.start || self.position >= self.end {
                self.position = self.start;
            }
            self.playing = Some((Instant::now(), self.position));
            if !self.gif {
                self.preview.play(self.position, self.end);
            }
        }
        cx.notify();
    }

    fn seek(&mut self, time: i64, cx: &mut Context<Self>) {
        self.pause();
        self.position = time.clamp(0, self.clip.duration);
        cx.notify();
    }

    fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let track = self.track.get();
        let width = f32::from(track.size.width).max(1.0);
        let part = (f32::from(x - track.origin.x) / width).clamp(0.0, 1.0);
        let time = (part as f64 * self.clip.duration as f64) as i64;
        match self.grab {
            Some(Grab::Start) => {
                self.start = time.min(self.end - MIN_KEPT).max(0);
                self.seek(self.start, cx);
            }
            Some(Grab::End) => {
                self.end = time.max(self.start + MIN_KEPT).min(self.clip.duration);
                self.seek(self.end, cx);
            }
            Some(Grab::Head) => self.seek(time, cx),
            None => {}
        }
    }

    fn press(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let track = self.track.get();
        let at = |time: i64| {
            track.origin.x + track.size.width * (time as f32 / self.clip.duration.max(1) as f32)
        };
        let near = |time: i64| f32::from(x - at(time)).abs() <= 8.0;
        self.grab = Some(if near(self.start) {
            Grab::Start
        } else if near(self.end) {
            Grab::End
        } else {
            Grab::Head
        });
        self.drag_to(x, cx);
    }

    // GIF frames are counted from the start of the kept range.
    fn frame_length(&self) -> i64 {
        SECOND / self.gif_fps.max(1) as i64
    }

    fn frame_start(&self, time: i64) -> i64 {
        let length = self.frame_length();
        let last = (self.end - self.start - 1).max(0) / length;
        self.start + ((time - self.start).max(0) / length).min(last) * length
    }

    fn selected(&self) -> (i64, i64) {
        let current = self.frame_start(self.position);
        let (a, b) = self.selection;
        let a = a.map_or(current, |t| self.frame_start(t));
        let b = b.map_or(current, |t| self.frame_start(t));
        (a.min(b), a.max(b) + self.frame_length())
    }

    fn step(&mut self, by: i64, cx: &mut Context<Self>) {
        let at = self.frame_start(self.position) + by * self.frame_length();
        self.seek(self.frame_start(at), cx);
    }

    fn mark(&mut self, out: bool, cx: &mut Context<Self>) {
        let at = Some(self.frame_start(self.position));
        if out {
            self.selection.1 = at;
        } else {
            self.selection.0 = at;
        }
        cx.notify();
    }

    fn add_edit(&mut self, action: Action, cx: &mut Context<Self>) {
        let (start, end) = self.selected();
        self.edits.push(Edit { start, end, action });
        self.status = match action {
            Action::Delete => "已标记删除，导出时生效",
            Action::Delay(_) => "已设置延迟，导出时生效",
        }
        .into();
        self.exported = None;
        cx.notify();
    }

    fn set_delay(&mut self, cx: &mut Context<Self>) {
        match self.delay.read(cx).value().trim().parse::<u32>() {
            Ok(ms @ 20..=60_000) => self.add_edit(Action::Delay(ms), cx),
            _ => {
                self.status = "延迟需为 20 – 60000 毫秒的整数".into();
                cx.notify();
            }
        }
    }

    fn undo_selected(&mut self, cx: &mut Context<Self>) {
        let (start, end) = self.selected();
        // Cut the selection out of every edit, keeping what sticks out.
        let mut kept = Vec::new();
        for e in &self.edits {
            if e.start < start {
                kept.push(Edit {
                    end: e.end.min(start),
                    ..*e
                });
            }
            if e.end > end {
                kept.push(Edit {
                    start: e.start.max(end),
                    ..*e
                });
            }
        }
        self.edits = kept;
        cx.notify();
    }

    fn ask_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pause();
        let saved = screen::settings().record.save_folder;
        let folder = if Path::new(&saved).is_dir() {
            saved.into()
        } else {
            videos_folder()
        };
        let extension = if self.gif { "gif" } else { "mp4" };
        let name = format!(
            "录屏_{}.{extension}",
            chrono::Local::now().format("%Y%m%d_%H%M%S")
        );
        if std::mem::replace(&mut self.choosing, true) {
            return;
        }
        let picked = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            let _ = this.update(cx, |this, cx| {
                this.choosing = false;
                if let Ok(Ok(Some(path))) = picked {
                    this.start_export(path, cx);
                }
            });
        })
        .detach();
    }

    fn start_export(&mut self, out: PathBuf, cx: &mut Context<Self>) {
        let settings = screen::settings().record;
        let (gif, fps, scale) = (self.gif, self.gif_fps, self.gif_scale);
        let folder = out.parent().map(|p| p.display().to_string());
        let _ = screen::update(|s| {
            s.record.save_folder = folder.unwrap_or_default();
            s.record.gif_fps = fps;
            s.record.gif_scale = scale;
        });
        let export = Export {
            progress: Arc::default(),
            result: Arc::default(),
        };
        let (progress, result) = (export.progress.clone(), export.result.clone());
        let (path, edits) = (self.clip.path.clone(), self.edits.clone());
        let (width, height, duration) = (self.clip.width, self.clip.height, self.clip.duration);
        let (start, end) = (self.start, self.end);
        std::thread::spawn(move || {
            let source = Source {
                path: &path,
                width,
                height,
                duration,
                audio: true,
                fps: settings.fps,
                quality: settings.quality,
                start,
                end,
            };
            let extension = if gif { "gif" } else { "mp4" };
            // Written next to the target so a failure leaves the old file alone.
            let partial = out.with_extension(format!("exporting.{extension}"));
            let done = std::panic::catch_unwind(|| {
                if gif {
                    export::gif(source, &partial, fps, scale, &edits, &progress)
                } else {
                    export::mp4(source, &partial, &progress)
                }
            })
            .unwrap_or_else(|_| Err("内部错误".into()))
            .and_then(|()| std::fs::rename(&partial, &out).map_err(|e| e.to_string()));
            if done.is_err() {
                let _ = std::fs::remove_file(&partial);
            }
            *result.lock().unwrap() = Some(done.map(|()| out));
        });
        self.export = Some(export);
        self.exported = None;
        self.status = "正在导出…".into();
        cx.notify();
    }

    fn poll_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(export) = &self.export else { return };
        let done = export.result.lock().unwrap().take();
        let Some(done) = done else {
            self.status = format!("正在导出… {}%", export.progress.percent.load(SeqCst));
            cx.notify();
            return;
        };
        self.export = None;
        match done {
            Ok(path) => {
                let size = std::fs::metadata(&path).map_or(0, |m| m.len());
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.status = format!("已导出：{name}（{:.1} MB）", size as f64 / 1_048_576.0);
                self.exported = Some(path);
            }
            Err(e) if e == export::CANCELLED => self.status = "已取消导出".into(),
            Err(e) => self.status = format!("导出失败：{e}"),
        }
        if self.close_when_done {
            window.remove_window();
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.delay.focus_handle(cx).is_focused(window) {
            return;
        }
        match event.keystroke.key.as_str() {
            "space" => self.toggle_play(cx),
            "i" if self.gif => self.mark(false, cx),
            "o" if self.gif => self.mark(true, cx),
            "left" if self.gif => self.step(-1, cx),
            "right" if self.gif => self.step(1, cx),
            "delete" if self.gif => self.add_edit(Action::Delete, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

include!("editor_view.rs");
