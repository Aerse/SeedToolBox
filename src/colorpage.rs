//! 颜色: HEX/RGB/HSL conversion, picked and favorite colors, and WCAG contrast.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::colortools::{self, Rgb};
use crate::{capture, screen};

const HINT: u32 = 0x6a6a6a;

pub struct ColorPage {
    input: Entity<InputState>,
    foreground: Entity<InputState>,
    background: Entity<InputState>,
    color: Rgb,
    history: Vec<String>,
    favorites: Vec<String>,
    status: String,
    _changes: Vec<Subscription>,
}

impl ColorPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let color = [0x33, 0x99, 0xff];
        let mut field = |text: String, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(text))
        };
        let input = field(colortools::hex(color), cx);
        let foreground = field("#FFFFFF".into(), cx);
        let background = field(colortools::hex(color), cx);
        let mut changes = vec![cx.subscribe(&input, |this: &mut Self, input, e, cx| {
            if matches!(e, InputEvent::Change) {
                match colortools::parse(&input.read(cx).value()) {
                    Some(color) => {
                        this.color = color;
                        this.status.clear();
                    }
                    None => {
                        this.status = "无法识别，支持 #RRGGBB、rgb(r, g, b)、hsl(h, s%, l%)".into();
                    }
                }
                cx.notify();
            }
        })];
        for state in [&foreground, &background] {
            changes.push(cx.subscribe(state, |_, _, e, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        // A color picked elsewhere shows up when the window is used again.
        changes.push(
            cx.observe_window_activation(window, |this: &mut Self, _, cx| {
                this.refresh(cx);
            }),
        );
        let mut page = Self {
            input,
            foreground,
            background,
            color,
            history: Vec::new(),
            favorites: Vec::new(),
            status: String::new(),
            _changes: changes,
        };
        page.refresh(cx);
        page
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let settings = screen::settings();
        self.history = settings.color_history;
        self.favorites = settings.favorite_colors;
        cx.notify();
    }

    fn select(&mut self, color: Rgb, window: &mut Window, cx: &mut Context<Self>) {
        self.color = color;
        self.status.clear();
        let hex = colortools::hex(color);
        self.input.update(cx, |i, cx| i.set_value(hex, window, cx));
        cx.notify();
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        self.status = format!("已复制 {text}");
        cx.notify();
    }

    fn is_favorite(&self, color: Rgb) -> bool {
        let hex = colortools::hex(color);
        self.favorites.iter().any(|c| c.eq_ignore_ascii_case(&hex))
    }

    fn set_favorite(&mut self, color: Rgb, favorite: bool, cx: &mut Context<Self>) {
        let hex = colortools::hex(color);
        let saved = screen::update(|s| {
            s.favorite_colors.retain(|c| !c.eq_ignore_ascii_case(&hex));
            if favorite {
                s.favorite_colors.insert(0, hex);
            }
        });
        if let Err(e) = saved {
            self.status = format!("保存失败: {e}");
        }
        self.refresh(cx);
    }

    /// The swatches of one list; click selects, double click copies.
    fn swatches(&self, favorites: bool, cx: &mut Context<Self>) -> Div {
        let list = if favorites {
            &self.favorites
        } else {
            &self.history
        };
        let mut row = div().flex().flex_wrap().gap_1p5();
        if list.is_empty() {
            let empty = if favorites {
                "点「收藏」把当前颜色加入这里，右键色块移除"
            } else {
                "还没有取色记录，用屏幕取色或快捷键取色后会出现在这里"
            };
            return row.child(div().text_sm().text_color(rgb(HINT)).child(empty));
        }
        for (i, hex) in list.iter().enumerate() {
            let Some(color) = colortools::parse(hex) else {
                continue;
            };
            let text = hex.clone();
            row = row.child(
                swatch(color, 32.)
                    .id((if favorites { "fav" } else { "hist" }, i))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        this.select(color, window, cx);
                        if e.click_count() == 2 {
                            this.copy(text.clone(), cx);
                        }
                    }))
                    .when(favorites, |s| {
                        s.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| this.set_favorite(color, false, cx)),
                        )
                    }),
            );
        }
        row
    }

    fn contrast(&self, cx: &App) -> Div {
        let parse = |state: &Entity<InputState>| colortools::parse(&state.read(cx).value());
        let (Some(fg), Some(bg)) = (parse(&self.foreground), parse(&self.background)) else {
            return div().text_sm().child("请输入两个有效颜色");
        };
        let ratio = colortools::contrast(fg, bg);
        let mark = |least: f64| {
            if ratio >= least {
                "通过"
            } else {
                "不通过"
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child(
                div()
                    .self_start()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .text_lg()
                    .bg(paint(bg))
                    .text_color(paint(fg))
                    .child("示例文字 Sample Aa"),
            )
            .child(format!("对比度 {ratio:.2} : 1"))
            .child(format!(
                "AA 正文 (≥ 4.5)：{}    AA 大字 (≥ 3)：{}",
                mark(4.5),
                mark(3.0)
            ))
            .child(format!(
                "AAA 正文 (≥ 7)：{}    AAA 大字 (≥ 4.5)：{}",
                mark(7.0),
                mark(4.5)
            ))
    }
}

fn paint([r, g, b]: Rgb) -> Rgba {
    rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
}

fn swatch(color: Rgb, size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded_sm()
        .border_1()
        .border_color(rgb(crate::style::BORDER))
        .bg(paint(color))
}

fn section(title: &'static str) -> Div {
    div().flex().items_center().gap_3().mt_3().child(title)
}

impl Render for ColorPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = self.color;
        let favorite = self.is_favorite(color);
        let [r, g, b] = color;
        let formats = [
            colortools::hex(color),
            colortools::rgb(color),
            colortools::hsl(color),
            format!("{r}, {g}, {b}"),
            format!("0x{r:02X}{g:02X}{b:02X}"),
        ];
        let formats = formats.into_iter().enumerate().map(|(i, text)| {
            let value = text.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(200.)).font_family("Consolas").child(value))
                .child(
                    Button::new(("copy", i))
                        .label("复制")
                        .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx))),
                )
        });
        let formats: Vec<_> = formats.collect();
        let field = |state: &Entity<InputState>| div().w(px(130.)).child(Input::new(state));
        div()
            .id("colors")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_lg().child("颜色"))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(HINT))
                    .child("HEX / RGB / HSL 转换、取色记录、收藏和对比度检查"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child("颜色")
                    .child(div().w(px(220.)).child(Input::new(&self.input)))
                    .child(
                        Button::new("pick")
                            .label("屏幕取色")
                            .on_click(|_, _, cx| capture::run("color-picker", cx)),
                    )
                    .child(
                        Button::new("favorite")
                            .label(if favorite { "取消收藏" } else { "收藏" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_favorite(color, !favorite, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(swatch(color, 64.))
                    .child(div().flex().flex_col().gap_1().children(formats)),
            )
            .child(div().text_sm().child(self.status.clone()))
            .child(
                section("最近取色").child(Button::new("clear").label("清空").on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Err(e) = screen::update(|s| s.color_history.clear()) {
                            this.status = format!("保存失败: {e}");
                        }
                        this.refresh(cx);
                    }),
                )),
            )
            .child(self.swatches(false, cx))
            .child(section("收藏"))
            .child(self.swatches(true, cx))
            .child(section("对比度检查 (WCAG 2)"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child("文字")
                    .child(field(&self.foreground))
                    .child("背景")
                    .child(field(&self.background))
                    .child(Button::new("swap").label("⇄").on_click(cx.listener(
                        |this, _, window, cx| {
                            let fg = this.foreground.read(cx).value();
                            let bg = this.background.read(cx).value();
                            this.foreground
                                .update(cx, |i, cx| i.set_value(bg, window, cx));
                            this.background
                                .update(cx, |i, cx| i.set_value(fg, window, cx));
                            cx.notify();
                        },
                    )))
                    .child(Button::new("use").label("用当前颜色").on_click(cx.listener(
                        |this, _, window, cx| {
                            let hex = colortools::hex(this.color);
                            this.background
                                .update(cx, |i, cx| i.set_value(hex, window, cx));
                            cx.notify();
                        },
                    ))),
            )
            .child(self.contrast(cx))
    }
}

impl crate::pagestate::Persist for ColorPage {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("input", &self.input, cx);
        page.input("foreground", &self.foreground, cx);
        page.input("background", &self.background, cx);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("input", &self.input, window, cx);
        page.set_input("foreground", &self.foreground, window, cx);
        page.set_input("background", &self.background, window, cx);
        if let Some(color) = colortools::parse(&self.input.read(cx).value()) {
            self.color = color;
        }
    }
}
