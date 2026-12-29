//! What surrounds the terminals: the welcome panel, the status bar, and the
//! menus of the tab bar for new shells and open sessions.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Terminals, item};

impl Terminals {
    pub(super) fn welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let chosen = self.options().default_shell;
        let default = crate::shells::get(&chosen).id;
        let shells = crate::shells::ALL.iter().take(4).map(|shell| {
            let button = Button::new(shell.id).label(shell.name);
            let button = if shell.id == default {
                button.primary()
            } else {
                button
            };
            button.on_click(cx.listener(move |t, _, w, cx| t.open_shell(shell.id, w, cx)))
        });
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(shells.collect::<Vec<_>>())
            .child(
                Button::new("welcome-host")
                    .label("新建主机…")
                    .on_click(cx.listener(|t, _, w, cx| t.edit(None, w, cx))),
            );
        let lines = [
            "双击左侧的主机连接服务器，或者打开一个本地终端。",
            "右键主机可以打开 SFTP、监控和端口转发。",
            "快捷键：Ctrl+Shift+C / V 复制粘贴，Ctrl+Shift+F 查找，Ctrl+加减号 缩放。",
            "输入时会根据历史命令和片段提示补全，按 → 或 Tab 采用。",
        ];
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .max_w(px(480.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_xl().child("终端 / SSH"))
                    .children(lines.map(|line| div().text_sm().opacity(0.7).child(line)))
                    .child(buttons),
            )
            .into_any_element()
    }

    /// "+" opens the default shell; its right-click menu picks another.
    pub(super) fn new_tab_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.entity();
        div()
            .id("new-tab")
            .px_3()
            .py_1()
            .cursor_pointer()
            .child("+")
            .on_click(cx.listener(|this, _, window, cx| this.open_local(window, cx)))
            .context_menu(move |mut menu, _, _| {
                for shell in crate::shells::ALL.iter() {
                    menu = item(menu, &page, shell.name, move |t, w, cx| {
                        t.open_shell(shell.id, w, cx)
                    });
                }
                menu
            })
    }

    pub(super) fn sessions_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.entity();
        let titles: Vec<String> = self
            .tabs
            .iter()
            .map(|t| match self.group_of(t.group).count() {
                1 => t.session_title().to_string(),
                _ => format!("{} · {}", t.session_title(), t.terminal_title()),
            })
            .collect();
        let active = self.active;
        Button::new("sessions")
            .ghost()
            .label("会话")
            .dropdown_menu(move |mut menu, _, _| {
                for (index, title) in titles.iter().enumerate() {
                    let page = page.clone();
                    let choose = PopupMenuItem::new(title.clone()).checked(index == active);
                    menu = menu.item(choose.on_click(move |_, window, cx| {
                        page.update(cx, |t, cx| {
                            if index < t.tabs.len() {
                                t.select(index, window, cx);
                            }
                        });
                    }));
                }
                if !titles.is_empty() {
                    menu = menu.separator();
                }
                for shell in crate::shells::ALL.iter() {
                    let page = page.clone();
                    let label = format!("新建 {}", shell.name);
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, w, cx| {
                        page.update(cx, |t, cx| t.open_shell(shell.id, w, cx));
                    }));
                }
                menu
            })
    }

    /// The line under the terminals about the focused one.
    pub(super) fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tab = self.tabs.get(self.active);
        let pane = tab.and_then(|t| t.view().map(|v| (t, v.read(cx))));
        let text = match pane {
            None => format!(
                "{} 台主机 · 检测到 {} 种本地终端",
                self.book.hosts.len(),
                crate::shells::ALL.len()
            ),
            Some((tab, view)) => {
                let mut parts = Vec::new();
                if let Some(host) = tab.chain.last() {
                    if host.is_ssh() || host.protocol == "telnet" {
                        parts.push(format!("{}@{}:{}", host.user, host.host, host.port));
                    } else {
                        parts.push(format!("{} {}", host.serial_port, host.baud_rate));
                    }
                    parts.push(view.state().to_string());
                    if !host.encoding.is_empty() {
                        parts.push(host.encoding.to_uppercase());
                    }
                    if !view.tunnels.is_empty() {
                        parts.push(format!("{} 个端口转发", view.tunnels.len()));
                    }
                } else {
                    let shell = crate::shells::get(view.shell()).name;
                    let exited = if view.state() == "已退出" {
                        " · 已退出"
                    } else {
                        ""
                    };
                    parts.push(format!("{shell}{exited}"));
                }
                let (cols, lines) = view.grid_size();
                parts.push(format!("{cols}×{lines}"));
                if view.logging() {
                    parts.push("● 记录日志中".into());
                }
                if tab.broadcast {
                    parts.push("广播输入已开启".into());
                }
                parts.join(" · ")
            }
        };
        div().flex_none().px_2().text_xs().opacity(0.6).child(text)
    }
}
