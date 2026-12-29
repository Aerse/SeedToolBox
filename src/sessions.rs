//! A session is a run of adjacent tabs sharing one connection: the top bar shows the
//! sessions, the strip under it the numbered terminals of the one in front.

use gpui_kit::component::menu::{ContextMenuExt, PopupMenu};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Tab, Terminals, item};
use crate::dialogs;
use crate::hosts::Host;

/// A session chip being dragged, by group.
struct DraggedSession(u64, String);

impl Render for DraggedSession {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .text_sm()
            .text_color(rgb(crate::style::TEXT))
            .bg(rgb(crate::style::BORDER))
            .child(self.1.clone())
    }
}

impl Tab {
    pub(super) fn session_title(&self) -> &str {
        self.session_name.as_deref().unwrap_or(&self.title)
    }

    /// The name of this terminal within its session.
    pub(super) fn terminal_title(&self) -> String {
        let title = match (&self.renamed, self.number) {
            (Some(name), _) => return name.clone(),
            (None, 0) => "终端".to_string(),
            (None, n) => format!("终端 {n}"),
        };
        match self.panes.len() {
            0 | 1 => title,
            n => format!("{title} (+{})", n - 1),
        }
    }
}

impl Terminals {
    pub(super) fn group_of(&self, group: u64) -> impl Iterator<Item = (usize, &Tab)> {
        (self.tabs.iter().enumerate()).filter(move |(_, t)| t.group == group)
    }

    /// Brings a tab to the front. The file panel belongs to the session, so it comes along.
    pub(super) fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.tabs.get(index).map(|t| t.group) else {
            return;
        };
        self.active = index;
        let holder = (self.group_of(group))
            .find(|(i, t)| *i != index && t.files.is_some())
            .map(|(i, _)| i);
        if let Some(from) = holder {
            let files = self.tabs[from].files.take();
            let show = std::mem::take(&mut self.tabs[from].show_files);
            self.tabs[index].files = files;
            self.tabs[index].show_files = show;
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// Appends the tab just added to the session of the tab with `serial`.
    pub(super) fn join_session(
        &mut self,
        serial: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(of) = self.tabs.iter().find(|t| t.serial == serial) else {
            return;
        };
        let (group, name, title) = (of.group, of.session_name.clone(), of.title.clone());
        let Some(mut tab) = self.tabs.pop() else {
            return;
        };
        tab.number = self
            .group_of(group)
            .map(|(_, t)| t.number)
            .max()
            .unwrap_or(0)
            + 1;
        tab.group = group;
        tab.session_name = name;
        tab.title = title;
        let at = self.group_of(group).last().map_or(0, |(i, _)| i + 1);
        self.tabs.insert(at, tab);
        self.select(at, window, cx);
    }

    /// Another terminal in the session; over SSH it is a new shell on the same connection.
    pub(super) fn new_terminal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(index) else {
            return self.open_local(window, cx);
        };
        if tab.panes.is_empty() && !tab.chain.is_empty() {
            return self.copy_session(index, window, cx);
        }
        let (serial, chain, shared) = (tab.serial, tab.chain.clone(), tab.shared.clone());
        let title = tab.title.clone();
        let view = if chain.is_empty() {
            self.same_shell(index, cx)
        } else {
            self.terminal(chain.clone(), shared.clone(), window, cx)
        };
        self.add(title, view, chain, window, cx);
        self.tabs[self.active].shared = shared;
        self.join_session(serial, window, cx);
    }

    /// The same host or shell again, as a session of its own.
    fn copy_session(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        match tab.chain.last().map(|h| h.id.clone()) {
            Some(id) => self.connect(&id, window, cx),
            None => {
                let (title, view) = (tab.title.clone(), self.same_shell(index, cx));
                self.add(title, view, Vec::new(), window, cx);
            }
        }
    }

    fn rename(&mut self, serial: u64, session: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.serial == serial) else {
            return;
        };
        let (heading, now) = if session {
            ("重命名会话", tab.session_title().to_string())
        } else {
            ("重命名终端", tab.terminal_title())
        };
        let page = cx.entity().downgrade();
        let fields = [("名称（留空恢复默认）", now)];
        dialogs::form(heading, &fields, window, cx, move |v, _, cx| {
            page.update(cx, |this, cx| {
                let name = v[0].trim();
                let name = (!name.is_empty()).then(|| name.to_string());
                let group = this
                    .tabs
                    .iter()
                    .find(|t| t.serial == serial)
                    .map(|t| t.group);
                for tab in &mut this.tabs {
                    if session && Some(tab.group) == group {
                        tab.session_name = name.clone();
                    } else if !session && tab.serial == serial {
                        tab.renamed = name.clone();
                    }
                }
                cx.notify();
            })
            .is_ok()
        });
    }

    fn reconnect(&mut self, tabs: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        for index in tabs {
            for pane in self.tabs.get(index).into_iter().flat_map(|t| &t.panes) {
                pane.view.update(cx, |view, cx| view.restart(window, cx));
            }
        }
    }

    /// Closes the tabs `doomed` picks, asking first when that disconnects a server.
    fn close_where(
        &mut self,
        doomed: impl Fn(usize, &Tab) -> bool,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked: Vec<_> = (self.tabs.iter().enumerate())
            .filter(|(i, t)| doomed(*i, t))
            .collect();
        let live = picked.iter().any(|(_, t)| Self::live(t, cx));
        let serials: Vec<u64> = picked.iter().map(|(_, t)| t.serial).collect();
        if !live {
            return self.remove_serials(&serials, window, cx);
        }
        let page = cx.entity();
        dialogs::confirm(text.to_string(), window, cx, move |window, cx| {
            page.update(cx, |this, cx| this.remove_serials(&serials, window, cx));
        });
    }

    fn remove_serials(&mut self, serials: &[u64], window: &mut Window, cx: &mut Context<Self>) {
        for serial in serials {
            if let Some(index) = self.tabs.iter().position(|t| t.serial == *serial) {
                self.remove_tab(index, window, cx);
            }
        }
    }

    pub(super) fn close_session(
        &mut self,
        group: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = "关闭这个会话会断开连接，确定吗？";
        self.close_where(move |_, t| t.group == group, text, window, cx);
    }

    /// Puts the dragged session where the one of `to` is.
    fn move_session(&mut self, group: u64, to: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.tabs.iter().position(|t| t.group == group) else {
            return;
        };
        let Some(target) = self.tabs.iter().position(|t| t.group == to) else {
            return;
        };
        if group == to {
            return;
        }
        let front = self.tabs.get(self.active).map(|t| t.serial);
        let (moved, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tabs)
            .into_iter()
            .partition(|t| t.group == group);
        let at = if from < target {
            rest.iter()
                .rposition(|t| t.group == to)
                .map_or(0, |i| i + 1)
        } else {
            rest.iter().position(|t| t.group == to).unwrap_or(0)
        };
        rest.splice(at..at, moved);
        self.tabs = rest;
        self.active = (self.tabs.iter())
            .position(|t| Some(t.serial) == front)
            .unwrap_or(0);
        self.focus(window, cx);
        cx.notify();
    }

    fn session_menu(menu: PopupMenu, page: &Entity<Self>, group: u64) -> PopupMenu {
        let first = move |t: &Terminals| t.tabs.iter().position(|x| x.group == group);
        let menu = item(menu, page, "复制会话", move |t, w, cx| {
            if let Some(index) = first(t) {
                t.copy_session(index, w, cx);
            }
        });
        let menu = item(menu, page, "重命名…", move |t, w, cx| {
            if let Some(index) = first(t) {
                t.rename(t.tabs[index].serial, true, w, cx);
            }
        });
        let menu = item(menu, page, "重新连接", move |t, w, cx| {
            let tabs = t.group_of(group).map(|(i, _)| i).collect();
            t.reconnect(tabs, w, cx);
        });
        let menu = item(menu.separator(), page, "关闭", move |t, w, cx| {
            t.close_session(group, w, cx)
        });
        let menu = item(menu, page, "关闭其他会话", move |t, w, cx| {
            let text = "关闭这些标签会断开连接，确定吗？";
            t.close_where(move |_, x| x.group != group, text, w, cx);
        });
        item(menu, page, "关闭右侧会话", move |t, w, cx| {
            let Some(last) = t.group_of(group).last().map(|(i, _)| i) else {
                return;
            };
            let text = "关闭这些标签会断开连接，确定吗？";
            t.close_where(move |i, _| i > last, text, w, cx);
        })
    }

    fn terminal_menu(menu: PopupMenu, page: &Entity<Self>, serial: u64) -> PopupMenu {
        let at = move |t: &Terminals| t.tabs.iter().position(|x| x.serial == serial);
        let menu = item(menu, page, "新建终端", move |t, w, cx| {
            if let Some(index) = at(t) {
                t.new_terminal(index, w, cx);
            }
        });
        let menu = item(menu, page, "重命名…", move |t, w, cx| {
            t.rename(serial, false, w, cx)
        });
        let menu = item(menu, page, "重新连接", move |t, w, cx| {
            if let Some(index) = at(t) {
                t.reconnect(vec![index], w, cx);
            }
        });
        let menu = item(menu.separator(), page, "关闭", move |t, w, cx| {
            if let Some(index) = at(t) {
                t.close(index, w, cx);
            }
        });
        item(menu, page, "关闭其他终端", move |t, w, cx| {
            let Some(group) = at(t).map(|i| t.tabs[i].group) else {
                return;
            };
            let others: Vec<u64> = (t.group_of(group))
                .map(|(_, x)| x.serial)
                .filter(|&s| s != serial)
                .collect();
            t.remove_serials(&others, w, cx);
        })
    }

    /// The chips of the top bar, one per session.
    pub(super) fn session_chips(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut groups: Vec<u64> = self.tabs.iter().map(|t| t.group).collect();
        groups.dedup();
        (groups.into_iter())
            .map(|group| self.session_chip(group, cx))
            .collect()
    }

    fn session_chip(&self, group: u64, cx: &mut Context<Self>) -> AnyElement {
        let Some((_, tab)) = self.group_of(group).next() else {
            return div().into_any_element();
        };
        // The book has the color as last edited; the chain is a copy from connect time.
        let color = (tab.chain.last()).and_then(|h| self.book.host(&h.id)?.color());
        let page = cx.entity();
        let online = self.group_of(group).flat_map(|(_, t)| &t.panes).any(|p| {
            let view = p.view.read(cx);
            view.state() != "已退出" && (tab.chain.is_empty() || view.connected())
        });
        let hint = tab.chain.last().map_or_else(
            || "本地终端".to_string(),
            |h: &Host| format!("{}@{}:{}", h.user, h.host, h.port),
        );
        let title = tab.session_title().to_string();
        let front = (self.tabs.get(self.active)).is_some_and(|t| t.group == group);
        let has_panes = !tab.panes.is_empty();
        div()
            .id(("session", group as usize))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
            })
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .text_sm()
            .cursor_pointer()
            .rounded_md()
            .when(front, |d| d.bg(rgb(crate::style::CARD)))
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
            .children(color.map(|c| div().size_2().rounded_full().bg(rgb(c))))
            .when(has_panes, |d| {
                let dot = if online { 0x2ecc71 } else { 0x6a6a6a };
                d.child(div().flex_none().text_xs().text_color(rgb(dot)).child("●"))
            })
            .child(title.clone())
            .on_drag(DraggedSession(group, title), |drag, _, _, cx| {
                cx.new(|_| DraggedSession(drag.0, drag.1.clone()))
            })
            .drag_over::<DraggedSession>(|style, _, _, _| style.bg(rgb(0xcce4f7)))
            .on_drop(cx.listener(move |this, drag: &DraggedSession, window, cx| {
                this.move_session(drag.0, group, window, cx);
            }))
            .child(
                div()
                    .id(("close-session", group as usize))
                    .child("×")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_session(group, window, cx);
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // Back to the terminal last looked at.
                let index = (this.group_of(group))
                    .max_by_key(|(_, t)| t.used.get())
                    .map(|(i, _)| i);
                if let Some(index) = index {
                    this.select(index, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close_session(group, window, cx)),
            )
            .context_menu(move |menu, _, _| Self::session_menu(menu, &page, group))
            .into_any_element()
    }

    /// The numbered terminals of the session in front, with a button for one more.
    pub(super) fn terminal_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let front = self.tabs.get(self.active).filter(|t| !t.panes.is_empty())?;
        let group = front.group;
        let chips: Vec<_> = (self.group_of(group))
            .map(|(index, tab)| self.terminal_chip(index, tab, cx))
            .collect();
        let active = self.active;
        let add = div()
            .id("new-terminal")
            .px_2()
            .cursor_pointer()
            .child("+")
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new("新建终端（共用这条连接）")
                    .build(window, cx)
            })
            .on_click(cx.listener(move |this, _, w, cx| this.new_terminal(active, w, cx)));
        let strip = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_1()
            .py_0p5()
            .bg(rgb(0xffffff))
            .text_xs()
            .children(chips)
            .child(add);
        Some(strip.into_any_element())
    }

    fn terminal_chip(&self, index: usize, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        let (page, serial) = (cx.entity(), tab.serial);
        let border = if index == self.active {
            rgb(crate::style::ACCENT)
        } else {
            rgb(0xffffff)
        };
        div()
            .id(("terminal", serial as usize))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .border_1()
            .border_color(border)
            .rounded_sm()
            .cursor_pointer()
            .child(tab.terminal_title())
            .child(
                div()
                    .id(("close-terminal", serial as usize))
                    .child("×")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(index, window, cx);
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.select(index, window, cx)))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close(index, window, cx)),
            )
            .context_menu(move |menu, _, _| Self::terminal_menu(menu, &page, serial))
            .into_any_element()
    }
}
