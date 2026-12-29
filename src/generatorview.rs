//! The UUID / 密码生成 tool.

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::generator as r#gen;

const KINDS: [&str; 6] = ["UUID v4", "UUID v1", "UUID v5", "UUID v7", "ULID", "NanoID"];
const FORMATS: [&str; 4] = ["小写", "大写", "无连字符", "花括号"];
const OPTIONS: [&str; 7] = [
    "A-Z",
    "a-z",
    "0-9",
    "符号",
    "排除易混 Il1O0o",
    "首字母大写",
    "末尾加数字",
];

/// `(text, status)`, or a message about a bad option.
type Maker = fn(&GeneratorView, &App) -> Result<(String, String), String>;

pub struct GeneratorView {
    output: Entity<TextareaState>,
    count: Entity<InputState>,
    namespace: Entity<InputState>,
    name: Entity<InputState>,
    nano: Entity<InputState>,
    length: Entity<InputState>,
    custom: Entity<InputState>,
    words: Entity<InputState>,
    separator: Entity<InputState>,
    kind: usize,
    format: usize,
    options: [bool; 7],
    status: (String, bool),
}

/// Parses a number box, naming the allowed range on failure.
fn number(
    state: &Entity<InputState>,
    what: &str,
    min: usize,
    max: usize,
    cx: &App,
) -> Result<usize, String> {
    match state.read(cx).value().trim().parse() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(format!("{what}应为 {min}–{max}")),
    }
}

fn strength(bits: f64) -> &'static str {
    match bits {
        b if b >= 80. => "强",
        b if b >= 60. => "中",
        _ => "弱",
    }
}

fn lines(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join("\r\n")
}

impl GeneratorView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |value: &str| {
            let value = value.to_string();
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let (count, namespace, name) = (field("5"), field("DNS"), field("example.com"));
        let (nano, length, custom) = (field("21"), field("16"), field(""));
        let (words, separator) = (field("5"), field("-"));
        let mut this = Self {
            output: cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true)),
            count,
            namespace,
            name,
            nano,
            length,
            custom,
            words,
            separator,
            kind: 0,
            format: 0,
            options: [true, true, true, true, false, true, false],
            status: Default::default(),
        };
        this.run(Self::ids, window, cx);
        this
    }

    /// Runs one generator: `(text, status)` or a message about a bad option.
    fn run(&mut self, make: Maker, window: &mut Window, cx: &mut Context<Self>) {
        match make(self, cx) {
            Ok((text, status)) => {
                self.output
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                self.status = (status, false);
            }
            Err(error) => self.status = (error, true),
        }
        cx.notify();
    }

    fn ids(&self, cx: &App) -> Result<(String, String), String> {
        let n = number(&self.count, "数量", 1, 10000, cx)?;
        let uuid = |id| r#gen::format_uuid(id, self.format);
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        let (items, what): (String, String) = match self.kind {
            1 => (
                lines((0..n).map(|_| uuid(r#gen::v1()))),
                "UUID（v1）".into(),
            ),
            // v5 is deterministic: one per comma separated name, the count does not apply.
            2 => {
                let space = r#gen::namespace(&text(&self.namespace))
                    .ok_or("命名空间应为 DNS、URL、OID、X500 或一个 UUID")?;
                let all = text(&self.name);
                let mut names: Vec<&str> = all
                    .split([',', '，', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if names.is_empty() {
                    names.push("");
                }
                let many = names.len() > 1;
                let items = lines(names.iter().map(|name| {
                    let id = uuid(r#gen::v5(space, name));
                    if many { format!("{name}\t{id}") } else { id }
                }));
                let status = format!(
                    "已生成 {} 个 UUID（v5，SHA-1）；同样的命名空间和名称总是得到同一个值，多个名称用逗号分隔",
                    names.len()
                );
                return Ok((items, status));
            }
            3 => (
                lines((0..n).map(|_| uuid(r#gen::v7()))),
                "UUID（v7）".into(),
            ),
            4 => (lines((0..n).map(|_| r#gen::ulid())), "ULID".into()),
            5 => {
                let length = number(&self.nano, "NanoID 长度", 2, 256, cx)?;
                let what = format!("NanoID（{length} 位，约 {} 位熵）", length * 6);
                (lines((0..n).map(|_| r#gen::nano_id(length))), what)
            }
            _ => (
                lines((0..n).map(|_| uuid(r#gen::v4()))),
                "UUID（v4）".into(),
            ),
        };
        Ok((items, format!("已生成 {n} 个 {what}")))
    }

    fn passwords(&self, cx: &App) -> Result<(String, String), String> {
        let n = number(&self.count, "数量", 1, 10000, cx)?;
        let length = number(&self.length, "密码长度", 4, 256, cx)?;
        let custom = self.custom.read(cx).value();
        let sets: Vec<Vec<char>> = if custom.is_empty() {
            let exclude = self.options[4];
            [r#gen::UPPER, r#gen::LOWER, r#gen::DIGITS, r#gen::SYMBOLS]
                .iter()
                .zip(self.options)
                .filter(|(_, on)| *on)
                .map(|(set, _)| {
                    set.chars()
                        .filter(|c| !exclude || !r#gen::AMBIGUOUS.contains(*c))
                        .collect()
                })
                .collect()
        } else {
            let mut chars: Vec<char> = Vec::new();
            for c in custom.chars() {
                if !c.is_control() && !chars.contains(&c) {
                    chars.push(c);
                }
            }
            if chars.len() < 2 {
                return Err("自定义字符集至少要有 2 个不同字符".into());
            }
            vec![chars]
        };
        if sets.is_empty() {
            return Err("至少选择一种字符".into());
        }
        let text = lines((0..n).map(|_| r#gen::password(length, &sets)));
        let bits = length as f64 * (sets.concat().len() as f64).log2();
        let status = format!(
            "已生成 {n} 个密码，每个约 {bits:.0} 位熵（{}）",
            strength(bits)
        );
        Ok((text, status))
    }

    fn phrases(&self, cx: &App) -> Result<(String, String), String> {
        let n = number(&self.count, "数量", 1, 10000, cx)?;
        let words = number(&self.words, "单词数", 2, 20, cx)?;
        let separator = self.separator.read(cx).value();
        let (capitalize, digits) = (self.options[5], self.options[6]);
        let text = lines((0..n).map(|_| r#gen::passphrase(words, &separator, capitalize, digits)));
        let size = r#gen::word_count();
        let bits = words as f64 * (size as f64).log2() + if digits { 100f64.log2() } else { 0. };
        let status = format!(
            "已生成 {n} 个密码短语（词表 {size} 词），每个约 {bits:.0} 位熵（{}）",
            strength(bits)
        );
        Ok((text, status))
    }

    fn filler(&self, cx: &App) -> Result<(String, String), String> {
        let n = number(&self.count, "数量", 1, 100, cx)?;
        Ok((r#gen::lorem(n), format!("已生成 {n} 段 Lorem Ipsum")))
    }

    fn checkbox(&self, index: usize, cx: &mut Context<Self>) -> Checkbox {
        Checkbox::new(("gen-option", index))
            .label(OPTIONS[index])
            .checked(self.options[index])
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                this.options[index] = *checked;
                cx.notify();
            }))
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.output.read(cx).value().trim_end().to_string();
        if text.is_empty() {
            return;
        }
        let picked = cx.prompt_for_new_path(&crate::store::data_dir(), Some("generated.txt"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let status = match std::fs::write(&path, text) {
                Ok(()) => (format!("已保存到 {}", path.display()), false),
                Err(error) => (format!("保存失败：{error}"), true),
            };
            _ = this.update(cx, |this, cx| {
                this.status = status;
                cx.notify();
            });
        })
        .detach();
    }
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn boxed(state: &Entity<InputState>, width: f32) -> Div {
    div().w(px(width)).child(Input::new(state))
}

impl Render for GeneratorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let common = row()
            .child("数量")
            .child(boxed(&self.count, 70.))
            .child(
                button("gen-copy", "复制全部").on_click(cx.listener(|this, _, _, cx| {
                    let text = this.output.read(cx).value().trim_end().to_string();
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                })),
            )
            .child(
                button("gen-save", "另存为…")
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                button("gen-clear", "清空").on_click(cx.listener(|this, _, window, cx| {
                    this.output
                        .update(cx, |state, cx| state.set_value("", window, cx));
                })),
            );
        let kinds = row().children(KINDS.iter().enumerate().map(|(i, label)| {
            Button::new(("gen-kind", i))
                .label(*label)
                .when(i == self.kind, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind = i;
                    cx.notify();
                }))
        }));
        let formats = row()
            .children(FORMATS.iter().enumerate().map(|(i, label)| {
                Button::new(("gen-format", i))
                    .label(*label)
                    .disabled(self.kind > 3)
                    .when(i == self.format, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.format = i;
                        cx.notify();
                    }))
            }))
            .child(
                button("gen-ids", "生成 ID")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.run(Self::ids, window, cx))),
            );
        let extra = match self.kind {
            2 => Some(
                row()
                    .child("命名空间")
                    .child(boxed(&self.namespace, 140.))
                    .child("名称")
                    .child(boxed(&self.name, 220.)),
            ),
            5 => Some(row().child("长度").child(boxed(&self.nano, 70.))),
            _ => None,
        };
        let password = row()
            .child("密码长度")
            .child(boxed(&self.length, 70.))
            .children((0..5).map(|i| self.checkbox(i, cx)))
            .child(button("gen-passwords", "生成密码").primary().on_click(
                cx.listener(|this, _, window, cx| this.run(Self::passwords, window, cx)),
            ));
        let custom = row()
            .child("自定义字符集")
            .child(boxed(&self.custom, 260.))
            .child(div().text_sm().child("填写后忽略上面的勾选"));
        let phrase =
            row()
                .child("密码短语")
                .child(boxed(&self.words, 60.))
                .child("个单词，分隔符")
                .child(boxed(&self.separator, 50.))
                .children((5..7).map(|i| self.checkbox(i, cx)))
                .child(button("gen-phrases", "生成短语").primary().on_click(
                    cx.listener(|this, _, window, cx| this.run(Self::phrases, window, cx)),
                ));
        let lorem =
            row()
                .child(button("gen-lorem", "生成 Lorem Ipsum").on_click(
                    cx.listener(|this, _, window, cx| this.run(Self::filler, window, cx)),
                ))
                .child(div().text_sm().child("段落数取上面的“数量”（最多 100 段）"));
        let status = div().text_sm().child(self.status.0.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(common)
            .child(kinds)
            .child(formats)
            .children(extra)
            .child(password)
            .child(custom)
            .child(phrase)
            .child(lorem)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&self.output).h_full()),
            )
            .child(if self.status.1 {
                status.text_color(rgb(0xe5604d))
            } else {
                status
            })
    }
}
