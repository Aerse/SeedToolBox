//! The 进程 page.

use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::hashview::size_text;
use crate::processes::{self, Row};

pub struct ProcessView {
    rows: Vec<Row>,
    filter: Entity<InputState>,
    /// PID and start time, so the choice survives a refresh.
    selected: Option<(u32, u64)>,
    /// Column and whether it runs backwards. `None` is name then PID.
    sort: Option<(usize, bool)>,
    auto: bool,
    drawn: bool,
    timer: Option<Task<()>>,
    busy: bool,
    message: Option<String>,
    _changes: Subscription,
}

const COLUMNS: [&str; 5] = ["名称", "PID", "内存", "窗口标题", "路径"];

impl ProcessView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("进程名、PID、窗口标题或路径"));
        let changes = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            rows: Vec::new(),
            filter,
            selected: None,
            sort: None,
            auto: false,
            drawn: false,
            timer: None,
            busy: false,
            message: None,
            _changes: changes,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        self.reload(cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async { processes::list() });
        cx.spawn(async move |this, cx| {
            let rows = work.await;
            _ = this.update(cx, |this, cx| {
                this.rows = rows;
                cx.notify();
            });
        })
        .detach();
    }

    /// Auto refresh runs while this is the toolbox's page and the window shows.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if shown {
            self.refresh(cx);
        }
        self.timer = (shown && self.auto).then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(3)).await;
                    let updated = this.update(cx, |this, cx| {
                        // Not drawn since the last tick: hidden, so do not scan
                        if std::mem::take(&mut this.drawn) {
                            this.reload(cx);
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            })
        });
    }

    fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.message = Some(text.into());
        cx.notify();
    }

    fn current(&self) -> Option<Row> {
        let chosen = self.selected?;
        self.rows
            .iter()
            .find(|r| (r.pid, r.started) == chosen)
            .cloned()
    }

    fn shown(&self, cx: &App) -> Vec<&Row> {
        let filter = self.filter.read(cx).value();
        let mut rows: Vec<&Row> = self.rows.iter().filter(|r| r.matches(&filter)).collect();
        if let Some((column, backwards)) = self.sort {
            match column {
                0 => rows.sort_by_cached_key(|r| r.name.to_lowercase()),
                1 => rows.sort_by_key(|r| r.pid),
                2 => rows.sort_by_key(|r| r.memory),
                3 => rows.sort_by_cached_key(|r| r.title.to_lowercase()),
                _ => rows.sort_by_cached_key(|r| r.path.to_lowercase()),
            }
            if backwards {
                rows.reverse();
            }
        }
        rows
    }

    fn end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(row) = self.current() else {
            return self.say("先选中一行", cx);
        };
        if let Some(why) = processes::protected(&row) {
            return self.say(why, cx);
        }
        let text = format!(
            "结束进程 {}（PID {}）？\n未保存的数据会丢失。",
            row.name, row.pid
        );
        let view = cx.entity();
        crate::dialogs::confirm(text, window, cx, move |_, cx| {
            let row = row.clone();
            view.update(cx, |this, cx| this.kill(row, cx));
        });
    }

    fn kill(&mut self, row: Row, cx: &mut Context<Self>) {
        self.busy = true;
        let done = format!("已结束 {}（PID {}）", row.name, row.pid);
        let work = cx
            .background_executor()
            .spawn(async move { processes::kill(&row) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.say(result.map_or_else(|e| e, |()| done), cx);
                this.reload(cx);
            });
        })
        .detach();
    }

    fn open_location(&mut self, cx: &mut Context<Self>) {
        match self.current() {
            None => self.say("先选中一行", cx),
            Some(row) if row.path.is_empty() => {
                self.say("无法获取这个进程的路径，可能需要管理员权限", cx)
            }
            Some(row) => drop(crate::win::reveal(std::path::Path::new(&row.path))),
        }
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown(cx).is_empty() {
            return self.say("列表是空的", cx);
        }
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let picked = cx.prompt_for_new_path(std::path::Path::new(&home), Some("进程.csv"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                let rows = this.shown(cx);
                let message = match std::fs::write(&path, processes::csv(&rows)) {
                    Ok(()) => format!("已导出 {} 行到 {}", rows.len(), path.display()),
                    Err(e) => format!("导出失败：{e}"),
                };
                this.say(message, cx);
            });
        })
        .detach();
    }
}

fn row(cells: [AnyElement; 5]) -> Div {
    let [name, pid, memory, title, path] = cells;
    div()
        .w_full()
        .flex()
        .gap_2()
        .px_2()
        .py_1()
        .child(div().w(px(170.)).flex_none().truncate().child(name))
        .child(div().w(px(60.)).flex_none().child(pid))
        .child(div().w(px(80.)).flex_none().child(memory))
        .child(div().w(px(200.)).flex_none().truncate().child(title))
        .child(div().flex_1().min_w_0().truncate().child(path))
}

impl Render for ProcessView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = true;
        let view = cx.entity();
        let shown = self.shown(cx);
        let status = self.message.clone().unwrap_or_else(|| {
            format!(
                "共 {} 个进程（总计 {}），内存合计 {}  系统进程需要以管理员身份运行才能结束",
                shown.len(),
                self.rows.len(),
                size_text(shown.iter().map(|r| r.memory).sum())
            )
        });
        let shown: std::rc::Rc<Vec<Row>> = std::rc::Rc::new(shown.into_iter().cloned().collect());
        let selected = self.selected;
        let list = uniform_list("process-list", shown.len(), {
            let view = view.clone();
            move |range, _, _| {
                range
                    .map(|index| {
                        let r = &shown[index];
                        let key = (r.pid, r.started);
                        let (view, menu_view) = (view.clone(), view.clone());
                        let path = r.path.clone();
                        row([
                            r.name.clone().into_any_element(),
                            r.pid.to_string().into_any_element(),
                            size_text(r.memory).into_any_element(),
                            r.title.clone().into_any_element(),
                            r.path.clone().into_any_element(),
                        ])
                        .id(("process", index))
                        .cursor_pointer()
                        .when(selected == Some(key), |d| {
                            d.bg(rgb(crate::style::ACCENT_SOFT))
                        })
                        .on_mouse_down(MouseButton::Left, {
                            let view = view.clone();
                            move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.selected = Some(key);
                                    cx.notify();
                                })
                            }
                        })
                        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.selected = Some(key);
                                cx.notify();
                            })
                        })
                        .context_menu(move |menu, _, _| {
                            let (end, open) = (menu_view.clone(), menu_view.clone());
                            let path = path.clone();
                            menu.item(PopupMenuItem::new("结束进程").on_click(
                                move |_, window, cx| {
                                    end.update(cx, |this, cx| this.end(window, cx))
                                },
                            ))
                            .item(
                                PopupMenuItem::new("打开文件位置").on_click(move |_, _, cx| {
                                    open.update(cx, |this, cx| this.open_location(cx))
                                }),
                            )
                            .item(
                                PopupMenuItem::new("复制路径").on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
                                }),
                            )
                        })
                    })
                    .collect::<Vec<_>>()
            }
        })
        .flex_1()
        .min_h_0()
        .text_sm();
        let header: [AnyElement; 5] = std::array::from_fn(|column| {
            let mark = match self.sort {
                Some((c, backwards)) if c == column => {
                    if backwards {
                        " ▼"
                    } else {
                        " ▲"
                    }
                }
                _ => "",
            };
            div()
                .id(("process-column", column))
                .cursor_pointer()
                .child(format!("{}{mark}", COLUMNS[column]))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort = Some((column, this.sort == Some((column, false))));
                    cx.notify();
                }))
                .into_any_element()
        });
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(260.)).child(Input::new(&self.filter)))
            .child(
                Checkbox::new("auto")
                    .label("自动刷新（3 秒）")
                    .checked(self.auto)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.auto = *on;
                        this.set_shown(true, cx);
                    })),
            )
            .child(
                Button::new("refresh")
                    .label("刷新")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("end")
                    .label("结束进程")
                    .on_click(cx.listener(|this, _, w, cx| this.end(w, cx))),
            )
            .child(
                Button::new("location")
                    .label("打开位置")
                    .on_click(cx.listener(|this, _, _, cx| this.open_location(cx))),
            )
            .child(
                Button::new("export")
                    .label("导出 CSV")
                    .on_click(cx.listener(|this, _, w, cx| this.export(w, cx))),
            );
        div()
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_lg().child("进程"))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED))
                    .child("查看正在运行的进程和内存占用，结束进程或打开文件位置"),
            )
            .child(toolbar)
            .child(row(header).text_sm().text_color(rgb(crate::style::MUTED)))
            .child(list)
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED))
                    .child(status),
            )
    }
}

impl crate::pagestate::Persist for ProcessView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("filter", &self.filter, cx);
        page.put("auto", self.auto);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("filter", &self.filter, window, cx);
        page.get("auto", &mut self.auto);
    }
}
