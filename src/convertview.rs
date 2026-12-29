//! The 数据互转 tool.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::convert::{self, Options, SOURCES, TARGETS};

const SEPARATORS: [(&str, Option<char>); 4] = [
    ("自动", None),
    ("逗号 ,", Some(',')),
    ("Tab", Some('\t')),
    ("分号 ;", Some(';')),
];

pub struct ConvertView {
    from: usize,
    to: usize,
    separator: usize,
    options: Options,
    input: Entity<TextareaState>,
    output: Entity<TextareaState>,
    status: String,
}

impl ConvertView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let area = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true))
        };
        Self {
            from: 0,
            to: 2,
            separator: 0,
            options: Options::default(),
            input: area(window, cx),
            output: area(window, cx),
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

    fn convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.input, cx);
        if text.trim().is_empty() {
            return self.say("请先输入内容", cx);
        }
        let (from, to) = (self.from, self.to);
        let options = Options {
            separator: SEPARATORS[self.separator].1,
            ..self.options
        };
        self.say("转换中…", cx);
        let task = cx
            .background_executor()
            .spawn(async move { convert::run(from, to, &text, options) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            _ = this.update_in(cx, |this, window, cx| match result {
                Ok(out) => {
                    Self::set(&this.output, out, window, cx);
                    this.say(format!("{} → {} 完成", SOURCES[from], TARGETS[to]), cx);
                }
                Err(error) => this.say(
                    format!("转换失败：{}", error.replace(['\r', '\n'], " ")),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Exchanges source and target, moving the result back into the input.
    fn swap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.to >= SOURCES.len() {
            return;
        }
        std::mem::swap(&mut self.from, &mut self.to);
        let out = Self::text(&self.output, cx);
        if !out.is_empty() {
            Self::set(&self.input, out, window, cx);
            Self::set(&self.output, String::new(), window, cx);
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
                self.from = convert::source_of(&extension);
                if self.to == self.from {
                    self.to = if self.from == 0 { 2 } else { 0 };
                }
                Self::set(&self.input, text, window, cx);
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

    /// Reformats JSON input in place.
    fn tidy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.from != 0 {
            return self.say("只能整理 JSON 输入", cx);
        }
        match crate::jsontree::parse(&Self::text(&self.input, cx)) {
            Ok(json) => Self::set(&self.input, json.write(Some("  ")), window, cx),
            Err(error) => self.say(error, cx),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = Self::text(&self.output, cx);
        if text.is_empty() {
            return self.say("没有可保存的内容", cx);
        }
        let name = format!("result.{}", convert::extension(self.to));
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

    /// A button that opens a menu of `names`.
    fn choice(
        &self,
        id: &'static str,
        label: String,
        names: Vec<&'static str>,
        pick: fn(&mut Self, usize),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.entity();
        Button::new(id)
            .label(format!("{label} ▾"))
            .dropdown_menu(move |mut menu, _, _| {
                for (i, name) in names.iter().enumerate() {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(*name).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            pick(this, i);
                            cx.notify();
                        })
                    }));
                }
                menu
            })
    }

    fn check(
        id: &'static str,
        label: &'static str,
        on: bool,
        set: fn(&mut Options, bool),
        cx: &mut Context<Self>,
    ) -> Checkbox {
        Checkbox::new(id)
            .label(label)
            .checked(on)
            .on_click(cx.listener(move |this, checked, _, cx| {
                set(&mut this.options, *checked);
                cx.notify();
            }))
    }
}

impl crate::pagestate::Persist for ConvertView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.put("from", self.from);
        page.put("to", self.to);
        page.put("separator", self.separator);
        page.put("infer", self.options.infer);
        page.put("flatten", self.options.flatten);
        page.put("record", self.options.record);
        page.put("nullable", self.options.nullable);
        page.area("input", &self.input, cx);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.choice("from", SOURCES.len(), &mut self.from);
        page.choice("to", SOURCES.len() + 2, &mut self.to);
        page.choice("separator", SEPARATORS.len(), &mut self.separator);
        page.get("infer", &mut self.options.infer);
        page.get("flatten", &mut self.options.flatten);
        page.get("record", &mut self.options.record);
        page.get("nullable", &mut self.options.nullable);
        page.set_area("input", &self.input, window, cx);
    }
}

impl Render for ConvertView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = || div().flex().flex_wrap().items_center().gap_1();
        let from = self.choice(
            "from",
            format!("从 {}", SOURCES[self.from]),
            SOURCES.to_vec(),
            |this, i| this.from = i,
            cx,
        );
        let to = self.choice(
            "to",
            format!("到 {}", TARGETS[self.to]),
            TARGETS.to_vec(),
            |this, i| this.to = i,
            cx,
        );
        let separator = self.choice(
            "separator",
            format!("CSV 分隔符：{}", SEPARATORS[self.separator].0),
            SEPARATORS.iter().map(|s| s.0).collect(),
            |this, i| this.separator = i,
            cx,
        );
        let toolbar = row()
            .child(from)
            .child(Self::button("swap", "⇄", Self::swap, cx))
            .child(to)
            .child(Self::button("convert", "转换", Self::convert, cx).primary())
            .child(Self::button(
                "clear",
                "清空",
                |this, window, cx| {
                    Self::set(&this.input, String::new(), window, cx);
                    Self::set(&this.output, String::new(), window, cx);
                    this.say("", cx);
                },
                cx,
            ));
        let o = self.options;
        let options = row()
            .gap_3()
            .child(separator)
            .child(Self::check(
                "infer",
                "推断数字和布尔",
                o.infer,
                |o, v| o.infer = v,
                cx,
            ))
            .child(Self::check(
                "flatten",
                "展平嵌套（a.b）",
                o.flatten,
                |o, v| o.flatten = v,
                cx,
            ))
            .child(Self::check(
                "record",
                "record",
                o.record,
                |o, v| o.record = v,
                cx,
            ))
            .child(Self::check(
                "nullable",
                "可空",
                o.nullable,
                |o, v| o.nullable = v,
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
            vec![
                Self::button("open", "打开", Self::open_file, cx),
                Self::button("tidy", "整理输入", Self::tidy, cx),
            ],
            Textarea::new(&self.input).h_full().into_any_element(),
        )
        .id("convert-input")
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            if let Some(path) = paths.paths().first() {
                this.load(path, window, cx);
            }
        }));
        let right = column(
            "结果",
            vec![
                Self::button("save", "保存…", Self::save, cx),
                Self::button(
                    "copy",
                    "复制结果",
                    |this, _, cx| {
                        let text = Self::text(&this.output, cx);
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    },
                    cx,
                ),
            ],
            Textarea::new(&self.output).h_full().into_any_element(),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(toolbar)
            .child(options)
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
