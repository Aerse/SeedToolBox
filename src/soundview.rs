//! 声音与亮度: devices, per-app volume and screen brightness, and what their hotkeys do.

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{audio, brightness, toast};

enum Control {
    Device(windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume),
    App(audio::Session),
    Screen,
    /// A device that is not the default.
    Other(String),
}

struct Row {
    name: String,
    control: Control,
    slider: Option<Entity<SliderState>>,
    muted: bool,
    _changes: Option<Subscription>,
}

#[derive(Default)]
pub struct SoundView {
    outputs: Vec<Row>,
    inputs: Vec<Row>,
    apps: Vec<Row>,
    screens: Vec<Row>,
    reading_screens: bool,
    /// Screen levels still to be sent; DDC/CI is slow, so only the latest goes out.
    pending: Vec<(String, u32)>,
    sending: bool,
    status: String,
}

fn row(
    name: String,
    control: Control,
    level: Option<f32>,
    muted: bool,
    cx: &mut Context<SoundView>,
) -> Row {
    let slider = level.map(|level| {
        cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(level.round())
        })
    });
    let _changes = slider.as_ref().map(|slider| {
        cx.subscribe(slider, |this, slider, event: &SliderEvent, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            this.changed(&slider, value.end(), cx);
        })
    });
    Row {
        name,
        control,
        slider,
        muted,
        _changes,
    }
}

impl SoundView {
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.status.clear();
        if let Err(error) = self.read_audio(cx) {
            self.status = format!("读取声音设备失败：{error}");
        }
        self.read_screens(cx);
        cx.notify();
    }

    fn read_audio(&mut self, cx: &mut Context<Self>) -> windows::core::Result<()> {
        for input in [false, true] {
            let mut rows = Vec::new();
            for device in audio::devices(input)? {
                rows.push(if device.default {
                    let endpoint = audio::endpoint(Some(&device.id), input)?;
                    let level = audio::volume(&endpoint) * 100.;
                    let muted = audio::muted(&endpoint);
                    row(
                        device.name,
                        Control::Device(endpoint),
                        Some(level),
                        muted,
                        cx,
                    )
                } else {
                    row(device.name, Control::Other(device.id), None, false, cx)
                });
            }
            if input {
                self.inputs = rows;
            } else {
                self.outputs = rows;
            }
        }
        // No output device means no sessions either.
        self.apps = audio::sessions()
            .unwrap_or_default()
            .into_iter()
            .map(|s| {
                let (level, muted) = (s.volume() * 100., s.muted());
                row(s.name.clone(), Control::App(s), Some(level), muted, cx)
            })
            .collect();
        Ok(())
    }

    fn read_screens(&mut self, cx: &mut Context<Self>) {
        if self.reading_screens {
            return;
        }
        self.reading_screens = true;
        self.screens.clear();
        let read = cx
            .background_executor()
            .spawn(async { brightness::refresh() });
        cx.spawn(async move |this, cx| {
            let displays = read.await;
            let _ = this.update(cx, |this, cx| {
                this.reading_screens = false;
                this.screens = displays
                    .into_iter()
                    .map(|d| {
                        row(
                            d.name,
                            Control::Screen,
                            Some(d.brightness as f32),
                            false,
                            cx,
                        )
                    })
                    .collect();
                cx.notify();
            });
        })
        .detach();
    }

    fn rows(&self) -> impl Iterator<Item = &Row> {
        self.outputs
            .iter()
            .chain(&self.inputs)
            .chain(&self.apps)
            .chain(&self.screens)
    }

    fn changed(&mut self, slider: &Entity<SliderState>, value: f32, cx: &mut Context<Self>) {
        let Some(row) = self.rows().find(|r| r.slider.as_ref() == Some(slider)) else {
            return;
        };
        match &row.control {
            Control::Device(endpoint) => audio::set_volume(endpoint, value / 100.),
            Control::App(session) => session.set_volume(value / 100.),
            Control::Screen => {
                let name = row.name.clone();
                self.pending.retain(|(n, _)| *n != name);
                self.pending.push((name, value.round() as u32));
                self.send(cx);
            }
            Control::Other(_) => {}
        }
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let Some((name, level)) = self.pending.pop() else {
            return;
        };
        self.sending = true;
        let set = cx
            .background_executor()
            .spawn(async move { brightness::set(&name, level) });
        cx.spawn(async move |this, cx| {
            let done = set.await;
            let _ = this.update(cx, |this, cx| {
                this.sending = false;
                if !done {
                    this.status = "调亮度失败：显示器没有响应，点刷新重新读取".into();
                    cx.notify();
                }
                this.send(cx);
            });
        })
        .detach();
    }

    fn mute(&mut self, section: usize, index: usize, muted: bool, cx: &mut Context<Self>) {
        let rows = match section {
            0 => &mut self.outputs,
            1 => &mut self.inputs,
            _ => &mut self.apps,
        };
        let Some(row) = rows.get_mut(index) else {
            return;
        };
        row.muted = muted;
        match &row.control {
            Control::Device(endpoint) => {
                let _ = audio::set_muted(endpoint, muted);
            }
            Control::App(session) => session.set_muted(muted),
            _ => {}
        }
        cx.notify();
    }

    fn section(
        &self,
        section: usize,
        caption: &'static str,
        empty: &'static str,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = [&self.outputs, &self.inputs, &self.apps, &self.screens][section];
        let cards = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let right = div().flex().items_center().gap_3().flex_none();
                let right = right.when(narrow, |d| d.w_full().justify_end());
                let right = match (&row.control, &row.slider) {
                    (Control::Other(id), _) => {
                        let id = id.clone();
                        right.child(
                            Button::new(("default", section * 1000 + index))
                                .label("设为默认")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let failed = audio::set_default(&id).err();
                                    this.refresh(cx);
                                    if let Some(error) = failed {
                                        this.status = format!("切换失败：{error}");
                                    }
                                })),
                        )
                    }
                    (control, Some(slider)) => right
                        .child(
                            div()
                                .when(narrow, |d| d.flex_1())
                                .when(!narrow, |d| d.w(px(220.)))
                                .child(Slider::new(slider)),
                        )
                        .child(
                            div()
                                .w(px(44.))
                                .child(format!("{}%", slider.read(cx).value().end().round())),
                        )
                        .when(!matches!(control, Control::Screen), |right| {
                            right.child(
                                Checkbox::new(("mute", section * 1000 + index))
                                    .label(if section == 1 {
                                        "静音麦克风"
                                    } else {
                                        "静音"
                                    })
                                    .checked(row.muted)
                                    .on_click(cx.listener(move |this, muted, _, cx| {
                                        this.mute(section, index, *muted, cx)
                                    })),
                            )
                        }),
                    _ => right,
                };
                let is_default = matches!(row.control, Control::Device(_));
                div()
                    .flex()
                    .when(narrow, |d| d.flex_wrap())
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_1()
                    .border_color(rgb(crate::style::BORDER))
                    .rounded_md()
                    .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
                    .when(is_default, |card| {
                        card.child(
                            div()
                                .px_1()
                                .rounded_sm()
                                .bg(rgb(0x0e639c))
                                .text_color(rgb(0xffffff))
                                .text_xs()
                                .child("默认"),
                        )
                    })
                    .child(right)
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(caption))
            .when(rows.is_empty(), |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(rgb(crate::style::MUTED))
                        .child(empty),
                )
            })
            .children(cards)
    }
}

impl Render for SoundView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = crate::style::narrow(window);
        let screens = if self.reading_screens {
            "正在读取显示器…"
        } else {
            "没有能调亮度的屏幕（外接显示器要在显示器菜单里打开 DDC/CI）"
        };
        let body =
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(self.section(0, "输出设备", "没有可用的设备", narrow, cx))
                .child(self.section(1, "输入设备", "没有可用的设备", narrow, cx))
                .child(self.section(
                    2,
                    "程序音量（当前输出设备）",
                    "现在没有程序在用这个设备",
                    narrow,
                    cx,
                ))
                .child(self.section(3, "屏幕亮度", screens, narrow, cx))
                .child(div().text_xs().text_color(rgb(crate::style::MUTED)).child(
                    "可以在设置页给「切换到下一个输出设备」「麦克风静音」「亮度 +/-」设快捷键",
                ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .children(crate::style::heading(
                window,
                "声音与亮度",
                "切换耳机和音箱、调每个程序的音量、调显示器亮度；外接显示器需要支持 DDC/CI",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_sm().child(self.status.clone()))
                    .child(
                        Button::new("refresh")
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(
                div()
                    .id("sound-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

/// The hotkeys and launcher commands; each shows a toast so the result is visible.
pub fn run(id: &str, cx: &mut App) {
    match id {
        "next-output" => {
            let text = match audio::next_output() {
                Ok(Some(name)) => format!("输出：{name}"),
                Ok(None) => "只有一个输出设备".into(),
                Err(_) => "切换输出设备失败".into(),
            };
            toast::show(text, cx);
        }
        "mic-mute" => {
            let toggled = audio::endpoint(None, true).and_then(|mic| {
                let muted = !audio::muted(&mic);
                audio::set_muted(&mic, muted)?;
                Ok(muted)
            });
            let text = match toggled {
                Ok(true) => "麦克风已静音",
                Ok(false) => "麦克风已打开",
                Err(_) => "没有麦克风",
            };
            toast::show(text, cx);
        }
        "brightness-up" | "brightness-down" => {
            let delta = if id == "brightness-up" { 10 } else { -10 };
            let change = cx
                .background_executor()
                .spawn(async move { brightness::change(delta) });
            cx.spawn(async move |cx| {
                let text = match change.await {
                    Some(level) => format!("亮度 {level}%"),
                    None => "没有能调亮度的屏幕".into(),
                };
                cx.update(|cx| toast::show(text, cx));
            })
            .detach();
        }
        _ => {}
    }
}
