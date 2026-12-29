//! The terminal's right-click menu.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

use super::TerminalView;

/// What the menu asks the page holding the terminal to do.
pub enum PaneAction {
    /// Enter was pressed after a custom program ended.
    Relaunch,
    /// Typed input to repeat in the other panes.
    Typed(Vec<u8>),
    Split {
        vertical: bool,
    },
    Close,
    Broadcast,
    SaveSnippet(String),
    NewTerminal,
    Files,
    Tunnels,
}

fn item(
    menu: PopupMenu,
    view: &Entity<TerminalView>,
    label: &'static str,
    enabled: bool,
    action: impl Fn(&mut TerminalView, &mut Window, &mut Context<TerminalView>) + 'static,
) -> PopupMenu {
    let view = view.clone();
    let entry = PopupMenuItem::new(label)
        .disabled(!enabled)
        .on_click(move |_, window, cx| {
            view.update(cx, |this, cx| {
                // So that a dialog opened here hands the focus back to the terminal.
                window.focus(&this.focus_handle, cx);
                action(this, window, cx)
            })
        });
    menu.item(entry)
}

impl TerminalView {
    /// Pastes, or opens the menu when there is a selection or pasting is turned off.
    pub(super) fn right_click(
        &mut self,
        position: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.options.right_click_paste && self.selection().is_none() {
            return self.paste(window, cx);
        }
        let view = cx.entity();
        let selection = self.selection();
        let (logging, ssh, remote) = (self.logging(), self.is_ssh(), self.remote.is_some());
        let (panes, broadcast) = self.split;
        let custom = self.custom.is_some();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let selected = selection.is_some();
            let text = selection.clone().unwrap_or_default();
            let menu = item(menu, &view, "复制", selected, |t, _, cx| {
                t.copy(cx);
            });
            let menu = item(menu, &view, "粘贴", true, |t, w, cx| t.paste(w, cx));
            let menu = item(menu, &view, "全选", true, |t, _, cx| t.select_all(cx));
            let menu = item(menu, &view, "查找…", true, |t, w, cx| {
                t.show_find(w, cx)
            });
            let menu = item(menu, &view, "清屏", true, |t, _, cx| t.clear(cx));
            let menu = item(menu, &view, "重置终端", true, |t, _, cx| t.reset(cx));
            // The workbench has its own tabs and windows.
            if custom {
                return menu;
            }
            let menu = item(
                menu.separator(),
                &view,
                "存为命令片段…",
                selected,
                move |_, _, cx| cx.emit(PaneAction::SaveSnippet(text.clone())),
            );
            let menu = item(menu.separator(), &view, "新建终端", true, |_, _, cx| {
                cx.emit(PaneAction::NewTerminal)
            });
            let room = panes < 4;
            let menu = item(menu, &view, "左右分屏", room, |_, _, cx| {
                cx.emit(PaneAction::Split { vertical: false })
            });
            let menu = item(menu, &view, "上下分屏", room, |_, _, cx| {
                cx.emit(PaneAction::Split { vertical: true })
            });
            let several = panes > 1;
            let menu = item(menu, &view, "关闭这个分屏", several, |_, _, cx| {
                cx.emit(PaneAction::Close)
            });
            let label = if broadcast {
                "关闭广播输入"
            } else {
                "广播输入到所有分屏"
            };
            let menu = item(menu, &view, label, several, |_, _, cx| {
                cx.emit(PaneAction::Broadcast)
            });
            let again = if remote {
                "重新连接"
            } else {
                "重新启动"
            };
            let menu = item(menu, &view, again, true, |t, w, cx| t.restart(w, cx));
            let log = if logging {
                "停止记录日志"
            } else {
                "开始记录日志"
            };
            let menu = item(menu, &view, log, true, |t, _, cx| t.toggle_log(cx));
            if !ssh {
                return menu;
            }
            let menu = item(
                menu.separator(),
                &view,
                "在 SFTP 中打开当前目录",
                true,
                |_, _, cx| cx.emit(PaneAction::Files),
            );
            item(menu, &view, "端口转发…", true, |_, _, cx| {
                cx.emit(PaneAction::Tunnels)
            })
        });
        let close = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            // Leave the focus alone when the chosen item moved it somewhere else.
            if this.find.is_none() && !window.has_active_dialog(cx) {
                window.focus(&this.focus_handle, cx);
            }
            cx.notify();
        });
        window.focus(&menu.focus_handle(cx), cx);
        self.menu = Some((position, menu, close));
        cx.notify();
    }

    pub(super) fn menu_overlay(&self) -> Option<impl IntoElement + use<>> {
        let (position, menu, _) = self.menu.as_ref()?;
        let at = anchored()
            .position(*position)
            .snap_to_window_with_margin(px(8.))
            .child(menu.clone());
        Some(deferred(at).with_priority(1))
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        let start = GridPoint::new(term.topmost_line(), Column(0));
        let end = GridPoint::new(term.bottommost_line(), term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        term.selection = Some(selection);
        drop(term);
        cx.notify();
    }

    /// Drops the scrollback and everything above the cursor's line.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let mut term = self.term.lock();
        let cursor = term.grid().cursor.point;
        let mut bytes = String::new();
        if cursor.line.0 > 0 {
            bytes = format!("\x1b[{}S\x1b[1;{}H", cursor.line.0, cursor.column.0 + 1);
        }
        self.parser.advance(&mut *term, bytes.as_bytes());
        term.grid_mut().clear_history();
        term.selection = None;
        drop(term);
        cx.notify();
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.parser.advance(&mut *self.term.lock(), b"\x1bc");
        cx.notify();
    }
}
