//! 长截图: frames the region, captures it a few times a second while it is scrolled by hand,
//! and shows progress with 完成 and 取消.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::screen::{self, Area};
use crate::stitch::{Added, Stitcher};

#[derive(Default)]
struct Session {
    bar: Option<AnyWindowHandle>,
    edge: Option<AnyWindowHandle>,
}
impl Global for Session {}

/// The frame around the region.
struct Edge;
impl Render for Edge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0x1e90ff))
    }
}

struct Bar {
    region: Area,
    stitcher: Option<Stitcher>,
    status: String,
}

fn options() -> WindowOptions {
    WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(200.), px(40.)),
        ))),
        kind: WindowKind::PopUp,
        focus: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}

/// `region` is in screen pixels.
pub fn start(region: Area, scale: f32, cx: &mut App) {
    if let Some(bar) = cx.default_global::<Session>().bar
        && bar.update(cx, |_, _, _| ()).is_ok()
    {
        return;
    }
    let line = (2. * scale) as i32;
    let Area { x, y, w, h } = region;
    let around = Area {
        x: x - line,
        y: y - line,
        w: w + 2 * line,
        h: h + 2 * line,
    };
    let opened = gpui_kit::open_window(options(), cx, move |window, cx| {
        crate::win::make_tool_window(window);
        crate::win::cover_border(window, around, line);
        cx.new(|_| Edge)
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opened.await {
            cx.update(|cx| cx.default_global::<Session>().edge = Some(window));
        }
    })
    .detach();

    // Under the region, else above it, else inside its bottom edge (excluded from captures).
    let (screen, _) = screen::monitor_at(x + w / 2, y + h / 2);
    let (width, height) = ((560. * scale) as i32, (44. * scale) as i32);
    let gap = (8. * scale) as i32;
    let left = (x + w - width)
        .min(screen.x + screen.w - width)
        .max(screen.x);
    let mut top = y + h + gap;
    if top + height > screen.y + screen.h {
        top = y - gap - height;
    }
    if top < screen.y {
        top = y + h - gap - height;
    }
    let place = Area {
        x: left,
        y: top,
        w: width,
        h: height,
    };
    let opened = gpui_kit::open_window(options(), cx, move |window, cx| {
        crate::win::make_tool_window(window);
        crate::win::exclude_from_capture(window);
        crate::win::cover(window, place);
        cx.new(|cx| Bar::new(region, scale, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opened.await {
            cx.update(|cx| cx.default_global::<Session>().bar = Some(window));
        }
    })
    .detach();
}

impl Bar {
    fn new(region: Area, scale: f32, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                if !this.update(cx, |this, cx| this.tick(cx)).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        Self {
            region,
            stitcher: Some(Stitcher::new(region.w as usize, region.h as usize, scale)),
            status: "请用鼠标滚轮慢慢向下滚动区域内的内容".into(),
        }
    }

    /// Whether to keep capturing.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(stitcher) = &mut self.stitcher else {
            return false;
        };
        let Some(shot) = screen::capture(self.region) else {
            self.status = "截取失败".into();
            cx.notify();
            return true;
        };
        let added = stitcher.add(&shot.pixels);
        let height = stitcher.height();
        let status = match added {
            Added::Same => return true,
            Added::First | Added::More => format!("已拼接 {height} 像素高，继续滚动或点完成"),
            Added::NoMatch => format!("已拼接 {height} 像素高；滚得太快，请往回滚一点"),
            Added::Full => format!("已达到最大高度 {height} 像素，请点完成"),
        };
        if status != self.status {
            self.status = status;
            cx.notify();
        }
        added != Added::Full
    }

    fn end(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let image = self.stitcher.take().filter(|_| keep);
        if let Some(edge) = cx.default_global::<Session>().edge.take() {
            let _ = edge.update(cx, |_, window, _| window.remove_window());
        }
        window.remove_window();
        if let Some(image) = image.and_then(Stitcher::finish) {
            cx.defer(move |cx| crate::capture::edit(image, None, cx).detach());
        }
    }
}

impl Render for Bar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .bg(rgb(0x202020))
            .text_color(rgb(0xffffff))
            .text_sm()
            .child(div().flex_1().child(self.status.clone()))
            .child(
                Button::new("done")
                    .primary()
                    .label("完成")
                    .on_click(cx.listener(|this, _, window, cx| this.end(true, window, cx))),
            )
            .child(
                Button::new("cancel")
                    .label("取消")
                    .on_click(cx.listener(|this, _, window, cx| this.end(false, window, cx))),
            )
    }
}
