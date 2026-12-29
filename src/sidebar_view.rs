//! Drawing the host list.

use super::*;

impl Terminals {
    fn row(id: impl Into<ElementId>, depth: usize) -> Stateful<Div> {
        div()
            .id(id)
            .pl(px(6. + 10. * depth as f32))
            .pr_1()
            .py_1()
            .rounded_md()
            .text_sm()
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_1()
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
    }

    fn folder_row(
        &self,
        index: usize,
        path: &str,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = !self.collapsed.contains(path);
        let local = path == LOCAL;
        let name = if local { "本地终端" } else { leaf(path) }.to_string();
        let (key, menu_path, page) = (path.to_string(), path.to_string(), cx.entity());
        let target = path.to_string();
        let row = Self::row(("group", index), depth)
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(crate::style::MUTED))
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(div().truncate().child(name))
            .when(!local, |d| {
                let under = format!("{path}/");
                let count = (self.book.hosts.iter())
                    .filter(|h| h.group == path || h.group.starts_with(&under))
                    .count();
                d.when(count > 0, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_color(rgb(crate::style::MUTED))
                            .child(count.to_string()),
                    )
                })
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&key, cx)));
        if local {
            return row.into_any_element();
        }
        row.on_drag(Dragged::Group(path.to_string()), |d, _, _, cx| {
            cx.new(|_| d.clone())
        })
        .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
            cx.stop_propagation();
            this.drop_on(d, &target, None, cx)
        }))
        .context_menu(move |menu, _, _| {
            let (a, b, c, d, e) = (
                menu_path.clone(),
                menu_path.clone(),
                menu_path.clone(),
                menu_path.clone(),
                menu_path.clone(),
            );
            let menu = item(menu, &page, "在这里新建主机…", move |t, w, cx| {
                t.pending_group = Some(a.clone());
                t.edit(None, w, cx);
            });
            let menu = item(menu, &page, "新建子分组…", move |t, w, cx| {
                t.new_group(b.clone(), w, cx)
            });
            let menu = item(menu, &page, "全部连接", move |t, w, cx| {
                t.connect_group(&c, w, cx)
            });
            let menu = item(menu, &page, "重命名…", move |t, w, cx| {
                t.rename_group(d.clone(), w, cx)
            });
            item(menu, &page, "删除分组", move |t, w, cx| {
                t.delete_group(e.clone(), w, cx)
            })
        })
        .into_any_element()
    }

    fn shell_row(&self, index: usize, default: &str, cx: &mut Context<Self>) -> AnyElement {
        let shell = &shells::ALL[index];
        let (id, page) = (shell.id, cx.entity());
        Self::row(("shell", index), 1)
            .child(div().truncate().child(shell.name))
            .when(shell.id == default, |d| {
                d.child(div().flex_none().text_color(rgb(0x2ecc71)).child("•"))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.open_shell(id, window, cx)))
            .context_menu(move |menu, _, _| {
                let menu = item(menu, &page, "打开", move |t, w, cx| {
                    t.open_shell(id, w, cx)
                });
                item(menu, &page, "设为默认", move |t, _, cx| {
                    t.set_default_shell(id, cx)
                })
            })
            .into_any_element()
    }

    fn tree_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_host.clone() else {
            return;
        };
        match event.keystroke.key.as_str() {
            "enter" => self.connect(&id, window, cx),
            "delete" => self.remove(id, window, cx),
            "f2" => self.edit(Some(id), window, cx),
            _ => {}
        }
    }

    fn host_row(
        &self,
        index: usize,
        host: &Host,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ssh = host.is_ssh();
        let (id, menu_id, page) = (host.id.clone(), host.id.clone(), cx.entity());
        let (target_id, group) = (host.id.clone(), host.group.clone());
        let drag = Dragged::Host(host.id.clone(), host.title().to_string());
        let mut hint = format!("{}@{}:{}", host.user, host.host, host.port);
        if let Some(jump) = self.book.host(&host.jump_host_id) {
            hint += &format!("\n经跳板机 {}", jump.title());
        }
        let text = |key: &str| host.extra.get(key).and_then(|v| v.as_str());
        if let Some(at) = text("LastConnected").and_then(|at| at.get(..16)) {
            hint += &format!("\n上次连接 {}", at.replace('T', " "));
        }
        if let Some(notes) = text("Notes").filter(|n| !n.is_empty()) {
            hint += &format!("\n{notes}");
        }
        let online = self.tabs.iter().any(|t| {
            t.chain.last().is_some_and(|h| h.id == host.id)
                && t.panes.iter().any(|p| p.view.read(cx).connected())
        });
        let selected = self.selected_host.as_deref() == Some(host.id.as_str());
        Self::row(("host", index), depth)
            .when(selected, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
            .children(
                host.color()
                    .map(|c| div().flex_none().size_2().rounded_full().bg(rgb(c))),
            )
            .child(div().truncate().child(host.title().to_string()))
            .when(online, |d| {
                d.child(div().flex_none().text_color(rgb(0x2ecc71)).child("●"))
            })
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                window.focus(&this.tree_focus, cx);
                this.selected_host = Some(id.clone());
                cx.notify();
                if event.click_count() == 2 {
                    this.connect(&id, window, cx)
                }
            }))
            .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
            .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
                cx.stop_propagation();
                this.drop_on(d, &group, Some(&target_id), cx)
            }))
            .context_menu(move |menu, _, _| {
                let id = || menu_id.clone();
                let (a, b, c, d) = (id(), id(), id(), id());
                let mut menu = item(menu, &page, "连接", move |t, w, cx| t.connect(&a, w, cx));
                if ssh {
                    let files = id();
                    menu = item(menu, &page, "连接并打开 SFTP", move |t, w, cx| {
                        t.connect(&files, w, cx);
                        t.toggle_files(w, cx);
                    });
                    let monitor = id();
                    menu = item(menu, &page, "连接并打开监控", move |t, w, cx| {
                        t.connect(&monitor, w, cx);
                        t.open_server(false, w, cx);
                    });
                }
                let menu = item(menu, &page, "编辑…", move |t, w, cx| {
                    t.edit(Some(b.clone()), w, cx)
                });
                let mut menu = item(menu, &page, "复制一份", move |t, _, cx| {
                    t.duplicate(&c, cx)
                });
                if ssh {
                    let (tunnels, copy, system) = (id(), id(), id());
                    menu = item(menu, &page, "端口转发…", move |t, w, cx| {
                        t.show_tunnels(tunnels.clone(), w, cx)
                    });
                    menu = item(menu, &page, "复制 ssh 命令", move |t, _, cx| {
                        t.copy_ssh(&copy, cx)
                    });
                    menu = item(
                        menu,
                        &page,
                        "在系统终端中打开 ssh",
                        move |t, w, cx| t.open_system_ssh(&system, w, cx),
                    );
                }
                item(menu, &page, "删除", move |t, w, cx| {
                    t.remove(d.clone(), w, cx)
                })
            })
            .into_any_element()
    }

    fn rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut rows = Vec::new();
        if !query.is_empty() {
            for (index, host) in self.book.hosts.iter().enumerate() {
                if matches(host, &query) {
                    rows.push(self.host_row(index, host, 0, cx));
                }
            }
            if rows.is_empty() {
                rows.push(note("没有匹配的主机"));
            }
            return rows;
        }
        rows.push(self.folder_row(0, LOCAL, 0, cx));
        if !self.collapsed.contains(LOCAL) {
            let default = shells::get(&self.options().default_shell).id;
            for index in 0..shells::ALL.len() {
                rows.push(self.shell_row(index, default, cx));
            }
        }
        let groups = self.all_groups();
        self.tree("", 0, &groups, &mut rows, cx);
        if self.book.hosts.is_empty() {
            rows.push(note("还没有主机，可以新建或导入"));
        }
        rows
    }

    /// The folders of `parent`, then its hosts.
    fn tree(
        &self,
        parent_path: &str,
        depth: usize,
        groups: &[String],
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for (index, path) in groups.iter().enumerate() {
            if parent(path) == parent_path {
                rows.push(self.folder_row(index + 1, path, depth, cx));
                if !self.collapsed.contains(path) {
                    self.tree(path, depth + 1, groups, rows, cx);
                }
            }
        }
        for (index, host) in self.book.hosts.iter().enumerate() {
            if host.group.trim_matches('/') == parent_path {
                rows.push(self.host_row(index, host, depth, cx));
            }
        }
    }

    pub(in super::super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = cx.entity();
        let rows = self.rows(cx);
        let buttons = div()
            .p_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                Button::new("new-host")
                    .label("新建主机")
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| this.edit(None, window, cx))),
            )
            .child(
                Button::new("more-hosts")
                    .label("分组 / 导入")
                    .w_full()
                    .dropdown_menu(move |menu, _, _| {
                        let menu = item(menu, &page, "新建分组…", |t, w, cx| {
                            t.new_group(String::new(), w, cx)
                        });
                        Terminals::import_menu(menu.separator(), &page)
                    }),
            );
        div()
            .w(px(128.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .child(div().p_1().child(Input::new(&self.search)))
            .child(
                div()
                    .id("hosts")
                    .track_focus(&self.tree_focus)
                    .on_key_down(cx.listener(Self::tree_key))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    // Dropping on the empty part moves to the top level.
                    .on_drop(cx.listener(|this, d: &Dragged, _, cx| this.drop_on(d, "", None, cx))),
            )
            .child(buttons)
    }
}

fn note(text: &'static str) -> AnyElement {
    div()
        .p_2()
        .text_xs()
        .text_color(rgb(crate::style::MUTED))
        .child(text)
        .into_any_element()
}

pub(super) fn matches(host: &Host, query: &str) -> bool {
    let notes = host.extra.get("Notes").and_then(Value::as_str);
    [&host.name, &host.host, &host.user, &host.group]
        .into_iter()
        .map(String::as_str)
        .chain(notes)
        .any(|text| text.to_lowercase().contains(query))
}
