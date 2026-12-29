//! An editable key/value table with enable boxes and an always-empty last row.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::model::KeyValue;

/// The rows were edited by the user.
pub struct Changed;

#[derive(Clone, Copy, Default)]
pub struct Columns {
    /// form-data rows can be files.
    pub file: bool,
    /// Variables can be marked secret.
    pub secret: bool,
}

struct Row {
    id: usize,
    enabled: bool,
    file: bool,
    secret: bool,
    key: Entity<InputState>,
    value: Entity<InputState>,
    description: Entity<InputState>,
    _subscriptions: [Subscription; 3],
}

pub struct KvEditor {
    rows: Vec<Row>,
    /// The text box while the rows are edited as text.
    bulk: Option<(Entity<TextareaState>, Subscription)>,
    next: usize,
    columns: Columns,
}

impl EventEmitter<Changed> for KvEditor {}

impl KvEditor {
    pub fn new(columns: Columns, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            rows: Vec::new(),
            bulk: None,
            next: 0,
            columns,
        };
        this.set(&[], window, cx);
        this
    }

    /// Shows the given rows; nothing is rebuilt when they are already shown.
    pub fn set(&mut self, items: &[KeyValue], window: &mut Window, cx: &mut Context<Self>) {
        if !self.rows.is_empty() && self.items(cx) == items {
            return;
        }
        self.rebuild(items, window, cx);
        if let Some((bulk, _)) = &self.bulk {
            let text = bulk_text(items, self.columns.secret);
            bulk.clone()
                .update(cx, |s, cx| s.set_value(text, window, cx));
        }
        cx.notify();
    }

    fn rebuild(&mut self, items: &[KeyValue], window: &mut Window, cx: &mut Context<Self>) {
        self.rows.clear();
        for item in items {
            self.push(item, window, cx);
        }
        self.push(&KeyValue::default(), window, cx);
    }

    /// Switches between the table and one "key: value" line per row.
    fn toggle_bulk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.bulk.take().is_some() {
            return;
        }
        let text = bulk_text(&self.items(cx), self.columns.secret);
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .placeholder("每行 键: 值；行首加 // 表示停用")
                .default_value(text)
        });
        let subscription = cx.subscribe_in(
            &state,
            window,
            |this: &mut Self, state, e: &InputEvent, window, cx| {
                if matches!(e, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    let items = parse_bulk(&text, &this.items(cx), this.columns.secret);
                    this.rebuild(&items, window, cx);
                    this.changed(cx);
                }
            },
        );
        self.bulk = Some((state, subscription));
    }

    /// The rows without the trailing empty one.
    pub fn items(&self, cx: &App) -> Vec<KeyValue> {
        self.rows
            .iter()
            .map(|r| KeyValue {
                enabled: r.enabled,
                key: r.key.read(cx).value().to_string(),
                value: r.value.read(cx).value().to_string(),
                description: r.description.read(cx).value().to_string(),
                r#type: if r.file { "file" } else { "text" }.into(),
                secret: r.secret,
            })
            .filter(|r| !r.key.is_empty() || !r.value.is_empty() || !r.description.is_empty())
            .collect()
    }

    fn push(&mut self, item: &KeyValue, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = |text: &str, hint: &'static str, masked: bool, cx: &mut Context<Self>| {
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .masked(masked)
                    .default_value(text.to_string())
            });
            let subscription = cx.subscribe_in(
                &state,
                window,
                |this: &mut Self, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.grow(window, cx);
                        cx.emit(Changed);
                    }
                },
            );
            (state, subscription)
        };
        let (key, a) = input(&item.key, "键", false, cx);
        let (value, b) = input(&item.value, "值", item.secret, cx);
        let (description, c) = input(&item.description, "说明", false, cx);
        self.next += 1;
        self.rows.push(Row {
            id: self.next,
            enabled: item.enabled,
            file: item.r#type == "file",
            secret: item.secret,
            key,
            value,
            description,
            _subscriptions: [a, b, c],
        });
    }

    fn grow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.rows.last() else { return };
        if !last.key.read(cx).value().is_empty() || !last.value.read(cx).value().is_empty() {
            self.push(&KeyValue::default(), window, cx);
            cx.notify();
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn pick_file(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(row) = this.rows.iter().find(|r| r.id == id) {
                    row.value
                        .clone()
                        .update(cx, |s, cx| s.set_value(path, window, cx));
                    this.grow(window, cx);
                    this.changed(cx);
                }
            });
        })
        .detach();
    }
}

impl Render for KvEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.rows.len().saturating_sub(1);
        let columns = self.columns;
        let bulk = self.bulk.as_ref().map(|(state, _)| state.clone());
        let toggle = div().flex().justify_end().child(
            Button::new("bulk")
                .ghost()
                .small()
                .label(if bulk.is_some() {
                    "表格编辑"
                } else {
                    "批量编辑"
                })
                .on_click(cx.listener(|this, _, w, cx| this.toggle_bulk(w, cx))),
        );
        let rows = if bulk.is_some() {
            &[][..]
        } else {
            &self.rows[..]
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(toggle)
            .children(bulk.map(|state| div().h(px(180.)).child(Textarea::new(&state).h_full())))
            .children(rows.iter().enumerate().map(|(i, row)| {
                let id = row.id;
                let (file, secret) = (row.file, row.secret);
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Checkbox::new(("on", id))
                            .checked(row.enabled)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                if let Some(row) = this.rows.iter_mut().find(|r| r.id == id) {
                                    row.enabled = *on;
                                    this.changed(cx);
                                }
                            })),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&row.key)))
                    .when(columns.file, |d| {
                        d.child(
                            Button::new(("type", id))
                                .small()
                                .label(if file { "文件" } else { "文本" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(row) = this.rows.iter_mut().find(|r| r.id == id) {
                                        row.file = !row.file;
                                        this.changed(cx);
                                    }
                                })),
                        )
                    })
                    .child(div().flex_1().min_w_0().child(Input::new(&row.value)))
                    .when(columns.file && file, |d| {
                        d.child(Button::new(("pick", id)).small().label("选择…").on_click(
                            cx.listener(move |this, _, window, cx| this.pick_file(id, window, cx)),
                        ))
                    })
                    .child(div().flex_1().min_w_0().child(Input::new(&row.description)))
                    .when(columns.secret, |d| {
                        d.child(
                            Checkbox::new(("secret", id))
                                .label("机密")
                                .checked(secret)
                                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                    let on = *on;
                                    if let Some(row) = this.rows.iter_mut().find(|r| r.id == id) {
                                        row.secret = on;
                                        row.value.update(cx, |s, cx| s.set_masked(on, window, cx));
                                        this.changed(cx);
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new(("del", id))
                            .ghost()
                            .small()
                            .label("×")
                            .when(i == last, |b| b.invisible())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.rows.retain(|r| r.id != id);
                                this.changed(cx);
                            })),
                    )
            }))
    }
}

/// Stands for a secret value in bulk text; left as is, the value stays.
const MASK: &str = "******";

fn bulk_text(items: &[KeyValue], secrets: bool) -> String {
    let line = |k: &KeyValue| {
        let off = if k.enabled { "" } else { "//" };
        let value = if secrets && k.secret { MASK } else { &k.value };
        format!("{off}{}: {value}", k.key)
    };
    let lines: Vec<_> = items.iter().map(line).collect();
    lines.join("\n")
}

/// Rows from bulk text. What the text cannot say is kept from the row with the same key.
fn parse_bulk(text: &str, old: &[KeyValue], secrets: bool) -> Vec<KeyValue> {
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    lines
        .map(|line| {
            let (enabled, line) = match line.strip_prefix("//") {
                Some(rest) => (false, rest.trim()),
                None => (true, line),
            };
            let (key, value) = line.split_once(':').unwrap_or((line, ""));
            let (key, value) = (key.trim(), value.trim());
            let mut row = (old.iter().find(|k| k.key == key))
                .cloned()
                .unwrap_or_else(|| KeyValue {
                    r#type: "text".into(),
                    ..Default::default()
                });
            if !(secrets && row.secret && value == MASK) {
                row.value = value.into();
            }
            row.key = key.into();
            row.enabled = enabled;
            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{bulk_text, parse_bulk};
    use crate::api::model::KeyValue;

    #[test]
    fn bulk_text_keeps_what_it_does_not_show() {
        let old = [KeyValue {
            enabled: false,
            key: "token".into(),
            value: "abc".into(),
            description: "d".into(),
            r#type: "text".into(),
            secret: true,
        }];
        let text = bulk_text(&old, true);
        assert_eq!(text, "//token: ******");
        assert_eq!(parse_bulk(&text, &old, true), old);
        let new = parse_bulk("url: http://a\n\nflag", &old, true);
        assert_eq!(
            (new[0].value.as_str(), new[1].key.as_str()),
            ("http://a", "flag")
        );
    }
}
