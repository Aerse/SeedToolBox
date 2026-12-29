//! The collection tree and the history.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ApiView;
use super::actions::Action;
use crate::api::model::Folder;

/// A folder or request being dragged.
#[derive(Clone)]
struct Dragged {
    id: String,
    label: String,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().bg(rgb(0x888888)).child(self.label.clone())
    }
}

/// One visible line of the tree.
struct Line {
    depth: usize,
    id: String,
    label: String,
    kind: Kind,
}

#[derive(Clone, PartialEq)]
enum Kind {
    Folder {
        open: bool,
        top: bool,
    },
    Request,
    /// The index under its request.
    Example(usize),
}

impl ApiView {
    fn lines(&self, folders: &[Folder], depth: usize, filter: &str, out: &mut Vec<Line>) {
        for f in folders {
            let open = !filter.is_empty() || !self.closed.contains(&f.id);
            let start = out.len();
            out.push(Line {
                depth,
                id: f.id.clone(),
                label: f.name.clone(),
                kind: Kind::Folder {
                    open,
                    top: depth == 0,
                },
            });
            if !open {
                continue;
            }
            self.lines(&f.folders, depth + 1, filter, out);
            for r in &f.requests {
                let matches =
                    r.name.to_lowercase().contains(filter) || r.url.to_lowercase().contains(filter);
                if !matches {
                    continue;
                }
                out.push(Line {
                    depth: depth + 1,
                    id: r.id.clone(),
                    label: format!("{} {}", r.method, r.name),
                    kind: Kind::Request,
                });
                out.extend(r.examples.iter().enumerate().map(|(i, e)| Line {
                    depth: depth + 2,
                    id: r.id.clone(),
                    label: format!("示例 {}", e.name),
                    kind: Kind::Example(i),
                }));
            }
            // A folder with nothing matching is left out while filtering.
            if !filter.is_empty()
                && out.len() == start + 1
                && !f.name.to_lowercase().contains(filter)
            {
                out.pop();
            }
        }
    }

    fn tree_line(&self, n: usize, line: Line, cx: &mut Context<Self>) -> AnyElement {
        let Line {
            depth,
            id,
            label,
            kind,
        } = line;
        let label = match kind {
            Kind::Folder { open, .. } => format!("{} {label}", if open { "▾" } else { "▸" }),
            _ => label,
        };
        let view = cx.entity();
        let dragged = Dragged {
            id: id.clone(),
            label: label.clone(),
        };
        let target = id.clone();
        let (menu_id, menu_kind) = (id.clone(), kind.clone());
        div()
            .id(("line", n))
            .pl(px(4. + depth as f32 * 12.))
            .py_0p5()
            .cursor_pointer()
            .overflow_hidden()
            .whitespace_nowrap()
            .hover(|s| s.opacity(0.7))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| match kind {
                Kind::Folder { .. } => {
                    if !this.closed.remove(&id) {
                        this.closed.insert(id.clone());
                    }
                    cx.notify();
                }
                Kind::Request => this.open_request(&id, window, cx),
                Kind::Example(i) => this.open_example(&id, i, window, cx),
            }))
            .on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
            .on_drop(
                cx.listener(move |this, d: &Dragged, _, cx| this.move_item(&d.id, &target, cx)),
            )
            .context_menu(move |mut menu, _, _| {
                let entries: &[(&str, Action)] = match menu_kind {
                    Kind::Folder { top: true, .. } => &[
                        ("新建请求", Action::NewRequest),
                        ("新建文件夹", Action::NewFolder),
                        ("运行…", Action::Run),
                        ("集合设置（认证、脚本、变量）…", Action::Settings),
                        ("重命名…", Action::Rename),
                        ("复制一份", Action::Copy),
                        ("导出为 Postman v2.1…", Action::Export),
                        ("删除", Action::Delete),
                    ],
                    Kind::Folder { .. } => &[
                        ("新建请求", Action::NewRequest),
                        ("新建文件夹", Action::NewFolder),
                        ("运行…", Action::Run),
                        ("文件夹设置（认证、脚本）…", Action::Settings),
                        ("重命名…", Action::Rename),
                        ("删除", Action::Delete),
                    ],
                    Kind::Request => &[
                        ("打开", Action::Open),
                        ("重命名…", Action::Rename),
                        ("复制一份", Action::Copy),
                        ("删除", Action::Delete),
                    ],
                    Kind::Example(i) => {
                        let (view, id) = (view.clone(), menu_id.clone());
                        return menu.item(PopupMenuItem::new("删除示例").on_click(
                            move |_, _, cx| {
                                view.update(cx, |this, cx| this.delete_example(&id, i, cx))
                            },
                        ));
                    }
                };
                for &(name, action) in entries {
                    let (view, id) = (view.clone(), menu_id.clone());
                    menu = menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                        let id = id.clone();
                        let view = view.clone();
                        // Run after the menu has closed, so dialogs keep the focus.
                        window.defer(cx, move |window, cx| {
                            view.update(cx, |this, cx| this.act(action, &id, window, cx))
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }

    fn collections_tab(&self, cx: &mut Context<Self>) -> Div {
        let filter = self.filter.read(cx).value().to_lowercase();
        let mut lines = Vec::new();
        self.lines(&self.data.collections, 0, &filter, &mut lines);
        let empty = self.data.collections.is_empty();
        let rows: Vec<AnyElement> = lines
            .into_iter()
            .enumerate()
            .map(|(n, line)| self.tree_line(n, line, cx))
            .collect();
        let view = cx.entity();
        let import = view.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(Button::new("new").small().label("新建 ▾").dropdown_menu(
                        move |menu, _, _| {
                            let (a, b) = (view.clone(), view.clone());
                            menu.item(PopupMenuItem::new("新建请求").on_click(
                                move |_, window, cx| {
                                    a.update(cx, |this, cx| {
                                        this.new_tab(String::new(), Default::default(), window, cx)
                                    })
                                },
                            ))
                            .item(
                                PopupMenuItem::new("新建集合").on_click(move |_, window, cx| {
                                    b.update(cx, |this, cx| this.new_collection(window, cx))
                                }),
                            )
                        },
                    ))
                    .child(Button::new("import").small().label("导入 ▾").dropdown_menu(
                        move |menu, _, _| {
                            let (a, b) = (import.clone(), import.clone());
                            menu.item(PopupMenuItem::new("Postman 集合或环境文件…").on_click(
                                move |_, window, cx| {
                                    a.update(cx, |this, cx| this.import_files(window, cx))
                                },
                            ))
                            .item(
                                PopupMenuItem::new("cURL 命令…").on_click(move |_, window, cx| {
                                    let b = b.clone();
                                    window.defer(cx, move |window, cx| {
                                        b.update(cx, |this, cx| this.import_curl(window, cx))
                                    });
                                }),
                            )
                        },
                    )),
            )
            .child(Input::new(&self.filter))
            .child(
                div()
                    .id("tree")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(empty, |d| d.child("还没有集合，点「新建」或「导入」"))
                    .children(rows),
            )
    }

    fn history_tab(&self, cx: &mut Context<Self>) -> Div {
        let entries = self.data.history.iter().enumerate().rev().map(|(i, h)| {
            let status = if h.status == 0 {
                "失败".to_string()
            } else {
                h.status.to_string()
            };
            let what = if h.request.url.is_empty() {
                &h.request.name
            } else {
                &h.request.url
            };
            div()
                .id(("history", i))
                .py_0p5()
                .px_1()
                .cursor_pointer()
                .hover(|s| s.opacity(0.7))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(format!("{} {what}", h.request.method)),
                )
                .child(
                    div()
                        .text_color(rgb(0x888888))
                        .child(format!("{status} · {} ms · {}", h.milliseconds, h.time)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let mut draft = this.data.history[i].request.clone();
                    draft.id = crate::api::model::new_id();
                    draft.examples.clear();
                    this.new_tab(String::new(), draft, window, cx);
                }))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div().child(
                    Button::new("clear")
                        .small()
                        .label("清空")
                        .on_click(cx.listener(|_, _, window, cx| {
                            let view = cx.entity();
                            crate::dialogs::confirm(
                                "清空全部请求历史？".into(),
                                window,
                                cx,
                                move |_, cx| {
                                    view.update(cx, |this, cx| {
                                        this.data.history.clear();
                                        this.persist();
                                        cx.notify();
                                    })
                                },
                            );
                        })),
                ),
            )
            .child(
                div()
                    .id("history-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(entries),
            )
    }

    pub(super) fn sidebar(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let history = self.show_history;
        let pick = |id: &'static str, label: &'static str, value: bool| {
            Button::new(id)
                .small()
                .label(label)
                .when(history == value, |b| b.primary())
        };
        div()
            .when(narrow, |d| d.flex_1().min_w_0())
            .when(!narrow, |d| {
                d.w(px(self.data.sidebar_width.clamp(180., 500.) as f32))
            })
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(pick("show-tree", "集合", false).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.show_history = false;
                            cx.notify();
                        },
                    )))
                    .child(pick("show-history", "历史", true).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.show_history = true;
                            cx.notify();
                        },
                    ))),
            )
            .child(if history {
                self.history_tab(cx)
            } else {
                self.collections_tab(cx)
            })
    }
}
