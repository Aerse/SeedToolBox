//! The 窗口置顶 page.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::topmost::{self, WindowEntry};

pub struct TopmostView {
    filter: Entity<InputState>,
    only_topmost: bool,
    /// (column, backwards); unsorted keeps the window order.
    sort: Option<(usize, bool)>,
    windows: Vec<WindowEntry>,
    /// Handle of the selected window.
    selected: Option<isize>,
    message: Option<String>,
    _subscription: Subscription,
}

impl TopmostView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("标题或进程名"));
        let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            filter,
            only_topmost: false,
            sort: None,
            windows: Vec::new(),
            selected: None,
            message: None,
            _subscription: subscription,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.windows = topmost::list();
        self.message = None;
        cx.notify();
    }

    /// `None` flips the current state.
    fn change(&mut self, target: Option<bool>, cx: &mut Context<Self>) {
        let Some(entry) = self
            .windows
            .iter_mut()
            .find(|w| Some(w.handle) == self.selected)
        else {
            self.message = Some("先选中窗口".into());
            cx.notify();
            return;
        };
        let want = target.unwrap_or(!entry.topmost);
        if topmost::set(entry.handle, want) {
            entry.topmost = want;
            self.message = Some(format!("已修改「{}」", entry.title));
        } else {
            self.message = Some("修改失败：窗口已关闭，或属于以管理员身份运行的程序".into());
        }
        cx.notify();
    }
}

impl Render for TopmostView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let mut shown: Vec<&WindowEntry> = self
            .windows
            .iter()
            .filter(|w| !self.only_topmost || w.topmost)
            .filter(|w| {
                w.title.to_lowercase().contains(&query) || w.process.to_lowercase().contains(&query)
            })
            .collect();
        if let Some((column, backwards)) = self.sort {
            match column {
                // Pinned windows come first on the first click.
                0 => shown.sort_by_key(|w| !w.topmost),
                1 => shown.sort_by_cached_key(|w| w.title.to_lowercase()),
                2 => shown.sort_by_cached_key(|w| w.process.to_lowercase()),
                _ => shown.sort_by_key(|w| w.pid),
            }
            if backwards {
                shown.reverse();
            }
        }
        let header = |column: usize, label: &str| {
            let mark = match self.sort {
                Some((c, false)) if c == column => " ▲",
                Some((c, true)) if c == column => " ▼",
                _ => "",
            };
            div()
                .id(("window-head", column))
                .cursor_pointer()
                .text_color(rgb(crate::style::MUTED))
                .child(format!("{label}{mark}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort = Some((column, this.sort == Some((column, false))));
                    cx.notify();
                }))
        };
        let head = div()
            .flex()
            .gap_2()
            .px_2()
            .text_sm()
            .child(header(0, "置顶").w(px(70.)))
            .child(header(1, "标题").flex_1())
            .child(header(2, "进程").w(px(180.)))
            .child(header(3, "PID").w(px(60.)));
        let pinned = shown.iter().filter(|w| w.topmost).count();
        let status = self.message.clone().unwrap_or_else(|| {
            format!("共 {} 个窗口，其中置顶 {pinned} 个  双击切换", shown.len())
        });
        let rows: Vec<_> = shown
            .iter()
            .map(|w| {
                let handle = w.handle;
                div()
                    .id(("window", handle as usize))
                    .flex_none()
                    .flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .when(Some(handle) == self.selected, |d| {
                        d.bg(rgb(crate::style::ACCENT_SOFT))
                    })
                    .child(
                        div()
                            .w(px(70.))
                            .child(if w.topmost { "📌 置顶" } else { "" }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(w.title.clone()))
                    .child(div().w(px(180.)).truncate().child(w.process.clone()))
                    .child(div().w(px(60.)).child(w.pid.to_string()))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.selected = Some(handle);
                        if event.click_count() == 2 {
                            this.change(None, cx);
                        }
                        cx.notify();
                    }))
            })
            .collect();
        let button = |id: &'static str, label: &'static str, target: Option<bool>| {
            Button::new(id)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.change(target, cx)))
        };
        div()
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .children((!crate::style::narrow(window)).then(|| div().text_lg().child("窗口置顶")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(200.)).child(Input::new(&self.filter)))
                    .child(
                        Checkbox::new("only")
                            .label("只看已置顶")
                            .checked(self.only_topmost)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.only_topmost = *on;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("refresh")
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(button("flip", "切换置顶", None).primary())
                    .child(button("pin", "置顶", Some(true)))
                    .child(button("unpin", "取消置顶", Some(false))),
            )
            .child(head)
            .child(
                div()
                    .id("windows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .text_sm()
                    .children(rows),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED))
                    .child(status),
            )
    }
}

impl crate::pagestate::Persist for TopmostView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("filter", &self.filter, cx);
        page.put("only", self.only_topmost);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("filter", &self.filter, window, cx);
        page.get("only", &mut self.only_topmost);
    }
}
