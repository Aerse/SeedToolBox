//! The 重复文件 tool.

use std::collections::{HashMap, HashSet};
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

use crate::duplicates::{self, Filter, Found};
use crate::hashview::size_text;

const HEADERS: [&str; 4] = ["组", "大小", "修改时间", "路径"];
const WIDTHS: [f32; 3] = [36., 80., 112.];

struct Item {
    file: Found,
    group: usize,
    check: bool,
}

enum Message {
    Progress(String),
    Done(Option<Vec<Vec<Found>>>),
}

pub struct DuplicatesView {
    /// folders, minimum KB, included and excluded extensions
    fields: [Entity<InputState>; 4],
    by_name: bool,
    items: Vec<Item>,
    cancel: Arc<AtomicBool>,
    scanning: bool,
    /// (column, descending)
    sort: Option<(usize, bool)>,
    status: String,
    error: bool,
}

fn date_text(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

fn folders(text: &str) -> Vec<PathBuf> {
    text.split(';')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(PathBuf::from)
        .collect()
}

impl DuplicatesView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fields = ["", "1", "", ""].map(|value| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(value, window, cx);
                state
            })
        });
        Self {
            fields,
            by_name: false,
            items: Vec::new(),
            cancel: Default::default(),
            scanning: false,
            sort: None,
            status: String::new(),
            error: false,
        }
    }

    fn report(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn text(&self, index: usize, cx: &App) -> String {
        self.fields[index].read(cx).value().to_string()
    }

    fn add_folders(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let mut list = folders(&self.text(0, cx));
        for path in paths.iter().filter(|p| p.is_dir()) {
            let lower = path.to_string_lossy().to_lowercase();
            if !list
                .iter()
                .any(|p| p.to_string_lossy().to_lowercase() == lower)
            {
                list.push(path.clone());
            }
        }
        let list: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
        self.fields[0].update(cx, |state, cx| state.set_value(list.join("; "), window, cx));
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                _ = this.update_in(cx, |this, window, cx| this.add_folders(&paths, window, cx));
            }
        })
        .detach();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        let folders = folders(&self.text(0, cx));
        if folders.is_empty() {
            return self.report("请选择文件夹", true, cx);
        }
        if let Some(missing) = folders.iter().find(|f| !f.is_dir()) {
            return self.report(format!("文件夹不存在：{}", missing.display()), true, cx);
        }
        let min_kb: u64 = self.text(1, cx).trim().parse().unwrap_or(0);
        let filter = Filter {
            include: duplicates::extensions(&self.text(2, cx)),
            exclude: duplicates::extensions(&self.text(3, cx)),
            by_name: self.by_name,
            min_size: min_kb.saturating_mul(1024).max(1),
        };
        let by_name = filter.by_name;
        self.cancel = Default::default();
        let cancel = self.cancel.clone();
        self.items.clear();
        self.sort = None;
        self.scanning = true;
        self.report("扫描中…", false, cx);
        let (send, mut receive) = mpsc::unbounded();
        cx.background_executor()
            .spawn(async move {
                let progress = |text| drop(send.unbounded_send(Message::Progress(text)));
                let found = duplicates::find(&folders, &filter, &cancel, &progress);
                drop(send.unbounded_send(Message::Done(found)));
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Some(message) = receive.next().await {
                _ = this.update(cx, |this, cx| match message {
                    Message::Progress(text) => this.report(text, false, cx),
                    Message::Done(found) => this.finish(found, by_name, cx),
                });
            }
        })
        .detach();
    }

    fn finish(&mut self, found: Option<Vec<Vec<Found>>>, by_name: bool, cx: &mut Context<Self>) {
        self.scanning = false;
        let Some(groups) = found else {
            return self.report("已停止", false, cx);
        };
        let wasted: u64 = groups
            .iter()
            .map(|g| {
                g.iter().map(|f| f.size).sum::<u64>() - g.iter().map(|f| f.size).max().unwrap_or(0)
            })
            .sum();
        let count = groups.len();
        for (index, group) in groups.into_iter().enumerate() {
            self.items.extend(group.into_iter().map(|file| Item {
                file,
                group: index + 1,
                check: false,
            }));
        }
        let text = match count {
            0 => "没有找到重复文件".to_string(),
            _ if by_name => format!("找到 {count} 组同名文件"),
            _ => format!("找到 {count} 组重复文件，共可释放 {}", size_text(wasted)),
        };
        self.report(text, false, cx);
    }

    fn auto_check(&mut self, oldest: bool, cx: &mut Context<Self>) {
        let mut keep: HashMap<usize, usize> = HashMap::new();
        for (index, item) in self.items.iter().enumerate() {
            let best = keep.entry(item.group).or_insert(index);
            let (new, old) = (item.file.modified, self.items[*best].file.modified);
            if (oldest && new < old) || (!oldest && new > old) {
                *best = index;
            }
        }
        for (index, item) in self.items.iter_mut().enumerate() {
            item.check = keep[&item.group] != index;
        }
        cx.notify();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let checked: Vec<&Item> = self.items.iter().filter(|i| i.check).collect();
        if checked.is_empty() {
            return self.report("没有勾选的文件", false, cx);
        }
        // At least one copy of every group must survive
        let kept: HashSet<usize> = self
            .items
            .iter()
            .filter(|i| !i.check)
            .map(|i| i.group)
            .collect();
        if let Some(item) = checked.iter().find(|i| !kept.contains(&i.group)) {
            let text = format!("第 {} 组全部被勾选，至少保留一个", item.group);
            return self.report(text, true, cx);
        }
        let question = format!(
            "把勾选的 {} 个文件（{}）移到回收站？",
            checked.len(),
            size_text(checked.iter().map(|i| i.file.size).sum())
        );
        let paths: Vec<PathBuf> = checked.iter().map(|i| i.file.path.clone()).collect();
        let view = cx.entity();
        crate::dialogs::confirm(question, window, cx, move |_, cx| {
            view.update(cx, |this, cx| this.recycle(paths.clone(), cx));
        });
    }

    fn recycle(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let total = paths.len();
        self.report("正在移到回收站…", false, cx);
        // The shell may show its own dialogs, so keep it off the UI thread
        let task = cx.background_executor().spawn(async move {
            paths
                .into_iter()
                .filter(|p| duplicates::recycle(p))
                .collect::<HashSet<PathBuf>>()
        });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            _ = this.update(cx, |this, cx| {
                this.items.retain(|i| !done.contains(&i.file.path));
                let mut counts: HashMap<usize, usize> = HashMap::new();
                for item in &this.items {
                    *counts.entry(item.group).or_default() += 1;
                }
                this.items.retain(|i| counts[&i.group] > 1);
                let failed = total - done.len();
                let mut text = format!("已将 {} 个文件移到回收站", done.len());
                if failed > 0 {
                    text += &format!("，{failed} 个失败");
                }
                this.report(text, failed > 0, cx);
            });
        })
        .detach();
    }

    fn sort_by(&mut self, column: usize, cx: &mut Context<Self>) {
        let descending = matches!(self.sort, Some((c, false)) if c == column);
        self.sort = Some((column, descending));
        self.items.sort_by(|a, b| {
            let order = match column {
                0 => a.group.cmp(&b.group),
                1 => a.file.size.cmp(&b.file.size),
                2 => a.file.modified.cmp(&b.file.modified),
                _ => a.file.path.cmp(&b.file.path),
            };
            if descending { order.reverse() } else { order }
        });
        cx.notify();
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return self.report("列表是空的", true, cx);
        }
        let rows: Vec<Vec<String>> = self
            .items
            .iter()
            .map(|i| {
                vec![
                    i.group.to_string(),
                    size_text(i.file.size),
                    date_text(i.file.modified),
                    i.file.path.display().to_string(),
                ]
            })
            .collect();
        let count = rows.len();
        let text = crate::listtools::csv(&HEADERS, &rows);
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        crate::listtools::save(
            text,
            Path::new(&home),
            "重复文件.csv",
            window,
            cx,
            move |this, result| match result {
                Ok(path) => {
                    this.status = format!("已导出 {count} 行到 {path}");
                    this.error = false;
                }
                Err(error) => {
                    this.status = error;
                    this.error = true;
                }
            },
        );
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let item = &self.items[index];
        let cell = |width: f32, text: String| div().w(px(width)).flex_none().child(text);
        div()
            .id(("duplicate-row", index))
            .w_full()
            .flex()
            .gap_2()
            .px_1()
            .text_xs()
            // Alternate shading marks the groups
            .when(item.group % 2 == 0, |d| d.bg(hsla(0., 0., 0.5, 0.15)))
            .child(
                Checkbox::new(("duplicate-check", index))
                    .checked(item.check)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.items[index].check = *checked;
                        cx.notify();
                    })),
            )
            .child(cell(WIDTHS[0], item.group.to_string()))
            .child(cell(WIDTHS[1], size_text(item.file.size)))
            .child(cell(WIDTHS[2], date_text(item.file.modified)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(item.file.path.display().to_string()),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, _| {
                if event.click_count() == 2 {
                    let path = this.items[index].file.path.display();
                    drop(crate::win::reveal(std::path::Path::new(&path.to_string())));
                }
            }))
    }
}

impl Render for DuplicatesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_1();
        let field = |i: usize, width: f32| div().w(px(width)).child(Input::new(&self.fields[i]));
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let top = wrap()
            .child("文件夹")
            .child(field(0, 250.))
            .child(
                button("dup-add", "添加…")
                    .on_click(cx.listener(|this, _, w, cx| this.browse(w, cx))),
            )
            .child("最小")
            .child(field(1, 50.))
            .child("KB")
            .child(
                button("dup-scan", "开始查找")
                    .primary()
                    .disabled(self.scanning)
                    .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
            )
            .child(
                button("dup-stop", "停止").on_click(cx.listener(|this, _, _, _| {
                    this.cancel.store(true, Ordering::Relaxed);
                })),
            );
        let filters = wrap()
            .child("包含扩展名")
            .child(field(2, 110.))
            .child("排除扩展名")
            .child(field(3, 110.))
            .child(
                Checkbox::new("dup-by-name")
                    .label("仅按文件名匹配")
                    .checked(self.by_name)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.by_name = *checked;
                        cx.notify();
                    })),
            );
        let actions = wrap()
            .child(
                button("dup-oldest", "每组保留最早的")
                    .on_click(cx.listener(|this, _, _, cx| this.auto_check(true, cx))),
            )
            .child(
                button("dup-newest", "每组保留最新的")
                    .on_click(cx.listener(|this, _, _, cx| this.auto_check(false, cx))),
            )
            .child(
                button("dup-none", "取消勾选").on_click(cx.listener(|this, _, _, cx| {
                    this.items.iter_mut().for_each(|i| i.check = false);
                    cx.notify();
                })),
            )
            .child(
                button("dup-delete", "删除勾选（回收站）")
                    .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
            )
            .child(
                button("dup-export", "导出 CSV")
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            );
        let header = div()
            .w_full()
            .flex()
            .gap_2()
            .px_1()
            .text_sm()
            .child(div().w(px(16.)).flex_none())
            .children(HEADERS.iter().enumerate().map(|(column, name)| {
                let arrow = match self.sort {
                    Some((c, descending)) if c == column => {
                        if descending {
                            " ▼"
                        } else {
                            " ▲"
                        }
                    }
                    _ => "",
                };
                div()
                    .id(("dup-header", column))
                    .map(|d| match WIDTHS.get(column) {
                        Some(width) => d.w(px(*width)).flex_none(),
                        None => d.flex_1(),
                    })
                    .cursor_pointer()
                    .child(format!("{name}{arrow}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.sort_by(column, cx)))
            }));
        let list = uniform_list(
            "dup-list",
            self.items.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
            }),
        )
        .size_full();
        div()
            .id("duplicates")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_folders(paths.paths(), window, cx)
            }))
            .child(div().text_xs().child(
                "按大小 → 部分哈希 → 完整 SHA256 查找相同文件；多个文件夹用 ; 分隔，可拖入；双击打开所在位置",
            ))
            .child(top)
            .child(filters)
            .child(actions)
            .child(header)
            .child(div().flex_1().min_h_0().child(list))
            .child(
                div()
                    .text_sm()
                    .when(self.error, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.status.clone()),
            )
    }
}

impl crate::pagestate::Persist for DuplicatesView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        for (i, field) in self.fields.iter().enumerate() {
            page.input(&format!("fields{i}"), field, cx);
        }
        page.put("by_name", self.by_name);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        for (i, field) in self.fields.iter().enumerate() {
            page.set_input(&format!("fields{i}"), field, window, cx);
        }
        page.get("by_name", &mut self.by_name);
    }
}
