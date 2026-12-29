//! The 空间占用 tool.

use std::cmp::Ordering as Order;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::diskusage::{self, BigFile, Extensions, Node, Scan};
use crate::hashview::size_text;

const TABS: [&str; 4] = ["列表", "树状图", "按扩展名", "最大的 100 个文件"];
const PALETTE: [u32; 8] = [
    0x3B7DD8, 0x2E9E7A, 0xD88B2E, 0x9B59B6, 0xC04B4B, 0x2A9DB8, 0x7F9A2E, 0xB85C96,
];
/// Tiles past this are too small to see anyway.
const TILES: usize = 400;

/// Column titles and widths; a width of 0 takes the remaining space.
fn columns(tab: usize) -> &'static [(&'static str, f32)] {
    match tab {
        0 => &[
            ("名称", 0.),
            ("大小", 70.),
            ("占用空间", 70.),
            ("占比", 90.),
            ("文件数", 60.),
        ],
        2 => &[
            ("扩展名", 0.),
            ("文件数", 70.),
            ("大小", 80.),
            ("占用空间", 80.),
            ("占比", 90.),
        ],
        _ => &[
            ("大小", 70.),
            ("占用空间", 70.),
            ("修改时间", 104.),
            ("路径", 0.),
        ],
    }
}

enum Message {
    Progress(String),
    Done(Result<Option<Scan>, String>),
}

pub struct DiskUsageView {
    field: Entity<InputState>,
    root: PathBuf,
    tree: Option<Node>,
    extensions: Extensions,
    largest: Vec<BigFile>,
    /// Folder names from the root down to the folder shown.
    names: Vec<String>,
    tab: usize,
    /// Display order of the current tab's rows.
    order: Vec<usize>,
    extension_rows: Vec<(String, u64, u64, u64)>,
    /// (column, descending)
    sort: Option<(usize, bool)>,
    selected: Option<usize>,
    /// Size of the treemap area, measured while painting.
    map: (f32, f32),
    cancel: Arc<AtomicBool>,
    scanning: bool,
    status: String,
    error: bool,
    focus: FocusHandle,
    _subscription: Subscription,
}

fn date_text(time: Option<SystemTime>) -> String {
    time.map_or(String::new(), |t| {
        chrono::DateTime::<chrono::Local>::from(t)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    })
}

fn percent(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.
    } else {
        (part as f64 * 100. / whole as f64) as f32
    }
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn reveal(path: &Path) {
    drop(crate::win::reveal(path));
}

impl DiskUsageView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        let subscription =
            cx.subscribe_in(&field, window, |this: &mut Self, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.open(window, cx);
                }
            });
        Self {
            field,
            root: PathBuf::new(),
            tree: None,
            extensions: Default::default(),
            largest: Vec::new(),
            names: Vec::new(),
            tab: 0,
            order: Vec::new(),
            extension_rows: Vec::new(),
            sort: None,
            selected: None,
            map: (0., 0.),
            cancel: Default::default(),
            scanning: false,
            status: String::new(),
            error: false,
            focus: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    fn report(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn set_field(&self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let text = path.display().to_string();
        self.field
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    fn current(&self) -> Option<&Node> {
        self.tree.as_ref()?.get(&self.names)
    }

    fn folder(&self) -> PathBuf {
        self.names.iter().fold(self.root.clone(), |p, n| p.join(n))
    }

    /// Shows the folder typed in the field, from the scanned tree when it is inside it.
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.field.read(cx).value().trim().to_string();
        let path = PathBuf::from(&text);
        if !path.is_dir() {
            return self.report("文件夹不存在", true, cx);
        }
        if let (Ok(inner), Some(tree)) = (path.strip_prefix(&self.root), &self.tree) {
            let names: Vec<String> = inner
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if !names.is_empty() && tree.get(&names).is_some_and(|n| n.folder) {
                self.names = names;
                return self.refresh(cx);
            }
        }
        self.scan(path, window, cx);
    }

    fn scan(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.set_field(&path, window, cx);
        self.cancel = Default::default();
        let cancel = self.cancel.clone();
        self.scanning = true;
        self.tree = None;
        self.extensions.clear();
        self.largest.clear();
        self.names.clear();
        self.root = path.clone();
        self.refresh(cx);
        self.report("分析中…", false, cx);
        let (send, mut receive) = mpsc::unbounded();
        cx.background_executor()
            .spawn(async move {
                let cluster = diskusage::cluster_size(&path);
                let progress = |text| drop(send.unbounded_send(Message::Progress(text)));
                let result = diskusage::scan(&path, cluster, &cancel, &progress);
                drop(send.unbounded_send(Message::Done(result)));
            })
            .detach();
        let start = Instant::now();
        cx.spawn(async move |this, cx| {
            while let Some(message) = receive.next().await {
                _ = this.update(cx, |this, cx| match message {
                    Message::Progress(text) => this.report(text, false, cx),
                    Message::Done(result) => this.finish(result, start, cx),
                });
            }
        })
        .detach();
    }

    fn finish(
        &mut self,
        result: Result<Option<Scan>, String>,
        start: Instant,
        cx: &mut Context<Self>,
    ) {
        self.scanning = false;
        match result {
            Err(error) => self.report(error, true, cx),
            Ok(None) => self.report("已停止", false, cx),
            Ok(Some(scan)) => {
                let text = format!(
                    "合计 {}，占用空间 {}（簇大小 {}），{} 个文件，用时 {:.1} 秒",
                    size_text(scan.root.size),
                    size_text(scan.root.on_disk),
                    size_text(diskusage::cluster_size(&self.root)),
                    thousands(scan.root.files),
                    start.elapsed().as_secs_f32()
                );
                self.tree = Some(scan.root);
                self.extensions = scan.extensions;
                self.largest = scan.largest;
                self.refresh(cx);
                self.report(text, false, cx);
            }
        }
    }

    /// Rebuilds the row order after the data, folder, tab or sort changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.extension_rows = self
            .extensions
            .iter()
            .map(|(e, (count, size, disk))| (e.clone(), *count, *size, *disk))
            .collect();
        self.extension_rows
            .sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        let count = match self.tab {
            2 => self.extension_rows.len(),
            3 => self.largest.len(),
            _ => self.current().map_or(0, |n| n.children.len()),
        };
        let mut order: Vec<usize> = (0..count).collect();
        if let Some((column, descending)) = self.sort {
            order.sort_by(|&a, &b| {
                let o = self.compare(column, a, b);
                if descending { o.reverse() } else { o }
            });
        }
        self.order = order;
        cx.notify();
    }

    fn compare(&self, column: usize, a: usize, b: usize) -> Order {
        match self.tab {
            2 => {
                let (a, b) = (&self.extension_rows[a], &self.extension_rows[b]);
                match column {
                    0 => a.0.cmp(&b.0),
                    1 => a.1.cmp(&b.1),
                    3 => a.3.cmp(&b.3),
                    _ => a.2.cmp(&b.2),
                }
            }
            3 => {
                let (a, b) = (&self.largest[a], &self.largest[b]);
                match column {
                    0 => a.size.cmp(&b.size),
                    1 => a.on_disk.cmp(&b.on_disk),
                    2 => a.modified.cmp(&b.modified),
                    _ => a.path.cmp(&b.path),
                }
            }
            _ => {
                let Some(node) = self.current() else {
                    return Order::Equal;
                };
                let (a, b) = (&node.children[a], &node.children[b]);
                match column {
                    0 => crate::rename::natural(&a.name, &b.name),
                    2 => a.on_disk.cmp(&b.on_disk),
                    4 => a.files.cmp(&b.files),
                    _ => a.size.cmp(&b.size),
                }
            }
        }
    }

    fn enter(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.names.push(name);
        self.set_field(&self.folder(), window, cx);
        self.refresh(cx);
    }

    fn up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.names.pop().is_some() {
            self.set_field(&self.folder(), window, cx);
            self.refresh(cx);
        } else if let Some(parent) = self.root.parent() {
            self.scan(parent.to_path_buf(), window, cx);
        }
    }

    /// Path and whether it is a folder, for a row of the current tab.
    fn target(&self, index: usize) -> Option<(PathBuf, bool)> {
        match self.tab {
            0 | 1 => {
                let child = self.current()?.children.get(index)?;
                Some((self.folder().join(&child.name), child.folder))
            }
            3 => Some((self.largest.get(index)?.path.clone(), false)),
            _ => None,
        }
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, folder)) = self.target(index) else {
            return;
        };
        if folder {
            if let Some(name) = path.file_name() {
                self.enter(name.to_string_lossy().into_owned(), window, cx);
            }
        } else {
            reveal(&path);
        }
    }

    fn delete(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(inner) = path.strip_prefix(&self.root) else {
            return;
        };
        let names: Vec<String> = inner
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let Some(node) = self.tree.as_ref().and_then(|t| t.get(&names)) else {
            return;
        };
        let (folder, size) = (node.folder, node.size);
        let question = format!(
            "把{}「{}」（{}）移到回收站？",
            if folder { "文件夹" } else { "文件" },
            path.display(),
            size_text(size)
        );
        let view = cx.entity();
        crate::dialogs::confirm(question, window, cx, move |_, cx| {
            view.update(cx, |this, cx| {
                this.recycle(path.clone(), names.clone(), size, cx)
            });
        });
    }

    fn recycle(&mut self, path: PathBuf, names: Vec<String>, size: u64, cx: &mut Context<Self>) {
        self.report("正在移到回收站…", false, cx);
        let target = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { crate::duplicates::recycle(&target) });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            _ = this.update(cx, |this, cx| {
                let name = names.last().cloned().unwrap_or_default();
                if !done {
                    return this.report(format!("无法删除「{name}」"), true, cx);
                }
                if let Some(tree) = &mut this.tree {
                    tree.remove(&names);
                }
                this.largest.retain(|f| !f.path.starts_with(&path));
                this.refresh(cx);
                let text = format!(
                    "已将「{name}」移到回收站，释放 {}（扩展名统计需重新分析才会更新）",
                    size_text(size)
                );
                this.report(text, false, cx);
            });
        })
        .detach();
    }

    /// The row's cells as text, shared by the list and the CSV export.
    fn cells(&self, index: usize) -> Vec<String> {
        match self.tab {
            2 => {
                let (name, count, size, disk) = &self.extension_rows[index];
                let whole = self.tree.as_ref().map_or(0, |t| t.size);
                vec![
                    name.clone(),
                    thousands(*count),
                    size_text(*size),
                    size_text(*disk),
                    format!("{:.1}%", percent(*size, whole)),
                ]
            }
            3 => {
                let file = &self.largest[index];
                vec![
                    size_text(file.size),
                    size_text(file.on_disk),
                    date_text(file.modified),
                    file.path.display().to_string(),
                ]
            }
            _ => {
                let Some(node) = self.current() else {
                    return Vec::new();
                };
                let child = &node.children[index];
                vec![
                    child.name.clone(),
                    size_text(child.size),
                    size_text(child.on_disk),
                    format!("{:.1}%", percent(child.size, node.size)),
                    if child.folder {
                        thousands(child.files)
                    } else {
                        String::new()
                    },
                ]
            }
        }
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.order.is_empty() {
            return self.report("列表是空的", true, cx);
        }
        let name = match self.tab {
            2 => "扩展名占用.csv",
            3 => "最大文件.csv",
            _ => "磁盘占用.csv",
        };
        let headers: Vec<&str> = columns(self.tab).iter().map(|c| c.0).collect();
        let rows: Vec<Vec<String>> = self
            .order
            .iter()
            .map(|&i| {
                let mut cells = self.cells(i);
                if self.tab < 2
                    && let Some((path, _)) = self.target(i)
                {
                    cells[0] = path.display().to_string();
                }
                cells
            })
            .collect();
        let count = rows.len();
        let text = crate::listtools::csv(&headers, &rows);
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        crate::listtools::save(text, &home, name, window, cx, move |this, result| {
            (this.status, this.error) = match result {
                Ok(path) => (format!("已导出 {count} 行到 {path}"), false),
                Err(error) => (error, true),
            };
        });
    }

    /// 在资源管理器中显示 and 移到回收站 for one path.
    fn menu(menu: PopupMenu, view: &Entity<Self>, path: &Path) -> PopupMenu {
        let (shown, deleted, view) = (path.to_path_buf(), path.to_path_buf(), view.clone());
        menu.item(PopupMenuItem::new("在资源管理器中显示").on_click(move |_, _, _| reveal(&shown)))
            .item(
                PopupMenuItem::new("移到回收站…").on_click(move |_, window, cx| {
                    // Opening the dialog from inside the menu's own update would nest updates
                    let (view, path) = (view.clone(), deleted.clone());
                    window.defer(cx, move |window, cx| {
                        view.update(cx, |this, cx| this.delete(path, window, cx));
                    });
                }),
            )
    }

    fn row(&self, position: usize, cx: &mut Context<Self>) -> AnyElement {
        let index = self.order[position];
        let mut cells = self.cells(index);
        if self.tab == 0
            && let Some((_, folder)) = self.target(index)
        {
            cells[0] = format!("{} {}", if folder { "📁" } else { "📄" }, cells[0]);
        }
        let share = match self.tab {
            0 => self
                .current()
                .map(|n| percent(n.children[index].size, n.size)),
            2 => Some(percent(
                self.extension_rows[index].2,
                self.tree.as_ref().map_or(0, |t| t.size),
            )),
            _ => None,
        };
        let row =
            div()
                .id(("usage-row", position))
                .w_full()
                .flex()
                .gap_2()
                .px_1()
                .text_xs()
                .when(self.selected == Some(index), |d| {
                    d.bg(hsla(0.6, 0.6, 0.5, 0.35))
                })
                .children(cells.into_iter().zip(columns(self.tab)).map(
                    |(text, &(title, width))| {
                        let cell = div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .map(|d| {
                                if width > 0. {
                                    d.w(px(width)).flex_none()
                                } else {
                                    d.flex_1().min_w_0()
                                }
                            });
                        match share {
                            Some(share) if title == "占比" => cell
                                .relative()
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .h_full()
                                        .w(relative(share / 100.))
                                        .bg(hsla(0.6, 0.6, 0.5, 0.4)),
                                )
                                .child(div().relative().child(text)),
                            _ => cell.child(text),
                        }
                    },
                ))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.selected = Some(index);
                    if event.click_count() == 2 {
                        this.activate(index, window, cx);
                    }
                    cx.notify();
                }));
        match self.target(index) {
            Some((path, _)) => {
                let view = cx.entity();
                row.context_menu(move |menu, _, _| Self::menu(menu, &view, &path))
                    .into_any_element()
            }
            None => row.into_any_element(),
        }
    }

    fn treemap(&self, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let measured = self.map;
        let measure = canvas(
            move |bounds, _, cx| {
                let size = (bounds.size.width / px(1.), bounds.size.height / px(1.));
                if size != measured {
                    view.update(cx, |this, cx| {
                        this.map = size;
                        cx.notify();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let area = div().relative().size_full().child(measure);
        let Some(node) = self.current() else {
            return area;
        };
        // Children are kept largest first, which is what the layout expects
        let sizes: Vec<u64> = node
            .children
            .iter()
            .take(TILES)
            .map(|c| c.size)
            .take_while(|s| *s > 0)
            .collect();
        let rects = diskusage::squarify(&sizes, self.map.0, self.map.1);
        area.children(rects.into_iter().enumerate().map(|(index, (x, y, w, h))| {
            let child = &node.children[index];
            let color = if child.folder {
                PALETTE[index % PALETTE.len()]
            } else {
                0x808080
            };
            let size = size_text(child.size);
            let tip = format!(
                "{}\n{size}（{:.1}%）",
                child.name,
                percent(child.size, node.size)
            );
            let tile = div()
                .id(("usage-tile", index))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .overflow_hidden()
                .border_1()
                .border_color(hsla(0., 0., 0.1, 1.))
                .bg(rgb(color))
                .text_color(rgb(0xffffff))
                .text_xs()
                .when(w > 40. && h > 18., |d| {
                    d.child(div().px_1().whitespace_nowrap().child(child.name.clone()))
                        .child(div().px_1().whitespace_nowrap().child(size.clone()))
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.target(index).is_some_and(|t| t.1) {
                        this.activate(index, window, cx);
                    }
                }));
            match self.target(index) {
                Some((path, _)) => {
                    let view = cx.entity();
                    tile.context_menu(move |menu, _, _| Self::menu(menu, &view, &path))
                        .into_any_element()
                }
                None => tile.into_any_element(),
            }
        }))
    }
}

impl Render for DiskUsageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_1();
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let top = wrap()
            .child("文件夹")
            .child(div().w(px(330.)).child(Input::new(&self.field)))
            .child(
                button("usage-browse", "浏览…").on_click(cx.listener(|_, _, window, cx| {
                    let picked = cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: None,
                    });
                    cx.spawn_in(window, async move |this, cx| {
                        if let Ok(Ok(Some(paths))) = picked.await
                            && let Some(path) = paths.into_iter().next()
                        {
                            _ = this.update_in(cx, |this, window, cx| this.scan(path, window, cx));
                        }
                    })
                    .detach();
                })),
            )
            .child(
                button("usage-scan", "分析")
                    .primary()
                    .disabled(self.scanning)
                    .on_click(cx.listener(|this, _, window, cx| {
                        // An explicit click always reads the disk again
                        let path = PathBuf::from(this.field.read(cx).value().trim());
                        if path.is_dir() {
                            this.scan(path, window, cx);
                        } else {
                            this.report("文件夹不存在", true, cx);
                        }
                    })),
            );
        let actions = wrap()
            .child(
                button("usage-up", "上一级")
                    .on_click(cx.listener(|this, _, window, cx| this.up(window, cx))),
            )
            .child(
                button("usage-stop", "停止").on_click(cx.listener(|this, _, _, _| {
                    this.cancel.store(true, Ordering::Relaxed);
                })),
            )
            .child(
                button("usage-open", "打开").on_click(cx.listener(|this, _, _, cx| {
                    match this.selected.and_then(|i| this.target(i)) {
                        Some((path, _)) => reveal(&path),
                        None if this.tree.is_some() => reveal(&this.folder()),
                        None => this.report("先分析一个文件夹", true, cx),
                    }
                })),
            )
            .child(button("usage-delete", "移到回收站").on_click(cx.listener(
                |this, _, window, cx| match this.selected.and_then(|i| this.target(i)) {
                    Some((path, _)) => this.delete(path, window, cx),
                    None => this.report("请先选择一项", true, cx),
                },
            )))
            .child(
                button("usage-export", "导出 CSV")
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            );
        let tabs = wrap().children(TABS.iter().enumerate().map(|(tab, name)| {
            Button::new(("usage-tab", tab))
                .label(*name)
                .when(tab == self.tab, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    this.sort = None;
                    this.refresh(cx);
                }))
        }));
        let body = if self.tab == 1 {
            self.treemap(cx)
        } else {
            let header = div().w_full().flex().gap_2().px_1().text_sm().children(
                columns(self.tab)
                    .iter()
                    .enumerate()
                    .map(|(column, &(name, width))| {
                        let arrow = match self.sort {
                            Some((c, true)) if c == column => " ▼",
                            Some((c, false)) if c == column => " ▲",
                            _ => "",
                        };
                        div()
                            .id(("usage-header", column))
                            .map(|d| {
                                if width > 0. {
                                    d.w(px(width)).flex_none()
                                } else {
                                    d.flex_1()
                                }
                            })
                            .cursor_pointer()
                            .child(format!("{name}{arrow}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let descending =
                                    matches!(this.sort, Some((c, false)) if c == column);
                                this.sort = Some((column, descending));
                                this.refresh(cx);
                            }))
                    }),
            );
            let list = uniform_list(
                "usage-list",
                self.order.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
                }),
            )
            .size_full();
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(div().flex_1().min_h_0().child(list))
        };
        div()
            .id("disk-usage")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "delete"
                    && this.focus.is_focused(window)
                    && let Some((path, _)) = this.selected.and_then(|i| this.target(i))
                {
                    this.delete(path, window, cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().iter().find(|p| p.is_dir()) {
                    this.scan(path.clone(), window, cx);
                }
            }))
            .child(top)
            .child(actions)
            .child(tabs)
            .child(div().flex_1().min_h_0().child(body))
            .child(
                div()
                    .text_sm()
                    .when(self.error, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.status.clone()),
            )
    }
}

impl crate::pagestate::Persist for DiskUsageView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("field", &self.field, cx);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("field", &self.field, window, cx);
    }
}
