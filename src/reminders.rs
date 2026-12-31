//! Reminders: the list in reminders.json, the once-a-second check, the popups and the page.

use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta};
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::recovery::Recover;
use crate::reminderparse::{self as parser, Parsed, Repeat};
use crate::safefile::Trouble;
use crate::store::{self, Kept};
use crate::win;

const HINT: &str = "到点在屏幕右下角弹出提醒；也可以直接在启动器里输入，如「10分钟后 喝水」";
const EXAMPLES: &str = "例：25分钟后 休息一下　1小时30分后 开会　下午3点半 打电话　明天9点 交报告　周五 18:00 写周报　5月20日 纪念日　每天 8:30 打卡　工作日 9点 站会";
const POPUP: (f32, f32) = (340., 150.);

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct File {
    items: Vec<Item>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Item {
    id: String,
    text: String,
    due: String,
    repeat: u8,
}

impl Item {
    fn new(text: String, due: NaiveDateTime, repeat: Repeat) -> Self {
        Self {
            id: crate::api::model::new_id(),
            text,
            due: stamp(due),
            repeat: match repeat {
                Repeat::None => 0,
                Repeat::Daily => 1,
                Repeat::Weekdays => 2,
                Repeat::Weekly => 3,
            },
        }
    }

    fn repeat(&self) -> Repeat {
        match self.repeat {
            1 => Repeat::Daily,
            2 => Repeat::Weekdays,
            3 => Repeat::Weekly,
            _ => Repeat::None,
        }
    }
}

fn stamp(time: NaiveDateTime) -> String {
    time.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// The old app wrote local times with or without an offset.
fn read_time(text: &str) -> Option<NaiveDateTime> {
    text.parse().ok().or_else(|| {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|t| t.with_timezone(&Local).naive_local())
    })
}

fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

/// Removes what is due from the list, or moves it to its next time. Returns each with
/// the time it was due.
fn take_due(items: &mut Vec<Item>, at: NaiveDateTime) -> Vec<(Item, NaiveDateTime)> {
    let mut due = Vec::new();
    items.retain_mut(|item| {
        let Some(time) = read_time(&item.due) else {
            return true;
        };
        if time > at {
            return true;
        }
        due.push((item.clone(), time));
        if item.repeat() == Repeat::None {
            return false;
        }
        item.due = stamp(parser::next(time, item.repeat(), at));
        true
    });
    due
}

pub struct Reminders {
    file: File,
    kept: Kept,
    retry: Option<Task<()>>,
    input: Entity<InputState>,
    message: Option<String>,
    popups: Vec<(usize, AnyWindowHandle)>,
    minute: i64,
    _timer: Task<()>,
    _input: Subscription,
    _quit: Subscription,
}

struct Shared(Entity<Reminders>);

impl Global for Shared {}

/// The one reminder service, which the launcher search also adds to.
pub fn init(window: &mut Window, cx: &mut App) -> Entity<Reminders> {
    let reminders = cx.new(|cx| Reminders::new(window, cx));
    cx.set_global(Shared(reminders.clone()));
    reminders
}

/// An error when the reminder was not added, or is not on disk yet.
pub fn add(parsed: Parsed, cx: &mut App) -> Result<(), String> {
    let Some(shared) = cx.try_global::<Shared>() else {
        return Err("提醒功能没有启动".into());
    };
    let reminders = shared.0.clone();
    reminders.update(cx, |this, cx| {
        this.push(Item::new(parsed.text, parsed.due, parsed.repeat), cx)
    })
}

impl Reminders {
    /// Whether the latest changes are not on disk.
    pub fn failing(&self) -> bool {
        self.kept.failed.is_some()
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入时间和内容，如「10分钟后 喝水」")
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    this.message = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                _ => {}
            });
        let timer = cx.spawn(async move |this, cx| {
            // The first check finds what came due while the app was closed.
            let mut startup = true;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.check(startup, cx)).is_err() {
                    break;
                }
                startup = false;
            }
        });
        Self::open(Kept::json("reminders"), input, subscription, timer, cx)
    }

    fn open(
        (kept, file): (Kept, File),
        input: Entity<InputState>,
        subscription: Subscription,
        timer: Task<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        let quit = cx.on_app_quit(|this: &mut Self, _| {
            this.kept.close(&this.file, false);
            async {}
        });
        Self {
            file,
            kept,
            retry: None,
            _quit: quit,
            input,
            message: None,
            popups: Vec::new(),
            minute: 0,
            _timer: timer,
            _input: subscription,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if !self.kept.save(&self.file) && self.kept.retrying() {
            self.retry = Some(store::retry_until(cx, |this: &mut Self, cx| {
                if this.kept.retry_due() && this.kept.save(&this.file) {
                    cx.notify();
                }
                !this.kept.retrying()
            }));
        }
        cx.notify();
    }

    fn push(&mut self, item: Item, cx: &mut Context<Self>) -> Result<(), String> {
        if self.kept.locked() {
            return Err(self.kept.explain().unwrap_or_default());
        }
        self.file.items.push(item);
        self.save(cx);
        match &self.kept.failed {
            None => Ok(()),
            Some(e) => Err(format!("还没有保存到磁盘：{e}")),
        }
    }

    /// Why the list cannot be used, in words.
    pub fn trouble(&self) -> Option<String> {
        self.kept.explain()
    }

    /// Another program may only be holding the file for a moment.
    fn reread(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.kept.file.trouble(), Some(Trouble::Unreadable(_))) {
            return;
        }
        let (kept, file) = Kept::open(self.kept.file.path().to_path_buf());
        if !kept.locked() {
            (self.kept, self.file) = (kept, file);
            cx.notify();
        }
    }

    fn recover(&mut self, way: Recover, cx: &mut Context<Self>) {
        match self.kept.recover(way, &self.file) {
            Ok(file) => {
                self.file = file;
                self.message = None;
            }
            Err(e) => self.message = Some(e),
        }
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = now();
        let Some(p) = parser::parse(&self.input.read(cx).value(), at) else {
            return;
        };
        let message = format!(
            "已添加：「{}」{}",
            p.text,
            parser::due_text(p.due, p.repeat, at)
        );
        let pushed = self.push(Item::new(p.text, p.due, p.repeat), cx);
        if !self.kept.locked() {
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.message = Some(match pushed {
            Ok(()) => message,
            Err(e) => format!("没有添加成功：{e}"),
        });
    }

    fn check(&mut self, startup: bool, cx: &mut Context<Self>) {
        // A list that could not be read may be out of date and would ring twice.
        if self.kept.locked() {
            self.reread(cx);
            return;
        }
        let at = now();
        let due = take_due(&mut self.file.items, at);
        // The list shows how long is left, which changes each minute.
        let minute = at.and_utc().timestamp() / 60;
        if std::mem::replace(&mut self.minute, minute) != minute {
            cx.notify();
        }
        if due.is_empty() {
            return;
        }
        self.save(cx);
        for (item, time) in due {
            let late = startup || at - time > TimeDelta::minutes(2);
            let title = if late {
                format!("错过的提醒 · {}", time.format("%-m月%-d日 %H:%M"))
            } else {
                format!("提醒 · {}", time.format("%H:%M"))
            };
            self.popup(title, item.text, cx);
        }
        win::play_sound(&win::expand(r"%WINDIR%\Media\Windows Notify Calendar.wav"));
    }

    /// A topmost window in the lower right corner that does not take the focus.
    fn popup(&mut self, title: String, text: String, cx: &mut Context<Self>) {
        self.popups
            .retain(|(_, window)| window.update(cx, |_, _, _| ()).is_ok());
        let slot = (0..)
            .find(|n| self.popups.iter().all(|(used, _)| used != n))
            .unwrap_or(0);
        let Some(display) = cx.primary_display() else {
            return;
        };
        let area = display.visible_bounds();
        let size = size(px(POPUP.0), px(POPUP.1));
        let rows = ((f32::from(area.size.height) / (POPUP.1 + 8.)) as usize).max(1);
        let origin = point(
            area.right() - size.width - px(12.) - px((slot / rows) as f32 * (POPUP.0 + 8.)),
            area.bottom() - px(12.) - px((slot % rows + 1) as f32 * (POPUP.1 + 8.)),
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
        let reminders = cx.entity();
        let opened = gpui_kit::open_window(options, cx, |_, cx| {
            cx.new(|_| Popup {
                title,
                text,
                reminders,
            })
        });
        cx.spawn(async move |this, cx| {
            if let Ok((window, _)) = opened.await {
                let _ = this.update(cx, |this, _| this.popups.push((slot, window)));
            }
        })
        .detach();
    }

    fn list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let at = now();
        let mut items: Vec<(NaiveDateTime, &Item)> = self
            .file
            .items
            .iter()
            .filter_map(|item| Some((read_time(&item.due)?, item)))
            .collect();
        items.sort_by_key(|(time, _)| *time);
        items
            .into_iter()
            .map(|(time, item)| {
                let id = item.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(0xffffff))
                    .child(
                        div().flex_1().min_w_0().child(item.text.clone()).child(
                            div()
                                .text_xs()
                                .text_color(rgb(crate::style::MUTED))
                                .child(parser::due_text(time, item.repeat(), at)),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("del-{id}")))
                            .label("删除")
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.kept.locked() {
                                    return;
                                }
                                this.file.items.retain(|i| i.id != id);
                                this.save(cx);
                            })),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for Reminders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let value = self.input.read(cx).value();
        let at = now();
        let preview = match &self.message {
            Some(message) => message.clone(),
            None if value.trim().is_empty() => "输入时间和内容".into(),
            None => match parser::parse(&value, at) {
                Some(p) => format!("「{}」{}", p.text, parser::due_text(p.due, p.repeat, at)),
                None => "看不懂这个时间，试试「10分钟后 …」或「明天9点 …」".into(),
            },
        };
        let list = self.list(cx);
        let gray = rgb(crate::style::MUTED);
        let bar = self
            .kept
            .bar(cx, |this: &mut Self, way, _, cx| this.recover(way, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .children(bar)
            .child(div().text_xs().text_color(gray).child(HINT))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.input)))
                    .child(
                        Button::new("add-reminder")
                            .label("添加")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .child(div().text_sm().child(preview))
            .child(div().text_xs().text_color(gray).child(EXAMPLES))
            .child(div().text_color(gray).child("待提醒"))
            .child(
                div()
                    .id("reminder-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(list.is_empty(), |list| {
                        list.child(div().text_color(gray).child("还没有提醒"))
                    })
                    .children(list),
            )
    }
}

struct Popup {
    title: String,
    text: String,
    reminders: Entity<Reminders>,
}

impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut buttons: Vec<Button> = [(5, "5 分钟后"), (10, "10 分钟后"), (60, "1 小时后")]
            .into_iter()
            .map(|(minutes, label)| {
                Button::new(label)
                    .label(label)
                    .small()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let due = now() + TimeDelta::minutes(minutes);
                        let item = Item::new(this.text.clone(), due, Repeat::None);
                        let added = this.reminders.update(cx, |all, cx| {
                            let added = all.push(item, cx);
                            added.map_err(|e| (e, all.kept.locked()))
                        });
                        // The popup stays if the reminder could not be taken at all.
                        if let Err((error, locked)) = added {
                            crate::toast::show(error, cx);
                            if locked {
                                return;
                            }
                        }
                        window.remove_window();
                    }))
            })
            .collect();
        buttons.push(
            Button::new("done")
                .label("知道了")
                .primary()
                .small()
                .on_click(|_, window, _| window.remove_window()),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(rgb(crate::style::BORDER))
            .text_color(rgb(crate::style::TEXT))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(crate::style::MUTED))
                    .window_control_area(WindowControlArea::Drag)
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .id("text")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.text.clone()),
            )
            .child(div().flex().justify_end().gap_1().children(buttons))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn due_items_leave_or_repeat() {
        let at = super::read_time("2026-03-02T09:00:00").unwrap();
        let item = |due: &str, repeat| super::Item {
            due: due.into(),
            repeat,
            ..Default::default()
        };
        let mut items = vec![
            item("2026-03-02T08:00:00", 0),
            item("2026-03-01T08:00:00.1234567", 1),
            item("2026-03-02T09:00:01", 0),
        ];
        assert_eq!(super::take_due(&mut items, at).len(), 2);
        let left: Vec<&str> = items.iter().map(|i| i.due.as_str()).collect();
        assert_eq!(left, ["2026-03-03T08:00:00", "2026-03-02T09:00:01"]);
    }
}

#[cfg(test)]
#[path = "reminders_test.rs"]
mod file_tests;
