//! The 保持唤醒 page.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::keepawake::{KeepAwake, shared};

/// Seven days, the longest accepted duration.
const MAX_MINUTES: f64 = 7. * 24. * 60.;

pub struct KeepAwakeView {
    state: Entity<KeepAwake>,
    minutes: Entity<InputState>,
    timed: bool,
    error: bool,
}

impl KeepAwakeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = shared(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let minutes = cx.new(|cx| InputState::new(window, cx).default_value("60"));
        Self {
            state,
            minutes,
            timed: false,
            error: false,
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.error = false;
        if self.state.read(cx).active {
            self.state.update(cx, |state, cx| state.stop(cx));
            return;
        }
        let mut minutes = None;
        if self.timed {
            let typed = self.minutes.read(cx).value().trim().parse::<f64>();
            match typed {
                Ok(m) if m > 0. && m <= MAX_MINUTES => minutes = Some(m),
                _ => {
                    self.error = true;
                    cx.notify();
                    return;
                }
            }
        }
        self.state.update(cx, |state, cx| {
            let display = state.display;
            state.start(minutes, display, cx);
        });
    }
}

impl Render for KeepAwakeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let (active, display) = (state.active, state.display);
        let status = if self.error {
            "时长应为 1 分钟到 7 天".to_string()
        } else {
            state.describe()
        };
        let presets = [15, 30, 60, 120, 240, 480].map(|m| {
            let label = if m < 60 {
                format!("{m} 分钟")
            } else {
                format!("{} 小时", m / 60)
            };
            Button::new(("preset", m as usize))
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.timed = true;
                    this.minutes
                        .update(cx, |i, cx| i.set_value(m.to_string(), window, cx));
                    cx.notify();
                }))
        });
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_lg().child("保持唤醒"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED))
                    .child("阻止电脑自动睡眠，适合下载、编译、演示等场景；托盘菜单也可以一键开关"),
            )
            .child(
                Checkbox::new("forever")
                    .label("一直保持，直到手动停止")
                    .checked(!self.timed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.timed = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new("timed")
                            .label("保持一段时间：")
                            .checked(self.timed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.timed = true;
                                cx.notify();
                            })),
                    )
                    .child(div().w(px(80.)).child(Input::new(&self.minutes)))
                    .child("分钟"),
            )
            .child(div().flex().flex_wrap().gap_2().children(presets))
            .child(
                Checkbox::new("display")
                    .label("同时保持屏幕常亮")
                    .checked(display)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.state.update(cx, |state, cx| {
                            state.display = on;
                            cx.notify();
                        });
                    })),
            )
            .child(
                div().flex().child(
                    Button::new("toggle")
                        .primary()
                        .label(if active { "停止" } else { "开始" })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                ),
            )
            .child(
                div()
                    .when(self.error, |d| d.text_color(rgb(0xe5534b)))
                    .child(status),
            )
    }
}

impl crate::pagestate::Persist for KeepAwakeView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("minutes", &self.minutes, cx);
        page.put("timed", self.timed);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("minutes", &self.minutes, window, cx);
        page.get("timed", &mut self.timed);
    }
}
