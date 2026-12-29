//! The 编码转换 and Base64 tools: plain text on the left, encoded on the right.

use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::codec::{self, BASES, CHARSETS, MODES};

const MAX_FILE: u64 = 20 * 1024 * 1024;

pub struct CodecView {
    /// Base64/32/58 when true, the text encodings otherwise.
    base: bool,
    plain: Entity<TextareaState>,
    encoded: Entity<TextareaState>,
    mode: usize,
    charset: usize,
    /// "ASCII 字符也编码", or "URL 安全" on the Base64 tool.
    option: bool,
    hex: bool,
    status: String,
}

impl CodecView {
    pub fn new(base: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let area = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true))
        };
        Self {
            base,
            plain: area(window, cx),
            encoded: area(window, cx),
            mode: 0,
            charset: 0,
            option: false,
            hex: false,
            status: String::new(),
        }
    }

    fn text(&self, encoded: bool, cx: &App) -> String {
        let state = if encoded { &self.encoded } else { &self.plain };
        state.read(cx).value().to_string()
    }

    fn set(&self, encoded: bool, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let state = if encoded { &self.encoded } else { &self.plain };
        state.update(cx, |state, cx| state.set_value(text, window, cx));
    }

    fn encode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(false, cx);
        let result = if self.base {
            let bytes = codec::bytes_of(&text, self.charset);
            if codec::strict_text(&bytes, self.charset).as_deref() != Some(text.as_str()) {
                self.status = format!("文本里有 {} 无法表示的字符", CHARSETS[self.charset]);
                cx.notify();
                return;
            }
            Ok(codec::pack(self.mode, &bytes, self.option))
        } else {
            codec::encode(self.mode, &text, self.charset, self.option)
        };
        self.status = match result {
            Ok(out) => {
                let status = format!("{} → {} 字符", text.chars().count(), out.chars().count());
                self.set(true, out, window, cx);
                status
            }
            Err(error) => format!("编码失败：{error}"),
        };
        cx.notify();
    }

    fn decode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(true, cx);
        let result = if self.base {
            self.unpack(&text).map(|bytes| {
                let size = bytes.len();
                let readable = (!self.hex)
                    .then(|| codec::strict_text(&bytes, self.charset))
                    .flatten()
                    .filter(|t| !t.chars().any(|c| c < ' ' && !"\r\n\t\x0c".contains(c)));
                match readable {
                    Some(t) => (t, format!("解码得到 {size} 字节")),
                    None => {
                        let note = if self.hex {
                            ""
                        } else {
                            "，不是有效文本，已按十六进制显示"
                        };
                        (
                            codec::hex_dump(&bytes),
                            format!("解码得到 {size} 字节{note}"),
                        )
                    }
                }
            })
        } else {
            codec::decode(self.mode, &text, self.charset).map(|out| {
                let status = format!("{} → {} 字符", text.chars().count(), out.chars().count());
                (out, status)
            })
        };
        self.status = match result {
            Ok((out, status)) => {
                self.set(false, out, window, cx);
                status
            }
            Err(error) => error,
        };
        cx.notify();
    }

    fn encode_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                _ = this.update_in(cx, |this, window, cx| this.load(true, &path, window, cx));
            }
        })
        .detach();
    }

    fn save_decoded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bytes = match self.unpack(&self.text(true, cx)) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            other => {
                self.status = other.err().unwrap_or_else(|| "没有可保存的内容".into());
                cx.notify();
                return;
            }
        };
        let name = format!("decoded.{}", codec::guess_extension(&bytes));
        let home = std::env::var_os("USERPROFILE").unwrap_or_default();
        let picked = cx.prompt_for_new_path(Path::new(&home), Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                this.status = match std::fs::write(&path, &bytes) {
                    Ok(()) => format!("已保存 {} 字节到 {}", bytes.len(), path.display()),
                    Err(error) => format!("保存失败：{error}"),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn unpack(&self, text: &str) -> Result<Vec<u8>, String> {
        codec::unpack(self.mode, text).ok_or_else(|| format!("不是有效的 {}", BASES[self.mode]))
    }

    /// Text files load into the left box; the Base64 tool encodes any file dropped on the right.
    fn load(&mut self, encoded: bool, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.base && encoded;
        let limit = if raw { MAX_FILE } else { 50 * 1024 * 1024 };
        let bytes = match std::fs::metadata(path) {
            Ok(m) if m.len() > limit => Err(format!("文件超过 {} MB，太大了", limit >> 20)),
            _ => std::fs::read(path).map_err(|e| format!("读取失败：{e}")),
        };
        match bytes {
            Ok(bytes) if raw => {
                let out = codec::pack(self.mode, &bytes, self.option);
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.status = format!("{name}：{} 字节 → {} 字符", bytes.len(), out.len());
                self.set(true, out, window, cx);
            }
            Ok(bytes) => self.set(encoded, crate::import::decode(&bytes), window, cx),
            Err(error) => self.status = error,
        }
        cx.notify();
    }

    fn column(&self, encoded: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match (self.base, encoded) {
            (false, false) => "原文",
            (false, true) => "编码结果",
            (true, false) => "文本",
            (true, true) => "编码结果（可拖入任意文件）",
        };
        let state = if encoded { &self.encoded } else { &self.plain };
        let id = |name: &str| SharedString::from(format!("{name}-{}-{encoded}", self.base));
        div()
            .id(id("column"))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    this.load(encoded, path, window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().mr_auto().child(title))
                    .when(self.base && encoded, |row| {
                        row.child(Button::new(id("file")).label("文件 → 编码…").on_click(
                            cx.listener(|this, _, window, cx| this.encode_file(window, cx)),
                        ))
                        .child(
                            Button::new(id("save")).label("解码另存为文件…").on_click(
                                cx.listener(|this, _, window, cx| this.save_decoded(window, cx)),
                            ),
                        )
                    })
                    .child(Button::new(id("copy")).label("复制").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let text = this.text(encoded, cx);
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        },
                    ))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(state).h_full()),
            )
    }

    /// A button that steps through `names`; returns the row item.
    fn cycle(
        &self,
        id: &'static str,
        label: String,
        next: fn(&mut Self),
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .label(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                next(this);
                cx.notify();
            }))
    }
}

impl crate::pagestate::Persist for CodecView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.area("plain", &self.plain, cx);
        page.area("encoded", &self.encoded, cx);
        page.put("mode", self.mode);
        page.put("charset", self.charset);
        page.put("option", self.option);
        page.put("hex", self.hex);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_area("plain", &self.plain, window, cx);
        page.set_area("encoded", &self.encoded, window, cx);
        page.choice(
            "mode",
            if self.base { BASES.len() } else { MODES.len() },
            &mut self.mode,
        );
        page.choice("charset", CHARSETS.len(), &mut self.charset);
        page.get("option", &mut self.option);
        page.get("hex", &mut self.hex);
    }
}

impl Render for CodecView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let names: &[&str] = if self.base { &BASES } else { &MODES };
        let option = if self.base {
            "URL 安全（无填充）"
        } else {
            "ASCII 字符也编码"
        };
        let toolbar =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(names.iter().enumerate().map(|(i, name)| {
                    Button::new(("mode", i))
                        .label(name.to_string())
                        .when(i == self.mode, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mode = i;
                            cx.notify();
                        }))
                }));
        let options = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(self.cycle(
                "charset",
                format!("字符编码：{}", CHARSETS[self.charset]),
                |this| this.charset = (this.charset + 1) % CHARSETS.len(),
                cx,
            ))
            .when(!self.base || self.mode == 0, |row| {
                row.child(
                    Checkbox::new("option")
                        .label(option)
                        .checked(self.option)
                        .on_click(cx.listener(|this, checked, _, cx| {
                            this.option = *checked;
                            cx.notify();
                        })),
                )
            })
            .when(self.base, |row| {
                row.child(
                    Checkbox::new("hex")
                        .label("十六进制视图")
                        .checked(self.hex)
                        .on_click(cx.listener(|this, checked, _, cx| {
                            this.hex = *checked;
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("encode")
                    .label("编码 →")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.encode(window, cx))),
            )
            .child(
                Button::new("decode")
                    .label("← 解码")
                    .on_click(cx.listener(|this, _, window, cx| this.decode(window, cx))),
            )
            .child(Button::new("clear").label("清空").on_click(cx.listener(
                |this, _, window, cx| {
                    this.set(false, String::new(), window, cx);
                    this.set(true, String::new(), window, cx);
                    this.status.clear();
                    cx.notify();
                },
            )));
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
                    .child(self.column(false, cx))
                    .child(self.column(true, cx)),
            )
            .child(div().text_sm().child(self.status.clone()))
    }
}
