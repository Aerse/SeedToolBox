//! The window: folder list on the left, floating terminal windows on the right.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Selectable, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::data::{self, Folder};
use super::{Drag, Pane, Tab, Workbench};

const ACCENT: u32 = 0x3b82f6;
const DIM: u32 = 0x9ca3af;
const LINE: u32 = 0xe5e5e5;

type Act = fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>);

/// A menu item calling `act` with `key`.
fn item(
    menu: PopupMenu,
    this: &WeakEntity<Workbench>,
    label: &'static str,
    key: &str,
    act: Act,
) -> PopupMenu {
    let (this, key) = (this.clone(), key.to_string());
    menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = this.update(cx, |this, cx| act(this, &key, window, cx));
    }))
}

impl Workbench {
    fn explore(&mut self, folder: &str, _: &mut Window, _: &mut Context<Self>) {
        if let Some(f) = self.folder(folder) {
            drop(crate::win::start(&f.path, "", "", false));
        }
    }

    fn new_claude(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(folder, None, false, window, cx);
    }

    fn new_shell(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(folder, None, true, window, cx);
    }

    fn copy_command(&mut self, folder: &str, _: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.folder(folder) else {
            return;
        };
        let command = if f.command.is_empty() {
            &self.data.default_command
        } else {
            &f.command
        };
        let line = data::copy_line(&self.data.shell, &f.path, command);
        cx.write_to_clipboard(ClipboardItem::new_string(line));
        crate::toast::show("已复制启动命令", cx);
    }

    fn folder_row(&self, folder: &Folder, cx: &mut Context<Self>) -> AnyElement {
        let id = folder.id.clone();
        let running = self
            .panes
            .iter()
            .any(|p| p.folder == id && p.tabs.iter().any(|t| !t.view.read(cx).exited));
        let active = self.z.last() == Some(&id);
        let (this, key) = (cx.weak_entity(), id.clone());
        div()
            .id(SharedString::from(format!("folder-{id}")))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
            .when(active, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
            .child(
                div()
                    .flex_none()
                    .size_2()
                    .rounded_full()
                    .bg(rgb(if running { 0x22c55e } else { 0xd1d1d1 })),
            )
            .child(
                div()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(folder.title()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(DIM))
                            .truncate()
                            .child(folder.path.clone()),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.show(&id, window, cx)))
            .context_menu(move |menu, _, _| {
                let menu = item(menu, &this, "新建 Claude 页签", &key, Self::new_claude);
                let menu = item(menu, &this, "新建终端页签", &key, Self::new_shell);
                let menu = item(menu, &this, "在资源管理器中打开", &key, Self::explore);
                let menu = item(menu, &this, "复制启动命令", &key, Self::copy_command);
                let menu = item(menu, &this, "编辑…", &key, Self::edit);
                item(menu, &this, "删除", &key, Self::ask_delete)
            })
            .into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let folders: Vec<_> = self
            .data
            .folders
            .iter()
            .map(|f| self.folder_row(f, cx))
            .collect();
        let hint = if folders.is_empty() {
            "还没有文件夹，点上面的「添加文件夹」。"
        } else {
            "单击：打开或切到它的窗口\n右键：新页签、编辑、删除\n也可以把文件夹直接拖进来"
        };
        div()
            .flex_none()
            .w(px(self.data.sidebar_width.max(140.) as f32))
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .p_2()
                    .child(
                        Button::new("add").primary().label("+ 添加文件夹").on_click(
                            cx.listener(|this, _, window, cx| this.pick_folder(window, cx)),
                        ),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .label("⚙")
                            .on_click(cx.listener(|this, _, window, cx| this.settings(window, cx))),
                    ),
            )
            .child(
                div()
                    .id("folders")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(folders),
            )
            .child(div().p_2().text_xs().text_color(rgb(DIM)).child(hint))
    }

    fn tab_title(pane: &Pane, index: usize) -> String {
        let shell = pane.tabs[index].shell;
        let name = if shell { "终端" } else { "Claude" };
        let same = |t: &&Tab| t.shell == shell;
        if pane.tabs.iter().filter(same).count() < 2 {
            return name.to_string();
        }
        format!("{name} {}", pane.tabs[..=index].iter().filter(same).count())
    }

    fn ask_restart(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, running)) = self.describe(tab, cx) else {
            return;
        };
        if !running {
            return self.restart(tab, cx);
        }
        let (this, tab) = (cx.entity(), tab.to_string());
        let text = format!("重启「{name}」？正在运行的任务会被中断。");
        crate::dialogs::confirm(text, window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.restart(&tab, cx));
        });
    }

    /// "folder · tab" and whether it is still running.
    fn describe(&self, tab: &str, cx: &App) -> Option<(String, bool)> {
        self.panes.iter().find_map(|p| {
            let index = p.tabs.iter().position(|t| t.id == tab)?;
            let folder = self.folder(&p.folder)?.title();
            let name = format!("{folder} · {}", Self::tab_title(p, index));
            Some((name, !p.tabs[index].view.read(cx).exited))
        })
    }

    fn folder_of(&self, tab: &str) -> Option<String> {
        let pane = self
            .panes
            .iter()
            .find(|p| p.tabs.iter().any(|t| t.id == tab));
        Some(pane?.folder.clone())
    }

    fn explore_tab(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder_of(tab) {
            self.explore(&folder, window, cx);
        }
    }

    fn copy_session(&mut self, tab: &str, _: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.panes.iter().flat_map(|p| &p.tabs);
        if let Some(id) = tabs
            .filter(|t| t.id == tab)
            .find_map(|t| t.session_id.clone())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(id));
            crate::toast::show("已复制会话 ID", cx);
        }
    }

    fn ask_close_tab(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(folder), Some((name, running))) = (self.folder_of(tab), self.describe(tab, cx))
        else {
            return;
        };
        let shell = self
            .panes
            .iter()
            .flat_map(|p| &p.tabs)
            .any(|t| t.id == tab && t.shell);
        let tab = tab.to_string();
        if shell || !running {
            return self.drop_tabs(&folder, |id| id != tab, window, cx);
        }
        let this = cx.entity();
        let text = format!("关闭「{name}」？Claude 会结束，对话记录还在，可以用 /resume 找回。");
        crate::dialogs::confirm(text, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                this.drop_tabs(&folder, |id| id != tab, window, cx)
            });
        });
    }

    fn ask_close_others(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folder_of(tab) else {
            return;
        };
        let tab = tab.to_string();
        let running = self.panes.iter().any(|p| {
            p.folder == folder
                && p.tabs
                    .iter()
                    .any(|t| t.id != tab && !t.view.read(cx).exited)
        });
        if !running {
            return self.drop_tabs(&folder, |id| id == tab, window, cx);
        }
        let this = cx.entity();
        let text = "关闭其他页签？里面正在运行的任务会结束。".to_string();
        crate::dialogs::confirm(text, window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                this.drop_tabs(&folder, |id| id == tab, window, cx)
            });
        });
    }

    fn chip(&self, pane: &Pane, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let tab = &pane.tabs[index];
        let active = index == pane.active;
        let unread = !active && tab.view.read(cx).output > tab.seen;
        let session = tab.session_id.clone();
        let (folder, id) = (pane.folder.clone(), tab.id.clone());
        let (this, key, close, middle) = (cx.weak_entity(), id.clone(), id.clone(), id.clone());
        div()
            .id(SharedString::from(format!("tab-{id}")))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .rounded_md()
            .text_xs()
            .cursor_pointer()
            .when(active, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
            .when(unread, |d| {
                d.child(div().size_2().rounded_full().bg(rgb(ACCENT)))
            })
            .child(Self::tab_title(pane, index))
            .child(
                div()
                    .id(SharedString::from(format!("x-{id}")))
                    .text_color(rgb(DIM))
                    .child("×")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.ask_close_tab(&close, window, cx)
                    })),
            )
            .when_some(session, |d, session| {
                d.tooltip(move |window, cx| {
                    Tooltip::new(format!("会话 {session}")).build(window, cx)
                })
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(pane) = this.pane_mut(&folder) {
                    pane.active = pane.tabs.iter().position(|t| t.id == id).unwrap_or(0);
                }
                this.activate(&folder, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.ask_close_tab(&middle, window, cx)),
            )
            .context_menu(move |menu, _, _| {
                let menu = item(menu, &this, "重启", &key, Self::ask_restart);
                let menu = item(menu, &this, "复制会话 ID", &key, Self::copy_session);
                let menu = item(menu, &this, "在资源管理器中打开", &key, Self::explore_tab);
                let menu = item(menu, &this, "关闭", &key, Self::ask_close_tab);
                item(menu, &this, "关闭其他页签", &key, Self::ask_close_others)
            })
            .into_any_element()
    }

    fn title_bar(&self, pane: &Pane, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = pane.folder.clone();
        let chips: Vec<_> = (0..pane.tabs.len())
            .map(|i| self.chip(pane, i, cx))
            .collect();
        let (this, key) = (cx.weak_entity(), folder.clone());
        let (drag, min, max, close) = (
            folder.clone(),
            folder.clone(),
            folder.clone(),
            folder.clone(),
        );
        let small = |name: &str| {
            Button::new(SharedString::from(format!("{name}-{folder}")))
                .ghost()
                .xsmall()
        };
        div()
            .id(SharedString::from(format!("title-{folder}")))
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(30.))
            .flex_none()
            .bg(rgb(0xffffff))
            .child(
                div()
                    .text_sm()
                    .mr_2()
                    .child(self.folder(&folder).map(Folder::title).unwrap_or_default()),
            )
            .children(chips)
            .child(small("new").label("+").dropdown_menu(move |menu, _, _| {
                let menu = item(menu, &this, "Claude 新会话", &key, Self::new_claude);
                item(menu, &this, "终端", &key, Self::new_shell)
            }))
            .child(div().flex_1())
            .child(
                small("min")
                    .label("–")
                    .tooltip("最小化（在左边点文件夹恢复）")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(pane) = this.pane_mut(&min) {
                            pane.minimized = true;
                        }
                        this.z.retain(|f| *f != min);
                        this.arrange();
                        match this.z.last().cloned() {
                            Some(top) => this.activate(&top, window, cx),
                            None => this.focus.focus(window, cx),
                        }
                        cx.notify();
                    })),
            )
            .child(
                small("max")
                    .label("□")
                    .selected(pane.maximized)
                    .tooltip("最大化/还原")
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.maximize(&max, window, cx)),
                    ),
            )
            .child(small("close").label("×").tooltip("关闭窗口").on_click(
                cx.listener(move |this, _, window, cx| this.ask_close_pane(&close, window, cx)),
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if event.click_count == 2 {
                        return this.maximize(&drag, window, cx);
                    }
                    this.drag = Some(Drag::Move {
                        folder: drag.clone(),
                        start: event.position,
                        rect: this.rect(&drag),
                    });
                }),
            )
    }

    fn maximize(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(folder) {
            pane.maximized = !pane.maximized;
        }
        self.activate(folder, window, cx);
    }

    fn grips(folder: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let edges: [(i8, i8); 8] = [
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (1, 1),
            (1, -1),
            (-1, 1),
        ];
        edges
            .into_iter()
            .map(|(x, y)| {
                let folder = folder.to_string();
                let grip = div().absolute();
                let grip = match x {
                    -1 => grip.left_0().w(px(5.)),
                    1 => grip.right_0().w(px(5.)),
                    _ => grip.left(px(10.)).right(px(10.)),
                };
                let grip = match y {
                    -1 => grip.top_0().h(px(4.)),
                    1 => grip.bottom_0().h(px(5.)),
                    _ => grip.top(px(10.)).bottom(px(10.)),
                };
                grip.cursor(match (x, y) {
                    (_, 0) => CursorStyle::ResizeLeftRight,
                    (0, _) => CursorStyle::ResizeUpDown,
                    _ if x == y => CursorStyle::ResizeUpLeftDownRight,
                    _ => CursorStyle::ResizeUpRightDownLeft,
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.drag = Some(Drag::Size {
                            folder: folder.clone(),
                            edges: (x, y),
                            start: event.position,
                            rect: this.rect(&folder),
                        });
                    }),
                )
                .into_any_element()
            })
            .collect()
    }

    fn panel(&self, pane: &Pane, cx: &mut Context<Self>) -> AnyElement {
        let folder = pane.folder.clone();
        let active = self.z.last() == Some(&folder);
        let view = pane.tabs.get(pane.active).map(|t| t.view.clone());
        let title = self.title_bar(pane, cx);
        let frame = div()
            .id(SharedString::from(format!("pane-{folder}")))
            .absolute()
            .occlude()
            .p(px(1.5));
        let frame = if pane.maximized {
            frame.left_0().top_0().size_full()
        } else {
            let [x, y, w, h] = self.rect(&folder).map(|v| v as f32);
            frame
                .left(relative(x))
                .top(relative(y))
                .w(relative(w))
                .h(relative(h))
        };
        let grips = if pane.maximized {
            Vec::new()
        } else {
            Self::grips(&folder, cx)
        };
        frame
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(rgb(crate::style::CANVAS))
                    .border_1()
                    .border_color(rgb(if active { ACCENT } else { LINE }))
                    .rounded_md()
                    .child(title)
                    .child(div().flex_1().min_h_0().children(view)),
            )
            .children(grips)
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                if this.z.last() != Some(&folder) {
                    this.activate(&folder, window, cx);
                }
            }))
            .into_any_element()
    }

    /// Follows a drag from the window itself: the panels occlude what is under
    /// them, so the root element would not hear moves made over one.
    fn drag_listener(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || moved.read(cx).drag.is_none() {
                        return;
                    }
                    moved.update(cx, |this, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.dragged(event.position, cx);
                        } else {
                            this.drag = None;
                        }
                    });
                });
                let released = this.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        released.update(cx, |this, _| this.drag = None);
                    }
                });
            },
        )
        .absolute()
    }

    fn desk(&mut self, cx: &mut Context<Self>) -> Div {
        // A tab brought to the front starts, unless it is still waiting its turn.
        let waiting: Vec<String> = self
            .panes
            .iter()
            .filter(|p| !p.minimized)
            .filter_map(|p| p.tabs.get(p.active))
            .filter(|t| t.view.read(cx).pending && !self.queue.contains(&t.id))
            .map(|t| t.id.clone())
            .collect();
        for id in waiting {
            self.start(&id, cx);
        }
        // What is on screen counts as read.
        for pane in self.panes.iter_mut().filter(|p| !p.minimized) {
            if let Some(tab) = pane.tabs.get_mut(pane.active) {
                tab.seen = tab.view.read(cx).output;
            }
        }
        let panels: Vec<_> = self
            .z
            .iter()
            .filter_map(|f| self.panes.iter().find(|p| p.folder == *f && !p.minimized))
            .map(|p| self.panel(p, cx))
            .collect();
        let this = cx.entity();
        let measure = canvas(
            move |bounds, _, cx| this.update(cx, |this, _| this.area = bounds),
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .p_1()
            .child(
                Button::new("tile")
                    .small()
                    .label("平铺")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tile();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("cascade")
                    .small()
                    .label("层叠")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cascade();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("auto")
                    .child(
                        Checkbox::new("auto-arrange")
                            .label("自动整理")
                            .checked(self.data.auto_arrange)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.data.auto_arrange = *on;
                                this.arrange();
                                cx.notify();
                            })),
                    )
                    .tooltip(|window, cx| {
                        Tooltip::new("打开、关闭或最小化窗口时自动平铺").build(window, cx)
                    }),
            );
        let empty = panels.is_empty();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(measure)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(rgb(DIM))
                                .child("在左边点一个文件夹，就在那里启动 Claude Code"),
                        )
                    })
                    .children(panels),
            )
    }
}

impl Render for Workbench {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let desk = self.desk(cx);
        let split = div()
            .id("split")
            .flex_none()
            .w(px(4.))
            .h_full()
            .bg(rgb(LINE))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = Some(Drag::Side)),
            );
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .text_color(rgb(crate::style::TEXT))
            .bg(rgb(crate::style::CANVAS))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                for path in paths.paths() {
                    this.add_path(path.clone(), window, cx);
                }
            }))
            .child(self.sidebar(cx))
            .child(split)
            .child(desk)
            .child(Self::drag_listener(cx))
    }
}
