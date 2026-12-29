//! One recording on screen: the red frame around the region, the countdown and
//! the control bar.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::recorder::{Options, Outcome, Recorder};
use crate::screen::{self, Area};

/// A finished recording waiting to be exported.
pub struct Clip {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    /// In 100 ns units.
    pub duration: i64,
}

#[derive(Default)]
struct Session {
    /// Counts recordings, so a late task can tell that its own was cancelled.
    id: u64,
    current: Option<Current>,
}
impl Global for Session {}

struct Current {
    area: Area,
    path: PathBuf,
    recorder: Option<Recorder>,
    begun: bool,
    saving: bool,
    frame: Option<AnyWindowHandle>,
    countdown: Option<AnyWindowHandle>,
    bar: Option<AnyWindowHandle>,
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join("SeedToolBox")
}

/// Removes recordings left over from more than a day ago.
pub fn clean_temp() {
    let Ok(entries) = std::fs::read_dir(temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(86_400));
        let ours = name.starts_with("录屏_") || name.starts_with("rec_");
        if old && ours && name.ends_with(".mp4") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn current(cx: &mut App) -> Option<&mut Current> {
    cx.default_global::<Session>().current.as_mut()
}

/// Whether a recording is counting down, running or being saved.
pub fn active(cx: &mut App) -> bool {
    current(cx).is_some()
}

fn options(width: f32, height: f32, transparent: bool) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(width), px(height)),
        ))),
        kind: WindowKind::PopUp,
        focus: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: if transparent {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..Default::default()
    }
}

struct Frame;
impl Render for Frame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0xe62828))
    }
}

struct Countdown(u32);
impl Render for Countdown {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(150.))
                    .rounded_full()
                    .bg(rgba(0x000000aa))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(72.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xffffff))
                    .child(self.0.to_string()),
            )
    }
}

/// `region` is in screen pixels.
pub fn start(mut region: Area, scale: f32, cx: &mut App) {
    if active(cx) {
        return;
    }
    // H.264 needs even sizes.
    region.w &= !1;
    region.h &= !1;
    if region.w < 16 || region.h < 16 {
        crate::toast::show("选区太小，录屏需要至少 16×16 像素", cx);
        return;
    }
    if let Err(e) = std::fs::create_dir_all(temp_dir()) {
        crate::toast::show(format!("无法开始录制：{e}"), cx);
        return;
    }
    clean_temp();
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
    // The receiver of a pasted recording sees this name.
    let path = temp_dir().join(format!("录屏_{stamp}.mp4"));
    let settings = screen::settings().record;
    let chosen = Options {
        fps: settings.fps.clamp(1, 60),
        quality: settings.quality,
        system_audio: settings.system_audio,
        microphone: settings.microphone,
        cursor: settings.show_cursor,
        clicks: settings.click_effect,
        keys: settings.show_keys,
        scale,
    };
    let session = cx.default_global::<Session>();
    session.id += 1;
    let id = session.id;
    session.current = Some(Current {
        area: region,
        path: path.clone(),
        recorder: None,
        begun: false,
        saving: false,
        frame: None,
        countdown: None,
        bar: None,
    });
    open_frame(region, scale, id, cx);

    cx.spawn(async move |cx| {
        let prepared = cx
            .background_executor()
            .spawn(async move { Recorder::prepare(path, region, chosen) })
            .await;
        let alive = |cx: &mut App| cx.default_global::<Session>().id == id && active(cx);
        let warning = cx.update(|cx| {
            // Cancelled meanwhile: dropping the recorder discards it.
            if !alive(cx) {
                return None;
            }
            match prepared {
                Ok(recorder) => {
                    let errors = recorder.audio_errors.join("\n");
                    if let Some(c) = current(cx) {
                        c.recorder = Some(recorder);
                    }
                    Some((!errors.is_empty()).then(|| format!("部分声音没有录上：{errors}")))
                }
                Err(e) => {
                    crate::toast::show(e, cx);
                    cancel(cx);
                    None
                }
            }
        });
        let Some(warning) = warning else { return };
        if settings.countdown {
            let (width, height) = (170. * scale, 170. * scale);
            let place = Area {
                x: region.x + region.w / 2 - width as i32 / 2,
                y: region.y + region.h / 2 - height as i32 / 2,
                w: width as i32,
                h: height as i32,
            };
            let opened = cx.update(|cx| {
                gpui_kit::open_window(options(170., 170., true), cx, move |window, cx| {
                    crate::win::make_tool_window(window);
                    crate::win::set_click_through(window, true);
                    crate::win::cover(window, place);
                    cx.new(|_| Countdown(3))
                })
            });
            let Ok((window, view)) = opened.await else {
                return;
            };
            cx.update(|cx| {
                if let Some(c) = current(cx) {
                    c.countdown = Some(window);
                }
            });
            for left in [3, 2, 1] {
                if !cx.update(alive) {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                    return;
                }
                view.update(cx, |this, cx| {
                    this.0 = left;
                    cx.notify();
                });
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        cx.update(|cx| {
            if !alive(cx) {
                return;
            }
            let Some(c) = current(cx) else { return };
            c.countdown = None;
            c.begun = true;
            if let Some(recorder) = &c.recorder {
                recorder.begin();
            }
            open_bar(region, scale, id, warning, cx);
        });
    })
    .detach();
}

fn open_frame(region: Area, scale: f32, id: u64, cx: &mut App) {
    let line = ((2. * scale).round() as i32).max(2);
    let around = Area {
        x: region.x - line,
        y: region.y - line,
        w: region.w + 2 * line,
        h: region.h + 2 * line,
    };
    let opened = gpui_kit::open_window(options(200., 40., false), cx, move |window, cx| {
        crate::win::make_tool_window(window);
        crate::win::cover_border(window, around, line);
        cx.new(|_| Frame)
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opened.await {
            cx.update(|cx| {
                let session = cx.default_global::<Session>();
                match session.current.as_mut().filter(|_| session.id == id) {
                    Some(c) => c.frame = Some(window),
                    None => close(Some(window), cx),
                }
            });
        }
    })
    .detach();
}

/// Below the region, else above it, else inside its bottom edge.
fn open_bar(region: Area, scale: f32, id: u64, warning: Option<String>, cx: &mut App) {
    let Area { x, y, w, h } = region;
    let (monitor, _) = screen::monitor_at(x + w / 2, y + h / 2);
    let (width, height) = ((190. * scale) as i32, (44. * scale) as i32);
    let gap = (8. * scale) as i32;
    let left = (x + w - width)
        .min(monitor.x + monitor.w - width)
        .max(monitor.x);
    let mut top = y + h + gap;
    if top + height > monitor.y + monitor.h {
        top = y - gap - height;
    }
    let inside = top < monitor.y;
    if inside {
        top = y + h - gap - height;
    }
    let place = Area {
        x: left,
        y: top,
        w: width,
        h: height,
    };
    let opened = gpui_kit::open_window(options(190., 44., false), cx, move |window, cx| {
        crate::win::make_tool_window(window);
        if inside {
            crate::win::exclude_from_capture(window);
        }
        crate::win::cover(window, place);
        cx.new(|cx| Bar::new(warning, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opened.await {
            cx.update(|cx| {
                let session = cx.default_global::<Session>();
                match session.current.as_mut().filter(|_| session.id == id) {
                    Some(c) => c.bar = Some(window),
                    None => close(Some(window), cx),
                }
            });
        }
    })
    .detach();
}

fn close(window: Option<AnyWindowHandle>, cx: &mut App) {
    if let Some(window) = window {
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// Drops a recording that has not started yet.
fn cancel(cx: &mut App) {
    let Some(c) = cx.default_global::<Session>().current.take() else {
        return;
    };
    close(c.frame, cx);
    close(c.countdown, cx);
    close(c.bar, cx);
    let (recorder, path) = (c.recorder, c.path);
    cx.background_executor()
        .spawn(async move {
            drop(recorder);
            let _ = std::fs::remove_file(path);
        })
        .detach();
}

/// Ends the recording and opens the editor; during the countdown it cancels.
pub fn stop(cx: &mut App) {
    let Some(c) = current(cx) else { return };
    if c.saving {
        return;
    }
    if !c.begun {
        cancel(cx);
        return;
    }
    let Some(recorder) = c.recorder.take() else {
        return;
    };
    c.saving = true;
    let frame = c.frame.take();
    let (path, area) = (c.path.clone(), c.area);
    close(frame, cx);
    cx.spawn(async move |cx| {
        let outcome = cx
            .background_executor()
            .spawn(async move { recorder.stop() })
            .await;
        cx.update(|cx| saved(path, area, outcome, cx));
    })
    .detach();
}

fn saved(path: PathBuf, area: Area, outcome: Outcome, cx: &mut App) {
    let bar = cx
        .default_global::<Session>()
        .current
        .take()
        .and_then(|c| c.bar);
    // The clipboard needs one of our windows as owner, so copy before the bar closes.
    let copied = outcome.duration > 0
        && screen::settings().record.copy_when_done
        && bar.is_some_and(|bar| copy(&path, bar, cx));
    close(bar, cx);
    if outcome.duration <= 0 {
        let _ = std::fs::remove_file(&path);
        let message = outcome.error.unwrap_or_else(|| "没有录到画面".into());
        crate::toast::show(format!("录屏失败：{message}"), cx);
        return;
    }
    let warning = outcome
        .error
        .map(|e| format!("录屏中途出错，已保留出错前录下的内容：{e}"));
    if copied {
        let length = time_text(outcome.duration);
        let message = warning.unwrap_or_else(|| format!("录屏已复制（{length}），可直接粘贴"));
        crate::toast::show(message, cx);
        return;
    }
    // Copying is off, or the clipboard was busy: the editor still has the recording.
    let clip = Clip {
        path,
        width: area.w as u32,
        height: area.h as u32,
        duration: outcome.duration,
    };
    super::editor::open(clip, warning, cx);
}

/// Puts the file on the clipboard, as copying it in Explorer would.
fn copy(path: &std::path::Path, owner: AnyWindowHandle, cx: &mut App) -> bool {
    let files = [path.to_string_lossy().into_owned()];
    owner
        .update(cx, |_, window, _| {
            let put = crate::clipwin::Put {
                files: &files,
                ..Default::default()
            };
            crate::win::handle(window).is_some_and(|hwnd| crate::clipwin::write(hwnd, put))
        })
        .unwrap_or(false)
}

pub fn time_text(time: i64) -> String {
    let seconds = time / super::mp4::SECOND;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

struct Bar {
    elapsed: i64,
    paused: bool,
    saving: bool,
    ticks: u32,
}

impl Bar {
    fn new(warning: Option<String>, cx: &mut Context<Self>) -> Self {
        if let Some(warning) = warning {
            cx.defer(move |cx| crate::toast::show(warning, cx));
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            elapsed: 0,
            paused: false,
            saving: false,
            ticks: 0,
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        self.ticks += 1;
        let mut ended = false;
        if let Some(c) = current(cx) {
            self.saving = c.saving;
            if let Some(recorder) = &c.recorder {
                self.elapsed = recorder.elapsed();
                self.paused = recorder.paused();
                ended = recorder.ended();
            }
        }
        if ended {
            cx.defer(stop);
        }
        cx.notify();
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(recorder) = current(cx).and_then(|c| c.recorder.as_ref()) {
            self.paused = !recorder.paused();
            recorder.set_paused(self.paused);
            cx.notify();
        }
    }
}

impl Render for Bar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dot = if self.paused {
            0x808080
        } else if self.ticks / 5 % 2 == 0 {
            0xe62828
        } else {
            0x501818
        };
        let status = div()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .window_control_area(WindowControlArea::Drag)
            .child(div().size(px(10.)).rounded_full().bg(rgb(dot)))
            .child(if self.saving {
                "正在保存…".to_string()
            } else {
                time_text(self.elapsed)
            });
        div()
            .size_full()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .bg(rgb(0x202020))
            .text_color(rgb(0xffffff))
            .text_sm()
            .child(status)
            .when(!self.saving, |row| {
                row.child(
                    Button::new("pause")
                        .ghost()
                        .label(if self.paused { "▶" } else { "⏸" })
                        .tooltip(if self.paused { "继续" } else { "暂停" })
                        .on_click(cx.listener(|this, _, _, cx| this.pause(cx))),
                )
                .child(
                    Button::new("stop")
                        .ghost()
                        .label("■")
                        .tooltip("停止录制（再按录屏热键也可停止）")
                        .on_click(|_, _, cx| cx.defer(stop)),
                )
            })
    }
}
