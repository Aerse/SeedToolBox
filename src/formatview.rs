//! The 代码格式化 tool: input on the left, result or JSON tree on the right.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::format::{self, LANGUAGES};
use crate::jsontree::{self, Json};

const INDENTS: [(&str, &str); 3] = [("2 空格", "  "), ("4 空格", "    "), ("Tab", "\t")];
const CHILD_LIMIT: usize = 5000;

struct Row {
    path: Vec<usize>,
    text: SharedString,
    /// Whether the node is open, for nodes that have children.
    open: Option<bool>,
}

pub struct FormatView {
    language: usize,
    indent: usize,
    sort: bool,
    input: Entity<TextareaState>,
    output: Entity<TextareaState>,
    path: Entity<InputState>,
    /// The parsed document while the tree view is on.
    tree: Option<Json>,
    show_tree: bool,
    open: HashSet<Vec<usize>>,
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
    status: String,
}

fn count(text: &str) -> String {
    let digits = text.chars().count().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Appends `value` and, when open, its children.
fn flatten(
    value: &Json,
    name: &str,
    path: &mut Vec<usize>,
    open: &HashSet<Vec<usize>>,
    rows: &mut Vec<Row>,
) {
    let (text, children) = match value {
        Json::Object(pairs) => (format!("{name} {{{}}}", pairs.len()), pairs.len()),
        Json::Array(items) => (format!("{name} [{}]", items.len()), items.len()),
        other => (format!("{name}: {}", other.write(None)), 0),
    };
    let expanded = open.contains(path);
    rows.push(Row {
        path: path.clone(),
        text: text.into(),
        open: (children > 0).then_some(expanded),
    });
    if !expanded {
        return;
    }
    let mut child = |i: usize, name: &str, value: &Json, rows: &mut Vec<Row>| {
        path.push(i);
        flatten(value, name, path, open, rows);
        path.pop();
    };
    match value {
        Json::Object(pairs) => {
            for (i, (name, value)) in pairs.iter().take(CHILD_LIMIT).enumerate() {
                child(i, name, value, rows);
            }
        }
        Json::Array(items) => {
            for (i, value) in items.iter().take(CHILD_LIMIT).enumerate() {
                child(i, &i.to_string(), value, rows);
            }
        }
        _ => {}
    }
    if children > CHILD_LIMIT {
        let mut path = path.clone();
        path.push(CHILD_LIMIT);
        rows.push(Row {
            path,
            text: format!("…（只显示前 {CHILD_LIMIT} 项）").into(),
            open: None,
        });
    }
}

impl FormatView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let area = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true))
        };
        Self {
            language: 0,
            indent: 1,
            sort: false,
            input: area(window, cx),
            output: area(window, cx),
            path: cx.new(|cx| InputState::new(window, cx).placeholder("JSONPath，如 $..name")),
            tree: None,
            show_tree: false,
            open: HashSet::new(),
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            status: String::new(),
        }
    }

    fn text(state: &Entity<TextareaState>, cx: &App) -> String {
        state.read(cx).value().to_string()
    }

    fn set(
        state: &Entity<TextareaState>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        state.update(cx, |state, cx| state.set_value(text, window, cx));
    }

    fn say(&mut self, status: impl Into<String>, cx: &mut Context<Self>) {
        self.status = status.into();
        cx.notify();
    }

    /// Runs `work` off the UI thread and writes its text into the result box.
    fn start(
        &mut self,
        busy: &str,
        work: impl FnOnce() -> (Option<String>, String) + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.say(busy, cx);
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn_in(window, async move |this, cx| {
            let (out, status) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                if let Some(out) = out {
                    Self::set(&this.output, out, window, cx);
                    this.refresh_tree(cx);
                }
                this.say(status, cx);
            });
        })
        .detach();
    }

    fn format(&mut self, beautify: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.input, cx);
        if text.trim().is_empty() {
            return self.say("请先输入内容", cx);
        }
        let (language, unit, sort) = (self.language, INDENTS[self.indent].1, self.sort);
        let work = move || match format::run(language, &text, beautify, unit, sort) {
            Ok(out) => {
                let mut status = format!("完成：{} → {} 字符", count(&text), count(&out));
                if LANGUAGES[language] == "YAML" && crate::yaml::has_comments(&text) {
                    status.push_str("（注意：YAML 注释已被去掉，放回输入前请留意）");
                }
                (Some(out), status)
            }
            Err(error) => (None, error),
        };
        self.start("处理中…", work, window, cx);
    }

    fn validate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.input, cx);
        if text.trim().is_empty() {
            return self.say("请先输入内容", cx);
        }
        let language = self.language;
        let work = move || {
            let status = format::validate(language, &text).unwrap_or_else(|e| e);
            (None, status)
        };
        self.start("处理中…", work, window, cx);
    }

    fn query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.input, cx);
        let path = self.path.read(cx).value().trim().to_string();
        if text.trim().is_empty() {
            return self.say("请先输入 JSON", cx);
        }
        if path.is_empty() {
            return self.say("请输入 JSONPath，例如 $..name", cx);
        }
        let unit = INDENTS[self.indent].1;
        let work = move || match jsontree::parse(&text).and_then(|json| json.query(&path)) {
            Ok(mut found) => {
                let status = format!("匹配 {} 项", found.len());
                let value = if found.len() == 1 {
                    found.remove(0)
                } else {
                    Json::Array(found)
                };
                (Some(value.write(Some(unit))), status)
            }
            Err(error) => (None, format!("查询失败：{error}")),
        };
        self.start("查询中…", work, window, cx);
    }

    fn escape(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.input, cx);
        if text.is_empty() {
            return self.say("请先输入内容", cx);
        }
        let (out, status) = if !undo {
            (jsontree::quote(&text), "已转义为 JSON 字符串".to_string())
        } else {
            let trimmed = text.trim();
            let quoted = if trimmed.starts_with('"') {
                trimmed.to_string()
            } else {
                format!("\"{trimmed}\"")
            };
            match jsontree::parse(&quoted) {
                Ok(Json::Text(value)) => (value, "已反转义".to_string()),
                Ok(_) => return self.say("反转义失败：不是字符串", cx),
                Err(error) => return self.say(format!("反转义失败：{error}"), cx),
            }
        };
        Self::set(&self.output, out, window, cx);
        self.refresh_tree(cx);
        self.say(status, cx);
    }

    /// Parses the result, or the input when there is none, for the tree view.
    fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        self.tree = None;
        self.rows.clear();
        if !self.show_tree || self.language != 0 {
            return;
        }
        let mut source = Self::text(&self.output, cx);
        if source.trim().is_empty() {
            source = Self::text(&self.input, cx);
        }
        if !source.trim().is_empty() {
            match jsontree::parse(&source) {
                Ok(json) => self.tree = Some(json),
                Err(error) => self.status = error,
            }
        }
        self.open = HashSet::from([Vec::new()]);
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        if let Some(tree) = &self.tree {
            flatten(tree, "$", &mut Vec::new(), &self.open, &mut self.rows);
        }
        cx.notify();
    }

    fn load(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let text = match std::fs::metadata(path) {
            Ok(m) if m.len() > 20 * 1024 * 1024 => Err("文件超过 20 MB，太大了".to_string()),
            _ => std::fs::read(path)
                .map(|bytes| crate::import::decode(&bytes))
                .map_err(|e| format!("读取失败：{e}")),
        };
        match text {
            Ok(text) => {
                let extension = path.extension().unwrap_or_default().to_string_lossy();
                self.language = format::language_of(&extension);
                Self::set(&self.input, text, window, cx);
                Self::set(&self.output, String::new(), window, cx);
                self.refresh_tree(cx);
                self.say(path.display().to_string(), cx);
            }
            Err(error) => self.say(error, cx),
        }
    }

    fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                _ = this.update_in(cx, |this, window, cx| this.load(&path, window, cx));
            }
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.output, cx);
        if text.is_empty() {
            return self.say("没有可保存的内容", cx);
        }
        let name = format!("result.{}", format::extension(self.language));
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        crate::listtools::save(text, &home, &name, window, cx, |this: &mut Self, result| {
            this.status = match result {
                Ok(path) => format!("已保存到 {path}"),
                Err(error) => error,
            };
        });
    }

    fn button(
        id: &'static str,
        label: &'static str,
        action: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .label(label)
            .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
    }

    fn tree_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        uniform_list(
            "json-tree",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let row = &this.rows[i];
                        let mark = match row.open {
                            Some(true) => "▾",
                            Some(false) => "▸",
                            None => "",
                        };
                        let path = row.open.is_some().then(|| row.path.clone());
                        div()
                            .id(("node", i))
                            .flex()
                            .whitespace_nowrap()
                            .pl(px(12. * row.path.len() as f32))
                            .child(div().w(px(14.)).flex_shrink_0().child(mark))
                            .child(row.text.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(path) = &path else {
                                    return;
                                };
                                if !this.open.remove(path) {
                                    this.open.insert(path.clone());
                                }
                                this.rebuild(cx);
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
    }
}

impl crate::pagestate::Persist for FormatView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.put("language", self.language);
        page.put("indent", self.indent);
        page.put("sort", self.sort);
        page.put("show_tree", self.show_tree);
        page.area("input", &self.input, cx);
        page.input("path", &self.path, cx);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.choice("language", LANGUAGES.len(), &mut self.language);
        page.choice("indent", INDENTS.len(), &mut self.indent);
        page.get("sort", &mut self.sort);
        page.get("show_tree", &mut self.show_tree);
        page.set_area("input", &self.input, window, cx);
        page.set_input("path", &self.path, window, cx);
    }
}

impl Render for FormatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = || div().flex().flex_wrap().items_center().gap_1();
        let languages = row().children(LANGUAGES.iter().enumerate().map(|(i, name)| {
            Button::new(("language", i))
                .label(*name)
                .when(i == self.language, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.language = i;
                    this.refresh_tree(cx);
                    cx.notify();
                }))
        }));
        let actions = row()
            .child(
                Button::new("indent")
                    .label(format!("缩进：{}", INDENTS[self.indent].0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.indent = (this.indent + 1) % INDENTS.len();
                        cx.notify();
                    })),
            )
            .child(Self::button("beautify", "格式化", |t, w, c| t.format(true, w, c), cx).primary())
            .child(Self::button(
                "minify",
                "压缩",
                |t, w, c| t.format(false, w, c),
                cx,
            ))
            .child(Self::button("validate", "校验", Self::validate, cx))
            .child(Self::button(
                "clear",
                "清空",
                |this, window, cx| {
                    Self::set(&this.input, String::new(), window, cx);
                    Self::set(&this.output, String::new(), window, cx);
                    this.refresh_tree(cx);
                    this.say("", cx);
                },
                cx,
            ));
        let json = row()
            .child(
                Checkbox::new("sort")
                    .label("排序键")
                    .checked(self.sort)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        this.sort = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("tree")
                    .label("树视图")
                    .checked(self.show_tree)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        this.show_tree = *checked;
                        this.refresh_tree(cx);
                        cx.notify();
                    })),
            )
            .child(div().w(px(200.)).child(Input::new(&self.path)))
            .child(Self::button("query", "查询", Self::query, cx))
            .child(Self::button(
                "escape",
                "转义为字符串",
                |t, w, c| t.escape(false, w, c),
                cx,
            ))
            .child(Self::button(
                "unescape",
                "反转义字符串",
                |t, w, c| t.escape(true, w, c),
                cx,
            ));
        let column = |title: &'static str, buttons: Vec<Button>, body: AnyElement| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(row().child(div().mr_auto().child(title)).children(buttons))
                .child(div().flex_1().min_h_0().child(body))
        };
        let left = column(
            "输入（可拖入文件）",
            vec![Self::button("open", "打开", Self::open_file, cx)],
            Textarea::new(&self.input).h_full().into_any_element(),
        )
        .id("format-input")
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            if let Some(path) = paths.paths().first() {
                this.load(path, window, cx);
            }
        }));
        let tree = self.show_tree && self.language == 0;
        let right = column(
            "结果",
            vec![
                Self::button(
                    "back",
                    "放回输入",
                    |this, window, cx| {
                        let text = Self::text(&this.output, cx);
                        if !text.is_empty() {
                            Self::set(&this.input, text, window, cx);
                        }
                    },
                    cx,
                ),
                Self::button("save", "保存…", Self::save, cx),
                Self::button(
                    "copy",
                    "复制",
                    |this, _, cx| {
                        let text = Self::text(&this.output, cx);
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    },
                    cx,
                ),
            ],
            if tree {
                self.tree_list(cx).into_any_element()
            } else {
                Textarea::new(&self.output).h_full().into_any_element()
            },
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(languages)
            .child(actions)
            .when(self.language == 0, |d| d.child(json))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(crate::style::narrow(window), |d| d.flex_col())
                    .gap_2()
                    .child(left)
                    .child(right),
            )
            .child(div().text_sm().child(self.status.clone()))
    }
}
