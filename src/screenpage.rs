//! 屏幕工具: the toolbox page with a card for each screen tool.

use gpui_kit::prelude::*;
use gpui_kit::*;

/// (id of `screen::COMMANDS`, glyph, label, the card's choices of command).
type Card = (
    &'static str,
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
const CARDS: [Card; 12] = [
    ("screenshot", "\u{E7A8}", "截图", &[]),
    ("full-screen", "\u{E740}", "全屏截图", &[]),
    ("active-window", "\u{E737}", "窗口截图", &[]),
    ("last-region", "\u{E8B3}", "上次区域", &[]),
    (
        "delay",
        "\u{E916}",
        "延时截图",
        &[("delay-3", "3s"), ("delay-5", "5s"), ("delay-10", "10s")],
    ),
    ("ocr", "\u{E8D2}", "识字", &[]),
    ("table", "\u{E80A}", "识别表格", &[]),
    (
        "scan",
        "\u{ED14}",
        "扫码",
        &[("qr", "框选"), ("qrscreen", "全屏")],
    ),
    ("qrgen", "\u{E72D}", "生成二维码", &[]),
    ("color-picker", "\u{EF3C}", "取色", &[]),
    ("ruler", "\u{ED5E}", "标尺", &[]),
    ("record", "\u{E7C8}", "录屏", &[]),
];

/// A card was clicked; the shell runs the command, hiding its window first.
pub struct Pick(pub &'static str);

pub struct ScreenPage;

impl EventEmitter<Pick> for ScreenPage {}

impl Render for ScreenPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut settings = crate::screen::settings();
        let cards = CARDS.map(|(id, glyph, label, choices)| {
            let hotkey = settings.hotkey_mut(id).cloned().unwrap_or_default();
            div()
                .id(id)
                .w(px(145.))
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
                        .child(div().text_xs().text_color(rgb(0x808080)).child(hotkey))
                        .child(div().flex().gap_1().children(choices.iter().map(
                            |&(command, text)| {
                                div()
                                    .id(command)
                                    .px_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(crate::style::BORDER))
                                    .text_xs()
                                    .hover(|d| d.bg(rgb(crate::style::ACCENT_SOFT)))
                                    .child(text)
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(Pick(command))
                                    }))
                            },
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_sm().child(label)),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    // A card with choices does its first one.
                    cx.emit(Pick(choices.first().map_or(id, |choice| choice.0)))
                }))
        });
        div()
            .id("screen-tools")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .children(crate::style::heading(
                window,
                "屏幕工具",
                "点击后窗口会先隐藏，再开始截取屏幕；也可以直接用右上角的快捷键",
            ))
            .child(div().flex().flex_wrap().gap_3().children(cards))
    }
}
