//! The "端口转发" dialog: a host's rules, with start and stop for its open session.

use gpui_kit::component::WindowExt;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Terminals, new_id};
use crate::dialogs::{self, Kind};
use crate::ssh;
use crate::terminal::TerminalView;
use crate::tunnel::{self, Spec};

impl Terminals {
    fn specs(&self, host: &str) -> Vec<Spec> {
        self.book.host(host).map(tunnel::specs).unwrap_or_default()
    }

    /// A connected terminal of a host: the one running rules, else the focused one first.
    fn session_view(&self, host: &str, cx: &App) -> Option<Entity<TerminalView>> {
        let tabs = self.tabs.get(self.active).into_iter().chain(&self.tabs);
        let views: Vec<_> = tabs
            .filter(|t| t.chain.last().is_some_and(|h| h.id == host))
            .flat_map(|t| t.view().into_iter().chain(t.panes.iter().map(|p| &p.view)))
            .filter(|v| v.read(cx).connected())
            .collect();
        let running = views.iter().find(|v| !v.read(cx).tunnels.is_empty());
        running.or(views.first()).map(|v| (*v).clone())
    }

    pub(super) fn send_tunnel(&mut self, host: &str, message: ssh::Input, cx: &mut Context<Self>) {
        if let Some(view) = self.session_view(host, cx) {
            view.update(cx, |view, _| view.tunnel(message));
        }
    }

    /// Replaces the rule with `id`, or appends; None removes it. A running rule is stopped.
    fn set_spec(&mut self, host: &str, id: &str, spec: Option<Spec>, cx: &mut Context<Self>) {
        let mut specs = self.specs(host);
        let at = specs.iter().position(|s| s.id == id);
        match (at, spec) {
            (Some(at), Some(spec)) => specs[at] = spec,
            (Some(at), None) => drop(specs.remove(at)),
            (None, Some(spec)) => specs.push(spec),
            (None, None) => return,
        }
        self.send_tunnel(host, ssh::Input::StopTunnel(id.to_string()), cx);
        if let Some(entry) = self.book.hosts.iter_mut().find(|h| h.id == host)
            && let Ok(value) = serde_json::to_value(specs)
        {
            entry.extra.insert("Tunnels".into(), value);
            self.save(cx);
        }
    }

    fn edit_spec(&mut self, host: String, spec: Spec, window: &mut Window, cx: &mut Context<Self>) {
        let fields = [
            (
                "类型（L 本地 / R 远程 / D SOCKS）",
                spec.kind.clone(),
                Kind::Text,
            ),
            ("名称", spec.name.clone(), Kind::Text),
            (
                "监听地址（远程转发时在服务器上）",
                spec.bind_host.clone(),
                Kind::Text,
            ),
            ("监听端口", spec.bind_port.to_string(), Kind::Text),
            ("目标地址（D 不需要）", spec.target_host.clone(), Kind::Text),
            (
                "目标端口（D 不需要）",
                spec.target_port.to_string(),
                Kind::Text,
            ),
            (
                "随连接启动",
                if spec.auto_start { "是" } else { "否" }.into(),
                Kind::Check,
            ),
        ];
        let page = cx.entity().downgrade();
        dialogs::typed_form("端口转发", &fields, window, cx, move |v, _, cx| {
            let kind = v[0].to_uppercase();
            let port = |text: &str| text.parse::<u16>().ok().filter(|p| *p > 0);
            let target_port = port(&v[5]).or((kind == "D").then_some(spec.target_port));
            let (true, Some(bind_port), Some(target_port)) = (
                ["L", "R", "D"].contains(&kind.as_str()),
                port(&v[3]),
                target_port,
            ) else {
                return false;
            };
            if v[2].is_empty() || kind != "D" && v[4].is_empty() {
                return false;
            }
            let new = Spec {
                id: spec.id.clone(),
                name: v[1].clone(),
                kind,
                bind_host: v[2].clone(),
                bind_port,
                target_host: v[4].clone(),
                target_port,
                auto_start: v[6] == "是",
            };
            page.update(cx, |this, cx| this.set_spec(&host, &spec.id, Some(new), cx))
                .is_ok()
        });
    }

    fn tunnel_row(
        page: &Entity<Self>,
        host: &str,
        index: usize,
        spec: Spec,
        running: bool,
        connected: bool,
    ) -> Div {
        let name = if spec.name.is_empty() {
            spec.describe()
        } else {
            format!("{}：{}", spec.name, spec.describe())
        };
        let state = match (running, spec.auto_start) {
            (true, _) => "运行中",
            (false, true) => "已停止 · 随连接启动",
            (false, false) => "已停止",
        };
        let (toggle_page, edit_page, remove_page) = (page.clone(), page.clone(), page.clone());
        let (toggle_host, edit_host, remove_host) =
            (host.to_string(), host.to_string(), host.to_string());
        let (toggle_spec, edit_spec, id) = (spec.clone(), spec.clone(), spec.id);
        div().mb_2().child(div().text_sm().child(name)).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(if running {
                            rgb(0x4ec94e)
                        } else {
                            rgb(crate::style::MUTED)
                        })
                        .child(state),
                )
                .children(connected.then(|| {
                    Button::new(("toggle", index))
                        .label(if running { "停止" } else { "启动" })
                        .on_click(move |_, _, cx| {
                            let message = if running {
                                ssh::Input::StopTunnel(toggle_spec.id.clone())
                            } else {
                                ssh::Input::StartTunnel(toggle_spec.clone())
                            };
                            toggle_page.update(cx, |this, cx| {
                                this.send_tunnel(&toggle_host, message, cx);
                            });
                        })
                }))
                .child(
                    Button::new(("edit", index))
                        .label("编辑")
                        .on_click(move |_, window, cx| {
                            edit_page.update(cx, |this, cx| {
                                this.edit_spec(edit_host.clone(), edit_spec.clone(), window, cx);
                            });
                        }),
                )
                .child(
                    Button::new(("remove", index))
                        .label("删除")
                        .on_click(move |_, _, cx| {
                            remove_page.update(cx, |this, cx| {
                                this.set_spec(&remove_host, &id, None, cx);
                            });
                        }),
                ),
        )
    }

    pub(super) fn show_tunnels(
        &mut self,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let this = page.read(cx);
            let view = this.session_view(&host, cx);
            let connected = view.is_some();
            let running = view.map(|v| v.read(cx).tunnels.clone()).unwrap_or_default();
            let rows: Vec<Div> = this
                .specs(&host)
                .into_iter()
                .enumerate()
                .map(|(index, spec)| {
                    let on = running.contains(&spec.id);
                    Self::tunnel_row(&page, &host, index, spec, on, connected)
                })
                .collect();
            let (add_page, add_host) = (page.clone(), host.clone());
            dialog
                .title("端口转发")
                .w(px(440.))
                .child(
                    div()
                        .id("tunnels")
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .child(
                    Button::new("add-tunnel")
                        .label("添加…")
                        .on_click(move |_, window, cx| {
                            let spec = Spec {
                                id: new_id(),
                                ..Default::default()
                            };
                            add_page.update(cx, |this, cx| {
                                this.edit_spec(add_host.clone(), spec, window, cx);
                            });
                        }),
                )
        });
    }
}
