//! The 文件压缩 tool.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::compress::{self, Level, Outcome};
use crate::hashview::size_text;

const HEADERS: [&str; 5] = ["文件", "原大小", "压缩后", "节省", "状态"];
const WIDTHS: [f32; 4] = [150., 72., 72., 52.];
const LEVELS: [(Level, &str); 3] = [
    (Level::Normal, "标准压缩"),
    (Level::Fastest, "最快"),
    (Level::Store, "仅存储"),
];

#[derive(Clone, PartialEq)]
enum State {
    Waiting,
    Running,
    Done,
    Unchanged,
    Failed(String),
}

struct Item {
    path: PathBuf,
    size: u64,
    after: Option<u64>,
    output: Option<PathBuf>,
    state: State,
    /// Set when the plain .min name was taken
    note: String,
}

enum Message {
    Started(PathBuf),
    Finished(PathBuf, Result<Outcome, String>),
    Done(bool),
}

pub struct CompressView {
    zip_tab: bool,
    items: Vec<Item>,
    overwrite: bool,
    keep_comments: bool,
    quality: Entity<InputState>,
    cancel: Arc<AtomicBool>,
    busy: bool,
    sources: Vec<PathBuf>,
    selected: HashSet<usize>,
    anchor: usize,
    level: Level,
    status: String,
    error: bool,
    focus: FocusHandle,
}

fn saved(before: u64, after: u64) -> String {
    if before == 0 {
        return String::new();
    }
    let percent = (before.saturating_sub(after)) as f64 * 100. / before as f64;
    let text = format!("{percent:.1}");
    format!("{}%", text.trim_end_matches(".0"))
}

fn show(path: &Path) {
    drop(crate::win::reveal(path));
}

impl CompressView {
    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let quality = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value("80", window, cx);
            state
        });
        Self {
            zip_tab: false,
            items: Vec::new(),
            overwrite: false,
            keep_comments: true,
            quality,
            cancel: Default::default(),
            busy: false,
            sources: Vec::new(),
            selected: HashSet::new(),
            anchor: 0,
            level: Level::Normal,
            status: String::new(),
            error: false,
            focus: cx.focus_handle(),
        }
    }

    fn report(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn add(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.zip_tab {
            for path in paths {
                if !self.sources.contains(path) {
                    self.sources.push(path.clone());
                }
            }
            return cx.notify();
        }
        let mut known: HashSet<String> = self
            .items
            .iter()
            .map(|i| i.path.to_string_lossy().to_lowercase())
            .collect();
        let mut added = 0;
        for path in paths {
            let files = if path.is_dir() {
                crate::hashes::list_files(path, true)
                    .0
                    .into_iter()
                    .map(|(file, _)| PathBuf::from(file))
                    .collect()
            } else {
                vec![path.clone()]
            };
            for file in files {
                if compress::wanted(&file) && known.insert(file.to_string_lossy().to_lowercase()) {
                    self.items.push(Item {
                        size: std::fs::metadata(&file).map_or(0, |m| m.len()),
                        path: file,
                        after: None,
                        output: None,
                        state: State::Waiting,
                        note: String::new(),
                    });
                    added += 1;
                }
            }
        }
        let text = match added {
            0 => "没有可压缩的文件（已跳过 .min 文件）".to_string(),
            _ => format!("已添加 {added} 个文件，共 {} 个", self.items.len()),
        };
        self.report(text, false, cx);
    }

    fn browse(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = picked.await {
                _ = this.update(cx, |this, cx| {
                    if !this.zip_tab {
                        paths.retain(|p| {
                            compress::EXTENSIONS.contains(&compress::extension(p).as_str())
                        });
                    }
                    this.add(&paths, cx)
                });
            }
        })
        .detach();
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let quality = match self.quality.read(cx).value().trim().parse::<u8>() {
            Ok(q @ 1..=100) => q,
            _ => return self.report("JPG 质量应为 1–100", true, cx),
        };
        if self.items.is_empty() {
            return self.report("请先添加文件", true, cx);
        }
        let pending: Vec<PathBuf> = self
            .items
            .iter()
            .filter(|i| matches!(i.state, State::Waiting | State::Failed(_)))
            .map(|i| i.path.clone())
            .collect();
        if pending.is_empty() {
            return self.report("列表中的文件都已处理", false, cx);
        }
        if !self.overwrite {
            return self.run(pending, quality, cx);
        }
        let question = format!("将直接覆盖 {} 个原文件，无法撤销。继续？", pending.len());
        let view = cx.entity();
        crate::dialogs::confirm(question, window, cx, move |_, cx| {
            view.update(cx, |this, cx| this.run(pending.clone(), quality, cx));
        });
    }

    fn run(&mut self, pending: Vec<PathBuf>, quality: u8, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.cancel = Default::default();
        let cancel = self.cancel.clone();
        let (overwrite, keep) = (self.overwrite, self.keep_comments);
        self.report("压缩中…", false, cx);
        let (send, mut receive) = mpsc::unbounded();
        cx.background_executor()
            .spawn(async move {
                let mut stopped = false;
                for path in pending {
                    if cancel.load(Ordering::Relaxed) {
                        stopped = true;
                        break;
                    }
                    drop(send.unbounded_send(Message::Started(path.clone())));
                    // A parser panicking on odd input fails that file only
                    let result = std::panic::catch_unwind(|| {
                        compress::compress(&path, overwrite, keep, quality)
                    })
                    .unwrap_or_else(|_| Err("无法处理该文件".to_string()));
                    drop(send.unbounded_send(Message::Finished(path, result)));
                }
                drop(send.unbounded_send(Message::Done(stopped)));
            })
            .detach();
        cx.spawn(async move |this, cx| {
            let (mut count, mut before, mut after) = (0, 0, 0);
            while let Some(message) = receive.next().await {
                _ = this.update(cx, |this, cx| match message {
                    Message::Started(path) => {
                        if let Some(item) = this.items.iter_mut().find(|i| i.path == path) {
                            item.state = State::Running;
                        }
                        cx.notify();
                    }
                    Message::Finished(path, result) => {
                        if let Ok(done) = &result {
                            count += 1;
                            before += done.before;
                            after += done.after;
                        }
                        if let Some(item) = this.items.iter_mut().find(|i| i.path == path) {
                            item.finish(result);
                        }
                        cx.notify();
                    }
                    Message::Done(stopped) => {
                        this.busy = false;
                        let mut text = format!(
                            "处理 {count} 个文件：{} → {}",
                            size_text(before),
                            size_text(after)
                        );
                        if before > 0 {
                            text += &format!("，节省 {}", saved(before, after));
                        }
                        if stopped {
                            text += "（已停止）";
                        }
                        this.report(text, false, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let mut index = 0;
        self.sources.retain(|_| {
            index += 1;
            !self.selected.contains(&(index - 1))
        });
        self.selected.clear();
        cx.notify();
    }

    fn pack(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = self.sources.first() else {
            return self.report("请先添加要打包的文件或文件夹", true, cx);
        };
        let stem = match self.sources.len() {
            1 => first.file_stem().map(|s| s.to_string_lossy().into_owned()),
            _ => None,
        };
        let name = format!("{}.zip", stem.as_deref().unwrap_or("archive"));
        let directory = first.parent().unwrap_or(first).to_path_buf();
        let picked = cx.prompt_for_new_path(&directory, Some(&name));
        let (sources, level) = (self.sources.clone(), self.level);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(target))) = picked.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                this.busy = true;
                this.report("打包中…", false, cx);
            });
            let path = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move { compress::pack(&sources, &path, level) })
                .await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok((count, size)) => this.report(
                        format!(
                            "已打包 {count} 个文件到 {}（{}）",
                            target.display(),
                            size_text(size)
                        ),
                        false,
                        cx,
                    ),
                    Err(error) => this.report(format!("打包失败：{error}"), true, cx),
                }
            });
        })
        .detach();
    }

    fn unpack(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let zips = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(zips))) = zips.await else {
                return;
            };
            let Ok(into) = cx.update(|_, cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("解压到（会在其中为每个 ZIP 新建同名文件夹）".into()),
                })
            }) else {
                return;
            };
            let Ok(Ok(Some(into))) = into.await else {
                return;
            };
            let Some(into) = into.into_iter().next() else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                this.busy = true;
                this.report("解压中…", false, cx);
            });
            let (text, error, open) = cx
                .background_executor()
                .spawn(async move { extract_all(&zips, &into) })
                .await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.report(text, error, cx);
            });
            if let Some(folder) = open {
                let argument = format!("\"{}\"", folder.display());
                drop(crate::win::start("explorer.exe", &argument, "", false));
            }
        })
        .detach();
    }
}

/// The status line, whether it is an error, and the folder to open.
fn extract_all(zips: &[PathBuf], into: &Path) -> (String, bool, Option<PathBuf>) {
    let total = zips
        .iter()
        .filter_map(|z| compress::declared_size(z).ok())
        .fold(0u64, u64::saturating_add);
    if total > compress::EXTRACT_LIMIT {
        let text = format!(
            "解压后共 {}，超过 {} 上限",
            size_text(total),
            size_text(compress::EXTRACT_LIMIT)
        );
        return (text, true, None);
    }
    let (mut files, mut skipped) = (0, 0);
    let mut folders = Vec::new();
    let mut failures = Vec::new();
    for zip in zips {
        match compress::extract(zip, into) {
            Ok(done) => {
                files += done.files;
                skipped += done.skipped;
                folders.push(done.folder);
            }
            Err(error) => failures.push(format!("{}：{error}", crate::rename::file_name(zip))),
        }
    }
    let names: Vec<String> = folders.iter().map(|f| f.display().to_string()).collect();
    let mut text = format!("已解压 {files} 个文件到 {}", names.join("；"));
    if skipped > 0 {
        text += &format!("，跳过 {skipped} 个无法解出的条目");
    }
    if !failures.is_empty() {
        text += &format!("；失败：{}", failures.join("；"));
    }
    let open = (zips.len() == 1).then(|| folders.pop()).flatten();
    (text, skipped > 0 || !failures.is_empty(), open)
}

impl Item {
    fn finish(&mut self, result: Result<Outcome, String>) {
        match result {
            Ok(done) => {
                self.size = done.before;
                self.after = Some(done.after);
                self.state = if done.kept {
                    State::Done
                } else {
                    State::Unchanged
                };
                self.note = match done.output.file_name() {
                    Some(name) if done.renamed => {
                        format!("（已有同名文件，输出为 {}）", name.to_string_lossy())
                    }
                    _ => String::new(),
                };
                self.output = Some(done.output);
            }
            Err(error) => self.state = State::Failed(error),
        }
    }
}

fn cell(width: f32, text: String) -> Div {
    div()
        .w(px(width))
        .flex_none()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

fn button(id: &'static str, label: &'static str) -> Button {
    Button::new(id).label(label)
}

impl CompressView {
    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let item = &self.items[index];
        let status = match &item.state {
            State::Waiting => "等待".to_string(),
            State::Running => "压缩中…".to_string(),
            State::Done => format!("完成{}", item.note),
            State::Unchanged => format!("已是最优，未改动{}", item.note),
            State::Failed(error) => format!("失败：{error}"),
        };
        let tip = SharedString::from(format!("{}\n{status}", item.path.display()));
        div()
            .id(("compress-row", index))
            .w_full()
            .flex()
            .gap_2()
            .px_1()
            .text_xs()
            .child(cell(WIDTHS[0], crate::rename::file_name(&item.path)))
            .child(cell(WIDTHS[1], size_text(item.size)))
            .child(cell(WIDTHS[2], item.after.map_or(String::new(), size_text)))
            .child(cell(
                WIDTHS[3],
                item.after.map_or(String::new(), |a| saved(item.size, a)),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(matches!(item.state, State::Failed(_)), |d| {
                        d.text_color(hsla(0., 0.8, 0.6, 1.))
                    })
                    .child(status),
            )
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, _| {
                if event.click_count() == 2 {
                    let item = &this.items[index];
                    show(item.output.as_ref().unwrap_or(&item.path));
                }
            }))
    }

    fn source_row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(("compress-source", index))
            .w_full()
            .px_1()
            .text_xs()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(self.selected.contains(&index), |d| {
                d.bg(hsla(0.6, 0.6, 0.5, 0.35))
            })
            .child(self.sources[index].display().to_string())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus.focus(window, cx);
                let modifiers = event.modifiers();
                if modifiers.shift {
                    let (a, b) = (this.anchor.min(index), this.anchor.max(index));
                    this.selected = (a..=b).collect();
                } else {
                    if !modifiers.control {
                        this.selected.clear();
                        this.selected.insert(index);
                    } else if !this.selected.remove(&index) {
                        this.selected.insert(index);
                    }
                    this.anchor = index;
                }
                cx.notify();
            }))
    }

    fn optimize(&self, cx: &mut Context<Self>) -> Div {
        let wrap = || div().flex().flex_wrap().items_center().gap_2();
        let mode = |id: &'static str, label: &'static str, overwrite: bool| {
            Checkbox::new(id)
                .label(label)
                .checked(self.overwrite == overwrite)
                .on_click(cx.listener(move |this, _: &bool, _, cx| {
                    this.overwrite = overwrite;
                    cx.notify();
                }))
        };
        let actions = wrap()
            .child(
                button("zipmin-add", "添加文件")
                    .on_click(cx.listener(|this, _, w, cx| this.browse(false, w, cx))),
            )
            .child(
                button("zipmin-start", "开始压缩")
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, w, cx| this.start(w, cx))),
            )
            .child(
                button("zipmin-stop", "停止").on_click(cx.listener(|this, _, _, _| {
                    this.cancel.store(true, Ordering::Relaxed);
                })),
            )
            .child(
                button("zipmin-clear", "清空列表")
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.items.clear();
                        this.report("", false, cx);
                    })),
            );
        let options = wrap()
            .child(mode("zipmin-copy", "另存为 .min 文件", false))
            .child(mode("zipmin-overwrite", "覆盖原文件", true))
            .child(
                Checkbox::new("zipmin-comments")
                    .label("保留 /*! */ 版权注释")
                    .checked(self.keep_comments)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.keep_comments = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child("JPG 质量")
                    .child(div().w(px(56.)).child(Input::new(&self.quality))),
            );
        let header = div().w_full().flex().gap_2().px_1().text_sm().children(
            HEADERS
                .iter()
                .enumerate()
                .map(|(i, name)| match WIDTHS.get(i) {
                    Some(width) => cell(*width, name.to_string()),
                    None => div().flex_1().child(*name),
                }),
        );
        let list = uniform_list(
            "zipmin-list",
            self.items.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
            }),
        )
        .size_full();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(actions)
            .child(options)
            .child(header)
            .child(div().flex_1().min_h_0().map(|d| {
                if self.items.is_empty() {
                    d.text_sm().child("把文件或文件夹拖到这里")
                } else {
                    d.child(list)
                }
            }))
    }

    fn archive(&self, cx: &mut Context<Self>) -> Div {
        let wrap = || div().flex().flex_wrap().items_center().gap_2();
        let actions = wrap()
            .child(
                button("zip-files", "添加文件")
                    .on_click(cx.listener(|this, _, w, cx| this.browse(false, w, cx))),
            )
            .child(
                button("zip-folder", "添加文件夹")
                    .on_click(cx.listener(|this, _, w, cx| this.browse(true, w, cx))),
            )
            .child(
                button("zip-remove", "移除选中")
                    .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
            )
            .child(
                button("zip-clear", "清空").on_click(cx.listener(|this, _, _, cx| {
                    this.sources.clear();
                    this.selected.clear();
                    cx.notify();
                })),
            );
        let levels = wrap()
            .child("压缩级别")
            .children(LEVELS.iter().enumerate().map(|(i, (level, label))| {
                let level = *level;
                Checkbox::new(("zip-level", i))
                    .label(*label)
                    .checked(self.level == level)
                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                        this.level = level;
                        cx.notify();
                    }))
            }));
        let run = wrap()
            .child(
                button("zip-pack", "打包为 ZIP…")
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, w, cx| this.pack(w, cx))),
            )
            .child(
                button("zip-unpack", "解压 ZIP…")
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, w, cx| this.unpack(w, cx))),
            );
        let list = uniform_list(
            "zip-list",
            self.sources.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|i| this.source_row(i, cx)).collect::<Vec<_>>()
            }),
        )
        .size_full();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(actions)
            .child(levels)
            .child(run)
            .child(div().flex_1().min_h_0().map(|d| {
                if self.sources.is_empty() {
                    d.text_sm()
                        .child("把要打包的文件或文件夹拖到这里；解压请点「解压 ZIP…」")
                } else {
                    d.child(list)
                }
            }))
    }
}

impl Render for CompressView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |id: &'static str, label: &'static str, zip: bool| {
            button(id, label)
                .map(|b| if self.zip_tab == zip { b.primary() } else { b })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.zip_tab = zip;
                    cx.notify();
                }))
        };
        let tabs = div()
            .flex()
            .gap_1()
            .child(tab("compress-tab-min", "压缩优化", false))
            .child(tab("compress-tab-zip", "ZIP 打包 / 解压", true));
        let body = if self.zip_tab {
            self.archive(cx)
        } else {
            self.optimize(cx)
        };
        div()
            .id("compress")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "delete" && this.zip_tab && this.focus.is_focused(window)
                {
                    this.remove_selected(cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add(paths.paths(), cx)))
            .child(div().text_xs().child(
                "JS / CSS / HTML / SVG / JSON 去除空白与注释，PNG 转为 8 位调色板，JPG 按质量重新压缩（仅在变小时保留）；也可打包或解压 ZIP",
            ))
            .child(tabs)
            .child(body)
            .child(
                div()
                    .text_sm()
                    .when(self.error, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.status.clone()),
            )
    }
}

impl crate::pagestate::Persist for CompressView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.put("zip_tab", self.zip_tab);
        page.put("overwrite", self.overwrite);
        page.put("keep_comments", self.keep_comments);
        page.input("quality", &self.quality, cx);
        page.put("level", format!("{:?}", self.level));
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.get("zip_tab", &mut self.zip_tab);
        page.get("overwrite", &mut self.overwrite);
        page.get("keep_comments", &mut self.keep_comments);
        page.set_input("quality", &self.quality, window, cx);
        let mut saved = String::new();
        page.get("level", &mut saved);
        for level in [Level::Normal, Level::Fastest, Level::Store] {
            if saved == format!("{level:?}") {
                self.level = level;
            }
        }
    }
}
