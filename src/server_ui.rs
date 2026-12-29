//! The side panel with the active SSH host's load, or its Docker containers.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Terminals, item};
use crate::dialogs::{self, Kind};
use crate::docker::{self, Container, Image};
use crate::filepanel::size_text;
use crate::monitor::{self, Process, Sample};
use crate::ssh;

const POINTS: usize = 60;

pub struct Server {
    docker: bool,
    /// The tab the data belongs to.
    tab: Option<u64>,
    status: String,
    failed: bool,
    refresh: bool,
    _poll: Task<()>,
    last: Option<(Sample, Instant)>,
    /// CPU %, memory %, received and sent bytes per second.
    history: [VecDeque<f64>; 4],
    containers: Vec<Container>,
    images: Vec<Image>,
    show_images: bool,
    stopped: bool,
    sudo: bool,
}

impl Server {
    fn reset(&mut self, tab: Option<u64>) {
        self.tab = tab;
        self.status = "正在读取…".into();
        self.failed = false;
        self.last = None;
        self.history = Default::default();
        self.containers.clear();
        self.images.clear();
        self.sudo = false;
    }

    fn sample(&mut self, s: Sample) {
        let now = Instant::now();
        let mut values = [None; 4];
        if s.mem_total > 0 {
            let used = s.mem_total.saturating_sub(s.mem_available);
            values[1] = Some(100. * used as f64 / s.mem_total as f64);
        }
        if let Some((last, at)) = &self.last {
            if s.cpu_total > last.cpu_total {
                let busy = s.cpu_busy.saturating_sub(last.cpu_busy) as f64;
                values[0] = Some(100. * busy / (s.cpu_total - last.cpu_total) as f64);
            }
            let seconds = (now - *at).as_secs_f64().max(0.5);
            values[2] = Some(s.rx.saturating_sub(last.rx) as f64 / seconds);
            values[3] = Some(s.tx.saturating_sub(last.tx) as f64 / seconds);
        }
        for (history, value) in self.history.iter_mut().zip(values) {
            if let Some(value) = value {
                history.push_back(value);
                if history.len() > POINTS {
                    history.pop_front();
                }
            }
        }
        self.last = Some((s, now));
    }
}

enum Read {
    Load(Sample),
    Docker {
        containers: Vec<Container>,
        images: Vec<Image>,
        sudo: bool,
    },
}

/// Runs docker, through `sudo -n` when the socket needs root. True when sudo was used.
async fn run_docker(
    shared: &ssh::Shared,
    sudo: bool,
    args: &str,
    seconds: u64,
) -> anyhow::Result<(String, bool)> {
    let program = if sudo { "sudo -n docker" } else { "docker" };
    let output = ssh::exec(shared, &format!("{program} {args} 2>&1"), seconds).await?;
    if !sudo && docker::denied(&output) {
        let retry = ssh::exec(shared, &format!("sudo -n docker {args} 2>&1"), seconds).await?;
        if !docker::sudo_refused(&retry) {
            return Ok((retry, true));
        }
    }
    Ok((output, sudo))
}

async fn read(
    shared: ssh::Shared,
    docker_panel: bool,
    stopped: bool,
    sudo: bool,
) -> anyhow::Result<Read> {
    if !docker_panel {
        let text = ssh::exec(&shared, monitor::COMMAND, 8).await?;
        return Ok(Read::Load(monitor::parse(&text)));
    }
    let (ps, sudo) = run_docker(&shared, sudo, &docker::ps(stopped), 20).await?;
    if let Some(problem) = docker::problem(&ps) {
        anyhow::bail!(problem);
    }
    let (images, _) = run_docker(&shared, sudo, docker::IMAGES, 20).await?;
    let (stats, _) = run_docker(&shared, sudo, docker::STATS, 30).await?;
    Ok(Read::Docker {
        containers: docker::containers(&ps, &stats),
        images: docker::images(&images),
        sudo,
    })
}

/// Runs `work` on the network runtime.
async fn background<T: Send + 'static>(
    work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
) -> anyhow::Result<T> {
    let (sender, result) = oneshot::channel();
    ssh::RUNTIME.spawn(async move {
        let _ = sender.send(work.await);
    });
    result.await?
}

fn clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .text_xs()
        .text_color(rgb(crate::style::MUTED))
        .child(text.into())
}

fn chart(name: &str, values: &VecDeque<f64>, color: u32, percent: bool, detail: &str) -> Div {
    let max = if percent {
        100.
    } else {
        values.iter().copied().fold(1024., f64::max) * 1.2
    };
    let latest = values.back().map_or_else(
        || "—".into(),
        |v| {
            if percent {
                format!("{v:.1}%")
            } else {
                format!("{}/s", size_text(*v as u64))
            }
        },
    );
    let bars = (0..POINTS).map(|i| {
        // The newest value is at the right edge.
        let value = (i + values.len())
            .checked_sub(POINTS)
            .and_then(|at| values.get(at));
        let height = value.map_or(0., |v| (36. * (v / max).min(1.)).max(1.) as f32);
        div().flex_1().h(px(height)).bg(rgb(color))
    });
    div()
        .mx_2()
        .mt_1()
        .p_1()
        .bg(rgb(crate::style::CANVAS))
        .child(div().text_xs().child(format!("{name}  {latest}  {detail}")))
        .child(div().h(px(36.)).flex().items_end().children(bars))
}

fn row(id: (&'static str, usize)) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .text_sm()
        .hover(|d| d.bg(rgb(crate::style::HOVER)))
}

impl Terminals {
    pub(super) fn server_buttons(&self, cx: &mut Context<Self>) -> Div {
        let button = |label: &'static str, docker: bool, cx: &mut Context<Self>| {
            div()
                .id(label)
                .px_2()
                .py_1()
                .text_sm()
                .cursor_pointer()
                .text_color(rgb(crate::style::ACCENT))
                .child(label)
                .on_click(cx.listener(move |this, _, w, cx| {
                    if this.server.as_ref().is_some_and(|s| s.docker == docker) {
                        this.server = None;
                        this.focus(w, cx);
                        cx.notify();
                    } else {
                        this.open_server(docker, w, cx);
                    }
                }))
        };
        div()
            .flex()
            .child(button("监控", false, cx))
            .child(button("Docker", true, cx))
    }

    pub(super) fn open_server(
        &mut self,
        docker: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.side = None;
        let poll = cx.spawn(async move |this, cx| {
            let mut read_at: Option<Instant> = None;
            loop {
                let Ok(next) = this.update(cx, |this, cx| this.server_next(read_at, cx)) else {
                    return;
                };
                if let Some((tab, shared, docker, stopped, sudo)) = next {
                    let result = background(read(shared, docker, stopped, sudo)).await;
                    read_at = Some(Instant::now());
                    if this
                        .update(cx, |this, cx| this.server_read(tab, docker, result, cx))
                        .is_err()
                    {
                        return;
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
            }
        });
        self.server = Some(Server {
            docker,
            tab: None,
            status: "正在读取…".into(),
            failed: false,
            refresh: true,
            _poll: poll,
            last: None,
            history: Default::default(),
            containers: Vec::new(),
            images: Vec::new(),
            show_images: false,
            stopped: true,
            sudo: false,
        });
        self.focus(window, cx);
        cx.notify();
    }

    /// What to read now, if anything is due.
    fn server_next(
        &mut self,
        read_at: Option<Instant>,
        cx: &mut Context<Self>,
    ) -> Option<(u64, ssh::Shared, bool, bool, bool)> {
        let tab = self
            .tabs
            .get(self.active)
            .filter(|t| t.chain.last().is_some_and(|h| h.is_ssh()))
            .map(|t| (t.serial, t.shared.clone()));
        let server = self.server.as_mut()?;
        let serial = tab.as_ref().map(|t| t.0);
        let changed = server.tab != serial;
        if changed {
            server.reset(serial);
            if tab.is_none() {
                server.status = "选中一个 SSH 标签页后这里会显示服务器信息".into();
            }
            cx.notify();
        }
        let every = Duration::from_secs(if server.docker { 5 } else { 2 });
        let due = changed || server.refresh || read_at.is_none_or(|at| at.elapsed() >= every);
        let (serial, shared) = tab.filter(|_| due)?;
        server.refresh = false;
        Some((serial, shared, server.docker, server.stopped, server.sudo))
    }

    fn server_read(
        &mut self,
        tab: u64,
        docker: bool,
        result: anyhow::Result<Read>,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = &mut self.server else {
            return;
        };
        // The panel or the tab changed while reading.
        if server.tab != Some(tab) || server.docker != docker {
            return;
        }
        server.failed = result.is_err();
        match result {
            Ok(Read::Load(sample)) => {
                server.sample(sample);
                server.status = format!("每 2 秒刷新 · {}", clock());
            }
            Ok(Read::Docker {
                containers,
                images,
                sudo,
            }) => {
                server.sudo = sudo;
                let running = containers.iter().filter(|c| c.running()).count();
                server.status = format!(
                    "{running} 个运行中 / {} 个容器 · {} 个镜像 · {}{}",
                    containers.len(),
                    images.len(),
                    clock(),
                    if sudo { " · 通过 sudo" } else { "" }
                );
                server.containers = containers;
                server.images = images;
            }
            Err(error) => server.status = format!("{error:#}"),
        }
        cx.notify();
    }

    fn server_status(&mut self, text: String, failed: bool, cx: &mut Context<Self>) {
        if let Some(server) = &mut self.server {
            server.status = text;
            server.failed = failed;
            server.refresh = !failed;
            cx.notify();
        }
    }

    /// Runs one command on the panel's host after asking, when there is a question.
    fn server_command(
        &mut self,
        question: Option<String>,
        command: String,
        done: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Taken now, so a tab switch during the question cannot redirect the command.
        let Some(shared) = self.tabs.get(self.active).map(|t| t.shared.clone()) else {
            return;
        };
        let page = cx.entity().downgrade();
        let run = move |cx: &mut App| {
            let (shared, command, done) = (shared.clone(), command.clone(), done.clone());
            let _ = page.update(cx, |_, cx| {
                cx.spawn(async move |this, cx| {
                    let work = async move {
                        ssh::exec(&shared, &format!("{command} 2>&1; echo __rc=$?"), 60).await
                    };
                    let result = background(work).await;
                    let (text, failed) = match result {
                        Ok(output) => match output.trim().rsplit_once("__rc=") {
                            Some((_, "0")) => (done, false),
                            Some((said, _)) => (said.trim().to_string(), true),
                            None => (output, true),
                        },
                        Err(error) => (format!("{error:#}"), true),
                    };
                    let _ = this.update(cx, |this, cx| this.server_status(text, failed, cx));
                })
                .detach();
            });
        };
        match question {
            Some(question) => dialogs::confirm(question, window, cx, move |_, cx| run(cx)),
            // A menu click is already inside an update of this page.
            None => cx.defer(run),
        }
    }

    fn docker_program(&self) -> &'static str {
        match &self.server {
            Some(s) if s.sudo => "sudo -n docker",
            _ => "docker",
        }
    }

    /// A new terminal on the same connection that runs `command`.
    fn run_in_terminal(
        &mut self,
        title: String,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let (serial, chain, shared) = (tab.serial, tab.chain.clone(), tab.shared.clone());
        let mut run = chain.clone();
        let Some(host) = run.last_mut() else {
            return;
        };
        host.startup_command = command;
        let view = self.terminal(run, shared.clone(), window, cx);
        self.add(title.clone(), view, chain, window, cx);
        self.tabs[self.active].shared = shared;
        self.tabs[self.active].renamed = Some(title);
        self.join_session(serial, window, cx);
    }

    fn enter_container(&mut self, c: &Container, window: &mut Window, cx: &mut Context<Self>) {
        let command = format!(
            "{} exec -it {} sh -c 'if command -v bash >/dev/null; then exec bash; else exec sh; fi'",
            self.docker_program(),
            docker::quote(&c.id)
        );
        self.run_in_terminal(c.name.clone(), command, window, cx);
    }

    fn pull_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        let fields = [("镜像名称，例如 nginx:latest", String::new(), Kind::Text)];
        dialogs::typed_form("拉取镜像", &fields, window, cx, move |v, window, cx| {
            let name = v[0].clone();
            if name.is_empty() {
                return false;
            }
            let page = page.clone();
            window.defer(cx, move |window, cx| {
                let _ = page.update(cx, |this, cx| {
                    let command =
                        format!("{} pull {}", this.docker_program(), docker::quote(&name));
                    this.run_in_terminal(format!("拉取 {name}"), command, window, cx);
                });
            });
            true
        });
    }
}

fn kill_menu(menu: PopupMenu, page: &Entity<Terminals>, p: &Process) -> PopupMenu {
    let mut menu = menu;
    for (label, signal) in [("结束进程 (TERM)", "TERM"), ("强制结束 (KILL)", "KILL")] {
        let (pid, name) = (p.pid, p.command.clone());
        menu = item(menu, page, label, move |this, window, cx| {
            this.server_command(
                Some(format!("向进程 {pid}（{name}）发送 {signal} 信号吗？")),
                format!("kill -{signal} {pid}"),
                format!("已向 {pid} 发送 {signal}"),
                window,
                cx,
            )
        });
    }
    menu
}

fn container_menu(menu: PopupMenu, page: &Entity<Terminals>, c: &Container) -> PopupMenu {
    let mut menu = menu;
    let add = |menu, label: &'static str, verb: &'static str| {
        let c = c.clone();
        item(menu, page, label, move |this, window, cx| {
            let question = (verb == "rm").then(|| {
                let forced = if c.running() {
                    "它正在运行，会被强制停止。"
                } else {
                    ""
                };
                format!("删除容器 {} 吗？{forced}", c.name)
            });
            let force = if verb == "rm" { " -f" } else { "" };
            let command = format!(
                "{} {verb}{force} {}",
                this.docker_program(),
                docker::quote(&c.id)
            );
            this.server_command(
                question,
                command,
                format!("{}：{verb} 完成", c.name),
                window,
                cx,
            )
        })
    };
    let open = |menu,
                label: &'static str,
                title: &'static str,
                before: &'static str,
                after: &'static str| {
        let c = c.clone();
        item(menu, page, label, move |this, window, cx| {
            let command = format!(
                "{} {before} {}{after}",
                this.docker_program(),
                docker::quote(&c.id)
            );
            this.run_in_terminal(format!("{title} {}", c.name), command, window, cx);
        })
    };
    if c.running() {
        let c = c.clone();
        menu = item(
            menu,
            page,
            "进入容器（新终端）",
            move |this, window, cx| this.enter_container(&c, window, cx),
        );
    }
    menu = open(menu, "查看日志（新终端）", "日志", "logs -f --tail 300", "");
    menu = open(menu, "查看详情（新终端）", "详情", "inspect", " | less");
    menu = menu.separator();
    if !c.running() {
        menu = add(menu, "启动", "start");
    } else {
        menu = add(menu, "停止", "stop");
    }
    menu = add(menu, "重启", "restart");
    if c.state == "paused" {
        menu = add(menu, "恢复", "unpause");
    } else if c.running() {
        menu = add(menu, "暂停", "pause");
    }
    menu = add(menu.separator(), "删除容器…", "rm");
    for (label, text) in [("复制 ID", c.id.clone()), ("复制名称", c.name.clone())] {
        menu = item(menu, page, label, move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
        });
    }
    menu
}

fn image_menu(menu: PopupMenu, page: &Entity<Terminals>, image: &Image) -> PopupMenu {
    let i = image.clone();
    let mut menu = item(
        menu,
        page,
        "用这个镜像运行（新终端）",
        move |this, window, cx| {
            let name = if i.name.ends_with(":<none>") {
                &i.id
            } else {
                &i.name
            };
            let command = format!(
                "{} run --rm -it {} sh",
                this.docker_program(),
                docker::quote(name)
            );
            this.run_in_terminal(format!("运行 {}", i.name), command, window, cx);
        },
    );
    let i = image.clone();
    menu = item(
        menu,
        page,
        "查看构建历史（新终端）",
        move |this, window, cx| {
            let command = format!(
                "{} history {} | less",
                this.docker_program(),
                docker::quote(&i.id)
            );
            this.run_in_terminal(format!("历史 {}", i.name), command, window, cx);
        },
    );
    let i = image.clone();
    menu = item(menu, page, "删除镜像…", move |this, window, cx| {
        let command = format!("{} rmi {}", this.docker_program(), docker::quote(&i.id));
        this.server_command(
            Some(format!("删除镜像 {} 吗？", i.name)),
            command,
            format!("已删除镜像 {}", i.name),
            window,
            cx,
        )
    });
    let name = image.name.clone();
    item(menu, page, "复制名称", move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
    })
}

impl Terminals {
    fn load_rows(&self, server: &Server, page: &Entity<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let sample = server.last.as_ref().map(|(s, _)| s);
        let [cpu, mem, rx, tx] = &server.history;
        let used = |total: u64, free: u64| {
            format!(
                "{} / {}",
                size_text(total.saturating_sub(free)),
                size_text(total)
            )
        };
        if let Some(s) = sample {
            rows.push(caption(format!("负载 {}　运行 {}", s.load, s.uptime)));
            if s.swap_total > 0 {
                rows.push(caption(format!("交换 {}", used(s.swap_total, s.swap_free))));
            }
        }
        let memory = sample.map_or_else(String::new, |s| used(s.mem_total, s.mem_available));
        rows.push(chart("CPU", cpu, 0x3b8eea, true, ""));
        rows.push(chart("内存", mem, 0x2ecc71, true, &memory));
        rows.push(chart("下行", rx, 0xe67e22, false, ""));
        rows.push(chart("上行", tx, 0x9b59b6, false, ""));
        let mut rows: Vec<AnyElement> = rows
            .into_iter()
            .map(IntoElement::into_any_element)
            .collect();
        let Some(s) = sample else {
            return rows;
        };
        rows.push(caption("磁盘").pt_2().into_any_element());
        for d in &s.disks {
            let line = format!("{}　{} / {}　{}", d.mount, d.used, d.size, d.percent);
            rows.push(
                div()
                    .px_2()
                    .text_xs()
                    .truncate()
                    .child(line)
                    .into_any_element(),
            );
        }
        rows.push(
            caption("进程（按 CPU 排序，右键可结束）")
                .pt_2()
                .into_any_element(),
        );
        for (index, p) in s.processes.iter().enumerate() {
            let line = format!(
                "{}  {}  CPU {}%  内存 {}%  {}",
                p.pid, p.user, p.cpu, p.mem, p.command
            );
            let (page, p) = (page.clone(), p.clone());
            rows.push(
                row(("process", index))
                    .text_xs()
                    .truncate()
                    .child(line)
                    .context_menu(move |menu, _, _| kill_menu(menu, &page, &p))
                    .into_any_element(),
            );
        }
        rows
    }

    fn docker_rows(&self, server: &Server, page: &Entity<Self>) -> Vec<AnyElement> {
        let dim = |text: String| {
            div()
                .text_xs()
                .truncate()
                .text_color(rgb(crate::style::MUTED))
                .child(text)
        };
        if server.show_images {
            return server
                .images
                .iter()
                .enumerate()
                .map(|(index, image)| {
                    let (page, i) = (page.clone(), image.clone());
                    row(("image", index))
                        .child(div().truncate().child(image.name.clone()))
                        .child(dim(format!(
                            "{}　{}　{}",
                            image.id, image.size, image.created
                        )))
                        .context_menu(move |menu, _, _| image_menu(menu, &page, &i))
                        .into_any_element()
                })
                .collect();
        }
        server
            .containers
            .iter()
            .enumerate()
            .map(|(index, container)| {
                let (mark, color) = match container.state.as_str() {
                    "running" => ("●", 0x2ecc71),
                    "paused" => ("‖", 0xe6c222),
                    _ => ("○", 0x8a8a8a),
                };
                let title = div()
                    .flex()
                    .gap_1()
                    .child(div().text_color(rgb(color)).child(mark))
                    .child(div().truncate().child(container.name.clone()));
                let (page, c) = (page.clone(), container.clone());
                let (double, open) = (page.clone(), c.clone());
                let mut row = row(("container", index))
                    .child(title)
                    .child(dim(format!("{}　{}", container.image, container.status)));
                if !container.cpu.is_empty() {
                    row = row.child(dim(format!(
                        "CPU {}　内存 {}",
                        container.cpu, container.memory
                    )));
                }
                if !container.ports.is_empty() {
                    row = row.child(dim(container.ports.clone()));
                }
                row.on_click(move |event, window, cx| {
                    if event.click_count() == 2 && open.running() {
                        double.update(cx, |this, cx| this.enter_container(&open, window, cx));
                    }
                })
                .context_menu(move |menu, _, _| container_menu(menu, &page, &c))
                .into_any_element()
            })
            .collect()
    }

    pub(super) fn server_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let server = self.server.as_ref()?;
        let page = cx.entity();
        let title = self
            .tabs
            .get(self.active)
            .and_then(|t| t.chain.last())
            .map_or_else(String::new, |h| h.title().to_string());
        let rows = if server.docker {
            self.docker_rows(server, &page)
        } else {
            self.load_rows(server, &page)
        };
        let bar = server.docker.then(|| {
            let tab = |label: &'static str, images: bool, cx: &mut Context<Self>| {
                div()
                    .id(label)
                    .px_2()
                    .py_1()
                    .text_sm()
                    .cursor_pointer()
                    .when(server.show_images == images, |d| {
                        d.bg(rgb(crate::style::ACCENT_SOFT))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(server) = &mut this.server {
                            server.show_images = images;
                            cx.notify();
                        }
                    }))
            };
            let stopped = Checkbox::new("stopped")
                .label("显示已停止的")
                .checked(server.stopped)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    if let Some(server) = &mut this.server {
                        server.stopped = *checked;
                        server.refresh = true;
                        cx.notify();
                    }
                }));
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .child(tab("容器", false, cx))
                .child(tab("镜像", true, cx))
                .child(div().px_2().text_sm().child(stopped))
        });
        let pull = server.docker.then(|| {
            div().p_1().child(
                Button::new("pull")
                    .label("拉取镜像…")
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| this.pull_image(window, cx))),
            )
        });
        let color = if server.failed { 0xf48771 } else { 0x8a8a8a };
        Some(
            div()
                .w(px(230.))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .bg(rgb(0xffffff))
                .child(div().px_2().py_1().text_sm().truncate().child(title))
                .children(bar)
                .child(
                    div()
                        .id("server-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .children(rows),
                )
                .child(
                    div()
                        .p_1()
                        .text_xs()
                        .text_color(rgb(color))
                        .child(server.status.clone()),
                )
                .children(pull),
        )
    }
}
