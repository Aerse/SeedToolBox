//! The 时间戳/进制 tool. Results are derived from the inputs while rendering.

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, Utc};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::timeconv::{self, WEEKDAYS};
use crate::timezone::{self, Zone};
use crate::{datemath, radix};

const TABS: [&str; 3] = ["时间戳", "日期计算", "进制与位"];
const UNITS: [&str; 3] = ["自动识别", "秒", "毫秒"];
const RADIX_NAMES: [&str; 4] = ["二进制", "八进制", "十进制", "十六进制"];
const AMOUNTS: [&str; 6] = ["年", "月", "日", "时", "分", "秒"];
const DATE: &str = "%Y-%m-%d %H:%M:%S";

pub struct TimeView {
    tab: usize,
    zones: Vec<Zone>,
    zone: usize,
    unit: usize,
    stamp: Entity<InputState>,
    date: Entity<InputState>,
    /// The format list follows whichever conversion was edited last.
    from_date: bool,
    base: Entity<InputState>,
    amounts: [Entity<InputState>; 6],
    start: Entity<InputState>,
    end: Entity<InputState>,
    radix: [Entity<InputState>; 4],
    radix_error: String,
    value: Option<num_bigint::BigInt>,
    width: u32,
    float: Entity<InputState>,
    single: bool,
    _subscriptions: Vec<Subscription>,
    _clock: Task<()>,
}

fn field(text: &str, window: &mut Window, cx: &mut Context<TimeView>) -> Entity<InputState> {
    let text = text.to_string();
    cx.new(|cx| InputState::new(window, cx).default_value(text))
}

impl TimeView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = Local::now().naive_local();
        let text = now.format(DATE).to_string();
        let tomorrow = format!("{} 00:00:00", now.date().succ_opt().unwrap_or(now.date()));
        let (zones, zone) = timezone::zones();
        let stamp = field(&Utc::now().timestamp().to_string(), window, cx);
        let date = field(&text, window, cx);
        let radix: [Entity<InputState>; 4] = std::array::from_fn(|_| field("", window, cx));
        let mut subscriptions = Vec::new();
        for (index, input) in radix.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |this, _, event, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.radix_changed(index, window, cx);
                    }
                },
            ));
        }
        for (input, from_date) in [(&stamp, false), (&date, true)] {
            subscriptions.push(cx.subscribe(input, move |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.from_date = from_date;
                    cx.notify();
                }
            }));
        }
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            tab: 0,
            zones,
            zone,
            unit: 0,
            stamp,
            date,
            from_date: false,
            base: field(&text, window, cx),
            amounts: std::array::from_fn(|i| field(if i == 2 { "7" } else { "0" }, window, cx)),
            start: field(&text, window, cx),
            end: field(&tomorrow, window, cx),
            radix,
            radix_error: String::new(),
            value: None,
            width: 32,
            float: field("0.1", window, cx),
            single: false,
            _subscriptions: subscriptions,
            _clock: clock,
        }
    }

    fn radix_changed(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.radix[index].read(cx).value().to_string();
        let value = radix::parse(&text, radix::BASES[index]);
        if value.is_none() && !text.trim().is_empty() {
            self.radix_error = format!("不是有效的{}数", RADIX_NAMES[index]);
            cx.notify();
            return;
        }
        for (i, input) in self.radix.iter().enumerate() {
            if i != index {
                let out = value.as_ref().map(|v| radix::format(v, radix::BASES[i]));
                input.update(cx, |input, cx| {
                    input.set_value(out.unwrap_or_default(), window, cx)
                });
            }
        }
        self.radix_error.clear();
        self.value = value;
        cx.notify();
    }

    fn set(&self, input: &Entity<InputState>, text: String, window: &mut Window, cx: &mut App) {
        input.update(cx, |input, cx| input.set_value(text, window, cx));
    }

    fn read(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().to_string()
    }

    fn in_zone(&self, utc: DateTime<Utc>) -> Option<DateTime<FixedOffset>> {
        let offset = self.zones.get(self.zone)?.offset_at_utc(utc.naive_utc());
        Some(utc.with_timezone(&FixedOffset::east_opt(offset)?))
    }

    /// A date without an offset is a time in the chosen zone.
    fn parse(&self, text: &str) -> Option<(NaiveDateTime, DateTime<Utc>)> {
        let (local, offset) = timeconv::parse_date(text)?;
        let offset = offset.or_else(|| Some(self.zones.get(self.zone)?.offset_at_local(local)))?;
        let utc = local.checked_sub_signed(chrono::TimeDelta::seconds(offset.into()))?;
        Some((local, utc.and_utc()))
    }

    fn stamp_result(&self, cx: &App) -> (String, Option<DateTime<FixedOffset>>) {
        let Ok(value) = Self::read(&self.stamp, cx).trim().parse::<i64>() else {
            return ("请输入整数时间戳".into(), None);
        };
        let millis = self.unit == 2 || (self.unit == 0 && value.unsigned_abs() >= 100_000_000_000);
        let utc = if millis {
            DateTime::from_timestamp_millis(value)
        } else {
            DateTime::from_timestamp(value, 0)
        };
        let Some(time) = utc.and_then(|t| self.in_zone(t)) else {
            return ("超出可表示的时间范围".into(), None);
        };
        let format = if millis {
            "%Y-%m-%d %H:%M:%S%.3f"
        } else {
            DATE
        };
        let text = format!(
            "{}（{}，UTC{}）",
            time.format(format),
            if millis { "毫秒" } else { "秒" },
            timeconv::offset_text(time.offset().local_minus_utc())
        );
        (text, Some(time))
    }
}

include!("timeview_ui.rs");

impl crate::pagestate::Persist for TimeView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.put("tab", self.tab);
        page.put("unit", self.unit);
        page.put("zone", self.zone);
        page.input("stamp", &self.stamp, cx);
        page.input("date", &self.date, cx);
        page.input("base", &self.base, cx);
        page.input("start", &self.start, cx);
        page.input("end", &self.end, cx);
        page.input("float", &self.float, cx);
        for (i, field) in self.amounts.iter().enumerate() {
            page.input(&format!("amounts{i}"), field, cx);
        }
        for (i, field) in self.radix.iter().enumerate() {
            page.input(&format!("radix{i}"), field, cx);
        }
        page.put("from_date", self.from_date);
        page.put("single", self.single);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.choice("tab", TABS.len(), &mut self.tab);
        page.choice("unit", UNITS.len(), &mut self.unit);
        page.choice("zone", self.zones.len(), &mut self.zone);
        page.set_input("stamp", &self.stamp, window, cx);
        page.set_input("date", &self.date, window, cx);
        page.set_input("base", &self.base, window, cx);
        page.set_input("start", &self.start, window, cx);
        page.set_input("end", &self.end, window, cx);
        page.set_input("float", &self.float, window, cx);
        for (i, field) in self.amounts.iter().enumerate() {
            page.set_input(&format!("amounts{i}"), field, window, cx);
        }
        for (i, field) in self.radix.iter().enumerate() {
            page.set_input(&format!("radix{i}"), field, window, cx);
        }
        page.get("from_date", &mut self.from_date);
        page.get("single", &mut self.single);
        self.radix_changed(1, window, cx);
    }
}
