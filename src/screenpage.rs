//! 屏幕工具: the toolbox page with a card for each screen tool.

use gpui_kit::prelude::*;
use gpui_kit::*;

/// (id of `screen::COMMANDS`, glyph, label), in the old version's order.
const CARDS: [(&str, &str, &str); 15] = [
    ("screenshot", "\u{E7A8}", "截图"),
    ("full-screen", "\u{E740}", "全屏截图"),
    ("active-window", "\u{E737}", "窗口截图"),
    ("last-region", "\u{E8B3}", "上次区域"),
    ("delay-3", "\u{E916}", "3 秒后截图"),
    ("delay-5", "\u{E916}", "5 秒后截图"),
    ("delay-10", "\u{E916}", "10 秒后截图"),
    ("ocr", "\u{E8D2}", "识字"),
    ("table", "\u{E80A}", "识别表格"),
    ("qr", "\u{ED14}", "扫码"),
    ("qrscreen", "\u{E740}", "全屏扫码"),
    ("qrgen", "\u{E72D}", "生成二维码"),
    ("color-picker", "\u{EF3C}", "取色"),
    ("ruler", "\u{ED5E}", "标尺"),
    ("record", "\u{E7C8}", "录屏"),
];

/// A card was clicked; the shell runs the command, hiding its window first.
pub struct Pick(pub &'static str);

pub struct ScreenPage;

impl EventEmitter<Pick> for ScreenPage {}

impl Render for ScreenPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut settings = crate::screen::settings();
        let cards = CARDS.map(|(id, glyph, label)| {
            let hotkey = settings.hotkey_mut(id).cloned().unwrap_or_default();
            div()
                .id(id)
                .w(px(170.))
                .h(px(96.))
                .px_3()
                .py_3()
                .flex()
                .flex_col()
                .justify_between()
                .rounded_lg()
                .border_1()
                .border_color(rgb(crate::style::BORDER))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(crate::style::HOVER)))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(
                            div()
                                .font_family("Segoe Fluent Icons")
                                .text_xl()
                                .text_color(rgb(crate::style::ACCENT))
                                .child(glyph),
                        )
                        .child(div().text_xs().text_color(rgb(0x808080)).child(hotkey)),
                )
                .child(div().text_sm().child(label))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Pick(id))))
        });
        div()
            .id("screen-tools")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div().child(div().text_lg().child("屏幕工具")).child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x9d9d9d))
                        .child("点击后窗口会先隐藏，再开始截取屏幕；也可以直接用右上角的快捷键"),
                ),
            )
            .child(div().flex().flex_wrap().gap_3().children(cards))
    }
}
