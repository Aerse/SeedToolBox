//! The window showing recognized text next to its source image.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use image::RgbaImage;

/// Stands for a tab between table cells: the text box draws tabs with no width.
const CELL: &str = " │ ";

/// A GPUI texture of `image` (GPUI wants BGRA).
pub fn texture(image: &RgbaImage) -> Arc<RenderImage> {
    let mut bgra = image.clone();
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(bgra)]))
}

pub struct TextResult {
    preview: Option<Arc<RenderImage>>,
    text: Entity<TextareaState>,
    links: Vec<String>,
    status: SharedString,
    table: bool,
    /// The 翻译 page, {text} standing for the text; empty hides the button.
    translate: String,
}

/// What a recognizer found: the text, what to say if there is none, and openable links.
pub struct Outcome {
    pub text: String,
    pub empty: &'static str,
    pub links: Vec<String>,
    /// A line shown under the text.
    pub note: String,
    /// The text is tab-separated cells: copying also offers it as a table.
    pub table: bool,
}

/// Opens the window, then fills it with what `recognize` returns (run off the UI thread).
pub fn open(
    title: &'static str,
    preview: Option<&RgbaImage>,
    translate: String,
    recognize: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    cx: &mut App,
) {
    let width = if preview.is_some() { 760. } else { 480. };
    let bounds = Bounds::centered(None, size(px(width), px(420.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    let preview = preview.map(texture);
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        crate::win::set_topmost(window, true);
        let found = cx.background_executor().spawn(async move { recognize() });
        cx.new(|cx| {
            cx.spawn_in(window, async move |this, cx| {
                let found = found.await;
                let _ = this.update_in(cx, |this: &mut TextResult, window, cx| {
                    this.show(found, window, cx)
                });
            })
            .detach();
            TextResult {
                preview,
                text: cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true)),
                links: Vec::new(),
                status: "正在识别…".into(),
                translate,
                table: false,
            }
        })
    });
    opened.detach_and_log_err(cx);
}

/// `template` with {text} replaced by the percent-encoded text.
fn translate_link(template: &str, text: &str) -> String {
    // Browsers and servers refuse very long addresses.
    let mut encoded = String::new();
    for c in text.chars().take(1500) {
        if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
            encoded.push(c);
        } else {
            for byte in c.to_string().bytes() {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    template.replace("{text}", &encoded)
}

/// Plain text for Excel, HTML for Word.
fn copy_table(tsv: &str, window: &mut Window) -> &'static str {
    let html = crate::ocrtable::to_html(tsv);
    let put = crate::clipwin::Put {
        text: Some(tsv),
        html: Some(&html),
        ..Default::default()
    };
    match crate::win::handle(window) {
        Some(hwnd) if crate::clipwin::write(hwnd, put) => "已复制",
        _ => "复制失败：剪贴板被占用",
    }
}

impl TextResult {
    /// The selected part of the text, or all of it when nothing is selected.
    fn chosen(&self, cx: &App) -> String {
        let state = self.text.read(cx);
        let selected = state.selected_value();
        if selected.is_empty() {
            state.value().to_string()
        } else {
            selected.to_string()
        }
    }

    fn show(
        &mut self,
        found: Result<Outcome, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match found {
            Ok(outcome) => {
                self.status = if outcome.text.is_empty() {
                    outcome.empty.into()
                } else {
                    outcome.note.into()
                };
                self.links = outcome.links;
                self.table = outcome.table;
                let text = if outcome.table {
                    outcome.text.replace('\t', CELL)
                } else {
                    outcome.text
                };
                self.text
                    .update(cx, |state, cx| state.set_value(text, window, cx));
            }
            Err(e) => self.status = format!("识别失败：{e}").into(),
        }
        cx.notify();
    }
}

impl Render for TextResult {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let links = self.links.len();
        let buttons = div()
            .flex()
            .items_center()
            .gap_2()
            .children(self.links.iter().cloned().enumerate().map(|(i, link)| {
                let label = if links == 1 {
                    "打开链接".to_string()
                } else {
                    format!("打开链接 {}", i + 1)
                };
                Button::new(("link", i))
                    .label(label)
                    .on_click(move |_, _, cx| cx.open_url(&link))
            }))
            .child(div().flex_1().child(self.status.clone()))
            .when(!self.translate.is_empty(), |d| {
                d.child(Button::new("translate").label("翻译").on_click(cx.listener(
                    |this, _, _, cx| {
                        let text = this.chosen(cx);
                        if !text.is_empty() {
                            cx.open_url(&translate_link(&this.translate, &text));
                        }
                    },
                )))
            })
            .child(
                Button::new("copy")
                    .label("复制")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| {
                        let text = this.chosen(cx);
                        if !text.is_empty() {
                            if this.table {
                                this.status = copy_table(&text.replace(CELL, "\t"), window).into();
                                cx.notify();
                                return;
                            }
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            this.status = "已复制".into();
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("close")
                    .label("关闭")
                    .on_click(|_, window, _| window.remove_window()),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_3()
                    .when_some(self.preview.clone(), |d, preview| {
                        d.child(
                            div().w_2_5().h_full().overflow_hidden().child(
                                img(ImageSource::Render(preview))
                                    .max_w_full()
                                    .max_h_full()
                                    .object_fit(ObjectFit::ScaleDown),
                            ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .child(Textarea::new(&self.text).h_full()),
                    ),
            )
            .child(buttons)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn translate_link_is_encoded() {
        let link = super::translate_link("https://t/?q={text}", "a b&你");
        assert_eq!(link, "https://t/?q=a%20b%26%E4%BD%A0");
    }
}
