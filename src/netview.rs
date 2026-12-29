//! The 端口/网络 tool.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::netlog::Log;
use crate::netportsview::PortsView;
use crate::{netadapters, netcalc, nethttp, netjobs};

const TABS: [&str; 7] = [
    "端口占用",
    "网卡与 IP",
    "Ping/端口",
    "DNS 查询",
    "端口扫描",
    "子网计算",
    "HTTP 请求",
];
const KINDS: [&str; 7] = ["A/AAAA", "MX", "TXT", "CNAME", "NS", "SOA", "PTR"];
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

type Field = Entity<InputState>;
type Area = Entity<TextareaState>;

pub struct NetView {
    tab: usize,
    ports: Entity<PortsView>,

    adapters: Area,
    adapters_loaded: bool,

    ping_host: Field,
    ping_count: Field,
    ping_port: Field,
    ping_log: Log,

    dns_name: Field,
    dns_server: Field,
    dns_kind: &'static str,
    dns_log: Log,

    scan_host: Field,
    scan_ports: Field,
    scan_timeout: Field,
    scan_stop: Arc<AtomicBool>,
    scan_log: Log,

    subnet: Field,
    subnet_result: Area,

    method: Field,
    url: Field,
    headers: Area,
    body: Area,
    response: Area,
    http_status: (String, bool),
    http_job: Option<tokio::task::AbortHandle>,
    http_serial: u64,
}

fn field(value: &str, window: &mut Window, cx: &mut Context<NetView>) -> Field {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_value(value.to_string(), window, cx);
        state
    })
}

fn area(value: &str, window: &mut Window, cx: &mut Context<NetView>) -> Area {
    cx.new(|cx| {
        let mut state = TextareaState::new(window, cx).soft_wrap(true);
        state.set_value(value.to_string(), window, cx);
        state
    })
}

fn set(area: &Area, text: String, window: &mut Window, cx: &mut App) {
    area.update(cx, |state, cx| state.set_value(text, window, cx));
}

fn on_enter(
    input: &Field,
    window: &mut Window,
    cx: &mut Context<NetView>,
    action: fn(&mut NetView, &mut Window, &mut Context<NetView>),
) {
    cx.subscribe_in(input, window, move |this, _, event, window, cx| {
        if let InputEvent::PressEnter { .. } = event {
            action(this, window, cx);
        }
    })
    .detach();
}

fn wrap() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn labelled(label: &'static str, width: f32, input: &Field) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(label)
        .child(div().w(px(width)).child(Input::new(input)))
}

fn button(id: &'static str, label: &'static str) -> Button {
    Button::new(id).label(label)
}

fn copy(id: &'static str, label: &'static str, text: impl Fn(&App) -> String + 'static) -> Button {
    button(id, label).on_click(move |_, _, cx| {
        let text = text(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    })
}

fn column() -> Div {
    div().size_full().flex().flex_col().gap_2()
}

impl NetView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ports = cx.new(|cx| PortsView::new(window, cx));
        let ping_host = field("baidu.com", window, cx);
        let dns_name = field("baidu.com", window, cx);
        let url = field("https://httpbin.org/get", window, cx);
        let subnet = field("192.168.1.10/24", window, cx);
        on_enter(&ping_host, window, cx, |this, _, cx| this.ping(cx));
        on_enter(&dns_name, window, cx, |this, _, cx| this.query(cx));
        on_enter(&url, window, cx, |this, window, cx| this.send(window, cx));
        cx.subscribe_in(&subnet, window, |this, _, event, window, cx| {
            if let InputEvent::Change = event {
                this.calculate(window, cx);
            }
        })
        .detach();
        let calculated = netcalc::subnet("192.168.1.10/24").unwrap_or_default();
        Self {
            tab: 0,
            ports,
            adapters: area("", window, cx),
            adapters_loaded: false,
            ping_host,
            ping_count: field("4", window, cx),
            ping_port: field("443", window, cx),
            ping_log: Log::default(),
            dns_name,
            dns_server: cx.new(|cx| InputState::new(window, cx).placeholder("系统 DNS")),
            dns_kind: KINDS[0],
            dns_log: Log::default(),
            scan_host: field("127.0.0.1", window, cx),
            scan_ports: field("1-1024", window, cx),
            scan_timeout: field("800", window, cx),
            scan_stop: Default::default(),
            scan_log: Log::default(),
            subnet,
            subnet_result: area(&calculated, window, cx),
            method: field("GET", window, cx),
            url,
            headers: area("User-Agent: SeedToolBox\nAccept: */*", window, cx),
            body: area("", window, cx),
            response: area("", window, cx),
            http_status: Default::default(),
            http_job: None,
            http_serial: 0,
        }
    }

    fn text(field: &Field, cx: &App) -> String {
        field.read(cx).value().trim().to_string()
    }

    fn calculate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = Self::text(&self.subnet, cx);
        let text = netcalc::subnet(&input).unwrap_or_else(str::to_string);
        set(&self.subnet_result, text, window, cx);
    }

    fn load_adapters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adapters_loaded = true;
        cx.spawn_in(window, async move |this, cx| {
            let text = cx
                .background_executor()
                .spawn(async { netadapters::report() })
                .await;
            _ = this.update_in(cx, |this, window, cx| set(&this.adapters, text, window, cx));
        })
        .detach();
    }

    fn public_ip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.adapters.read(cx).value().to_string();
        // Drop the line of an earlier query
        let body = match body.split_once("\n") {
            Some((first, rest)) if first.starts_with("公网 IP") => rest.to_string(),
            _ => body,
        };
        set(
            &self.adapters,
            format!("正在查询公网 IP…\n{body}"),
            window,
            cx,
        );
        let query = crate::ssh::RUNTIME.spawn(nethttp::public_ip());
        cx.spawn_in(window, async move |this, cx| {
            let first = match query.await {
                Ok(Ok(ip)) => format!("公网 IP：{ip}"),
                Ok(Err(error)) => format!("公网 IP 查询失败：{error}"),
                Err(error) => format!("公网 IP 查询失败：{error}"),
            };
            _ = this.update_in(cx, |this, window, cx| {
                set(&this.adapters, format!("{first}\n{body}"), window, cx)
            });
        })
        .detach();
    }

    fn ping_target(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let host = Self::text(&self.ping_host, cx);
        if host.is_empty() {
            self.ping_log.status = "请输入主机".into();
            cx.notify();
            return None;
        }
        Some(host)
    }

    fn ping(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.ping_target(cx) else {
            return;
        };
        match Self::text(&self.ping_count, cx).parse::<u32>() {
            Ok(count @ 1..=100) => self.ping_log.run(
                |this: &mut Self| &mut this.ping_log,
                move |sink| netjobs::ping(sink, host, count),
                cx,
            ),
            _ => self.ping_log.status = "次数应为 1–100".into(),
        }
        cx.notify();
    }

    fn tcp_test(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.ping_target(cx) else {
            return;
        };
        match Self::text(&self.ping_port, cx).parse::<u16>() {
            Ok(port @ 1..) => self.ping_log.run(
                |this: &mut Self| &mut this.ping_log,
                move |sink| netjobs::tcp_test(sink, host, port),
                cx,
            ),
            _ => self.ping_log.status = "端口应为 1–65535".into(),
        }
        cx.notify();
    }

    fn trace(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.ping_target(cx) else {
            return;
        };
        self.ping_log.run(
            |this: &mut Self| &mut this.ping_log,
            move |sink| netjobs::trace(sink, host),
            cx,
        );
        cx.notify();
    }

    fn query(&mut self, cx: &mut Context<Self>) {
        let name = Self::text(&self.dns_name, cx);
        let server = Self::text(&self.dns_server, cx);
        if name.is_empty() {
            self.dns_log.status = "请输入域名".into();
        } else {
            let kind = self.dns_kind.to_string();
            self.dns_log.run(
                |this: &mut Self| &mut this.dns_log,
                move |sink| netjobs::dns(sink, name, kind, server),
                cx,
            );
        }
        cx.notify();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        let host = Self::text(&self.scan_host, cx);
        let ports = netcalc::ports(&Self::text(&self.scan_ports, cx));
        let limit = Self::text(&self.scan_timeout, cx).parse::<u64>();
        let error = match (host.is_empty(), ports, limit) {
            (true, ..) => "请输入主机".to_string(),
            (_, Err(error), _) => error,
            (_, Ok(ports), Ok(limit @ 100..=10000)) => {
                self.scan_stop = Default::default();
                let stop = self.scan_stop.clone();
                let limit = Duration::from_millis(limit);
                self.scan_log.run(
                    |this: &mut Self| &mut this.scan_log,
                    move |sink| netjobs::scan(sink, host, ports, limit, stop),
                    cx,
                );
                return cx.notify();
            }
            _ => "超时应为 100–10000 ms".to_string(),
        };
        self.scan_log.status = error;
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel(cx);
        let job = crate::ssh::RUNTIME.spawn(nethttp::send(
            Self::text(&self.method, cx),
            Self::text(&self.url, cx),
            self.headers.read(cx).value().to_string(),
            self.body.read(cx).value().to_string(),
        ));
        self.http_job = Some(job.abort_handle());
        self.http_status = ("发送中…".into(), false);
        set(&self.response, String::new(), window, cx);
        let serial = self.http_serial;
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            _ = this.update_in(cx, |this, window, cx| {
                if this.http_serial != serial {
                    return;
                }
                this.http_job = None;
                match result {
                    Ok(Ok(response)) => {
                        set(&this.response, response.text, window, cx);
                        this.http_status = (response.status, response.failed);
                    }
                    Ok(Err(error)) => this.http_status = (error, true),
                    Err(error) => this.http_status = (format!("请求失败：{error}"), true),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.http_serial += 1;
        if let Some(job) = self.http_job.take() {
            job.abort();
            self.http_status = ("已取消".into(), false);
        }
        cx.notify();
    }

    fn adapters_tab(&self, cx: &mut Context<Self>) -> Div {
        let adapters = self.adapters.clone();
        column()
            .child(
                wrap()
                    .child(
                        button("net-reload", "刷新")
                            .on_click(cx.listener(|this, _, w, cx| this.load_adapters(w, cx))),
                    )
                    .child(copy("net-copy", "复制", move |cx| {
                        adapters.read(cx).value().to_string()
                    }))
                    .child(
                        button("net-public", "查询公网 IP")
                            .on_click(cx.listener(|this, _, w, cx| this.public_ip(w, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&self.adapters).h_full()),
            )
    }

    fn ping_tab(&self, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        column()
            .child(
                wrap()
                    .child(labelled("主机", 200., &self.ping_host))
                    .child(labelled("次数", 56., &self.ping_count))
                    .child(labelled("端口", 70., &self.ping_port)),
            )
            .child(
                wrap()
                    .child(
                        button("net-ping", "Ping")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.ping(cx))),
                    )
                    .child(
                        button("net-tcp", "测试 TCP 端口")
                            .on_click(cx.listener(|this, _, _, cx| this.tcp_test(cx))),
                    )
                    .child(
                        button("net-trace", "路由追踪")
                            .on_click(cx.listener(|this, _, _, cx| this.trace(cx))),
                    )
                    .child(button("net-ping-clear", "清空").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.ping_log.clear();
                            cx.notify();
                        },
                    )))
                    .child(copy("net-ping-copy", "复制", move |cx| {
                        view.read(cx).ping_log.text()
                    })),
            )
            .child(
                self.ping_log
                    .list("net-ping-log", |t: &mut Self| &mut t.ping_log, cx),
            )
            .child(div().text_xs().child(self.ping_log.status.clone()))
    }

    fn dns_tab(&self, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let chooser = view.clone();
        let kind = button("net-dns-kind", "")
            .label(format!("类型 {} ▾", self.dns_kind))
            .dropdown_menu(move |mut menu, _, _| {
                for kind in KINDS.into_iter().chain(["ANY"]) {
                    let view = chooser.clone();
                    menu = menu.item(PopupMenuItem::new(kind).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.dns_kind = kind;
                            cx.notify();
                        });
                    }));
                }
                menu
            });
        column()
            .child(
                wrap()
                    .child(labelled("域名", 220., &self.dns_name))
                    .child(kind),
            )
            .child(
                wrap()
                    .child(labelled("DNS 服务器", 160., &self.dns_server))
                    .child(
                        button("net-query", "查询")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.query(cx))),
                    )
                    .child(button("net-dns-clear", "清空").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.dns_log.clear();
                            cx.notify();
                        },
                    )))
                    .child(copy("net-dns-copy", "复制", move |cx| {
                        view.read(cx).dns_log.text()
                    })),
            )
            .child(
                self.dns_log
                    .list("net-dns-log", |t: &mut Self| &mut t.dns_log, cx),
            )
            .child(div().text_xs().child(self.dns_log.status.clone()))
    }

    fn scan_tab(&self, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        column()
            .child(
                wrap()
                    .child(labelled("主机", 180., &self.scan_host))
                    .child(labelled("端口", 220., &self.scan_ports))
                    .child(labelled("超时 ms", 70., &self.scan_timeout)),
            )
            .child(
                wrap()
                    .child(
                        button("net-scan", "开始扫描")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                    )
                    .child(button("net-scan-stop", "停止").on_click(cx.listener(
                        |this, _, _, _| {
                            this.scan_stop.store(true, Ordering::Relaxed);
                        },
                    )))
                    .child(button("net-scan-clear", "清空").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.scan_log.clear();
                            cx.notify();
                        },
                    )))
                    .child(copy("net-scan-copy", "复制", move |cx| {
                        view.read(cx).scan_log.text()
                    })),
            )
            .child(
                self.scan_log
                    .list("net-scan-log", |t: &mut Self| &mut t.scan_log, cx),
            )
            .child(div().text_xs().child(self.scan_log.status.clone()))
    }

    fn subnet_tab(&self) -> Div {
        let result = self.subnet_result.clone();
        column()
            .child(
                wrap()
                    .child(labelled("地址/掩码", 260., &self.subnet))
                    .child(copy("net-subnet-copy", "复制", move |cx| {
                        result.read(cx).value().to_string()
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .child("例如 192.168.1.10/24 或 10.0.0.1 255.255.0.0"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family("Consolas")
                    .child(Textarea::new(&self.subnet_result).h_full()),
            )
    }

    fn http_tab(&self, cx: &mut Context<Self>) -> Div {
        let chooser = cx.entity();
        let methods = button("net-method-pick", "▾").dropdown_menu(move |mut menu, _, _| {
            for method in METHODS {
                let view = chooser.clone();
                menu = menu.item(PopupMenuItem::new(method).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.method
                            .update(cx, |state, cx| state.set_value(method, window, cx));
                    });
                }));
            }
            menu
        });
        let response = self.response.clone();
        let titled = |title: &'static str, height: f32, area: &Area| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().child(title))
                .child(div().h(px(height)).child(Textarea::new(area).h_full()))
        };
        column()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().w(px(90.)).child(Input::new(&self.method)))
                    .child(methods)
                    .child(div().flex_1().child(Input::new(&self.url))),
            )
            .child(titled("请求头（每行 名称: 值）", 72., &self.headers))
            .child(titled("请求体", 72., &self.body))
            .child(
                wrap()
                    .child(
                        button("net-send", "发送")
                            .primary()
                            .on_click(cx.listener(|this, _, w, cx| this.send(w, cx))),
                    )
                    .child(
                        button("net-cancel", "取消")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    )
                    .child(copy("net-response-copy", "复制响应", move |cx| {
                        response.read(cx).value().to_string()
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .when(self.http_status.1, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.http_status.0.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&self.response).h_full()),
            )
    }
}

impl Render for NetView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tab {
            0 => div().size_full().child(self.ports.clone()),
            1 => {
                if !self.adapters_loaded {
                    self.load_adapters(window, cx);
                }
                self.adapters_tab(cx)
            }
            2 => self.ping_tab(cx),
            3 => self.dns_tab(cx),
            4 => self.scan_tab(cx),
            5 => self.subnet_tab(),
            _ => self.http_tab(cx),
        };
        column()
            .px_2()
            .pb_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(TABS.iter().enumerate().map(|(i, name)| {
                        Button::new(("net-tab", i))
                            .label(*name)
                            .compact()
                            .when(i == self.tab, |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.tab = i;
                                cx.notify();
                            }))
                    })),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}
