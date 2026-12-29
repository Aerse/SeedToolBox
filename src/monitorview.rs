//! The 系统监控 page.

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::*;

use crate::monitorbar::{Monitor, Settings};
use crate::sysmonitor::{gb, rate};

pub struct MonitorView {
    monitor: Entity<Monitor>,
    opacity: Entity<SliderState>,
    _subscriptions: [Subscription; 2],
}

impl MonitorView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let monitor = crate::monitorbar::shared(cx);
        let start = monitor.read(cx).settings.opacity as f32;
        let opacity = cx.new(|_| {
            SliderState::new()
                .min(0.3)
                .max(1.)
                .step(0.05)
                .default_value(start)
        });
        let slid = cx.subscribe(&opacity, |this: &mut Self, _, event: &SliderEvent, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            let value = f64::from(value.end());
            this.monitor.update(cx, |monitor, cx| {
                monitor.settings.opacity = value;
                monitor.save(cx);
            });
        });
        let changed = cx.observe(&monitor, |_, _, cx| cx.notify());
        Self {
            monitor,
            opacity,
            _subscriptions: [slid, changed],
        }
    }

    fn option(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        set: fn(&mut Settings, bool),
        cx: &mut Context<Self>,
    ) -> Checkbox {
        Checkbox::new(id)
            .label(label)
            .checked(checked)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                this.monitor.update(cx, |monitor, cx| {
                    set(&mut monitor.settings, *checked);
                    monitor.save(cx);
                    monitor.apply(cx);
                });
            }))
    }
}

fn card(title: &'static str, value: String, detail: String) -> Div {
    div()
        .w(px(132.))
        .h(px(92.))
        .p_3()
        .rounded(px(8.))
        .bg(rgb(0xffffff))
        .child(
            div()
                .text_xs()
                .text_color(rgb(crate::style::MUTED))
                .child(title),
        )
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(crate::style::MUTED))
                .child(detail),
        )
}

impl Render for MonitorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawing the page is what keeps the readings coming.
        self.monitor.update(cx, |monitor, cx| monitor.watch(cx));
        let monitor = self.monitor.read(cx);
        let settings = monitor.settings.clone();
        let s = monitor.last;
        let percent = |v: Option<f64>| v.map_or("--".into(), |v| format!("{v:.0}%"));
        let gpu = s.map(|s| s.gpu).filter(|g| *g >= 0.);
        let cards = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(card("CPU", percent(s.map(|s| s.cpu)), String::new()))
            .child(card(
                "内存",
                percent(s.map(|s| s.memory)),
                s.map_or(String::new(), |s| {
                    format!("{} / {}", gb(s.memory_used), gb(s.memory_total))
                }),
            ))
            .child(card(
                "显卡",
                percent(gpu),
                match (s, gpu) {
                    (Some(_), None) => "读不到显卡占用".into(),
                    _ => "最忙的引擎".into(),
                },
            ))
            .child(card(
                "下载",
                s.map_or("--".into(), |s| rate(s.down)),
                String::new(),
            ))
            .child(card(
                "上传",
                s.map_or("--".into(), |s| rate(s.up)),
                String::new(),
            ));
        let what = div()
            .flex()
            .gap_4()
            .child("显示内容")
            .child(self.option("cpu", "CPU", settings.cpu, |s, v| s.cpu = v, cx))
            .child(self.option("memory", "内存", settings.memory, |s, v| s.memory = v, cx))
            .child(self.option("gpu", "显卡", settings.gpu, |s, v| s.gpu = v, cx))
            .child(self.option(
                "network",
                "网速",
                settings.network,
                |s, v| s.network = v,
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(rgb(crate::style::MUTED))
                    .child("在桌面上显示一条总在最前的悬浮条：CPU、内存、显卡占用和网速；可拖动，右键有选项"),
            )
            .child(cards)
            .child(self.option("enabled", "显示悬浮条", settings.enabled, |s, v| s.enabled = v, cx))
            .child(what)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child("不透明度")
                    .child(div().w(px(200.)).child(Slider::new(&self.opacity))),
            )
            .child(self.option(
                "through",
                "鼠标穿透（点击会落到下面的窗口，不能拖动）",
                settings.click_through,
                |s, v| s.click_through = v,
                cx,
            ))
            .child(div().text_xs().text_color(rgb(crate::style::MUTED)).child(
                "托盘菜单「系统工具」里也能开关悬浮条和鼠标穿透；还可以在设置页给「显示/隐藏系统监控」设快捷键",
            ))
    }
}
