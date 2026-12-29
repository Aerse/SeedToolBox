//! Panels shown instead of the request: code, folder settings and environments.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ApiView, tree};
use crate::api::model::{AUTH_TYPES, Environment, Folder, KeyValue, new_id};
use crate::api::{codegen, engine, import, kv};

fn home() -> std::path::PathBuf {
    std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
}

fn close_button<T: 'static>(api: Entity<ApiView>, cx: &mut Context<T>) -> Button {
    Button::new("close-panel")
        .small()
        .label("返回请求")
        .on_click(cx.listener(move |_, _, _, cx| {
            api.update(cx, |api, cx| {
                api.panel = None;
                cx.notify();
            })
        }))
}

struct CodePanel {
    api: Entity<ApiView>,
    request: engine::Prepared,
    language: usize,
    text: Entity<TextareaState>,
}

impl CodePanel {
    fn show(&mut self, language: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.language = language;
        let code = codegen::generate(codegen::LANGUAGES[language], &self.request);
        self.text.update(cx, |s, cx| s.set_value(code, window, cx));
        cx.notify();
    }
}

impl Render for CodePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child("生成代码")
                    .children(codegen::LANGUAGES.iter().enumerate().map(|(i, name)| {
                        Button::new(("language", i))
                            .small()
                            .label(*name)
                            .when(i == self.language, |b| b.primary())
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.show(i, window, cx)),
                            )
                    }))
                    .child(
                        Button::new("copy-code")
                            .small()
                            .label("复制")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let code = this.text.read(cx).value().to_string();
                                cx.write_to_clipboard(ClipboardItem::new_string(code));
                            })),
                    )
                    .child(close_button(self.api.clone(), cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&self.text).h_full()),
            )
    }
}

/// Settings of a collection or folder; every edit is stored at once.
struct FolderPanel {
    api: Entity<ApiView>,
    id: String,
    top: bool,
    section: usize,
    auth: String,
    place: String,
    lines: [Entity<InputState>; 6],
    areas: [Entity<TextareaState>; 3],
    variables: Entity<kv::KvEditor>,
    _subscriptions: Vec<Subscription>,
}

impl FolderPanel {
    fn new(
        api: Entity<ApiView>,
        folder: &Folder,
        top: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let auth = &folder.auth;
        let lines = [
            &folder.name,
            &auth.token,
            &auth.username,
            &auth.password,
            &auth.key,
            &auth.value,
        ]
        .map(|value| {
            let value = value.clone();
            let state = cx.new(|cx| InputState::new(window, cx).default_value(value));
            subscriptions.push(
                cx.subscribe(&state, |this: &mut Self, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.store(cx);
                    }
                }),
            );
            state
        });
        let areas = [&folder.pre_script, &folder.test_script, &folder.description].map(|value| {
            let value = value.clone();
            let state = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .soft_wrap(true)
                    .default_value(value)
            });
            subscriptions.push(
                cx.subscribe(&state, |this: &mut Self, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.store(cx);
                    }
                }),
            );
            state
        });
        let variables = cx.new(|cx| {
            let columns = kv::Columns {
                file: false,
                secret: true,
            };
            let mut editor = kv::KvEditor::new(columns, window, cx);
            editor.set(&folder.variables, window, cx);
            editor
        });
        subscriptions.push(
            cx.subscribe(&variables, |this: &mut Self, _, _: &kv::Changed, cx| {
                this.store(cx)
            }),
        );
        Self {
            api,
            id: folder.id.clone(),
            top,
            section: 0,
            auth: folder.auth.r#type.clone(),
            place: folder.auth.r#in.clone(),
            lines,
            areas,
            variables,
            _subscriptions: subscriptions,
        }
    }

    fn store(&mut self, cx: &mut Context<Self>) {
        let line = |i: usize| self.lines[i].read(cx).value().to_string();
        let area = |i: usize| self.areas[i].read(cx).value().to_string();
        let [name, token, username, password, key, value] = std::array::from_fn(line);
        let [pre, test, description] = std::array::from_fn(area);
        let variables = self.variables.read(cx).items(cx);
        let (id, auth, place) = (self.id.clone(), self.auth.clone(), self.place.clone());
        self.api.update(cx, |api, cx| {
            let Some(f) = tree::folder_mut(&mut api.data.collections, &id) else {
                return;
            };
            if !name.trim().is_empty() {
                f.name = name;
            }
            f.auth.r#type = auth;
            f.auth.r#in = place;
            f.auth.token = token;
            f.auth.username = username;
            f.auth.password = password;
            f.auth.key = key;
            f.auth.value = value;
            f.pre_script = pre;
            f.test_script = test;
            f.description = description;
            f.variables = variables;
            api.persist_later(cx);
            cx.notify();
        });
    }

    fn auth_section(&self, cx: &mut Context<Self>) -> Div {
        let kinds = AUTH_TYPES
            .iter()
            .filter(|a| !(self.top && a.0 == "inherit"))
            .enumerate()
            .map(|(i, &(value, label))| {
                Button::new(("folder-auth", i))
                    .small()
                    .label(label)
                    .when(value == self.auth, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.auth = value.into();
                        this.store(cx);
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let field = |label: &'static str, i: usize| {
            div()
                .flex()
                .gap_2()
                .child(div().w(px(90.)).child(label))
                .child(div().flex_1().child(Input::new(&self.lines[i])))
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().flex_wrap().gap_1().children(kinds));
        match self.auth.as_str() {
            "bearer" => body.child(field("Token", 1)),
            "basic" => body.child(field("用户名", 2)).child(field("密码", 3)),
            "apikey" => body.child(field("Key", 4)).child(field("Value", 5)).child(
                div().child(
                    Button::new("folder-in")
                        .small()
                        .label(if self.place == "query" {
                            "添加到 URL 参数"
                        } else {
                            "添加到请求头"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.place = if this.place == "query" {
                                "header".into()
                            } else {
                                "query".into()
                            };
                            this.store(cx);
                            cx.notify();
                        })),
                ),
            ),
            _ => body,
        }
    }
}

impl Render for FolderPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut names = vec!["认证", "前置脚本", "测试脚本", "说明"];
        if self.top {
            names.push("集合变量");
        }
        let area = |i: usize, hint: &'static str| {
            div().h_full().flex().flex_col().child(hint).child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&self.areas[i]).h_full()),
            )
        };
        let content = match self.section {
            0 => self.auth_section(cx),
            1 => area(
                0,
                "在这里的每个请求发送前先运行（先外层后里层，最后是请求自己的脚本）。",
            ),
            2 => area(1, "在这里的每个请求收到响应后运行。"),
            3 => area(2, "说明"),
            _ => div().child(self.variables.clone()),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(if self.top {
                        "集合设置"
                    } else {
                        "文件夹设置"
                    })
                    .child(div().flex_1().child(Input::new(&self.lines[0])))
                    .child(close_button(self.api.clone(), cx)),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .children(names.into_iter().enumerate().map(|(i, name)| {
                        Button::new(("folder-section", i))
                            .small()
                            .label(name)
                            .when(i == self.section, |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.section = i;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .id("folder-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
    }
}

/// The global variables (selected = None) and the environments.
struct EnvironmentPanel {
    api: Entity<ApiView>,
    selected: Option<String>,
    name: Entity<InputState>,
    variables: Entity<kv::KvEditor>,
    /// Set while the editors are being filled, so that is not stored.
    loading: bool,
    /// Outcome of the last export.
    message: String,
    _subscriptions: [Subscription; 3],
}

impl EnvironmentPanel {
    fn new(api: Entity<ApiView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let variables = cx.new(|cx| {
            let columns = kv::Columns {
                file: false,
                secret: true,
            };
            kv::KvEditor::new(columns, window, cx)
        });
        let a = cx.subscribe(&name, |this: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.store(cx);
            }
        });
        let b = cx.subscribe(&variables, |this: &mut Self, _, _: &kv::Changed, cx| {
            this.store(cx)
        });
        // Imports change the list from outside.
        let c = cx.observe(&api, |_, _, cx| cx.notify());
        let active = api.read(cx).data.active_environment.clone();
        let mut this = Self {
            api,
            selected: None,
            name,
            variables,
            loading: false,
            message: String::new(),
            _subscriptions: [a, b, c],
        };
        this.select(Some(active).filter(|a| !a.is_empty()), window, cx);
        this
    }

    fn current(&self, cx: &App) -> (String, Vec<KeyValue>) {
        let data = &self.api.read(cx).data;
        match &self.selected {
            Some(id) => data
                .environments
                .iter()
                .find(|e| &e.id == id)
                .map(|e| (e.name.clone(), e.variables.clone()))
                .unwrap_or_default(),
            None => ("全局变量".into(), data.globals.clone()),
        }
    }

    fn select(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = id;
        let (name, variables) = self.current(cx);
        self.loading = true;
        self.name.update(cx, |s, cx| s.set_value(name, window, cx));
        self.variables
            .update(cx, |s, cx| s.set(&variables, window, cx));
        self.loading = false;
        cx.notify();
    }

    fn store(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let name = self.name.read(cx).value().to_string();
        let variables = self.variables.read(cx).items(cx);
        let selected = self.selected.clone();
        self.api.update(cx, |api, cx| {
            match selected {
                Some(id) => {
                    let Some(e) = api.data.environments.iter_mut().find(|e| e.id == id) else {
                        return;
                    };
                    if !name.trim().is_empty() {
                        e.name = name;
                    }
                    e.variables = variables;
                }
                None => api.data.globals = variables,
            }
            api.persist_later(cx);
            cx.notify();
        });
        cx.notify();
    }

    fn add(&mut self, environment: Environment, window: &mut Window, cx: &mut Context<Self>) {
        let id = environment.id.clone();
        self.api.update(cx, |api, cx| {
            api.data.environments.push(environment);
            api.persist();
            cx.notify();
        });
        self.select(Some(id), window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let text = format!("删除环境「{}」？", self.current(cx).0);
        let panel = cx.entity();
        crate::dialogs::confirm(text, window, cx, move |window, cx| {
            panel.update(cx, |this, cx| {
                this.api.update(cx, |api, cx| {
                    api.data.environments.retain(|e| e.id != id);
                    if api.data.active_environment == id {
                        api.data.active_environment.clear();
                    }
                    api.persist();
                    cx.notify();
                });
                this.select(None, window, cx);
            });
        });
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let api = self.api.clone();
        // The same importer as the sidebar's, which also takes collections.
        api.update(cx, |api, cx| api.import_files(window, cx));
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (name, variables) = self.current(cx);
        let scope = if self.selected.is_some() {
            "environment"
        } else {
            "globals"
        };
        let secret = variables.iter().any(|v| v.secret);
        let text =
            serde_json::to_string_pretty(&import::write_environment(&name, &variables, scope))
                .unwrap_or_default();
        let file = format!("{name}.postman_environment.json");
        crate::listtools::save(
            text,
            &home(),
            &file,
            window,
            cx,
            move |this: &mut Self, r| {
                let mut message = r.unwrap_or_else(|e| e);
                if secret {
                    message += "（机密变量也写进去了，注意保管）";
                }
                this.message = message;
            },
        );
    }
}

impl Render for EnvironmentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries: Vec<(Option<String>, String)> =
            std::iter::once((None, "🌐 全局变量".to_string()))
                .chain(
                    self.api
                        .read(cx)
                        .data
                        .environments
                        .iter()
                        .map(|e| (Some(e.id.clone()), e.name.clone())),
                )
                .collect();
        let list = entries.into_iter().enumerate().map(|(i, (id, name))| {
            Button::new(("environment-entry", i))
                .ghost()
                .small()
                .label(name)
                .when(id == self.selected, |b| b.primary())
                .on_click(
                    cx.listener(move |this, _, window, cx| this.select(id.clone(), window, cx)),
                )
        });
        let list: Vec<_> = list.collect();
        let tool = |id: &'static str, label: &'static str| Button::new(id).small().label(label);
        let global = self.selected.is_none();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child("管理环境")
                    .child(tool("env-new", "新建").on_click(cx.listener(
                        |this, _, window, cx| {
                            let n = this.api.read(cx).data.environments.len() + 1;
                            let environment = Environment {
                                name: format!("新环境 {n}"),
                                ..Environment::default()
                            };
                            this.add(environment, window, cx);
                        },
                    )))
                    .child(tool("env-copy", "复制").on_click(cx.listener(
                        |this, _, window, cx| {
                            let (name, variables) = this.current(cx);
                            let environment = Environment {
                                id: new_id(),
                                name: format!("{name} 副本"),
                                variables,
                            };
                            this.add(environment, window, cx);
                        },
                    )))
                    .child(
                        tool("env-delete", "删除")
                            .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
                    )
                    .child(
                        tool("env-import", "导入…")
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    )
                    .child(
                        tool("env-export", "导出…")
                            .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
                    )
                    .child(close_button(self.api.clone(), cx))
                    .child(self.message.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id("environment-list")
                            .w(px(170.))
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .children(list),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(if global {
                                div().child("全局变量（所有集合和环境都能用）")
                            } else {
                                div().child(Input::new(&self.name))
                            })
                            .child("请求里用 {{变量}} 引用。取值先看局部变量，再看数据文件、环境、集合，最后是全局。机密变量的值不显示在界面上。")
                            .child(
                                div()
                                    .id("environment-variables")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .child(self.variables.clone()),
                            ),
                    ),
            )
    }
}

impl ApiView {
    pub(super) fn open_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.run_context();
        let folders: Vec<&Folder> = context.path.iter().collect();
        let draft = &self.tab().draft;
        let auth = engine::resolve_auth(&draft.auth, &folders);
        let mut missing = Default::default();
        let request = match engine::prepare(draft, &auth, &context.vars, &mut missing) {
            Ok(request) => request,
            Err(error) => return self.say(error, cx),
        };
        let api = cx.entity();
        let panel = cx.new(|cx| {
            let mut panel = CodePanel {
                api,
                request,
                language: 0,
                text: cx.new(|cx| TextareaState::new(window, cx)),
            };
            panel.show(0, window, cx);
            panel
        });
        self.panel = Some(panel.into());
        cx.notify();
    }

    pub(super) fn open_settings(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = tree::folder(&self.data.collections, id).cloned() else {
            return;
        };
        let top = self.data.collections.iter().any(|c| c.id == id);
        let api = cx.entity();
        let panel = cx.new(|cx| FolderPanel::new(api, &folder, top, window, cx));
        self.panel = Some(panel.into());
        cx.notify();
    }

    pub(super) fn open_environments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let api = cx.entity();
        // The panel reads this view, so it is built once this update is over.
        window.defer(cx, move |window, cx| {
            let owner = api.clone();
            let panel = cx.new(|cx| EnvironmentPanel::new(owner, window, cx));
            api.update(cx, |api, cx| {
                api.panel = Some(panel.into());
                cx.notify();
            });
        });
    }
}
