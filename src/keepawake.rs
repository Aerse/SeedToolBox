//! Keeps the PC (and optionally the display) awake. The state is shared by the page and the tray.

use std::time::Duration;

use chrono::{DateTime, Local};
use gpui_kit::*;
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};

pub struct KeepAwake {
    pub active: bool,
    /// Also keep the screen on; the tray toggle uses the last choice.
    pub display: bool,
    /// When it stops by itself; None means until stopped by hand.
    pub until: Option<DateTime<Local>>,
    tick: Option<Task<()>>,
}

struct Shared(Entity<KeepAwake>);

impl Global for Shared {}

/// The one instance, created on first use.
pub fn shared(cx: &mut App) -> Entity<KeepAwake> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let state = cx.new(|_| KeepAwake {
        active: false,
        display: true,
        until: None,
        tick: None,
    });
    cx.set_global(Shared(state.clone()));
    state
}

/// The execution state belongs to the calling thread, so this is only called on the UI thread.
fn apply(active: bool, display: bool) {
    let mut flags = ES_CONTINUOUS;
    if active {
        flags |= ES_SYSTEM_REQUIRED;
        if display {
            flags |= ES_DISPLAY_REQUIRED;
        }
    }
    // SAFETY: takes flags only.
    unsafe { SetThreadExecutionState(flags) };
}

impl KeepAwake {
    pub fn start(&mut self, minutes: Option<f64>, display: bool, cx: &mut Context<Self>) {
        apply(true, display);
        self.active = true;
        self.display = display;
        self.until = minutes.map(|m| Local::now() + chrono::Duration::seconds((m * 60.) as i64));
        // Ticks every second for the countdown and to stop on time.
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    if this.until.is_some_and(|until| Local::now() >= until) {
                        this.stop(cx);
                    } else {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        apply(false, false);
        self.active = false;
        self.until = None;
        self.tick = None;
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.active {
            self.stop(cx);
        } else {
            self.start(None, self.display, cx);
        }
    }

    pub fn describe(&self) -> String {
        if !self.active {
            return "未开启，电脑会按电源设置正常睡眠和关闭屏幕".into();
        }
        let what = if self.display {
            "保持电脑唤醒并且屏幕常亮"
        } else {
            "保持电脑唤醒（屏幕可以关闭）"
        };
        let Some(until) = self.until else {
            return format!("已开启：{what}，直到手动停止");
        };
        let left = (until - Local::now()).num_seconds().max(0);
        format!(
            "已开启：{what}，{} 结束（剩余 {:02}:{:02}:{:02}）",
            until.format("%H:%M:%S"),
            left / 3600,
            left / 60 % 60,
            left % 60
        )
    }
}
