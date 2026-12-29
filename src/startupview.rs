//! The 启动项 page.

use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::startup::{self, Item};

pub struct StartupView {
    items: Vec<Item>,
    selected: Option<usize>,
    busy: bool,
    message: Option<String>,
    /// (column, descending)
    sort: Option<(usize, bool)>,
}

impl StartupView {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            selected: None,
            busy: false,
            message: None,
            sort: None,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.items = startup::list();
        self.sort_items();
        self.selected = None;
        self.message = None;
        cx.notify();
    }

    fn sort_items(&mut self) {
        let Some((column, descending)) = self.sort else {
            return;
        };
        self.items.sort_by_cached_key(|i| {
            match column {
                0 => i.state(),
                1 => &i.name,
                2 => i.source.label(),
                _ => &i.command,
            }
            .to_lowercase()
        });
        if descending {
            self.items.reverse();
        }
    }

    fn sort_by(&mut self, column: usize, cx: &mut Context<Self>) {
        self.sort = Some((column, self.sort == Some((column, false))));
        // The selection is an index, so it has to follow its item.
        let chosen = self.current();
        self.sort_items();
        self.selected = chosen.and_then(|c| {
            self.items
                .iter()
                .position(|i| i.name == c.name && i.command == c.command && i.source == c.source)
        });
        cx.notify();
    }

    fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.message = Some(text.into());
        cx.notify();
    }

    fn current(&self) -> Option<Item> {
        self.selected.and_then(|i| self.items.get(i)).cloned()
    }

    /// `None` flips the current state.
    fn toggle(&mut self, target: Option<bool>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(item) = self.current() else {
            return self.say("先选中一行", cx);
        };
        let enable = target.unwrap_or(!item.enabled);
        let verb = if enable { "启用" } else { "禁用" };
        if item.enabled == enable {
            return self.say(format!("已经是{verb}状态"), cx);
        }
        self.busy = true;
        self.say(format!("正在{verb}…"), cx);
        let (name, approved_off) = (item.name.clone(), item.approved_off);
        let work = cx
            .background_executor()
            .spawn(async move { startup::set_enabled(&item, enable) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.refresh(cx);
                let note = if enable && approved_off {
                    "（它在任务管理器中仍是禁用的）"
                } else {
                    ""
                };
                this.say(
                    match result {
                        Ok(()) => format!("已{verb} {name}{note}"),
                        Err(e) => format!("{verb}失败：{e}"),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    fn open_location(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.current() else {
            return self.say("先选中一行", cx);
        };
        match startup::program(&item.command).filter(|p| p.exists()) {
            Some(path) => drop(crate::win::reveal(&path)),
            None => self.say("无法从命令中找到程序路径", cx),
        }
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return self.say("列表是空的", cx);
        }
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let picked = cx.prompt_for_new_path(std::path::Path::new(&home), Some("启动项.csv"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                let message = match std::fs::write(&path, startup::csv(&this.items)) {
                    Ok(()) => format!("已导出 {} 行到 {}", this.items.len(), path.display()),
                    Err(e) => format!("导出失败：{e}"),
                };
                this.say(message, cx);
            });
        })
        .detach();
    }
}

fn row(cells: [AnyElement; 4], narrow: bool) -> Div {
    let [state, name, source, command] = cells;
    if narrow {
        return div()
            .flex_none()
            .flex()
            .gap_2()
            .px_2()
            .py_1()
            .child(div().w(px(90.)).flex_none().truncate().child(state))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(div().w(px(140.)).flex_none().truncate().child(source));
    }
    div()
        .flex_none()
        .flex()
        .gap_2()
        .px_2()
        .py_1()
        .child(div().w(px(150.)).flex_none().truncate().child(state))
        .child(div().w(px(180.)).flex_none().truncate().child(name))
        .child(div().w(px(170.)).flex_none().truncate().child(source))
        .child(div().flex_1().min_w_0().truncate().child(command))
}

impl Render for StartupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.message.clone().unwrap_or_else(|| {
            format!(
                "共 {} 项，启用 {} 项  HKLM 和所有用户的启动文件夹需要管理员权限；双击切换",
                self.items.len(),
                self.items.iter().filter(|i| i.enabled).count()
            )
        });
        let narrow = crate::style::narrow(window);
        let rows: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, i)| {
                row(
                    [
                        i.state().into_any_element(),
                        i.name.clone().into_any_element(),
                        i.source.label().into_any_element(),
                        i.command.clone().into_any_element(),
                    ],
                    narrow,
                )
                .id(("startup", index))
                .cursor_pointer()
                .when(self.selected == Some(index), |d| {
                    d.bg(rgb(crate::style::ACCENT_SOFT))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.selected = Some(index);
                    if event.click_count() == 2 {
                        this.toggle(None, cx);
                    }
                    cx.notify();
                }))
            })
            .collect();
        let header: [AnyElement; 4] = std::array::from_fn(|column| {
            let mark = match self.sort {
                Some((c, true)) if c == column => " ▼",
                Some((c, false)) if c == column => " ▲",
                _ => "",
            };
            div()
                .id(("startup-column", column))
                .cursor_pointer()
                .child(format!(
                    "{}{mark}",
                    ["状态", "名称", "位置", "命令"][column]
                ))
                .on_click(cx.listener(move |this, _, _, cx| this.sort_by(column, cx)))
                .into_any_element()
        });
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("refresh")
                    .label("刷新")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("disable")
                    .label("禁用")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(Some(false), cx))),
            )
            .child(
                Button::new("enable")
                    .label("启用")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(Some(true), cx))),
            )
            .child(
                Button::new("location")
                    .label("打开文件位置")
                    .on_click(cx.listener(|this, _, _, cx| this.open_location(cx))),
            )
            .child(
                Button::new("folder")
                    .label("打开启动文件夹")
                    .on_click(|_, _, _| {
                        let folder = startup::startup_folder();
                        drop(crate::win::start(&folder.to_string_lossy(), "", "", false));
                    }),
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
            .children(crate::style::heading(
                window,
                "启动项",
                "开机自动运行的程序（注册表 Run 键和启动文件夹）；禁用时移到备份位置，可随时恢复",
            ))
            .child(toolbar)
            .child(
                row(header, narrow)
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED)),
            )
            .child(
                div()
                    .id("startup-list")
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
