//! A short message at the bottom of the screen that goes away by itself and takes no focus.

use std::time::Duration;

use gpui_kit::*;

struct Toast(SharedString);

#[derive(Default)]
struct Shown(Option<AnyWindowHandle>);
impl Global for Shown {}

/// Takes the current message away at once, so it doesn't end up in a screenshot.
pub fn close(cx: &mut App) {
    if let Some(window) = cx.default_global::<Shown>().0.take() {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
}

impl Render for Toast {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px_3()
            .bg(rgb(0x202020))
            .text_color(rgb(0xffffff))
            .child(self.0.clone())
    }
}

pub fn show(text: impl Into<SharedString>, cx: &mut App) {
    let text = text.into();
    let Some(display) = cx.primary_display() else {
        return;
    };
    let area = display.visible_bounds();
    let width = (text.chars().count() as f32 * 15. + 48.).clamp(160., 640.);
    let size = size(px(width), px(40.));
    let origin = point(
        area.left() + (area.size.width - size.width) / 2.,
        area.bottom() - size.height - px(40.),
    );
    let options = WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
        kind: WindowKind::PopUp,
        focus: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        crate::win::make_tool_window(window);
        cx.new(|_| Toast(text))
    });
    cx.spawn(async move |cx| {
        if let Ok((window, _)) = opened.await {
            cx.update(|cx| cx.default_global::<Shown>().0 = Some(window));
            cx.background_executor()
                .timer(Duration::from_millis(3000))
                .await;
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    })
    .detach();
}
