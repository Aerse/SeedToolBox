//! Two texts, their coloured difference unified or side by side, and the patch.

use crate::pagestate::MAX_TEXT;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::diff::{Diff, Kind, Options, Row};

const CHAR_WIDTH: f32 = 7.2;
const ROW: f32 = 18.;
const FILE_LIMIT: u64 = 50 * 1024 * 1024;
/// Laying out more than this in a text box freezes the window.
const BOX_LIMIT: usize = 256 * 1024;

/// A file too large for its box; compared from here.
struct Large {
    summary: String,
    text: Arc<str>,
}

#[derive(Clone, Copy)]
enum Flag {
    Trim,
    Case,
    OnlyChanges,
    Side,
}

pub struct DiffView {
    left: Entity<TextareaState>,
    right: Entity<TextareaState>,
    /// Left and right.
    large: [Option<Large>; 2],
    /// The file each side was read from, to read it again next time.
    files: [Option<PathBuf>; 2],
    /// Trim, ignore case, only changes, side by side.
    flags: [bool; 4],
    diff: Option<Diff>,
    rows: Vec<Row>,
    changes: Vec<usize>,
    current: Option<usize>,
    /// Columns of the longest line.
    columns: usize,
    status: String,
    scroll: UniformListScrollHandle,
}

/// Wide characters take two columns.
fn columns(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\t' => 4,
            c if c >= '\u{2e80}' => 2,
            _ => 1,
        })
        .sum()
}

fn read(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path).map_err(|e| format!("读取失败：{e}"))?;
    if size.len() > FILE_LIMIT {
        return Err("文件超过 50 MB，太大了".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
    Ok(crate::import::decode(&bytes))
}

fn summary(name: &str, text: &str) -> String {
    let size = text.len() as f64 / 1048576.;
    format!("{name} {} 行，{size:.1} MB", text.lines().count())
}

/// Opens a window comparing two loaded texts side by side.
pub fn open_window(title: String, left: String, right: String, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            let mut view = DiffView::new(window, cx);
            view.load(left, right, window, cx);
            view
        })
    })
    .detach_and_log_err(cx);
}

impl DiffView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            left: cx.new(|cx| TextareaState::new(window, cx)),
            right: cx.new(|cx| TextareaState::new(window, cx)),
            large: [None, None],
            files: [None, None],
            flags: [false; 4],
            diff: None,
            rows: Vec::new(),
            changes: Vec::new(),
            current: None,
            columns: 0,
            status: "粘贴两段文本，或把文件拖进左右两框".into(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn load(&mut self, left: String, right: String, window: &mut Window, cx: &mut Context<Self>) {
        for (side, text) in [left, right].into_iter().enumerate() {
            let summary = summary("", &text);
            self.set_side(side == 1, summary, text, window, cx);
        }
        self.flags[Flag::Side as usize] = true;
        self.compare(cx);
    }

    fn flag(&self, flag: Flag) -> bool {
        self.flags[flag as usize]
    }

    /// Puts a text on one side: in its box, or held aside when large.
    fn set_side(
        &mut self,
        right: bool,
        summary: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let large = text.len() > BOX_LIMIT;
        let boxed = if large { String::new() } else { text.clone() };
        let input = if right { &self.right } else { &self.left };
        input.update(cx, |input, cx| input.set_value(boxed, window, cx));
        self.files[usize::from(right)] = None;
        self.large[usize::from(right)] = large.then(|| Large {
            summary,
            text: text.into(),
        });
    }

    fn source(&self, right: bool, cx: &App) -> Arc<str> {
        match &self.large[usize::from(right)] {
            Some(large) => large.text.clone(),
            None => {
                let input = if right { &self.right } else { &self.left };
                input.read(cx).value().to_string().into()
            }
        }
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        let left = self.source(false, cx);
        let right = self.source(true, cx);
        let options = Options {
            trim: self.flag(Flag::Trim),
            ignore_case: self.flag(Flag::Case),
        };
        self.status = "对比中…".into();
        let work = cx
            .background_executor()
            .spawn(async move { Diff::new(&left, &right, options) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| this.show(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn show(&mut self, diff: Diff, cx: &mut Context<Self>) {
        self.diff = Some(diff);
        self.layout();
        let diff = self.diff.as_ref().expect("just set");
        let (plus, minus) = (diff.count(Kind::Added), diff.count(Kind::Removed));
        self.status = if plus + minus == 0 {
            "两段文本相同".into()
        } else {
            let count = self.changes.len();
            format!("新增 {plus} 行，删除 {minus} 行，共 {count} 处改动")
        };
        cx.notify();
    }

    /// Recomputes the rows and the width of the result.
    fn layout(&mut self) {
        let Some(diff) = &self.diff else {
            return;
        };
        (self.rows, self.changes) = diff.rows(self.flag(Flag::Side), self.flag(Flag::OnlyChanges));
        self.current = None;
        let longest = |lines: &[String]| lines.iter().map(|l| columns(l)).max().unwrap_or(0);
        self.columns = longest(&diff.a).max(longest(&diff.b));
    }

    fn navigate(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.changes.len();
        if count == 0 {
            self.status = if self.diff.is_some() {
                "没有差异".into()
            } else {
                "请先点比较".into()
            };
        } else {
            let next = match (self.current, forward) {
                (None, true) => 0,
                (None, false) => count - 1,
                (Some(i), true) => (i + 1) % count,
                (Some(i), false) => (i + count - 1) % count,
            };
            self.current = Some(next);
            self.scroll
                .scroll_to_item(self.changes[next], ScrollStrategy::Center);
            self.status = format!("第 {} / {count} 处改动", next + 1);
        }
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let patch = self.diff.as_ref().map(Diff::patch).unwrap_or_default();
        if patch.is_empty() {
            self.status = "没有可导出的差异".into();
            cx.notify();
            return;
        }
        let folder = std::env::var("USERPROFILE").unwrap_or_default();
        let chosen = cx.prompt_for_new_path(Path::new(&folder), Some("changes.patch"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let status = match std::fs::write(&path, patch) {
                Ok(()) => format!("已保存到 {}", path.display()),
                Err(error) => format!("保存失败：{error}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.status = status;
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_file(&mut self, right: bool, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.status = "读取中…".into();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let path = path.to_path_buf();
        let file = path.clone();
        let work = cx.background_executor().spawn(async move {
            read(&path).map(|text| (summary(name.as_deref().unwrap_or_default(), &text), text))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((summary, text)) => {
                        this.set_side(right, summary, text, window, cx);
                        this.files[usize::from(right)] = Some(file);
                        this.status = "文件已载入，点比较".into();
                    }
                    Err(error) => this.status = error,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Line number and text of one line, with its word highlights.
    fn cell(&self, index: Option<usize>, number: String, mark: bool) -> Div {
        let cell = div()
            .h(px(ROW))
            .flex()
            .whitespace_nowrap()
            .overflow_hidden();
        let (Some(diff), Some(index)) = (&self.diff, index) else {
            return cell.bg(rgba(0x80808018));
        };
        let line = diff.lines[index];
        let (soft, strong, sign) = match line.kind {
            Kind::Added => (Some(rgba(0x2ec25a40)), rgba(0x2ec25a90), "+ "),
            Kind::Removed => (Some(rgba(0xf04a4a40)), rgba(0xf04a4a90), "- "),
            Kind::Same => (None, rgba(0), "  "),
        };
        let mut text = String::new();
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        match diff.segments.get(&index) {
            Some(parts) => {
                for (part, changed) in parts {
                    let start = text.len();
                    text.push_str(&part.replace('\t', "    "));
                    if *changed {
                        let style = HighlightStyle {
                            background_color: Some(strong.into()),
                            ..Default::default()
                        };
                        highlights.push((start..text.len(), style));
                    }
                }
            }
            None => text = diff.text(index).replace('\t', "    "),
        }
        let copy = diff.text(index).to_string();
        let id = ("line", index * 2 + usize::from(number.starts_with(' ')));
        cell.when_some(soft, |d, color| d.bg(color))
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(crate::style::MUTED))
                    .child(if mark {
                        format!("{number} {sign}")
                    } else {
                        number
                    }),
            )
            .child(
                div()
                    .id(id)
                    .flex_1()
                    .child(StyledText::new(text).with_highlights(highlights))
                    .context_menu(move |menu, _, _| {
                        let copy = copy.clone();
                        menu.item(PopupMenuItem::new("复制这一行").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        }))
                    }),
            )
    }

    /// Digits of the largest line number.
    fn digits(&self) -> usize {
        let lines = self.diff.as_ref().map_or(0, |d| d.a.len().max(d.b.len()));
        lines.to_string().len()
    }

    fn row_width(&self) -> f32 {
        let text = (self.columns + 2) as f32 * CHAR_WIDTH;
        let digits = self.digits() as f32 * CHAR_WIDTH;
        if self.flag(Flag::Side) {
            2. * (text + digits + 2. * CHAR_WIDTH)
        } else {
            text + 2. * digits + 5. * CHAR_WIDTH
        }
    }

    fn row(&self, row: Row) -> AnyElement {
        let width = self.digits();
        let number = |n: usize| {
            if n > 0 {
                format!("{n:>width$}")
            } else {
                " ".repeat(width)
            }
        };
        let Some(diff) = &self.diff else {
            return div().into_any_element();
        };
        let full = div().h(px(ROW)).w_full().min_w(px(self.row_width()));
        match row {
            Row::Gap => full
                .text_color(rgb(crate::style::MUTED))
                .child("  ⋯")
                .into_any_element(),
            Row::Unified(i) => {
                let line = diff.lines[i];
                let numbers = format!("{} {}", number(line.left), number(line.right));
                full.child(self.cell(Some(i), numbers, true))
                    .into_any_element()
            }
            Row::Side(left, right) => {
                let half = |index: Option<usize>, of_left: bool| {
                    let n = index.map_or(0, |i| {
                        let line = diff.lines[i];
                        if of_left { line.left } else { line.right }
                    });
                    // An unchanged line is the same index on both sides; keep the ids apart.
                    let text = format!("{}{} ", if of_left { "" } else { " " }, number(n));
                    let mut cell = self.cell(index, text, false).w(relative(0.5));
                    if of_left
                        && let Some(i) = index
                        && diff.lines[i].kind == Kind::Same
                    {
                        // The left text may differ in case or spacing.
                        cell = div()
                            .h(px(ROW))
                            .w(relative(0.5))
                            .flex()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_color(rgb(crate::style::MUTED))
                                    .child(format!("{} ", number(n))),
                            )
                            .child(diff.a[n - 1].replace('\t', "    "));
                    }
                    cell
                };
                full.flex()
                    .child(half(left, true))
                    .child(
                        half(right, false)
                            .border_l_1()
                            .border_color(rgb(crate::style::BORDER)),
                    )
                    .into_any_element()
            }
        }
    }

    fn check(&self, flag: Flag, label: &'static str, cx: &mut Context<Self>) -> Checkbox {
        Checkbox::new(label)
            .label(label)
            .checked(self.flag(flag))
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                this.flags[flag as usize] = *on;
                if this.diff.is_some() {
                    this.compare(cx);
                }
                cx.notify();
            }))
    }

    fn input(&self, right: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, state) = if right {
            ("新文本（可拖入文件）", &self.right)
        } else {
            ("原文本（可拖入文件）", &self.left)
        };
        div()
            .id(title)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    this.drop_file(right, path, window, cx);
                }
            }))
            .child(div().text_sm().child(title))
            .child(match &self.large[usize::from(right)] {
                Some(large) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(crate::style::BORDER))
                    .bg(rgb(crate::style::CARD))
                    .text_sm()
                    .child(large.summary.clone())
                    .child("文件较大，不在框里显示")
                    .child(
                        Button::new(("remove", usize::from(right)))
                            .label("移除")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.large[usize::from(right)] = None;
                                this.files[usize::from(right)] = None;
                                cx.notify();
                            })),
                    ),
                None => div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(state).h_full()),
            })
    }
}

impl crate::pagestate::Persist for DiffView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.area("left", &self.left, cx);
        page.area("right", &self.right, cx);
        // Texts too long to keep are read from their file again.
        for (i, (file, input)) in self.files.iter().zip([&self.left, &self.right]).enumerate() {
            let long = self.large[i].is_some() || input.read(cx).value().len() > MAX_TEXT;
            match file.as_ref().filter(|_| long).and_then(|p| p.to_str()) {
                Some(path) => page.put(&format!("file{i}"), path),
                None => page.forget(&format!("file{i}")),
            }
        }
        for (i, value) in self.flags.iter().enumerate() {
            page.put(&format!("flags{i}"), value);
        }
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_area("left", &self.left, window, cx);
        page.set_area("right", &self.right, window, cx);
        for (i, value) in self.flags.iter_mut().enumerate() {
            page.get(&format!("flags{i}"), value);
        }
        for side in 0..2 {
            let mut path = PathBuf::new();
            page.get(&format!("file{side}"), &mut path);
            if !path.as_os_str().is_empty() {
                self.drop_file(side == 1, &path, window, cx);
            }
        }
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "diff",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, _| {
                range
                    .filter_map(|i| this.rows.get(i).map(|&row| this.row(row)))
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained);
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                button("compare", "比较")
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.compare(cx))),
            )
            .child(
                button("swap", "交换").on_click(cx.listener(|this, _, _, cx| {
                    std::mem::swap(&mut this.left, &mut this.right);
                    this.large.swap(0, 1);
                    this.files.swap(0, 1);
                    if this.diff.is_some() {
                        this.compare(cx);
                    }
                    cx.notify();
                })),
            )
            .child(self.check(Flag::Trim, "忽略行首尾空白", cx))
            .child(self.check(Flag::Case, "忽略大小写", cx))
            .child(self.check(Flag::OnlyChanges, "只显示差异", cx))
            .child(self.check(Flag::Side, "左右并排", cx))
            .child(
                button("previous", "上一处")
                    .on_click(cx.listener(|this, _, _, cx| this.navigate(false, cx))),
            )
            .child(
                button("next", "下一处")
                    .on_click(cx.listener(|this, _, _, cx| this.navigate(true, cx))),
            )
            .child(
                button("patch", "导出补丁…")
                    .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(rgb(crate::style::CANVAS))
            .text_color(rgb(crate::style::TEXT))
            .child(toolbar)
            .child(
                div()
                    .h(relative(0.35))
                    .flex()
                    .gap_2()
                    .child(self.input(false, cx))
                    .child(self.input(true, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(rgb(crate::style::BORDER))
                    .font_family("Consolas")
                    .text_size(px(13.))
                    .line_height(px(ROW))
                    .child(list.size_full()),
            )
            .child(div().text_sm().child(self.status.clone()))
    }
}
