//! The response pane: body, headers, cookies, tests and console.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ApiView;
use crate::api::engine::Outcome;
use crate::api::model::{Example, KeyValue, new_id};

/// Only this much of a body is laid out on screen.
const SHOWN: usize = 200_000;

fn clip(text: &str) -> String {
    if text.len() <= SHOWN {
        return text.to_string();
    }
    let mut end = SHOWN;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n…（界面只显示前 200 KB，复制和保存是完整的）",
        &text[..end]
    )
}

impl ApiView {
    fn response_lines(&self, o: &Outcome) -> Vec<String> {
        let response = o.response.as_ref();
        match self.response_tab {
            0 => response.map_or_else(Vec::new, |r| {
                let text = if r.is_bitmap() {
                    format!("二进制内容（{}），用「保存到文件」查看", r.content_type)
                } else if self.body_view == 1 {
                    clip(&r.text)
                } else {
                    let xml = r
                        .content_type
                        .contains("xml")
                        .then(|| crate::format::pretty_xml(&r.text));
                    clip(
                        &xml.flatten()
                            .unwrap_or_else(|| crate::api::import::pretty(&r.text)),
                    )
                };
                text.lines().map(str::to_string).collect()
            }),
            1 => response.map_or_else(Vec::new, |r| {
                r.headers.iter().map(|(k, v)| format!("{k}: {v}")).collect()
            }),
            2 => response.map_or_else(Vec::new, |r| {
                r.cookies
                    .iter()
                    .map(|c| {
                        let mut line =
                            format!("{} = {}　域 {}　路径 {}", c.name, c.value, c.domain, c.path);
                        if !c.expires.is_empty() {
                            line += &format!("　过期 {}", c.expires);
                        }
                        if c.http_only {
                            line += "　HttpOnly";
                        }
                        if c.secure {
                            line += "　Secure";
                        }
                        line
                    })
                    .collect()
            }),
            3 if o.tests.is_empty() => {
                vec!["这次没有运行测试。在请求的「测试」页写 pm.test(...)。".into()]
            }
            3 => o
                .tests
                .iter()
                .map(|t| match &t.error {
                    e if !t.passed && !e.is_empty() => format!("失败　{}：{e}", t.name),
                    _ => format!("{}　{}", if t.passed { "通过" } else { "失败" }, t.name),
                })
                .collect(),
            _ => {
                let mut lines = o.console.clone();
                if let Some(error) = &o.error {
                    lines.push(format!("错误：{error}"));
                }
                lines
            }
        }
    }

    fn save_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.tab().outcome.as_ref().and_then(|o| o.response.clone()) else {
            return;
        };
        let extension = match r.content_type.as_str() {
            t if t.contains("json") => "json",
            t if t.contains("html") => "html",
            t if t.contains("xml") => "xml",
            "image/png" => "png",
            "image/jpeg" => "jpg",
            t if t.starts_with("image/") => "image",
            _ => "txt",
        };
        let folder = std::env::var_os("USERPROFILE")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(&format!("response.{extension}")));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let message = match std::fs::write(&path, r.bytes.as_slice()) {
                Ok(()) => format!("已保存到 {}", path.display()),
                Err(e) => format!("保存失败：{e}"),
            };
            let _ = this.update_in(cx, |this, _, cx| this.say(message, cx));
        })
        .detach();
    }

    fn save_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tab().request_id.clone();
        if super::tree::find(&self.data, &id).is_none() {
            return self.say("先把请求保存到集合，才能存示例", cx);
        }
        let Some(r) = self.tab().outcome.as_ref().and_then(|o| o.response.clone()) else {
            return;
        };
        let name = format!("{} {}", r.status, r.reason);
        let view = cx.entity();
        crate::dialogs::form(
            "存为示例",
            &[("名称", name)],
            window,
            cx,
            move |values, _, cx| {
                let example = Example {
                    id: new_id(),
                    name: values[0].clone(),
                    status: r.status,
                    status_text: r.reason.clone(),
                    headers: r
                        .headers
                        .iter()
                        .map(|(k, v)| KeyValue::new(k.clone(), v.clone()))
                        .collect(),
                    body: r.text.clone(),
                };
                view.update(cx, |this, cx| {
                    if let Some(saved) = super::tree::request_mut(&mut this.data.collections, &id) {
                        saved.examples.push(example);
                        this.persist();
                        this.say("已存为示例", cx);
                    }
                });
                true
            },
        );
    }

    pub(super) fn response_pane(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab();
        let outcome = tab.outcome.as_ref();
        let response = outcome.and_then(|o| o.response.as_ref());
        let (status, color) = if tab.sending.is_some() {
            ("发送中…".to_string(), 0x888888)
        } else {
            match outcome {
                None => ("还没有发送".into(), 0x888888),
                Some(o) if o.skipped => ("已跳过".into(), 0x888888),
                Some(o) => match &o.response {
                    Some(r) => (
                        format!(
                            "{} {}　{} ms · {} · {} {}",
                            r.status,
                            r.reason,
                            r.milliseconds,
                            crate::hashview::size_text(r.bytes.len() as u64),
                            r.version,
                            r.final_url
                        ),
                        match r.status {
                            200..300 => 0x2e9e4f,
                            300..400 => 0xc98a10,
                            _ => 0xd64545,
                        },
                    ),
                    None => (o.error.clone().unwrap_or_default(), 0xd64545),
                },
            }
        };
        let count = |n: usize| {
            if n == 0 {
                String::new()
            } else {
                format!(" ({n})")
            }
        };
        let passed = outcome.map_or(0, |o| o.tests.iter().filter(|t| t.passed).count());
        let tests = outcome.map_or(0, |o| o.tests.len());
        let names = [
            "响应体".to_string(),
            format!("响应头{}", count(response.map_or(0, |r| r.headers.len()))),
            format!("Cookies{}", count(response.map_or(0, |r| r.cookies.len()))),
            if tests == 0 {
                "测试结果".into()
            } else {
                format!("测试结果 ({passed}/{tests})")
            },
            format!("控制台{}", count(outcome.map_or(0, |o| o.console.len()))),
        ];
        let lines = outcome.map_or_else(Vec::new, |o| self.response_lines(o));
        let has_body = response.is_some();
        let response = response.cloned();
        let special = match &response {
            Some(r) if self.response_tab == 0 && self.body_view == 2 => Some(self.tree_view(r, cx)),
            Some(r) if self.response_tab == 0 && self.body_view == 3 => Some(self.preview_view(r)),
            _ => None,
        };
        let lines = if special.is_some() { Vec::new() } else { lines };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child("响应")
                    .child(div().flex_1().text_color(rgb(color)).child(status))
                    .when(has_body, |d| {
                        d.child(Button::new("to-file").small().label("保存到文件").on_click(
                            cx.listener(|this, _, window, cx| this.save_body(window, cx)),
                        ))
                        .child(Button::new("example").small().label("存为示例").on_click(
                            cx.listener(|this, _, window, cx| this.save_example(window, cx)),
                        ))
                        .child(
                            Button::new("copy")
                                .small()
                                .label("复制")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let outcome = this.tab().outcome.as_ref();
                                    if let Some(r) = outcome.and_then(|o| o.response.as_ref()) {
                                        let text = r.text.clone();
                                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                                        this.say("已复制响应体", cx);
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("layout")
                            .small()
                            .label(if self.data.side_by_side {
                                "上下排列"
                            } else {
                                "左右排列"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.data.side_by_side = !this.data.side_by_side;
                                this.persist();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(names.into_iter().enumerate().map(|(i, name)| {
                        Button::new(("response-tab", i))
                            .ghost()
                            .small()
                            .label(name)
                            .when(i == self.response_tab, |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.response_tab = i;
                                cx.notify();
                            }))
                    }))
                    .when(self.response_tab == 0 && has_body, |d| {
                        let views = ["美化", "原文", "JSON 树", "预览"];
                        d.child(div().w(px(12.)))
                            .children(views.into_iter().enumerate().map(|(i, name)| {
                                Button::new(("body-view", i))
                                    .ghost()
                                    .small()
                                    .label(name)
                                    .when(i == self.body_view, |b| b.primary())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.body_view = i;
                                        cx.notify();
                                    }))
                            }))
                    }),
            )
            .child(
                div()
                    .id("response-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(lines.into_iter().map(|line| div().child(line)))
                    .children(special),
            )
    }
}
