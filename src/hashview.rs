//! The 哈希 / 校验 tool: one text or file here, whole folders in `hashbatch`.

use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::hashbatch::HashBatch;
use crate::hashes::{self, NAMES, PLAIN};

pub struct HashView {
    batch: Entity<HashBatch>,
    show_batch: bool,
    input: Entity<TextareaState>,
    key: Entity<InputState>,
    expected: Entity<InputState>,
    values: Vec<Option<Vec<u8>>>,
    upper: bool,
    base64: bool,
    path: Option<PathBuf>,
    /// Set to abandon the computation in flight.
    cancel: Arc<AtomicBool>,
    busy: bool,
    status: String,
    _subscriptions: Vec<Subscription>,
}

impl HashView {
    pub fn busy(&self, cx: &App) -> bool {
        self.busy || self.batch.read(cx).running()
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true));
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let expected = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&input, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) && this.path.is_none() {
                    this.compute(cx);
                }
            }),
            cx.subscribe(&key, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.compute(cx);
                }
            }),
            cx.subscribe(&expected, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            batch: cx.new(|cx| HashBatch::new(window, cx)),
            show_batch: false,
            input,
            key,
            expected,
            values: Vec::new(),
            upper: false,
            base64: false,
            path: None,
            cancel: Default::default(),
            busy: false,
            status: String::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Hashes the current file, or the text when there is none.
    fn compute(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let text = match self.path {
            Some(_) => String::new(),
            None => self.input.read(cx).value().to_string(),
        };
        self.values.clear();
        if self.path.is_none() && text.is_empty() {
            self.busy = false;
            self.status.clear();
            cx.notify();
            return;
        }
        let path = self.path.clone();
        let key = self.key.read(cx).value().to_string();
        let done = Arc::new(AtomicU64::new(0));
        let size = match &path {
            Some(path) => std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            None => text.len() as u64,
        };
        self.busy = true;
        self.status = "计算中…".into();
        let (flag, counter) = (cancel.clone(), done.clone());
        let task = cx.background_executor().spawn(async move {
            let key = (!key.is_empty()).then_some(key.as_bytes());
            match path {
                Some(path) => File::open(&path)
                    .and_then(|file| hashes::compute(file, &NAMES, key, &flag, &counter))
                    .map(|values| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        (values, format!("{name}，{}", size_text(size)))
                    }),
                None => hashes::compute(text.as_bytes(), &NAMES, key, &flag, &counter)
                    .map(|values| (values, format!("UTF-8 文本，{size} 字节"))),
            }
        });
        let flag = cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            _ = this.update(cx, |this, cx| {
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                this.busy = false;
                match result {
                    Ok((values, status)) => (this.values, this.status) = (values, status),
                    Err(error) => this.status = format!("读取失败：{error}"),
                }
                cx.notify();
            });
        })
        .detach();
        // Progress of a long file.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let running = this.update(cx, |this, cx| {
                    let running = this.busy && !cancel.load(Ordering::Relaxed);
                    if running {
                        let percent = done.load(Ordering::Relaxed) * 100 / size.max(1);
                        this.status = format!("计算中… {percent}%");
                        cx.notify();
                    }
                    running
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !path.is_file() {
            return;
        }
        let shown = path.display().to_string();
        self.path = Some(path);
        self.input
            .update(cx, |state, cx| state.set_value(shown, window, cx));
        self.compute(cx);
    }

    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            _ = this.update_in(cx, |this, window, cx| {
                if let Some(path) = paths.into_iter().next() {
                    this.open(path, window, cx);
                }
            });
        })
        .detach();
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.path = None;
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.compute(cx);
    }

    fn single(&mut self, cx: &mut Context<Self>) -> Div {
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Button::new("hash-pick")
                    .label("选择文件")
                    .on_click(cx.listener(|this, _, window, cx| this.pick(window, cx))),
            )
            .child(
                Button::new("hash-reset")
                    .label("清空")
                    .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx))),
            )
            .child(
                Checkbox::new("hash-upper")
                    .label("大写")
                    .checked(self.upper)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.upper = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("hash-base64")
                    .label("Base64 输出")
                    .checked(self.base64)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.base64 = *checked;
                        cx.notify();
                    })),
            )
            .when(self.path.is_some(), |d| {
                d.child(div().text_sm().child("文件模式，点清空返回文本"))
            });
        let key = div()
            .flex()
            .items_center()
            .gap_2()
            .child("HMAC 密钥")
            .child(div().flex_1().child(Input::new(&self.key)))
            .child(div().text_xs().child("按 UTF-8，不会保存"));
        let area = div()
            .id("hash-input")
            .flex_1()
            .min_h(px(80.))
            .child(
                Textarea::new(&self.input)
                    .disabled(self.path.is_some())
                    .h_full(),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    this.open(path.clone(), window, cx);
                }
            }));
        let expected = self.expected.read(cx).value().trim().replace(' ', "");
        let matched = self
            .values
            .iter()
            .position(|v| v.as_ref().is_some_and(|v| hashes::matches(v, &expected)));
        let has_key = !self.key.read(cx).value().is_empty();
        let count = if has_key { NAMES.len() } else { PLAIN };
        let rows = (0..count).map(|i| {
            let text = self
                .values
                .get(i)
                .and_then(Option::as_ref)
                .map(|v| hashes::format(v, self.upper, self.base64))
                .unwrap_or_default();
            let copy = text.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(96.)).flex_none().text_sm().child(NAMES[i]))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("Consolas")
                        .text_sm()
                        .when(matched == Some(i), |d| d.text_color(rgb(0x3fae5a)))
                        .child(text),
                )
                .child(
                    Button::new(("hash-copy", i))
                        .label("复制")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !copy.is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            }
                        })),
                )
        });
        let results = div()
            .id("hash-results")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(330.))
            .overflow_y_scroll()
            .children(rows.collect::<Vec<_>>());
        let compare = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(96.)).flex_none().child("比对"))
            .child(div().flex_1().child(Input::new(&self.expected)));
        let verdict = (!expected.is_empty() && !self.values.is_empty()).then(|| match matched {
            Some(i) => div()
                .text_color(rgb(0x3fae5a))
                .child(format!("✓ 与 {} 一致", NAMES[i])),
            None => div()
                .text_color(rgb(0xe5604d))
                .child("✗ 与所有结果都不一致"),
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(toolbar)
            .child(key)
            .child(area)
            .child(results)
            .child(compare)
            .children(verdict.map(|v| v.text_sm()))
            .child(div().text_sm().child(self.status.clone()))
    }
}

pub fn size_text(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < 4 {
        value /= 1024.;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ => format!("{value:.1} {}", ["B", "KB", "MB", "GB", "TB"][unit]),
    }
}

impl crate::pagestate::Persist for HashView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.area("input", &self.input, cx);
        page.input("expected", &self.expected, cx);
        page.put("upper", self.upper);
        page.put("base64", self.base64);
        page.put("show_batch", self.show_batch);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_area("input", &self.input, window, cx);
        page.set_input("expected", &self.expected, window, cx);
        page.get("upper", &mut self.upper);
        page.get("base64", &mut self.base64);
        page.get("show_batch", &mut self.show_batch);
        self.compute(cx);
    }
}

impl Render for HashView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |i: usize, label: &'static str, this: &Self, cx: &mut Context<Self>| {
            Button::new(("hash-tab", i))
                .label(label)
                .when(this.show_batch == (i == 1), |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_batch = i == 1;
                    cx.notify();
                }))
        };
        let tabs = div()
            .flex()
            .gap_1()
            .child(tab(0, "文本 / 文件", self, cx))
            .child(tab(1, "批量 / 文件夹", self, cx));
        let body = if self.show_batch {
            div().size_full().child(self.batch.clone())
        } else {
            self.single(cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(tabs)
            .child(div().flex_1().min_h_0().child(body))
    }
}
