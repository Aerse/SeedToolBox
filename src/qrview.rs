//! The 识别二维码 and 生成二维码 windows.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use image::RgbaImage;

use crate::textresult::{Outcome, texture};
use crate::{qr, screen};

const SIZES: [(&str, u32); 3] = [("小", 4), ("中", 8), ("大", 16)];

/// Shows the codes found in `image`; the picture is left out for whole-screen scans.
pub fn recognize(image: RgbaImage, show_image: bool, cx: &mut App) {
    let preview = show_image.then(|| image.clone());
    crate::textresult::open(
        "识别二维码",
        preview.as_ref(),
        String::new(),
        move || {
            let codes = qr::decode(&image);
            Ok(Outcome {
                text: codes.join("\n"),
                empty: if show_image {
                    "未找到二维码"
                } else {
                    "屏幕上未找到二维码"
                },
                note: String::new(),
                table: false,
                links: codes.into_iter().filter(|c| qr::is_link(c)).collect(),
            })
        },
        cx,
    );
}

/// Reads every code on the screen under the cursor and the others.
pub fn scan_screen(cx: &mut App) {
    match screen::capture(screen::virtual_screen()).and_then(|s| s.crop(screen::virtual_screen())) {
        Some(image) => recognize(image, false, cx),
        None => crate::toast::show("截取屏幕失败", cx),
    }
}

struct Generator {
    input: Entity<TextareaState>,
    size: usize,
    image: Option<(RgbaImage, Arc<RenderImage>)>,
    /// Counts edits, so only the last one after a pause is encoded.
    revision: u64,
    status: SharedString,
    _subscription: Subscription,
}

/// Opens the generator, starting with the clipboard text.
pub fn generate(cx: &mut App) {
    let text = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .filter(|t| t.chars().count() <= 2000)
        .unwrap_or_default();
    let bounds = Bounds::centered(None, size(px(680.), px(420.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("生成二维码".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true));
            input.update(cx, |state, cx| {
                state.set_value(text, window, cx);
                state.focus(window, cx);
            });
            let subscription = cx.subscribe(&input, |this: &mut Generator, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule(cx);
                }
            });
            let mut this = Generator {
                input,
                size: 1,
                image: None,
                revision: 0,
                status: "".into(),
                _subscription: subscription,
            };
            this.update_image(cx);
            this
        })
    });
    opened.detach_and_log_err(cx);
}

impl Generator {
    fn schedule(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        let revision = self.revision;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.revision == revision {
                    this.update_image(cx);
                }
            });
        })
        .detach();
    }

    fn update_image(&mut self, cx: &mut Context<Self>) {
        if let Some((_, old)) = self.image.take() {
            cx.drop_image(old, None);
        }
        let text = self.input.read(cx).value().to_string();
        self.status = "".into();
        if !text.is_empty() {
            match qr::encode(&text, SIZES[self.size].1) {
                Some(image) => {
                    self.status = format!("{}×{}", image.width(), image.height()).into();
                    let view = texture(&image);
                    self.image = Some((image, view));
                }
                None => self.status = "文字太长，无法生成二维码".into(),
            }
        }
        cx.notify();
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let put = crate::clipwin::Put {
            image: self.image.as_ref().and_then(|(i, _)| screen::png(i)),
            ..Default::default()
        };
        let copied = put.image.is_some()
            && crate::win::handle(window).is_some_and(|owner| crate::clipwin::write(owner, put));
        self.status = if copied {
            "已复制".into()
        } else {
            "复制失败".into()
        };
        cx.notify();
    }
}

impl Render for Generator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.image.is_none();
        let sizes = div().flex().items_center().gap_1().child("尺寸").children(
            SIZES.iter().enumerate().map(|(i, (name, _))| {
                Button::new(("size", i))
                    .label(*name)
                    .when(i == self.size, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.size = i;
                        this.update_image(cx);
                    }))
            }),
        );
        let preview = div()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x808080))
            .rounded_md()
            .p_2()
            .map(|d| match &self.image {
                Some((_, view)) => d.child(
                    img(ImageSource::Render(view.clone()))
                        .size_full()
                        .object_fit(ObjectFit::ScaleDown),
                ),
                None => d.child("二维码会显示在这里"),
            });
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
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child("输入文字或网址")
                            .child(Textarea::new(&self.input).flex_1()),
                    )
                    .child(preview),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(sizes)
                    .child(div().flex_1().child(self.status.clone()))
                    .child(
                        Button::new("copy")
                            .label("复制图片")
                            .primary()
                            .disabled(empty)
                            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                    )
                    .child(Button::new("save").label("保存…").disabled(empty).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(png) = this.image.as_ref().and_then(|(i, _)| screen::png(i))
                            {
                                crate::capture::save(png, cx);
                            }
                        }),
                    ))
                    .child(
                        Button::new("pin")
                            .label("贴到屏幕")
                            .disabled(empty)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some((image, _)) = &this.image {
                                    crate::pin::open(image.clone(), None, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("close")
                            .label("关闭")
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
    }
}
