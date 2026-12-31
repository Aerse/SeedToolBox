//! Layout: sidebar, tab strip, request editor and response.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ApiView;
use crate::api::model::{AUTH_TYPES, BODY_MODES, Request};

const SECTIONS: [&str; 8] = [
    "Params",
    "认证",
    "请求头",
    "请求体",
    "前置脚本",
    "测试",
    "设置",
    "说明",
];
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

fn row(label: &'static str, field: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().w(px(90.)).child(label))
        .child(div().flex_1().child(field))
}

fn area(state: &Entity<TextareaState>) -> Div {
    div().h_full().child(Textarea::new(state).h_full())
}

impl ApiView {
    fn tab_strip(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let chips = self.tabs.iter().enumerate().map(|(i, tab)| {
            let key = tab.key;
            let name = match tab.draft.name.as_str() {
                "" => "未命名",
                name => name,
            };
            let mark = if self.is_dirty(i) { " ●" } else { "" };
            let label = format!("{} {name}{mark}", tab.draft.method);
            div()
                .flex()
                .items_center()
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close_tab(key, window, cx)),
                )
                .child(
                    Button::new(("tab", key))
                        .small()
                        .label(label)
                        .when(i == self.active, |b| b.primary())
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.select_tab(i, window, cx)),
                        ),
                )
                .child(
                    Button::new(("close", key))
                        .ghost()
                        .small()
                        .label("×")
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.close_tab(key, window, cx)),
                        ),
                )
        });
        let environment = super::tree::environment(&self.data)
            .map_or("无环境".to_string(), |e| e.0.to_string());
        let choices: Vec<(String, String)> = std::iter::once((String::new(), "无环境".to_string()))
            .chain(
                self.data
                    .environments
                    .iter()
                    .map(|e| (e.id.clone(), e.name.clone())),
            )
            .collect();
        let view = cx.entity();
        // 窄窗口下环境按钮单独占一行，避免被裁掉。
        div()
            .flex()
            .items_start()
            .gap_2()
            .when(narrow, |d| d.flex_wrap())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(narrow, |d| d.flex_none().w_full())
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(chips)
                    .child(
                        Button::new("new-tab")
                            .small()
                            .label("+")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_tab(String::new(), Request::default(), window, cx)
                            })),
                    ),
            )
            .child(
                Button::new("environments")
                    .small()
                    .label("管理环境和全局变量")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_environments(window, cx)),
                    ),
            )
            .child(
                Button::new("environment")
                    .small()
                    .label(format!("环境：{environment} ▾"))
                    .dropdown_menu(move |mut menu, _, _| {
                        for (id, name) in choices.clone() {
                            let view = view.clone();
                            menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.data.active_environment = id.clone();
                                    this.persist();
                                    cx.notify();
                                })
                            }));
                        }
                        menu
                    }),
            )
    }

    fn url_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let method = self.tab().draft.method.clone();
        let sending = self.tab().sending.is_some();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.inputs.name)))
                    .child(
                        Button::new("save")
                            .label("保存")
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    )
                    .child(
                        Button::new("code").label("代码").on_click(
                            cx.listener(|this, _, window, cx| this.open_code(window, cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(Button::new("method").label(method).dropdown_menu(
                        move |mut menu, _, _| {
                            for m in METHODS {
                                let view = view.clone();
                                menu =
                                    menu.item(PopupMenuItem::new(m).on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.edit(cx, |d| d.method = m.into())
                                        })
                                    }));
                            }
                            menu
                        },
                    ))
                    .child({
                        let url = self.tab().draft.url.clone();
                        let hint = self.run_context().vars.describe(&url);
                        div()
                            .id("url-box")
                            .flex_1()
                            .child(Input::new(&self.inputs.url))
                            .when(!hint.is_empty(), |d| {
                                d.tooltip(move |window, cx| {
                                    Tooltip::new(hint.clone()).build(window, cx)
                                })
                            })
                    })
                    .child(
                        Button::new("send")
                            .primary()
                            .label(if sending { "取消" } else { "发送" })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if sending {
                                    this.cancel(cx)
                                } else {
                                    this.send(window, cx)
                                }
                            })),
                    ),
            )
    }

    /// A row of buttons of which one is selected.
    fn radio(
        &self,
        id: &'static str,
        options: &[(&'static str, &'static str)],
        selected: &str,
        set: fn(&mut Request, &str),
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(options.iter().enumerate().map(|(i, &(value, label))| {
                Button::new((id, i))
                    .small()
                    .label(label)
                    .when(value == selected, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| this.edit(cx, |d| set(d, value))))
            }))
    }

    fn auth(&self, cx: &mut Context<Self>) -> Div {
        let auth = self.tab().draft.auth.clone();
        let inputs = &self.inputs;
        let kinds = self.radio(
            "auth",
            &AUTH_TYPES,
            &auth.r#type,
            |d, v| d.auth.r#type = v.into(),
            cx,
        );
        let body = div().flex().flex_col().gap_2().child(kinds);
        match auth.r#type.as_str() {
            "bearer" => body.child(row("Token", Input::new(&inputs.token))),
            "basic" => body
                .child(row("用户名", Input::new(&inputs.username)))
                .child(row("密码", Input::new(&inputs.password))),
            "apikey" => body
                .child(row("Key", Input::new(&inputs.key)))
                .child(row("Value", Input::new(&inputs.value)))
                .child(row(
                    "添加到",
                    self.radio(
                        "in",
                        &[("header", "请求头"), ("query", "URL 参数")],
                        &auth.r#in,
                        |d, v| d.auth.r#in = v.into(),
                        cx,
                    ),
                )),
            "inherit" => body.child(self.inherited()),
            _ => body,
        }
    }

    fn inherited(&self) -> String {
        let Some((path, _)) = super::tree::find(&self.data, &self.tab().request_id) else {
            return "请求还没保存到集合里，继承时相当于不认证。".into();
        };
        match path.iter().rev().find(|f| f.auth.r#type != "inherit") {
            Some(folder) => {
                let label = AUTH_TYPES
                    .iter()
                    .find(|a| a.0 == folder.auth.r#type)
                    .map_or("", |a| a.1);
                format!("使用「{}」的认证：{label}", folder.name)
            }
            None => "上级都没有设置认证。".into(),
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        let body = &self.tab().draft.body;
        let (mode, language) = (body.mode.clone(), body.language.clone());
        let inputs = &self.inputs;
        let modes = self.radio(
            "mode",
            &BODY_MODES,
            &mode,
            |d, v| d.body.mode = v.into(),
            cx,
        );
        let content =
            match mode.as_str() {
                "raw" => div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .h_full()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.radio(
                                "language",
                                &[
                                    ("json", "json"),
                                    ("text", "text"),
                                    ("xml", "xml"),
                                    ("html", "html"),
                                    ("javascript", "javascript"),
                                ],
                                &language,
                                |d, v| d.body.language = v.into(),
                                cx,
                            ))
                            .child(Button::new("pretty").small().label("格式化").on_click(
                                cx.listener(|this, _, window, cx| {
                                    let raw = this.tab().draft.body.raw.clone();
                                    let pretty = crate::api::import::pretty(&raw);
                                    this.inputs
                                        .raw
                                        .update(cx, |s, cx| s.set_value(pretty, window, cx));
                                    this.pull(window, cx);
                                }),
                            )),
                    )
                    .child(div().flex_1().min_h_0().child(area(&inputs.raw))),
                "urlencoded" => div().child(inputs.url_encoded.clone()),
                "formdata" => div().child(inputs.form_data.clone()),
                "file" => div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&inputs.file)))
                    .child(Button::new("body-file").label("选择文件…").on_click(
                        cx.listener(|this, _, window, cx| this.pick_body_file(window, cx)),
                    )),
                _ => div().child("这个请求没有请求体"),
            };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .h_full()
            .child(modes)
            .child(div().flex_1().min_h_0().child(content))
    }

    fn pick_body_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.first().map(|p| p.display().to_string()) else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.inputs
                    .file
                    .update(cx, |s, cx| s.set_value(path, window, cx));
                this.pull(window, cx);
            });
        })
        .detach();
    }

    fn settings(&self, cx: &mut Context<Self>) -> Div {
        let options = &self.tab().draft.options;
        let check = |id: &'static str, label: &'static str, on: bool| {
            Checkbox::new(id).label(label).checked(on)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("超时（秒）", Input::new(&self.inputs.timeout)))
            .child(
                check("redirects", "自动跟随重定向", options.follow_redirects).on_click(
                    cx.listener(|this, on: &bool, _, cx| {
                        this.edit(cx, |d| d.options.follow_redirects = *on)
                    }),
                ),
            )
            .child(
                check(
                    "ssl",
                    "不校验 SSL 证书（自签名证书时用）",
                    options.ignore_ssl,
                )
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.edit(cx, |d| d.options.ignore_ssl = *on)
                })),
            )
            .child(row("代理", Input::new(&self.inputs.proxy)))
            .child("代理写成 http://host:port，留空时用系统代理。")
    }

    fn snippets(
        &self,
        state: &Entity<TextareaState>,
        list: &'static [(&'static str, &'static str)],
        cx: &mut Context<Self>,
    ) -> Div {
        let view = cx.entity();
        let target = state.clone();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .h_full()
            .child(
                div().child(
                    Button::new("snippets")
                        .small()
                        .label("代码片段 ▾")
                        .dropdown_menu(move |mut menu, _, _| {
                            for &(name, code) in list {
                                let (view, target) = (view.clone(), target.clone());
                                menu = menu.item(PopupMenuItem::new(name).on_click(
                                    move |_, window, cx| {
                                        let mut text = target.read(cx).value().to_string();
                                        if !text.is_empty() && !text.ends_with('\n') {
                                            text.push('\n');
                                        }
                                        text.push_str(code);
                                        target.update(cx, |s, cx| s.set_value(text, window, cx));
                                        view.update(cx, |this, cx| this.pull(window, cx));
                                    },
                                ));
                            }
                            menu
                        }),
                ),
            )
            .child(div().flex_1().min_h_0().child(area(state)))
    }

    fn section(&self, cx: &mut Context<Self>) -> AnyElement {
        let inputs = &self.inputs;
        match self.section {
            0 => div().child(inputs.params.clone()).into_any_element(),
            1 => self.auth(cx).into_any_element(),
            2 => div().child(inputs.headers.clone()).into_any_element(),
            3 => self.body(cx).into_any_element(),
            4 => self
                .snippets(&inputs.pre, super::snippets::PRE, cx)
                .into_any_element(),
            5 => self
                .snippets(&inputs.test, super::snippets::TEST, cx)
                .into_any_element(),
            6 => self.settings(cx).into_any_element(),
            _ => area(&inputs.description).into_any_element(),
        }
    }

    fn request_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .child(self.url_row(cx))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .children(SECTIONS.iter().enumerate().map(|(i, name)| {
                        Button::new(("section", i))
                            .ghost()
                            .small()
                            .label(*name)
                            .when(i == self.section, |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.section = i;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .id("section-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.section(cx)),
            )
    }
}

impl Render for ApiView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = crate::style::narrow(window);
        let browsing = narrow && self.browsing;
        let request = self.request_pane(cx).into_any_element();
        let response = self.response_pane(cx).into_any_element();
        let bar = self.bar(cx);
        let split = div()
            .flex_1()
            .min_h_0()
            .flex()
            .when(narrow || !self.data.side_by_side, |d| d.flex_col())
            .gap_1()
            .child(div().flex_1().min_h_0().min_w_0().child(request))
            .child(div().flex_1().min_h_0().min_w_0().child(response));
        let page = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .when(narrow, |d| d.flex_col())
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if !e.keystroke.modifiers.control {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "s" => this.save(window, cx),
                    "enter" if this.tab().sending.is_some() => this.cancel(cx),
                    "enter" => this.send(window, cx),
                    "t" => this.new_tab(String::new(), Request::default(), window, cx),
                    "w" => this.close_tab(this.tab().key, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<SidebarEdge>, _, cx| {
                    let x = event.event.position.x - event.bounds.origin.x;
                    this.data.sidebar_width = f64::from(f32::from(x)).clamp(180., 500.);
                    this.persist_later(cx);
                    cx.notify();
                }),
            )
            .when(narrow, |d| {
                let label = if browsing {
                    "← 返回请求"
                } else {
                    "集合与历史"
                };
                d.child(
                    div().flex_none().flex().px_2().child(
                        Button::new("api-browse")
                            .small()
                            .label(label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.browsing = !this.browsing;
                                cx.notify();
                            })),
                    ),
                )
            })
            .when(!narrow, |d| {
                d.child(self.sidebar(false, cx)).child(
                    div()
                        .id("api-sidebar-edge")
                        .w(px(4.))
                        .h_full()
                        .flex_none()
                        .cursor_col_resize()
                        .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| SidebarEdge)),
                )
            })
            .when(browsing, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.sidebar(true, cx)),
                )
            })
            .when(!browsing, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .p_1()
                        .gap_1()
                        .child(self.tab_strip(narrow, cx))
                        .map(|d| match &self.panel {
                            Some(panel) => d.child(div().flex_1().min_h_0().child(panel.clone())),
                            None => d.child(split),
                        })
                        .child(div().child(self.status.clone())),
                )
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(bar)
            .child(page)
    }
}

/// What is dragged when the sidebar's right edge is pulled.
struct SidebarEdge;

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
