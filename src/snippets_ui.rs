//! The side panel with command snippets and the active host's history.

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Terminals, new_id};
use crate::dialogs::{self, Kind};
use crate::snippets::{self, Snippet};

pub struct Side {
    history: bool,
    filter: Entity<InputState>,
    _watch: Subscription,
    /// Clicking a snippet sends it to every pane of the tab.
    all: bool,
}

impl Terminals {
    pub(super) fn toggle_snippets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side.take().is_none() {
            self.server = None;
            let filter = cx.new(|cx| InputState::new(window, cx).placeholder("搜索片段和历史"));
            let watch = cx.observe(&filter, |_, _, cx| cx.notify());
            self.side = Some(Side {
                history: false,
                all: false,
                filter,
                _watch: watch,
            });
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// The history key of the active tab.
    pub(super) fn history_key(&self) -> String {
        self.tabs
            .get(self.active)
            .and_then(|t| t.chain.last())
            .map_or_else(|| "local".into(), |h| h.id.clone())
    }

    fn send_command(
        &mut self,
        text: &str,
        run: bool,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(view) = tab.view().cloned() else {
            return;
        };
        let mut body = text.replace("\r\n", "\n").replace('\n', "\r");
        if run {
            body.push('\r');
        }
        // A broadcasting tab already repeats what one pane is sent.
        if all && !tab.broadcast {
            for pane in tab.panes.iter().filter(|p| p.view != view) {
                let bytes = body.clone().into_bytes();
                pane.view.update(cx, |v, cx| v.mirror(bytes, cx));
            }
        }
        view.update(cx, |view, cx| view.send_input(body.into_bytes(), cx));
        self.focus(window, cx);
        cx.notify();
    }

    /// Sends a snippet, asking for its placeholders first.
    fn send_snippet(
        &mut self,
        s: Snippet,
        run: bool,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names = snippets::placeholders(&s.command);
        if names.is_empty() {
            self.send_command(&s.command, run, all, window, cx);
            return;
        }
        let fields: Vec<(String, String, Kind)> = names
            .iter()
            .map(|(name, default)| (name.clone(), default.clone(), Kind::Text))
            .collect();
        let page = cx.entity().downgrade();
        dialogs::typed_form(
            "填写参数",
            &fields,
            window,
            cx,
            move |values, window, cx| {
                let text = snippets::fill(&s.command, |name, default| {
                    let index = names.iter().position(|(n, _)| n == name);
                    index.map_or_else(|| default.to_string(), |i| values[i].clone())
                });
                let page = page.clone();
                // After the dialog has closed, so the terminal keeps the focus.
                window.defer(cx, move |window, cx| {
                    let _ = page.update(cx, |this, cx| {
                        this.send_command(&text, run, all, window, cx)
                    });
                });
                true
            },
        );
    }

    pub(super) fn edit_snippet(
        &mut self,
        snippet: Snippet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fields = [
            ("名称", snippet.name.clone(), Kind::Text),
            ("分组", snippet.group.clone(), Kind::Text),
            (
                "命令（可写 {{名称}} 或 {{名称:默认值}}）",
                snippet.command.clone(),
                Kind::Lines,
            ),
            ("说明", snippet.description.clone(), Kind::Text),
            (
                "发送后按回车执行",
                if snippet.run { "是" } else { "否" }.into(),
                Kind::Check,
            ),
        ];
        let page = cx.entity().downgrade();
        dialogs::typed_form("命令片段", &fields, window, cx, move |v, _, cx| {
            if v[2].trim().is_empty() {
                return false;
            }
            let new = Snippet {
                id: snippet.id.clone(),
                name: v[0].clone(),
                group: v[1].clone(),
                command: v[2].clone(),
                description: v[3].clone(),
                run: v[4] == "是",
            };
            page.update(cx, |this, cx| {
                let mut list = snippets::snippets(&this.book);
                match list.iter_mut().find(|s| s.id == new.id) {
                    Some(old) => *old = new,
                    None => list.push(new),
                }
                snippets::set_snippets(&mut this.book, &list);
                this.save(cx);
            })
            .is_ok()
        });
    }

    fn delete_snippet(&mut self, s: Snippet, window: &mut Window, cx: &mut Context<Self>) {
        let name = if s.name.is_empty() {
            &s.command
        } else {
            &s.name
        };
        let page = cx.entity().downgrade();
        dialogs::confirm(
            format!("删除片段「{name}」？"),
            window,
            cx,
            move |_, cx| {
                let _ = page.update(cx, |this, cx| {
                    let mut list = snippets::snippets(&this.book);
                    list.retain(|x| x.id != s.id);
                    snippets::set_snippets(&mut this.book, &list);
                    this.save(cx);
                });
            },
        );
    }

    /// Removes one command from the history, or all of them.
    fn forget(&mut self, command: Option<&str>, cx: &mut Context<Self>) {
        let key = self.history_key();
        let mut list = snippets::history(&self.book, &key);
        list.retain(|c| command.is_some_and(|command| c != command));
        snippets::set_history(&mut self.book, &key, list);
        self.save(cx);
    }

    fn snippet_row(page: &Entity<Self>, index: usize, s: Snippet) -> AnyElement {
        let title = if s.name.is_empty() {
            s.command.clone()
        } else {
            s.name.clone()
        };
        let (click_page, menu_page, clicked) = (page.clone(), page.clone(), s.clone());
        div()
            .id(("snippet", index))
            .px_2()
            .py_1()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
            .child(div().text_sm().truncate().child(title))
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(rgb(crate::style::MUTED))
                    .child(s.command.replace('\n', " ⏎ ")),
            )
            .on_click(move |event, window, cx| {
                // A single click must not run anything on a server.
                if event.click_count() < 2 {
                    return;
                }
                click_page.update(cx, |this, cx| {
                    let all = this.side.as_ref().is_some_and(|s| s.all);
                    this.send_snippet(clicked.clone(), clicked.run, all, window, cx)
                });
            })
            .context_menu(move |mut menu, _, _| {
                type Action = fn(&mut Terminals, Snippet, &mut Window, &mut Context<Terminals>);
                let actions: [(&str, Action); 5] = [
                    ("发送并执行", |t, s, w, cx| {
                        t.send_snippet(s, true, false, w, cx)
                    }),
                    ("只插入不执行", |t, s, w, cx| {
                        t.send_snippet(s, false, false, w, cx)
                    }),
                    ("发到所有分屏并执行", |t, s, w, cx| {
                        t.send_snippet(s, true, true, w, cx)
                    }),
                    ("编辑…", Terminals::edit_snippet),
                    ("删除", Terminals::delete_snippet),
                ];
                for (label, action) in actions {
                    let (page, s) = (menu_page.clone(), s.clone());
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        page.update(cx, |this, cx| action(this, s.clone(), window, cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    fn history_row(page: &Entity<Self>, index: usize, command: String) -> AnyElement {
        let (click_page, menu_page, clicked) = (page.clone(), page.clone(), command.clone());
        div()
            .id(("history", index))
            .px_2()
            .py_1()
            .text_sm()
            .truncate()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
            .child(command.clone())
            .on_click(move |_, window, cx| {
                click_page.update(cx, |this, cx| {
                    this.send_command(&clicked, false, false, window, cx)
                });
            })
            .context_menu(move |mut menu, _, _| {
                type Action = fn(&mut Terminals, &str, &mut Window, &mut Context<Terminals>);
                let actions: [(&str, Action); 5] = [
                    ("插入到终端", |t, c, w, cx| {
                        t.send_command(c, false, false, w, cx)
                    }),
                    ("执行", |t, c, w, cx| {
                        t.send_command(c, true, false, w, cx)
                    }),
                    ("存为片段…", |t, c, w, cx| {
                        let snippet = Snippet {
                            id: new_id(),
                            command: c.into(),
                            run: true,
                            ..Default::default()
                        };
                        t.edit_snippet(snippet, w, cx)
                    }),
                    ("复制", |_, c, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(c.into()))
                    }),
                    ("从历史中删除", |t, c, _, cx| t.forget(Some(c), cx)),
                ];
                for (label, action) in actions {
                    let (page, command) = (menu_page.clone(), command.clone());
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        page.update(cx, |this, cx| action(this, &command, window, cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    pub(super) fn side_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let side = self.side.as_ref()?;
        let page = cx.entity();
        let query = side.filter.read(cx).value().trim().to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&query);
        let history = side.history;
        let mut rows: Vec<AnyElement> = Vec::new();
        if history {
            let list = snippets::history(&self.book, &self.history_key());
            for (index, command) in list.into_iter().rev().enumerate() {
                if matches(&command) {
                    rows.push(Self::history_row(&page, index, command));
                }
            }
        } else {
            let mut list = snippets::snippets(&self.book);
            list.retain(|s| {
                [&s.name, &s.command, &s.group, &s.description]
                    .iter()
                    .any(|t| matches(t))
            });
            list.sort_by(|a, b| a.group.cmp(&b.group));
            let mut group = String::new();
            for (index, s) in list.into_iter().enumerate() {
                if s.group != group {
                    group = s.group.clone();
                    let header = div()
                        .px_2()
                        .pt_2()
                        .text_xs()
                        .text_color(rgb(crate::style::MUTED));
                    rows.push(header.child(group.clone()).into_any_element());
                }
                rows.push(Self::snippet_row(&page, index, s));
            }
        }
        let tab = |label: &'static str, value: bool, cx: &mut Context<Self>| {
            div()
                .id(label)
                .px_2()
                .py_1()
                .text_sm()
                .cursor_pointer()
                .when(history == value, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(side) = &mut this.side {
                        side.history = value;
                        cx.notify();
                    }
                }))
        };
        let tabs = div()
            .flex()
            .child(tab("片段", false, cx))
            .child(tab("历史", true, cx));
        let bottom = if history {
            Button::new("clear-history")
                .label("清空历史")
                .w_full()
                .on_click(cx.listener(|_, _, window, cx| {
                    let page = cx.entity().downgrade();
                    let question = "清空这台主机的命令历史吗？".to_string();
                    dialogs::confirm(question, window, cx, move |_, cx| {
                        let _ = page.update(cx, |this, cx| this.forget(None, cx));
                    });
                }))
        } else {
            // Starts from the terminal's selection, when there is one.
            Button::new("new-snippet")
                .label("新建片段")
                .w_full()
                .on_click(cx.listener(|this, _, window, cx| {
                    let command = this
                        .tabs
                        .get(this.active)
                        .and_then(|t| t.view()?.read(cx).selection());
                    let snippet = Snippet {
                        id: new_id(),
                        command: command.unwrap_or_default().trim().into(),
                        run: true,
                        ..Default::default()
                    };
                    this.edit_snippet(snippet, window, cx);
                }))
        };
        Some(
            div()
                .w(px(180.))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .bg(rgb(0xffffff))
                .child(tabs)
                .child(div().p_1().child(Input::new(&side.filter)))
                .child(
                    div()
                        .id("side-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(rows),
                )
                .when(!history, |d| {
                    let all = Checkbox::new("all-panes")
                        .label("发到所有分屏")
                        .checked(side.all)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(side) = &mut this.side {
                                side.all = *checked;
                                cx.notify();
                            }
                        }));
                    d.child(div().px_2().text_sm().child(all))
                })
                .child(div().p_1().child(bottom)),
        )
    }
}
