//! The 环境变量 page.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::envvars::{self, Change, Var};

pub struct EnvVarsView {
    filter: Entity<InputState>,
    name: Entity<InputState>,
    value: Entity<TextareaState>,
    user: Vec<Var>,
    system: Vec<Var>,
    /// Scope of the editor, and the name of the variable it was opened from.
    system_scope: bool,
    original: Option<String>,
    as_list: bool,
    /// The stored value of a secret that has not been revealed; the text box is
    /// empty meanwhile.
    hidden: Option<String>,
    /// (by value rather than name, backwards); unsorted keeps the order read.
    sort: Option<(bool, bool)>,
    expand: bool,
    busy: bool,
    message: Option<String>,
    _subscription: Subscription,
}

const MASK: &str = "••••••••";

/// Whether a variable's value should stay off the screen until asked for.
fn secret(name: &str, value: &str) -> bool {
    let name = name.to_uppercase();
    let named = [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "_PWD",
        "CREDENTIAL",
        "CONNECTION",
    ]
    .iter()
    .any(|word| name.contains(word));
    // scheme://user:password@host
    let in_url = value.split_once("://").is_some_and(|(_, rest)| {
        let authority = rest.split('/').next().unwrap_or_default();
        authority
            .rsplit_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
    });
    named || in_url
}

fn scope_name(system: bool) -> &'static str {
    if system { "系统" } else { "用户" }
}

impl EnvVarsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("筛选名称或值"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("名称"));
        let value = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true));
        let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            filter,
            name,
            value,
            user: Vec::new(),
            system: Vec::new(),
            system_scope: false,
            original: None,
            as_list: false,
            hidden: None,
            sort: None,
            expand: false,
            busy: false,
            message: None,
            _subscription: subscription,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut errors = Vec::new();
        for (system, list) in [(false, &mut self.user), (true, &mut self.system)] {
            match envvars::read(system) {
                Ok(vars) => *list = vars,
                Err(e) => errors.push(format!("读取{}变量失败：{e}", scope_name(system))),
            }
        }
        self.message = (!errors.is_empty()).then(|| errors.join("  "));
        cx.notify();
    }

    fn scope(&self, system: bool) -> &[Var] {
        if system { &self.system } else { &self.user }
    }

    fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.message = Some(text.into());
        cx.notify();
    }

    /// Loads a variable into the editor; `None` starts a new one.
    fn edit(
        &mut self,
        system: bool,
        var: Option<Var>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.system_scope = system;
        self.original = var.as_ref().map(|v| v.name.clone());
        self.as_list = var.as_ref().is_some_and(envvars::looks_like_list);
        self.expand = var.as_ref().is_some_and(|v| v.expand);
        let (name, mut value) = var.map(|v| (v.name, v.value)).unwrap_or_default();
        self.hidden = secret(&name, &value).then(|| value.clone());
        if self.hidden.is_some() {
            value.clear();
        } else if self.as_list {
            value = envvars::to_lines(&value);
        }
        self.name.update(cx, |i, cx| i.set_value(name, window, cx));
        self.value
            .update(cx, |i, cx| i.set_value(value, window, cx));
        self.message = None;
        cx.notify();
    }

    /// The editor's value as it would be stored.
    fn edited(&self, cx: &App) -> String {
        if let Some(value) = &self.hidden {
            return value.clone();
        }
        let text = self.value.read(cx).value().to_string();
        if self.as_list {
            envvars::from_lines(&text)
        } else {
            text.replace(['\r', '\n'], "")
        }
    }

    fn set_list(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.hidden.is_some() {
            self.as_list = on;
            return cx.notify();
        }
        let value = self.edited(cx);
        self.as_list = on;
        let text = if on { envvars::to_lines(&value) } else { value };
        self.value.update(cx, |i, cx| i.set_value(text, window, cx));
        cx.notify();
    }

    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut text) = self.hidden.take() else {
            return;
        };
        if self.as_list {
            text = envvars::to_lines(&text);
        }
        self.value.update(cx, |i, cx| i.set_value(text, window, cx));
        cx.notify();
    }

    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The report quotes parts of the value.
        self.reveal(window, cx);
        let value = self.edited(cx);
        let report = envvars::check_paths(&value).unwrap_or_else(|problems| problems);
        self.say(report, cx);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() || name.contains(['=', '\0']) {
            return self.say("变量名不能为空，也不能包含 =", cx);
        }
        let value = self.edited(cx);
        if value.encode_utf16().count() > 32767 {
            return self.say("值太长（最多 32767 个字符）", cx);
        }
        let system = self.system_scope;
        let original = self.original.clone();
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let renamed = original.as_deref().is_some_and(|o| !same(o, &name));
        let var = Var {
            expand: self.expand || (original.is_none() && value.contains('%')),
            name: name.clone(),
            value,
        };
        let mut changes = vec![Change::Set(var)];
        if let Some(old) = original.as_ref().filter(|_| renamed) {
            changes.push(Change::Delete(old.clone()));
        }
        let exists = (renamed || original.is_none())
            && self.scope(system).iter().any(|v| same(&v.name, &name));
        let done = format!("已保存 {name}");
        if !exists {
            return self.apply(system, changes, done, Some(name), window, cx);
        }
        let view = cx.entity();
        let changes = std::cell::RefCell::new(Some(changes));
        crate::dialogs::confirm(
            format!("{name} 已存在，覆盖？"),
            window,
            cx,
            move |window, cx| {
                if let Some(changes) = changes.borrow_mut().take() {
                    view.update(cx, |this, cx| {
                        this.apply(
                            system,
                            changes,
                            done.clone(),
                            Some(name.clone()),
                            window,
                            cx,
                        )
                    });
                }
            },
        );
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.original.clone() else {
            return self.say("先选中要删除的变量", cx);
        };
        let system = self.system_scope;
        let view = cx.entity();
        crate::dialogs::confirm(
            format!("删除{}变量 {name}？\n删除前会备份。", scope_name(system)),
            window,
            cx,
            move |window, cx| {
                view.update(cx, |this, cx| {
                    let changes = vec![Change::Delete(name.clone())];
                    let done = format!("已删除 {name}");
                    this.apply(system, changes, done, None, window, cx)
                });
            },
        );
    }

    /// Writes in the background, then reloads and reopens `reopen`.
    fn apply(
        &mut self,
        system: bool,
        changes: Vec<Change>,
        done: String,
        reopen: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.say("正在保存…", cx);
        let work = cx
            .background_executor()
            .spawn(async move { envvars::apply(system, changes) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(backup) => {
                        this.refresh(cx);
                        let var = reopen.and_then(|name| {
                            this.scope(system).iter().find(|v| v.name == name).cloned()
                        });
                        this.edit(system, var, window, cx);
                        this.say(
                            format!(
                                "{done}，已通知其他程序（新打开的程序才会读到新值）。备份：{backup}"
                            ),
                            cx,
                        );
                    }
                    Err(e) => this.say(e, cx),
                }
            });
        })
        .detach();
    }

    fn open_backups(&mut self, cx: &mut Context<Self>) {
        let dir = envvars::backup_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return self.say(e.to_string(), cx);
        }
        drop(crate::win::start(&dir.to_string_lossy(), "", "", false));
    }

    fn list(&self, system: bool, query: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let mut shown: Vec<_> = self
            .scope(system)
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                v.name.to_lowercase().contains(query) || v.value.to_lowercase().contains(query)
            })
            .collect();
        if let Some((by_value, backwards)) = self.sort {
            shown.sort_by_cached_key(|(_, v)| {
                if by_value { &v.value } else { &v.name }.to_lowercase()
            });
            if backwards {
                shown.reverse();
            }
        }
        let header = |by_value: bool, label: &str| {
            let mark = match self.sort {
                Some((by, false)) if by == by_value => " ▲",
                Some((by, true)) if by == by_value => " ▼",
                _ => "",
            };
            div()
                .id((
                    if system { "system-head" } else { "user-head" },
                    by_value as usize,
                ))
                .cursor_pointer()
                .text_color(rgb(crate::style::MUTED))
                .child(format!("{label}{mark}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort = Some((by_value, this.sort == Some((by_value, false))));
                    cx.notify();
                }))
        };
        let head = div()
            .flex()
            .gap_2()
            .px_2()
            .child(header(false, "名称").w(px(180.)).flex_none())
            .child(header(true, "值").flex_1());
        let rows: Vec<_> = shown
            .into_iter()
            .map(|(index, v)| {
                let var = v.clone();
                let selected =
                    self.system_scope == system && self.original.as_ref() == Some(&v.name);
                let mut preview: String = v.value.chars().take(200).collect();
                if secret(&v.name, &v.value) {
                    preview = MASK.into();
                } else if preview.len() < v.value.len() {
                    preview.push('…');
                }
                div()
                    .id((if system { "system" } else { "user" }, index))
                    .flex_none()
                    .flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
                    .child(
                        div()
                            .w(px(180.))
                            .flex_none()
                            .truncate()
                            .child(v.name.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(preview))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit(system, Some(var.clone()), window, cx)
                    }))
            })
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(format!("{}变量", scope_name(system)))
            .child(head)
            .child(
                div()
                    .id(if system { "system-list" } else { "user-list" })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
    }
}

impl Render for EnvVarsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let status = self.message.clone().unwrap_or_else(|| {
            let mut text = format!(
                "用户变量 {} 个，系统变量 {} 个",
                self.user.len(),
                self.system.len()
            );
            if !crate::elevate::is_admin() {
                text += "  修改系统变量时会请求管理员权限";
            }
            text
        });
        let scope = scope_name(self.system_scope);
        let title = match &self.original {
            Some(name) => format!("{scope}变量：{name}"),
            None => format!("新建{scope}变量"),
        };
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(200.)).child(Input::new(&self.filter)))
            .child(
                Button::new("refresh")
                    .label("刷新")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("new-user")
                    .label("新建用户变量")
                    .on_click(cx.listener(|this, _, w, cx| this.edit(false, None, w, cx))),
            )
            .child(
                Button::new("new-system")
                    .label("新建系统变量")
                    .on_click(cx.listener(|this, _, w, cx| this.edit(true, None, w, cx))),
            )
            .child(
                Button::new("backups")
                    .label("打开备份文件夹")
                    .on_click(cx.listener(|this, _, _, cx| this.open_backups(cx))),
            );
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                Button::new("save")
                    .label("保存")
                    .primary()
                    .on_click(cx.listener(|this, _, w, cx| this.save(w, cx))),
            )
            .child(
                Button::new("delete")
                    .label("删除变量")
                    .on_click(cx.listener(|this, _, w, cx| this.delete(w, cx))),
            )
            .child(
                Button::new("folder")
                    .label("添加文件夹…")
                    .on_click(cx.listener(|this, _, w, cx| this.add_folder(w, cx))),
            )
            .child(
                Button::new("check")
                    .label("检查路径")
                    .on_click(cx.listener(|this, _, w, cx| this.check(w, cx))),
            );
        let editor = div()
            .w(px(380.))
            .flex()
            .flex_col()
            .gap_2()
            .child(title)
            .child(Input::new(&self.name))
            .child(
                Checkbox::new("as-list")
                    .label("按列表编辑（每行一项，保存时用 ; 连接）")
                    .checked(self.as_list)
                    .on_click(cx.listener(|this, on: &bool, w, cx| this.set_list(*on, w, cx))),
            )
            .child(
                Checkbox::new("expand")
                    .label("可扩展（值里的 %变量% 会被展开）")
                    .checked(self.expand)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.expand = *on;
                        cx.notify();
                    })),
            )
            .child(buttons)
            .child(div().flex_1().min_h_0().map(|d| {
                if self.hidden.is_none() {
                    return d.child(Textarea::new(&self.value).h_full());
                }
                d.flex().flex_col().items_start().gap_2().child(MASK).child(
                    Button::new("reveal")
                        .label("显示值")
                        .on_click(cx.listener(|this, _, w, cx| this.reveal(w, cx))),
                )
            }));
        div()
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(crate::style::heading(
                window,
                "环境变量",
                "编辑用户和系统环境变量；系统变量需要管理员权限，每次保存前会备份到 Data\\env-backup",
            ))
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_3()
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(self.list(false, &query, cx))
                            .child(self.list(true, &query, cx)),
                    )
                    .child(editor),
            )
            .child(div().text_sm().text_color(rgb(crate::style::MUTED)).child(status))
    }
}

impl EnvVarsView {
    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                let folder = folder.to_string_lossy().into_owned();
                this.reveal(window, cx);
                let mut value = this.edited(cx);
                if !value.is_empty() && !value.ends_with(';') {
                    value.push(';');
                }
                value += &folder;
                this.as_list = true;
                let text = envvars::to_lines(&value);
                this.value.update(cx, |i, cx| i.set_value(text, window, cx));
                cx.notify();
            });
        })
        .detach();
    }
}

impl crate::pagestate::Persist for EnvVarsView {
    fn save(&self, page: &mut crate::pagestate::Page, cx: &App) {
        page.input("filter", &self.filter, cx);
    }

    fn load(&mut self, page: &crate::pagestate::Page, window: &mut Window, cx: &mut Context<Self>) {
        page.set_input("filter", &self.filter, window, cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn secrets_are_recognized() {
        for (name, value) in [
            ("OPENAI_API_KEY", "x"),
            ("github_token", "x"),
            ("DB_PASSWORD", "x"),
            ("HTTP_PROXY", "http://me:pw@host:80"),
        ] {
            assert!(super::secret(name, value), "{name}");
        }
        for (name, value) in [
            ("Path", "C:\\Windows"),
            ("HTTP_PROXY", "http://127.0.0.1:10809"),
            ("REPO", "https://host/a:b@c"),
            ("PWD", "/tmp"),
        ] {
            assert!(!super::secret(name, value), "{name}");
        }
    }
}
