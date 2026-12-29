//! Colours and glyphs shared by the window frame and the launcher.

/// Below this window width pages use their one-column layout.
pub const NARROW: f32 = 900.;
/// Behind everything.
pub const CANVAS: u32 = 0xf4f6f9;
pub const CARD: u32 = 0xffffff;
pub const BORDER: u32 = 0xe6e9ee;
pub const HOVER: u32 = 0xf0f3f7;
pub const TEXT: u32 = 0x1b1f24;
pub const MUTED: u32 = 0x6b7280;
pub const ACCENT: u32 = 0x0067c0;
pub const ACCENT_SOFT: u32 = 0xe5f0fb;
pub const WARN: u32 = 0x8a5a00;
pub const WARN_SOFT: u32 = 0xfff4d6;

pub const ICON_FONT: &str = "Segoe Fluent Icons";

pub fn narrow(window: &gpui_kit::Window) -> bool {
    window.viewport_size().width < gpui_kit::px(NARROW)
}

/// A page's title and description. The narrow layout leaves them out: the tool
/// menu button already names the page, and the space goes to the tool.
pub fn heading(window: &gpui_kit::Window, title: &str, about: &str) -> Option<gpui_kit::Div> {
    use gpui_kit::prelude::*;
    (!narrow(window)).then(|| {
        gpui_kit::div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(gpui_kit::div().text_lg().child(title.to_string()))
            .child(
                gpui_kit::div()
                    .text_sm()
                    .text_color(gpui_kit::rgb(MUTED))
                    .child(about.to_string()),
            )
    })
}
