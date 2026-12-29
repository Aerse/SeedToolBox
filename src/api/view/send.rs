//! Sending a request and saving it.

use crate::dialogs::Kind;
use gpui_kit::*;

use super::{ApiView, tree};
use crate::api::engine::{self, Context as Run, Outcome};
use crate::api::model::{Folder, HistoryEntry, KeyValue};
use crate::api::script::Info;
use crate::api::vars::Variables;

impl ApiView {
    /// The folders, variables and names the active request runs with.
    pub(super) fn run_context(&self) -> Run {
        let tab = self.tab();
        let path: Vec<&Folder> = tree::find(&self.data, &tab.request_id)
            .map(|(path, _)| path)
            .unwrap_or_default();
        let (name, environment) = tree::environment(&self.data).unwrap_or(("", &[]));
        let mut context = Run {
            path: Vec::new(),
            vars: Variables {
                globals: self.data.globals.clone(),
                collection: path
                    .first()
                    .map(|c| c.variables.clone())
                    .unwrap_or_default(),
                environment: environment.to_vec(),
                data: Default::default(),
                locals: Default::default(),
            },
            info: Info {
                environment_name: name.to_string(),
                iteration: 0,
                iteration_count: 1,
                ..Info::default()
            },
        };
        context.set_path(&path);
        context
    }

    /// Writes back the variables the scripts changed.
    pub(super) fn keep_variables(&mut self, collection_id: &str, vars: &Variables) {
        let keep = |to: &mut Vec<KeyValue>, from: &[KeyValue]| *to = from.to_vec();
        keep(&mut self.data.globals, &vars.globals);
        if let Some(c) = tree::folder_mut(&mut self.data.collections, collection_id) {
            keep(&mut c.variables, &vars.collection);
        }
        let active = self.data.active_environment.clone();
        if let Some(e) = self.data.environments.iter_mut().find(|e| e.id == active) {
            keep(&mut e.variables, &vars.environment);
        }
    }

    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab().sending.is_some() {
            return;
        }
        let request = self.tab().draft.clone();
        if request.url.trim().is_empty() {
            return self.say("先填 URL", cx);
        }
        let context = self.run_context();
        let collection = tree::find(&self.data, &self.tab().request_id)
            .and_then(|(path, _)| path.first().map(|c| c.id.clone()))
            .unwrap_or_default();
        let key = self.tab().key;
        let task = crate::ssh::RUNTIME.spawn(engine::execute(request.clone(), context));
        self.tabs[self.active].sending = Some(task.abort_handle());
        self.say("正在发送…", cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                let Some(i) = this.tabs.iter().position(|t| t.key == key) else {
                    return;
                };
                this.tabs[i].sending = None;
                let Ok(outcome) = result else {
                    return this.say("已取消", cx);
                };
                this.keep_variables(&collection, &outcome.vars);
                this.data.history.push(HistoryEntry {
                    time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    request,
                    status: outcome.response.as_ref().map_or(0, |r| r.status),
                    milliseconds: outcome.response.as_ref().map_or(0, |r| r.milliseconds),
                });
                let status = summary(&outcome);
                this.tabs[i].outcome = Some(outcome);
                this.persist();
                this.say(status, cx);
            });
        })
        .detach();
    }

    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(sending) = &self.tab().sending {
            sending.abort();
            cx.notify();
        }
    }

    /// Ctrl+S: writes into the saved request, or asks where to put a new one.
    pub(super) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closing = None;
        let tab = &self.tabs[self.active];
        let mut draft = tab.draft.clone();
        if let Some(saved) = tree::request_mut(&mut self.data.collections, &tab.request_id) {
            draft.id = saved.id.clone();
            draft.examples = saved.examples.clone();
            *saved = draft;
            let status = format!("已保存「{}」", saved.name);
            self.persist();
            return self.say(status, cx);
        }
        let name = if draft.name.is_empty() || draft.name == "新请求" {
            guess_name(&draft.method, &draft.url)
        } else {
            draft.name.clone()
        };
        let mut places = Vec::new();
        list_folders(&self.data.collections, "", &mut places);
        if places.is_empty() {
            let collection = Folder::collection("我的集合");
            places.push((collection.id.clone(), collection.name.clone()));
            self.data.collections.push(collection);
        }
        // The form's choices are fixed strings, so a place is picked by number.
        let listing = places
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{}. {}", i + 1, p.1))
            .collect::<Vec<_>>()
            .join("　");
        let label = format!("放到第几个（{listing}）");
        let key = tab.key;
        let view = cx.entity();
        crate::dialogs::typed_form(
            "保存请求",
            &[
                (SharedString::from("名称"), name.to_string(), Kind::Text),
                (SharedString::from(label), "1".to_string(), Kind::Text),
            ],
            window,
            cx,
            move |values, window, cx| {
                let number = values[1].trim().parse::<usize>().unwrap_or(0);
                let Some((folder, _)) = number.checked_sub(1).and_then(|n| places.get(n)) else {
                    return false;
                };
                view.update(cx, |this, cx| {
                    this.save_new(key, &values[0], folder, window, cx)
                });
                true
            },
        );
    }

    fn save_new(
        &mut self,
        key: usize,
        name: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tabs.iter().position(|t| t.key == key) else {
            return;
        };
        let Some(folder) = tree::folder_mut(&mut self.data.collections, folder) else {
            return;
        };
        if !name.trim().is_empty() {
            self.tabs[i].draft.name = name.trim().to_string();
        }
        let request = self.tabs[i].draft.clone();
        self.tabs[i].request_id = request.id.clone();
        let status = format!("已保存「{}」", request.name);
        folder.requests.push(request);
        self.load_inputs(window, cx);
        self.persist();
        self.say(status, cx);
        if self.closing.take() == Some(key) {
            self.drop_tab(key, window, cx);
        }
    }
}

fn list_folders(folders: &[Folder], prefix: &str, out: &mut Vec<(String, String)>) {
    for f in folders {
        let name = format!("{prefix}{}", f.name);
        out.push((f.id.clone(), name.clone()));
        list_folders(&f.folders, &format!("{name}/"), out);
    }
}

/// "METHOD last-path-segment", for requests nobody named.
pub(super) fn guess_name(method: &str, url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(last) if !last.is_empty() => format!("{method} {last}"),
        _ => "新请求".into(),
    }
}

fn summary(outcome: &Outcome) -> String {
    if let Some(error) = &outcome.error {
        return error.clone();
    }
    let mut notes = Vec::new();
    if !outcome.missing.is_empty() {
        let names: Vec<&str> = outcome.missing.iter().map(String::as_str).collect();
        notes.push(format!("未定义的变量：{}", names.join("、")));
    }
    if !outcome.tests.is_empty() {
        let passed = outcome.tests.iter().filter(|t| t.passed).count();
        notes.push(format!("测试 {passed}/{} 通过", outcome.tests.len()));
    }
    if notes.is_empty() {
        "完成".into()
    } else {
        notes.join("，")
    }
}
