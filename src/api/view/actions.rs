//! Tree menu commands, drag and drop, and imports.

use gpui_kit::*;
use serde_json::Value;

use super::{ApiView, tree};
use crate::api::model::{Folder, Request, new_id};
use crate::api::{import, model};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Open,
    NewRequest,
    NewFolder,
    Run,
    Settings,
    Rename,
    Copy,
    Export,
    Delete,
}

impl ApiView {
    pub(super) fn act(
        &mut self,
        action: Action,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Open => self.open_request(id, window, cx),
            Action::NewRequest => self.new_request(id, window, cx),
            Action::NewFolder => self.ask_name("新建文件夹", "新文件夹", id, window, cx),
            Action::Run => self.open_runner(id, window, cx),
            Action::Settings => self.open_settings(id, window, cx),
            Action::Rename => self.rename(id, window, cx),
            Action::Copy => self.copy(id, cx),
            Action::Export => self.export_collection(id, window, cx),
            Action::Delete => self.delete(id, window, cx),
        }
    }

    pub(super) fn open_request(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        if let Some(i) = self.tabs.iter().position(|t| t.request_id == id) {
            return self.select_tab(i, window, cx);
        }
        let Some((_, request)) = tree::find(&self.data, id) else {
            return;
        };
        let draft = request.clone();
        self.new_tab(id.to_string(), draft, window, cx);
    }

    pub(super) fn open_example(
        &mut self,
        id: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_request(id, window, cx);
        let Some(example) = tree::find(&self.data, id).and_then(|(_, r)| r.examples.get(index))
        else {
            return;
        };
        let response = crate::api::engine::Response {
            status: example.status,
            reason: format!("{}（示例）", example.status_text),
            headers: example
                .headers
                .iter()
                .map(|h| (h.key.clone(), h.value.clone()))
                .collect(),
            bytes: std::sync::Arc::new(example.body.clone().into_bytes()),
            text: example.body.clone(),
            ..Default::default()
        };
        let status = format!("正在查看示例「{}」", example.name);
        self.tabs[self.active].outcome = Some(crate::api::engine::Outcome {
            response: Some(response),
            ..Default::default()
        });
        self.say(status, cx);
    }

    pub(super) fn delete_example(&mut self, id: &str, index: usize, cx: &mut Context<Self>) {
        if let Some(r) = tree::request_mut(&mut self.data.collections, id)
            && index < r.examples.len()
        {
            r.examples.remove(index);
            self.persist();
            cx.notify();
        }
    }

    fn new_request(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let request = Request::default();
        let Some(f) = tree::folder_mut(&mut self.data.collections, folder) else {
            return;
        };
        f.requests.push(request.clone());
        self.closed.remove(folder);
        self.new_tab(request.id.clone(), request, window, cx);
    }

    pub(super) fn new_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_name("新建集合", "新集合", "", window, cx);
    }

    /// Creates a folder under `parent`, or a collection when it is empty.
    fn ask_name(
        &mut self,
        title: &'static str,
        name: &str,
        parent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity();
        let parent = parent.to_string();
        crate::dialogs::form(
            title,
            &[("名称", name.to_string())],
            window,
            cx,
            move |values, _, cx| {
                let name = values[0].trim().to_string();
                if name.is_empty() {
                    return false;
                }
                view.update(cx, |this, cx| {
                    if parent.is_empty() {
                        this.data.collections.push(Folder::collection(&name));
                    } else if let Some(f) = tree::folder_mut(&mut this.data.collections, &parent) {
                        f.folders.push(Folder {
                            name,
                            ..Folder::default()
                        });
                        this.closed.remove(&parent);
                    }
                    this.persist();
                    cx.notify();
                });
                true
            },
        );
    }

    fn rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = match tree::folder(&self.data.collections, id) {
            Some(f) => f.name.clone(),
            None => match tree::find(&self.data, id) {
                Some((_, r)) => r.name.clone(),
                None => return,
            },
        };
        let view = cx.entity();
        let id = id.to_string();
        crate::dialogs::form(
            "重命名",
            &[("名称", name)],
            window,
            cx,
            move |values, window, cx| {
                let name = values[0].trim().to_string();
                if name.is_empty() {
                    return false;
                }
                view.update(cx, |this, cx| {
                    if let Some(f) = tree::folder_mut(&mut this.data.collections, &id) {
                        f.name = name;
                    } else if let Some(r) = tree::request_mut(&mut this.data.collections, &id) {
                        r.name = name.clone();
                        for tab in this.tabs.iter_mut().filter(|t| t.request_id == id) {
                            tab.draft.name = name.clone();
                        }
                        this.load_inputs(window, cx);
                    }
                    this.persist();
                    cx.notify();
                });
                true
            },
        );
    }

    fn copy(&mut self, id: &str, cx: &mut Context<Self>) {
        let collections = &mut self.data.collections;
        if let Some(i) = collections.iter().position(|c| c.id == id) {
            let mut copy = collections[i].clone();
            copy.name += " 副本";
            renew(&mut copy);
            collections.insert(i + 1, copy);
        } else if let Some((path, request)) = tree::find(&self.data, id) {
            let parent = path.last().map(|f| f.id.clone()).unwrap_or_default();
            let mut copy = request.clone();
            copy.id = new_id();
            copy.name += " 副本";
            if let Some(f) = tree::folder_mut(&mut self.data.collections, &parent) {
                let at = f.requests.iter().position(|r| r.id == id);
                f.requests
                    .insert(at.map_or(f.requests.len(), |i| i + 1), copy);
            }
        }
        self.persist();
        cx.notify();
    }

    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = match tree::folder(&self.data.collections, id) {
            Some(f) => format!("删除「{}」和其中的 {} 个请求？", f.name, f.walk().len()),
            None => match tree::find(&self.data, id) {
                Some((_, r)) => format!("删除请求「{}」？", r.name),
                None => return,
            },
        };
        let view = cx.entity();
        let id = id.to_string();
        crate::dialogs::confirm(text, window, cx, move |_, cx| {
            view.update(cx, |this, cx| {
                if take_folder(&mut this.data.collections, &id).is_none() {
                    take_request(&mut this.data.collections, &id);
                }
                this.persist();
                cx.notify();
            });
        });
    }

    /// Drops a folder or request onto another line of the tree.
    pub(super) fn move_item(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        if from == to || !self.filter.read(cx).value().is_empty() {
            return;
        }
        if move_in(&mut self.data.collections, from, to) {
            self.persist();
            cx.notify();
        }
    }

    pub(super) fn import_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update_in(cx, |this, _, cx| {
                let mut notes = Vec::new();
                for path in paths {
                    notes.push(this.import_file(&path));
                }
                this.persist();
                this.say(notes.join("；"), cx);
            });
        })
        .detach();
    }

    fn import_file(&mut self, path: &std::path::Path) -> String {
        let name = crate::rename::file_name(path);
        let value: Option<Value> = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_str(&crate::import::decode(&b)).ok());
        match value {
            Some(v) if import::is_collection(&v) => {
                let (collection, unsupported) = import::read_collection(&v);
                let mut note = format!("导入：集合「{}」", collection.name);
                if !unsupported.is_empty() {
                    note += &format!("（不支持的认证 {} 已改为不认证）", unsupported.join("、"));
                }
                self.data.collections.push(collection);
                note
            }
            Some(v) if import::is_environment(&v) => {
                let environment = import::read_environment(&v);
                if v["_postman_variable_scope"] == "globals" {
                    for row in environment.variables {
                        match self.data.globals.iter_mut().find(|g| g.key == row.key) {
                            Some(old) => *old = row,
                            None => self.data.globals.push(row),
                        }
                    }
                    "导入：全局变量".into()
                } else {
                    let note = format!("导入：环境「{}」", environment.name);
                    self.data.environments.push(environment);
                    note
                }
            }
            _ => format!("{name} 不是 Postman 集合或环境"),
        }
    }

    pub(super) fn import_curl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let clipboard = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .filter(|t| t.trim_start().starts_with("curl"))
            .unwrap_or_default();
        let view = cx.entity();
        crate::dialogs::typed_form(
            "导入 cURL 命令",
            &[("命令", clipboard, crate::dialogs::Kind::Lines)],
            window,
            cx,
            move |values, window, cx| {
                view.update(cx, |this, cx| {
                    let Some(request) = import::parse_curl(&values[0]) else {
                        this.say("没认出 cURL 命令", cx);
                        return false;
                    };
                    this.new_tab(String::new(), request, window, cx);
                    true
                })
            },
        );
    }

    fn export_collection(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = tree::folder(&self.data.collections, id) else {
            return;
        };
        let text =
            serde_json::to_string_pretty(&import::write_collection(folder)).unwrap_or_default();
        let name = format!("{}.postman_collection.json", folder.name);
        let directory = std::env::var_os("USERPROFILE")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        crate::listtools::save(text, &directory, &name, window, cx, |this: &mut Self, r| {
            this.status = r.unwrap_or_else(|e| e);
        });
    }
}

/// Gives a copied tree its own ids.
fn renew(folder: &mut Folder) {
    folder.id = new_id();
    for r in &mut folder.requests {
        r.id = new_id();
    }
    folder.folders.iter_mut().for_each(renew);
}

fn take_folder(folders: &mut Vec<Folder>, id: &str) -> Option<Folder> {
    if let Some(i) = folders.iter().position(|f| f.id == id) {
        return Some(folders.remove(i));
    }
    folders
        .iter_mut()
        .find_map(|f| take_folder(&mut f.folders, id))
}

fn take_request(folders: &mut [Folder], id: &str) -> Option<model::Request> {
    for f in folders {
        if let Some(i) = f.requests.iter().position(|r| r.id == id) {
            return Some(f.requests.remove(i));
        }
        if let Some(found) = take_request(&mut f.folders, id) {
            return Some(found);
        }
    }
    None
}

/// Collections reorder among themselves, folders go into folders, and requests
/// go before a request or to the end of a folder.
fn move_in(collections: &mut Vec<Folder>, from: &str, to: &str) -> bool {
    if let Some(i) = collections.iter().position(|c| c.id == from) {
        let Some(j) = collections.iter().position(|c| c.id == to) else {
            return false;
        };
        let moved = collections.remove(i);
        collections.insert(j, moved);
        return true;
    }
    if let Some(folder) = tree::folder(collections, from) {
        let inside = tree::folder(&folder.folders, to).is_some();
        if from == to || inside || tree::folder(collections, to).is_none() {
            return false;
        }
        let Some(moved) = take_folder(collections, from) else {
            return false;
        };
        if let Some(target) = tree::folder_mut(collections, to) {
            target.folders.push(moved);
        }
        return true;
    }
    let to_folder = tree::folder(collections, to).is_some();
    let to_request = collections
        .iter()
        .flat_map(|c| c.walk())
        .find(|(_, r)| r.id == to)
        .and_then(|(path, _)| path.last().map(|f| f.id.clone()));
    if !to_folder && to_request.is_none() {
        return false;
    }
    let Some(moved) = take_request(collections, from) else {
        return false;
    };
    if to_folder {
        if let Some(target) = tree::folder_mut(collections, to) {
            target.requests.push(moved);
        }
    } else if let Some(target) =
        to_request.and_then(|parent| tree::folder_mut(collections, &parent))
    {
        let at = target.requests.iter().position(|r| r.id == to);
        target
            .requests
            .insert(at.unwrap_or(target.requests.len()), moved);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{Folder, Request, move_in};

    #[test]
    fn moving_in_the_tree() {
        let mut a = Folder::collection("a");
        let mut sub = Folder::default();
        let request = Request::default();
        let (rid, sid, aid) = (request.id.clone(), sub.id.clone(), a.id.clone());
        sub.requests.push(request);
        a.folders.push(sub);
        let b = Folder::collection("b");
        let bid = b.id.clone();
        let mut all = vec![a, b];

        assert!(move_in(&mut all, &bid, &aid));
        assert_eq!(all[0].name, "b");
        assert!(!move_in(&mut all, &sid, &sid));
        assert!(move_in(&mut all, &rid, &bid));
        assert_eq!(all[0].requests.len(), 1);
        assert!(move_in(&mut all, &sid, &bid));
        assert_eq!(all[0].folders.len(), 1);
        assert!(all[1].folders.is_empty());
    }
}
