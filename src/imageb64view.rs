//! The 图片 Base64 tool: images to data URIs and back.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::hashview::size_text;
use crate::imageconv::{self, Resize};

const OUTPUTS: [&str; 4] = ["纯 Base64", "Data URI", "CSS url()", "HTML <img>"];
const MAX_FILE: u64 = 20 * 1024 * 1024;

pub struct ImageBase64View {
    text: Entity<TextareaState>,
    max_side: Entity<InputState>,
    quality: Entity<InputState>,
    output: usize,
    jpeg: bool,
    bytes: Option<Arc<Vec<u8>>>,
    mime: &'static str,
    preview: Option<Arc<RenderImage>>,
    focus: FocusHandle,
    status: String,
}

fn render_image(bytes: &[u8]) -> Option<(Arc<RenderImage>, u32, u32)> {
    let mut image = imageconv::load(bytes).ok()?.image.into_rgba8();
    let (width, height) = image.dimensions();
    // GPUI takes BGRA.
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let render = RenderImage::new(vec![image::Frame::new(image)]);
    Some((Arc::new(render), width, height))
}

/// Downscales and/or re-encodes before the Base64 step; `None` keeps the original bytes.
fn prepare(
    bytes: &[u8],
    mime: &'static str,
    max_side: Option<u32>,
    jpeg: Option<u8>,
) -> Result<Option<(Vec<u8>, &'static str)>, String> {
    if max_side.is_none() && jpeg.is_none() {
        return Ok(None);
    }
    let Ok(loaded) = imageconv::load(bytes) else {
        return Ok(None);
    };
    let image = loaded.image;
    let side = max_side.filter(|side| image.width().max(image.height()) > *side);
    if side.is_none() && jpeg.is_none() {
        return Ok(None);
    }
    let image = match side {
        Some(side) => imageconv::resize(image, Resize::LongestSide(side))?,
        None => image,
    };
    Ok(Some(if jpeg.is_some() || mime == "image/jpeg" {
        let data = imageconv::jpeg(&image, jpeg.unwrap_or(85), None)?;
        (data, "image/jpeg")
    } else {
        (imageconv::png(&image)?, "image/png")
    }))
}

impl ImageBase64View {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let quality = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value("85", window, cx);
            state
        });
        Self {
            text: cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true)),
            max_side: cx.new(|cx| InputState::new(window, cx)),
            quality,
            output: 1,
            jpeg: false,
            bytes: None,
            mime: "image/png",
            preview: None,
            focus: cx.focus_handle(),
            status: String::new(),
        }
    }

    fn report(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.status = text.into();
        cx.notify();
    }

    fn set_image(
        &mut self,
        bytes: Vec<u8>,
        mime: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = size_text(bytes.len() as u64);
        if let Some(old) = self.preview.take() {
            _ = window.drop_image(old);
        }
        match render_image(&bytes) {
            Some((image, width, height)) => {
                self.preview = Some(image);
                self.status = format!("{mime}，{width}×{height}，{size}");
            }
            // SVG cannot be previewed but still converts.
            None => self.status = format!("{mime}，{size}（无法预览）"),
        }
        self.bytes = Some(Arc::new(bytes));
        self.mime = mime;
        cx.notify();
    }

    fn show_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.bytes.clone() else {
            return;
        };
        let max_side = self.max_side.read(cx).value().trim().to_string();
        let max_side = match max_side.parse::<u32>() {
            _ if max_side.is_empty() => None,
            Ok(side) if side > 0 => Some(side),
            _ => return self.report("最长边应为正整数，或留空", cx),
        };
        let mut quality = None;
        if self.jpeg {
            match self.quality.read(cx).value().trim().parse::<u8>() {
                Ok(q @ 1..=100) => quality = Some(q),
                _ => return self.report("JPEG 质量应为 1–100", cx),
            }
        }
        let prepared = match prepare(&bytes, self.mime, max_side, quality) {
            Ok(prepared) => prepared,
            Err(error) => return self.report(format!("处理失败：{error}"), cx),
        };
        let (data, mime) = match &prepared {
            Some((data, mime)) => {
                self.status = format!(
                    "已处理：{mime}，{} → {}",
                    size_text(bytes.len() as u64),
                    size_text(data.len() as u64)
                );
                (data.as_slice(), *mime)
            }
            None => (bytes.as_slice(), self.mime),
        };
        let encoded = STANDARD.encode(data);
        let uri = format!("data:{mime};base64,{encoded}");
        let text = match self.output {
            0 => encoded,
            2 => format!("background-image: url(\"{uri}\");"),
            3 => format!("<img src=\"{uri}\" alt=\"\">"),
            _ => uri,
        };
        self.text
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    fn load(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let bytes = match std::fs::metadata(path) {
            Ok(m) if m.len() > MAX_FILE => Err("文件超过 20 MB，太大了".to_string()),
            _ => std::fs::read(path).map_err(|e| format!("读取失败：{e}")),
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(error) => return self.report(error, cx),
        };
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        let mime =
            imageconv::mime(&bytes).unwrap_or_else(|| match extension.to_lowercase().as_str() {
                "svg" => "image/svg+xml",
                "webp" => "image/webp",
                _ => "application/octet-stream",
            });
        self.set_image(bytes, mime, window, cx);
        self.show_text(window, cx);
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
            if let Some(path) = paths.first() {
                _ = this.update_in(cx, |this, window, cx| this.load(path, window, cx));
            }
        })
        .detach();
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = cx.read_from_clipboard().and_then(|item| {
            item.into_entries().find_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image.bytes),
                _ => None,
            })
        });
        let Some(bytes) = entry else {
            return self.report("剪贴板里没有图片", cx);
        };
        // The clipboard may hold BMP or JPEG; the old tool always produced PNG.
        match imageconv::load(&bytes).and_then(|loaded| imageconv::png(&loaded.image)) {
            Ok(png) => {
                self.set_image(png, "image/png", window, cx);
                self.show_text(window, cx);
            }
            Err(error) => self.report(format!("剪贴板暂时不可用：{error}"), cx),
        }
    }

    fn decode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().trim().to_string();
        if text.is_empty() {
            return self.report("请先粘贴 Base64", cx);
        }
        match crate::codec::unpack(0, &text) {
            Some(bytes) => {
                let mime = imageconv::mime(&bytes).unwrap_or("application/octet-stream");
                self.set_image(bytes, mime, window, cx);
            }
            None => self.report("不是有效的 Base64", cx),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.bytes.clone() else {
            return self.report("没有可保存的图片", cx);
        };
        let extension = match self.mime {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            "image/webp" => "webp",
            "image/x-icon" => "ico",
            "image/svg+xml" => "svg",
            "image/png" => "png",
            _ => "bin",
        };
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        let picked = cx.prompt_for_new_path(&home, Some(&format!("image.{extension}")));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                let status = match std::fs::write(&path, bytes.as_slice()) {
                    Ok(()) => format!("已保存到 {}", path.display()),
                    Err(error) => format!("保存失败：{error}"),
                };
                this.report(status, cx);
            });
        })
        .detach();
    }
}

impl Render for ImageBase64View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_1();
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let toolbar = wrap()
            .child(
                button("b64-pick", "选择图片")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.pick(window, cx))),
            )
            .child(
                button("b64-paste", "粘贴图片")
                    .on_click(cx.listener(|this, _, window, cx| this.paste(window, cx))),
            )
            .child(
                button("b64-decode", "Base64 → 图片")
                    .on_click(cx.listener(|this, _, window, cx| this.decode(window, cx))),
            )
            .child(
                button("b64-save", "保存图片")
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                button("b64-clear", "清空").on_click(cx.listener(|this, _, window, cx| {
                    if let Some(old) = this.preview.take() {
                        _ = window.drop_image(old);
                    }
                    this.bytes = None;
                    this.text
                        .update(cx, |state, cx| state.set_value("", window, cx));
                    this.report("", cx);
                })),
            );
        let outputs = wrap().child("输出").children(
            OUTPUTS
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    Button::new(("b64-output", i))
                        .label(*name)
                        .when(i == self.output, |b| b.primary())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.output = i;
                            this.show_text(window, cx);
                            cx.notify();
                        }))
                })
                .collect::<Vec<_>>(),
        );
        let options = wrap()
            .child("缩小到最长边")
            .child(div().w(px(70.)).child(Input::new(&self.max_side)))
            .child("px")
            .child(
                Checkbox::new("b64-jpeg")
                    .label("转为 JPEG")
                    .checked(self.jpeg)
                    .on_click(cx.listener(|this, checked: &bool, window, cx| {
                        this.jpeg = *checked;
                        this.show_text(window, cx);
                        cx.notify();
                    })),
            )
            .child("质量")
            .child(div().w(px(60.)).child(Input::new(&self.quality)))
            .child(
                button("b64-again", "重新生成")
                    .on_click(cx.listener(|this, _, window, cx| this.show_text(window, cx))),
            );
        let preview = div()
            .id("b64-preview")
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .p_2()
            .border_1()
            .border_color(gray())
            .rounded_md()
            .on_click(cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.control && event.keystroke.key == "v" {
                    this.paste(window, cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    this.load(path, window, cx);
                }
            }))
            .map(|area| match &self.preview {
                Some(image) => area.child(
                    img(ImageSource::Render(image.clone()))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::ScaleDown),
                ),
                None => area.child("拖入图片、点这里后按 Ctrl+V，或点击「选择图片」"),
            });
        let copy = button("b64-copy", "复制").on_click(cx.listener(|this, _, _, cx| {
            let text = this.text.read(cx).value().to_string();
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(toolbar)
            .child(outputs)
            .child(options)
            .child(preview)
            .child(
                div()
                    .flex()
                    .child(div().mr_auto().child("Base64"))
                    .child(copy),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&self.text).h_full()),
            )
            .child(div().text_sm().child(self.status.clone()))
    }
}

fn gray() -> Hsla {
    hsla(0., 0., 0.5, 0.4)
}
