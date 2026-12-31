//! The 本地服务 page: my services and the local Docker containers.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::dialogs::{self, Kind};
use crate::docker::Container;
use crate::services::{self, Service};

pub struct ServicesView {
    docker_tab: bool,
    items: Vec<Service>,
    ports: HashSet<u16>,
    selected: u64,
    containers: Vec<Container>,
    container: Option<String>,
    docker_loaded: bool,
    docker_logs: Rc<Vec<SharedString>>,
    docker_log_title: String,
    message: Option<String>,
    busy: bool,
    drawn: bool,
    ticks: u32,
    seen: (u64, u64),
    scroll: UniformListScrollHandle,
    docker_scroll: UniformListScrollHandle,
    timer: Option<Task<()>>,
}

fn uptime(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{} 小时 {} 分", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{} 分", seconds / 60)
    } else {
        format!("{seconds} 秒")
    }
}

/// Monospace output that fills the rest of the page.
fn output(
    id: &'static str,
    lines: Rc<Vec<SharedString>>,
    scroll: &UniformListScrollHandle,
) -> impl IntoElement {
    uniform_list(id, lines.len(), move |range, _, _| {
        range
            .map(|i| div().whitespace_nowrap().child(lines[i].clone()))
            .collect::<Vec<_>>()
    })
    .track_scroll(scroll)
    .flex_1()
    .min_h_0()
    .p_2()
    .border_1()
    .border_color(rgb(crate::style::BORDER))
    .font_family("Consolas")
    .text_sm()
}

fn columns(cells: [String; 4], widths: [f32; 3]) -> Div {
    let [a, b, c, d] = cells;
    let cell = |width: f32, text: String| div().w(px(width)).flex_none().truncate().child(text);
    div()
        .w_full()
        .flex()
        .gap_2()
        .px_2()
        .py_1()
        .child(cell(widths[0], a))
        .child(cell(widths[1], b))
        .child(cell(widths[2], c))
        .child(div().flex_1().min_w_0().truncate().child(d))
}

impl ServicesView {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self {
            docker_tab: false,
            items: Vec::new(),
            ports: HashSet::new(),
            selected: 0,
            containers: Vec::new(),
            container: None,
            docker_loaded: false,
            docker_logs: Rc::default(),
            docker_log_title: "日志（最后 300 行）".into(),
            message: None,
            busy: false,
            drawn: false,
            ticks: 0,
            seen: (0, 0),
            scroll: UniformListScrollHandle::new(),
            docker_scroll: UniformListScrollHandle::new(),
            timer: None,
        }
    }

    /// Refreshes while this is the toolbox's page and the window shows.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if !shown {
            self.timer = None;
            return;
        }
        self.items = services::items();
        self.scan_ports(cx);
        cx.notify();
        self.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        self.ticks += 1;
        if self.output_key() != self.seen {
            self.seen = self.output_key();
            self.scroll
                .scroll_to_item(usize::MAX / 2, ScrollStrategy::Bottom);
            cx.notify();
        }
        // Every 2 seconds, and only if drawn since: hidden windows stay idle
        if self.ticks.is_multiple_of(10) && std::mem::take(&mut self.drawn) {
            self.scan_ports(cx);
            cx.notify();
        }
    }

    /// Which run is shown and how far it got.
    fn output_key(&self) -> (u64, u64) {
        let revision = services::run(self.selected).map_or(0, |r| r.revision());
        (self.selected, revision)
    }

    fn scan_ports(&mut self, cx: &mut Context<Self>) {
        let work = cx.background_executor().spawn(async {
            crate::netports::list()
                .unwrap_or_default()
                .into_iter()
                .filter(|p| p.state == "LISTEN")
                .map(|p| p.port)
                .collect::<HashSet<u16>>()
        });
        cx.spawn(async move |this, cx| {
            let ports = work.await;
            _ = this.update(cx, |this, cx| {
                this.ports = ports;
                cx.notify();
            });
        })
        .detach();
    }

    fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.message = Some(text.into());
        cx.notify();
    }

    fn current(&self) -> Option<Service> {
        self.items.iter().find(|s| s.id == self.selected).cloned()
    }

    fn state(&self, service: &Service) -> String {
        let listening = service.port > 0 && self.ports.contains(&service.port);
        match services::run(service.id).filter(|r| r.running()) {
            Some(run) => format!(
                "● 运行中 {}{}",
                uptime(run.started.elapsed().as_secs()),
                if service.port > 0 && !listening {
                    "（端口未监听）"
                } else {
                    ""
                }
            ),
            None if listening => "● 端口已被占用（不是从这里启动的）".into(),
            None => "○ 已停止".into(),
        }
    }

    /// Runs `work` in the background and reports how it ended.
    fn background(
        &mut self,
        doing: String,
        done: String,
        work: impl FnOnce() -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.say(doing, cx);
        let work = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.items = services::items();
                this.say(result.map_or_else(|e| format!("失败：{e}"), |()| done), cx);
                this.scan_ports(cx);
            });
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.current() else {
            return self.say("先选一个服务", cx);
        };
        let done = format!("已启动 {}", s.name);
        self.background(String::new(), done, move || services::start(&s), cx);
    }

    fn stop(&mut self, restart: bool, cx: &mut Context<Self>) {
        let Some(s) = self.current() else {
            return self.say("先选一个服务", cx);
        };
        if !restart && !services::is_running(s.id) {
            let text = if s.port > 0 && self.ports.contains(&s.port) {
                "这个端口上的程序不是从这里启动的，去“端口/网络”页结束它"
            } else {
                "没有在运行"
            };
            return self.say(text, cx);
        }
        let (doing, done) = if restart {
            (
                format!("正在重启 {}…", s.name),
                format!("已重启 {}", s.name),
            )
        } else {
            (
                format!("正在停止 {}…", s.name),
                format!("已停止 {}", s.name),
            )
        };
        let work = move || {
            services::stop(s.id)?;
            if restart {
                services::start(&s)?;
            }
            Ok(())
        };
        self.background(doing, done, work, cx);
    }

    fn open_url(&mut self, cx: &mut Context<Self>) {
        match self.current().map(|s| s.address()) {
            None => self.say("先选一个服务", cx),
            Some(None) => self.say("这个服务没填网址或端口", cx),
            Some(Some(url)) => drop(crate::win::start(&url, "", "", false)),
        }
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.current() else {
            return self.say("先选一个服务", cx);
        };
        let folder = if s.folder.is_empty() {
            "%USERPROFILE%"
        } else {
            &s.folder
        };
        let folder = crate::win::expand(folder);
        if std::path::Path::new(&folder).is_dir() {
            drop(crate::win::start(&folder, "", "", false));
        } else {
            self.say(format!("文件夹不存在：{folder}"), cx);
        }
    }

    fn edit(&mut self, old: Service, window: &mut Window, cx: &mut Context<Self>) {
        let title = if old.id == 0 {
            "新建服务"
        } else {
            "编辑服务"
        };
        let port = if old.port == 0 {
            String::new()
        } else {
            old.port.to_string()
        };
        let auto = if old.auto_start { "是" } else { "否" };
        let fields = [
            ("名称", old.name.clone(), Kind::Text),
            ("命令（用 cmd 运行）", old.command.clone(), Kind::Text),
            ("工作文件夹", old.folder.clone(), Kind::Folder),
            ("端口（可选，用来判断是否在运行）", port, Kind::Text),
            (
                "网址（可选，默认 http://localhost:端口）",
                old.url.clone(),
                Kind::Text,
            ),
            ("SeedToolBox 启动时自动运行", auto.into(), Kind::Check),
        ];
        let view = cx.entity();
        dialogs::typed_form(title, &fields, window, cx, move |values, _, cx| {
            let result = read_form(old.id, &values).and_then(services::put);
            view.update(cx, |this, cx| match result {
                Ok(id) => {
                    this.items = services::items();
                    this.selected = id;
                    this.message = None;
                    cx.notify();
                    true
                }
                Err(e) => {
                    this.say(e, cx);
                    false
                }
            })
        });
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.current() else {
            return self.say("先选一个服务", cx);
        };
        let text = format!("删除服务“{}”？（只删除这条记录，不删任何文件）", s.name);
        let view = cx.entity();
        dialogs::confirm(text, window, cx, move |_, cx| {
            let (id, done) = (s.id, format!("已删除 {}", s.name));
            view.update(cx, |this, cx| {
                this.background(String::new(), done, move || services::remove(id), cx)
            });
        });
    }
}

fn read_form(id: u64, values: &[String]) -> Result<Service, String> {
    let command = values[1].trim().to_string();
    if command.is_empty() {
        return Err("命令不能为空".into());
    }
    let port = match values[3].trim() {
        "" => 0,
        text => text
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("端口应是 1 到 65535")?,
    };
    let name = match values[0].trim() {
        "" => command.split_whitespace().next().unwrap_or_default(),
        name => name,
    };
    Ok(Service {
        name: name.into(),
        folder: values[2].trim().into(),
        port,
        url: values[4].trim().into(),
        auto_start: values[5] == "是",
        command,
        id,
    })
}

mod dockerpane;

impl Render for ServicesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn = true;
        let tabs = ["我的服务", "Docker 容器"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let docker = i == 1;
                div()
                    .id(("services-tab", i))
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .when(self.docker_tab == docker, |d| {
                        d.bg(rgb(crate::style::ACCENT_SOFT))
                    })
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.docker_tab = docker;
                        this.message = None;
                        if docker && !this.docker_loaded {
                            this.load_containers(cx);
                        }
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let body = if self.docker_tab {
            self.docker_pane(cx)
        } else {
            self.service_pane(cx)
        };
        let bar = services::kept().bar(cx, |this: &mut Self, way, _, cx| {
            match services::recover(way) {
                Ok(()) => this.message = None,
                Err(e) => this.message = Some(e),
            }
            this.items = services::items();
            cx.notify();
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .children(bar)
            .children(crate::style::heading(
                window,
                "本地服务",
                "把常用的开发服务（npm run dev、python、dotnet run…）存起来一键启停、看输出；也能管理 Docker 容器",
            ))
            .child(div().flex().gap_1().children(tabs))
            .child(body)
    }
}

impl ServicesView {
    fn service_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(button("start", "启动").on_click(cx.listener(|this, _, _, cx| this.start(cx))))
            .child(
                button("stop", "停止").on_click(cx.listener(|this, _, _, cx| this.stop(false, cx))),
            )
            .child(
                button("restart", "重启")
                    .on_click(cx.listener(|this, _, _, cx| this.stop(true, cx))),
            )
            .child(
                button("url", "打开网址").on_click(cx.listener(|this, _, _, cx| this.open_url(cx))),
            )
            .child(
                button("folder", "打开文件夹")
                    .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
            )
            .child(button("new", "新建").on_click(
                cx.listener(|this, _, window, cx| this.edit(Service::default(), window, cx)),
            ))
            .child(
                button("edit", "编辑").on_click(cx.listener(|this, _, window, cx| {
                    match this.current() {
                        Some(s) => this.edit(s, window, cx),
                        None => this.say("先选一个服务", cx),
                    }
                })),
            )
            .child(
                button("delete", "删除")
                    .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
            );
        let widths = [260., 160., 60.];
        let header = columns(["状态", "名称", "端口", "命令"].map(String::from), widths);
        let rows = self.items.iter().map(|s| {
            let id = s.id;
            let port = if s.port == 0 {
                String::new()
            } else {
                s.port.to_string()
            };
            columns(
                [self.state(s), s.name.clone(), port, s.command.clone()],
                widths,
            )
            .id(("service", id as usize))
            .cursor_pointer()
            .when(self.selected == id, |d| {
                d.bg(rgb(crate::style::ACCENT_SOFT))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.selected = id;
                if event.click_count() == 2 {
                    if services::is_running(id) {
                        this.stop(false, cx);
                    } else {
                        this.start(cx);
                    }
                }
                cx.notify();
            }))
        });
        let list = div()
            .id("service-list")
            .h(px(180.))
            .flex_none()
            .overflow_y_scroll()
            .text_sm()
            .children(rows);
        let run = services::run(self.selected);
        let lines: Rc<Vec<SharedString>> = Rc::new(
            run.iter()
                .flat_map(|r| r.lines())
                .map(SharedString::from)
                .collect(),
        );
        let copied = lines.clone();
        let tools = div()
            .flex()
            .items_center()
            .gap_2()
            .child("输出")
            .child(button("copy", "复制输出").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.join("\n")))
            }))
            .child(
                button("clear", "清空").on_click(cx.listener(|this, _, _, cx| {
                    if let Some(run) = services::run(this.selected) {
                        run.clear();
                    }
                    cx.notify();
                })),
            );
        let status = self
            .message
            .clone()
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| {
                if self.items.is_empty() {
                    "点“新建”加一个服务，比如 npm run dev".into()
                } else {
                    "双击启动或停止；从这里启动的服务在退出 SeedToolBox 时一起停止".into()
                }
            });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(toolbar)
            .child(header.text_sm().text_color(rgb(crate::style::MUTED)))
            .child(list)
            .child(tools)
            .child(output("service-output", lines, &self.scroll))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED))
                    .child(status),
            )
            .into_any_element()
    }
}
