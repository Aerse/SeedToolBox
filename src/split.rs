//! Split panes inside a tab, broadcast input, and the tab's right-click menu.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Tab, Terminals, item};
use crate::terminal::{PaneAction, TerminalView};

const MAX_PANES: usize = 4;

pub(super) struct Pane {
    pub view: Entity<TerminalView>,
    _watch: [Subscription; 3],
}

impl Tab {
    /// The pane that has, or last had, the focus. None for tabs with only files.
    pub(super) fn view(&self) -> Option<&Entity<TerminalView>> {
        self.panes.get(self.focused).map(|p| &p.view)
    }
}

impl Terminals {
    /// Hooks a terminal up to the page.
    pub(super) fn pane(
        &mut self,
        view: Entity<TerminalView>,
        title: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pane {
        // Host keys accepted in a pane are remembered in the book.
        let watch = cx.observe_in(&view, window, |this, view, window, cx| {
            this.watch_view(view, window, cx)
        });
        let actions = cx.subscribe_in(&view, window, |this, view, action, window, cx| {
            this.pane_action(view.clone(), action, window, cx);
        });
        let handle = view.read(cx).focus_handle.clone();
        let entity = view.clone();
        let focus = cx.on_focus(&handle, window, move |this, _, cx| {
            for tab in &mut this.tabs {
                if let Some(at) = tab.panes.iter().position(|p| p.view == entity) {
                    tab.focused = at;
                    cx.notify();
                }
            }
        });
        if self.options().log_always {
            view.update(cx, |view, cx| view.start_log(title, cx));
        }
        Pane {
            view,
            _watch: [watch, actions, focus],
        }
    }

    /// The toolbar's menu: what the right-click menu offers, for when right click pastes.
    pub(super) fn tools_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.entity();
        let tab = self.tabs.get(self.active);
        let pane = tab.and_then(|t| t.view()).cloned();
        let panes = tab.map_or(0, |t| t.panes.len());
        let broadcast = tab.is_some_and(|t| t.broadcast);
        let logging = pane.as_ref().is_some_and(|v| v.read(cx).logging());
        let ssh = tab
            .and_then(|t| t.chain.last())
            .is_some_and(crate::hosts::Host::is_ssh);
        let index = self.active;
        Button::new("tools")
            .ghost()
            .label("工具")
            .dropdown_menu(move |menu, _, _| {
                let mut menu = item(menu, &page, "新建终端", move |t, w, cx| {
                    if index < t.tabs.len() {
                        t.new_terminal(index, w, cx);
                    } else {
                        t.open_local(w, cx);
                    }
                });
                if let Some(view) = &pane {
                    if panes < MAX_PANES {
                        menu = item(menu, &page, "左右分屏", move |t, w, cx| {
                            t.split(index, false, w, cx)
                        });
                        menu = item(menu, &page, "上下分屏", move |t, w, cx| {
                            t.split(index, true, w, cx)
                        });
                    }
                    if panes > 1 {
                        let label = if broadcast {
                            "关闭广播输入"
                        } else {
                            "广播输入到所有分屏"
                        };
                        menu = item(menu, &page, label, move |t, _, cx| {
                            if let Some(tab) = t.tabs.get_mut(index) {
                                tab.broadcast = !tab.broadcast;
                                t.update_panes(index, cx);
                            }
                        });
                    }
                    let v = view.clone();
                    menu = item(
                        menu.separator(),
                        &page,
                        "查找…（Ctrl+Shift+F）",
                        move |_, w, cx| v.update(cx, |v, cx| v.show_find(w, cx)),
                    );
                    let v = view.clone();
                    menu = item(menu, &page, "清屏", move |_, _, cx| {
                        v.update(cx, |v, cx| v.clear(cx))
                    });
                    let v = view.clone();
                    let label = if logging {
                        "停止记录会话日志"
                    } else {
                        "开始记录会话日志"
                    };
                    menu = item(menu, &page, label, move |_, _, cx| {
                        v.update(cx, |v, cx| v.toggle_log(cx))
                    });
                }
                if ssh {
                    menu = item(
                        menu.separator(),
                        &page,
                        "端口转发…",
                        move |t, w, cx| {
                            if let Some(id) = t.tabs.get(index).and_then(|t| t.chain.last()) {
                                let id = id.id.clone();
                                t.show_tunnels(id, w, cx);
                            }
                        },
                    );
                }
                menu = item(menu.separator(), &page, "终端设置…", |t, w, cx| {
                    t.edit_settings(w, cx)
                });
                Terminals::import_menu(menu.separator(), &page)
            })
    }

    pub(super) fn pane_action(
        &mut self,
        view: Entity<TerminalView>,
        action: &PaneAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let holds = |t: &Tab| t.panes.iter().any(|p| p.view == view);
        let Some(index) = self.tabs.iter().position(holds) else {
            return;
        };
        match action {
            PaneAction::Typed(bytes) => {
                for pane in self.tabs[index].panes.iter().filter(|p| p.view != view) {
                    pane.view.update(cx, |v, cx| v.mirror(bytes.clone(), cx));
                }
            }
            // Only workbench terminals run a custom program.
            PaneAction::Relaunch => {}
            PaneAction::SaveSnippet(text) => {
                let snippet = crate::snippets::Snippet {
                    id: super::new_id(),
                    command: text.clone(),
                    ..Default::default()
                };
                self.edit_snippet(snippet, window, cx);
            }
            PaneAction::NewTerminal => self.new_terminal(index, window, cx),
            PaneAction::Split { vertical } => self.split(index, *vertical, window, cx),
            PaneAction::Close => {
                let tab = &mut self.tabs[index];
                tab.panes.retain(|p| p.view != view);
                tab.focused = tab.panes.len().saturating_sub(1);
                self.update_panes(index, cx);
                self.focus(window, cx);
            }
            PaneAction::Broadcast => {
                self.tabs[index].broadcast = !self.tabs[index].broadcast;
                self.update_panes(index, cx);
            }
            PaneAction::Files => {
                if !self.tabs[index].show_files {
                    self.toggle_files(window, cx);
                }
            }
            PaneAction::Tunnels => {
                if let Some(id) = self.tabs[index].chain.last().map(|h| h.id.clone()) {
                    self.show_tunnels(id, window, cx);
                }
            }
        }
    }

    /// Tells the panes of a tab how many they are, for their menus and input.
    fn update_panes(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        let count = tab.panes.len();
        tab.broadcast &= count > 1;
        for pane in &tab.panes {
            let broadcast = tab.broadcast;
            pane.view.update(cx, |view, cx| {
                view.split = (count, broadcast);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn split(&mut self, index: usize, vertical: bool, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[index];
        if tab.panes.len() >= MAX_PANES {
            return;
        }
        let (chain, title) = (tab.chain.clone(), tab.title.clone());
        let shared = tab.shared.clone();
        let view = if chain.is_empty() {
            self.same_shell(index, cx)
        } else {
            self.terminal(chain, shared, window, cx)
        };
        let pane = self.pane(view, &title, window, cx);
        let tab = &mut self.tabs[index];
        if tab.panes.len() == 1 {
            tab.vertical = vertical;
        }
        tab.panes.push(pane);
        tab.focused = tab.panes.len() - 1;
        self.update_panes(index, cx);
        self.focus(window, cx);
    }

    /// A new terminal to the same place as the tab at `index`.
    /// A local terminal running the shell of the focused pane of a tab.
    pub(super) fn same_shell(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        let mut options = self.options();
        if let Some(view) = self.tabs[index].view() {
            options.default_shell = view.read(cx).shell().to_string();
        }
        let folder = self.tabs[index].view().and_then(|v| v.read(cx).directory());
        cx.new(|cx| TerminalView::local_at(options, folder, cx))
    }

    /// Two panes share a row or column; three and four fill a 2×2 grid.
    pub(super) fn pane_grid(&self, tab: &Tab) -> AnyElement {
        let count = tab.panes.len();
        let cell = |at: usize| {
            let view = tab.panes[at].view.clone();
            let edge = if count < 2 {
                None
            } else if tab.broadcast {
                Some(0xe67e22)
            } else if at == tab.focused {
                Some(0x0067c0)
            } else {
                Some(0xd1d1d1)
            };
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .when_some(edge, |d, c| d.border_1().border_color(rgb(c)))
                .child(view)
        };
        let line = |cells: Vec<Div>, vertical: bool| {
            div()
                .size_full()
                .min_h_0()
                .flex()
                .when(vertical, |d| d.flex_col())
                .children(cells)
        };
        if count <= 2 {
            return line((0..count).map(cell).collect(), tab.vertical).into_any_element();
        }
        let row = |range: std::ops::Range<usize>| {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .children(range.map(cell).collect::<Vec<_>>())
        };
        line(vec![row(0..2), row(2..count)], true).into_any_element()
    }
}
