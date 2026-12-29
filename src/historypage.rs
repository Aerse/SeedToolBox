//! 截图历史: thumbnails of recent screenshots with copy, open, pin and delete.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{dialogs, screen};

const HINT: u32 = 0x6a6a6a;

#[derive(Default)]
pub struct HistoryPage {
    files: Vec<PathBuf>,
    /// Decoded once per file; `None` when it cannot be read.
    thumbs: HashMap<PathBuf, Option<Arc<RenderImage>>>,
    status: String,
    enabled: bool,
}

fn thumbnail(path: &Path) -> Option<Arc<RenderImage>> {
    let image = image::open(path).ok()?;
    // Twice the card size, so it stays sharp on scaled displays.
    let mut small = image.thumbnail(440, 260).into_rgba8();
    for pixel in small.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(small)])))
}

/// "20261229_021500_123" reads as "2026-12-29 02:15:00".
fn taken(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    name.get(..15)
        .and_then(|s| chrono::NaiveDateTime::parse_from_str(s, "%Y%m%d_%H%M%S").ok())
        .map_or_else(
            || name.to_string(),
            |t| t.format("%Y-%m-%d %H:%M:%S").to_string(),
        )
}

impl HistoryPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A screenshot taken meanwhile shows up when the window is used again.
        cx.observe_window_activation(window, |this: &mut Self, _, cx| {
            if !this.files.is_empty() {
                this.refresh(cx);
            }
        })
        .detach();
        Self::default()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.files = screen::history();
        self.enabled = screen::settings().history_count > 0;
        let gone: Vec<PathBuf> = self
            .thumbs
            .keys()
            .filter(|p| !self.files.contains(p))
            .cloned()
            .collect();
        for path in gone {
            if let Some(Some(image)) = self.thumbs.remove(&path) {
                cx.drop_image(image, None);
            }
        }
        cx.notify();
        let missing: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|p| !self.thumbs.contains_key(*p))
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let decoded = cx.background_executor().spawn(async move {
            missing
                .into_iter()
                .map(|p| {
                    let thumb = thumbnail(&p);
                    (p, thumb)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let decoded = decoded.await;
            let _ = this.update(cx, |this, cx| {
                this.thumbs.extend(decoded);
                cx.notify();
            });
        })
        .detach();
    }

    fn copy(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.status = match std::fs::read(path) {
            Ok(png) => {
                let put = crate::clipwin::Put {
                    image: Some(png),
                    ..Default::default()
                };
                if crate::win::handle(window).is_some_and(|owner| crate::clipwin::write(owner, put))
                {
                    "已复制".into()
                } else {
                    "复制失败：剪贴板被占用".into()
                }
            }
            Err(e) => format!("无法读取：{e}"),
        };
        cx.notify();
    }

    fn pin(&mut self, path: &Path, cx: &mut Context<Self>) {
        match image::open(path) {
            Ok(image) => crate::pin::open(image.into_rgba8(), None, cx),
            Err(e) => self.status = format!("无法读取：{e}"),
        }
        cx.notify();
    }

    fn edit(&mut self, path: &Path, cx: &mut Context<Self>) {
        match image::open(path) {
            Ok(image) => crate::capture::edit(image.into_rgba8(), None, cx).detach(),
            Err(e) => self.status = format!("无法读取：{e}"),
        }
        cx.notify();
    }

    fn delete(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Err(e) = std::fs::remove_file(path) {
            self.status = format!("删除失败：{e}");
        }
        self.refresh(cx);
    }

    fn card(&self, i: usize, path: &Path, cx: &mut Context<Self>) -> Div {
        let picture = div()
            .id(("shot", i))
            .w(px(220.))
            .h(px(130.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when_some(self.thumbs.get(path).cloned().flatten(), |d, thumb| {
                d.child(
                    img(ImageSource::Render(thumb))
                        .size_full()
                        .object_fit(ObjectFit::ScaleDown),
                )
            });
        let open = path.to_path_buf();
        let [copy, edit, pin, delete] = [(); 4].map(|_| path.to_path_buf());
        let open_button = open.clone();
        let launch = |path: &Path| drop(crate::win::start(&path.to_string_lossy(), "", "", false));
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2()
            .border_1()
            .border_color(rgb(crate::style::BORDER))
            .rounded_md()
            .child(picture.on_click(move |e: &ClickEvent, _, _| {
                if e.click_count() == 2 {
                    launch(&open);
                }
            }))
            .child(div().text_xs().text_color(rgb(HINT)).child(taken(path)))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(Button::new(("copy", i)).label("复制").on_click(
                        cx.listener(move |this, _, window, cx| this.copy(&copy, window, cx)),
                    ))
                    .child(
                        Button::new(("open", i))
                            .label("打开")
                            .on_click(move |_, _, _| launch(&open_button)),
                    )
                    .child(
                        Button::new(("edit", i))
                            .label("编辑")
                            .on_click(cx.listener(move |this, _, _, cx| this.edit(&edit, cx))),
                    )
                    .child(
                        Button::new(("pin", i))
                            .label("贴图")
                            .on_click(cx.listener(move |this, _, _, cx| this.pin(&pin, cx))),
                    )
                    .child(
                        Button::new(("delete", i))
                            .label("删除")
                            .on_click(cx.listener(move |this, _, _, cx| this.delete(&delete, cx))),
                    ),
            )
    }
}

impl Render for HistoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = if !self.enabled {
            "截图历史已在设置中关闭".to_string()
        } else if self.files.is_empty() {
            "还没有截图".to_string()
        } else {
            format!("{} 张", self.files.len())
        };
        let files = self.files.clone();
        let cards: Vec<Div> = files
            .iter()
            .enumerate()
            .map(|(i, path)| self.card(i, path, cx))
            .collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_lg().child("截图历史"))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(HINT))
                    .child("最近复制、保存或贴出的截图，保存在程序目录的 Data\\captures"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("refresh")
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("folder")
                            .label("打开文件夹")
                            .on_click(|_, _, _| {
                                let folder = screen::history_folder();
                                let _ = std::fs::create_dir_all(&folder);
                                drop(crate::win::start(&folder.to_string_lossy(), "", "", false));
                            }),
                    )
                    .child(Button::new("clear").label("清空").on_click(cx.listener(
                        |_, _, window, cx| {
                            let page = cx.entity();
                            let question = "删除全部截图历史？".to_string();
                            dialogs::confirm(question, window, cx, move |_, cx| {
                                page.update(cx, |this, cx| {
                                    for path in screen::history() {
                                        if let Err(e) = std::fs::remove_file(path) {
                                            this.status = format!("删除失败：{e}");
                                        }
                                    }
                                    this.refresh(cx);
                                });
                            });
                        },
                    )))
                    .child(div().text_sm().text_color(rgb(HINT)).child(count))
                    .child(div().text_sm().child(self.status.clone())),
            )
            .child(
                div()
                    .id("history")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().flex().flex_wrap().gap_2().children(cards)),
            )
    }
}
