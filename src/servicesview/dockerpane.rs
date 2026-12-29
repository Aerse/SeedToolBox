//! The Docker tab of the 本地服务 page.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ServicesView, columns, output};
use crate::services;

const FORMAT: &str = "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}\t{{.Ports}}";

fn failed(text: &str) -> String {
    format!("docker 出错（Docker Desktop 开着吗？）：{}", text.trim())
}

impl ServicesView {
    /// Runs docker in the background and hands its output to `then`.
    fn docker(
        &mut self,
        doing: String,
        args: Vec<String>,
        then: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.say(doing, cx);
        let work = cx.background_executor().spawn(async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            services::docker(&args)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok((true, text)) => then(this, text, cx),
                    Ok((false, text)) => this.say(failed(&text), cx),
                    Err(e) => this.say(e, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn load_containers(&mut self, cx: &mut Context<Self>) {
        self.docker_loaded = true;
        let args = ["ps", "-a", "--no-trunc", "--format", FORMAT].map(String::from);
        self.docker(
            "正在读取容器…".into(),
            args.into(),
            |this, text, cx| {
                this.containers = crate::docker::containers(&text, "");
                let running = this.containers.iter().filter(|c| c.running()).count();
                let count = this.containers.len();
                this.say(
                    format!("{count} 个容器，运行中 {running} 个；双击看日志"),
                    cx,
                );
            },
            cx,
        );
    }

    fn chosen(&mut self, cx: &mut Context<Self>) -> Option<(String, String)> {
        let found = self
            .containers
            .iter()
            .find(|c| Some(&c.id) == self.container.as_ref())
            .map(|c| (c.id.clone(), c.name.clone()));
        if found.is_none() {
            self.say("先选一个容器", cx);
        }
        found
    }

    fn act(&mut self, verb: &'static str, cx: &mut Context<Self>) {
        let Some((id, name)) = self.chosen(cx) else {
            return;
        };
        self.docker(
            format!("docker {verb} {name} …"),
            vec![verb.into(), id],
            |this, _, cx| this.load_containers(cx),
            cx,
        );
    }

    fn logs(&mut self, cx: &mut Context<Self>) {
        let Some((id, name)) = self.chosen(cx) else {
            return;
        };
        let args = ["logs", "--tail", "300", "--timestamps", &id].map(String::from);
        self.docker(
            "读取日志…".into(),
            args.into(),
            move |this, text, cx| {
                this.docker_logs = Rc::new(
                    text.lines()
                        .map(|l| services::strip_ansi(l).into())
                        .collect(),
                );
                this.docker_log_title = format!("{name} 的日志");
                this.docker_scroll
                    .scroll_to_item(usize::MAX / 2, ScrollStrategy::Bottom);
                this.say("", cx);
            },
            cx,
        );
    }

    pub(super) fn docker_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                button("d-refresh", "刷新")
                    .on_click(cx.listener(|this, _, _, cx| this.load_containers(cx))),
            )
            .child(
                button("d-start", "启动")
                    .on_click(cx.listener(|this, _, _, cx| this.act("start", cx))),
            )
            .child(
                button("d-stop", "停止")
                    .on_click(cx.listener(|this, _, _, cx| this.act("stop", cx))),
            )
            .child(
                button("d-restart", "重启")
                    .on_click(cx.listener(|this, _, _, cx| this.act("restart", cx))),
            )
            .child(
                button("d-logs", "查看日志").on_click(cx.listener(|this, _, _, cx| this.logs(cx))),
            );
        let widths = [200., 180., 220.];
        let header = columns(["状态", "名称", "镜像", "端口"].map(String::from), widths);
        let rows = self.containers.iter().enumerate().map(|(index, c)| {
            let id = c.id.clone();
            let dot = if c.running() { "●" } else { "○" };
            columns(
                [
                    format!("{dot} {}", c.status),
                    c.name.clone(),
                    c.image.clone(),
                    c.ports.clone(),
                ],
                widths,
            )
            .id(("container", index))
            .cursor_pointer()
            .when(self.container.as_ref() == Some(&c.id), |d| {
                d.bg(rgb(crate::style::ACCENT_SOFT))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.container = Some(id.clone());
                if event.click_count() == 2 {
                    this.logs(cx);
                }
                cx.notify();
            }))
        });
        let list = div()
            .id("container-list")
            .h(px(180.))
            .flex_none()
            .overflow_y_scroll()
            .text_sm()
            .children(rows);
        let copied = self.docker_logs.clone();
        let tools = div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.docker_log_title.clone())
            .child(button("d-copy", "复制日志").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.join("\n")))
            }));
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
            .child(output(
                "docker-output",
                self.docker_logs.clone(),
                &self.docker_scroll,
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(crate::style::MUTED))
                    .child(self.message.clone().unwrap_or_default()),
            )
            .into_any_element()
    }
}
