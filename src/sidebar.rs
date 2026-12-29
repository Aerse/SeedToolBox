//! The host list: search, group tree, local shells and importing.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::{Terminals, item, new_id};
use crate::dialogs;
use crate::hosts::Host;
use crate::{import, shells};

/// The collapse key of the local shell node, which is not a real group.
const LOCAL: &str = "\0local";

/// What is being dragged: a host id or a group path.
#[derive(Clone)]
enum Dragged {
    Host(String, String),
    Group(String),
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = match self {
            Dragged::Host(_, title) => title.clone(),
            Dragged::Group(path) => leaf(path).to_string(),
        };
        div()
            .px_2()
            .text_sm()
            .bg(rgb(0xcce4f7))
            .text_color(rgb(crate::style::TEXT))
            .child(text)
    }
}

fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn within(group: &str, path: &str) -> bool {
    group == path
        || group
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `group` after the folder `from` became `to`.
fn moved(group: &str, from: &str, to: &str) -> String {
    if within(group, from) {
        format!("{to}{}", &group[from.len()..])
            .trim_start_matches('/')
            .to_string()
    } else {
        group.to_string()
    }
}

/// The ssh command line, or `None` when a name has characters a shell would act on.
fn ssh_command(host: &Host) -> Option<String> {
    let plain = |s: &str, extra: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.chars().all(|c| c.is_alphanumeric() || extra.contains(c))
    };
    if !plain(&host.host, ".-_:[]%") || !host.user.is_empty() && !plain(&host.user, ".-_@\\") {
        return None;
    }
    let mut command = "ssh ".to_string();
    if host.port != 22 {
        command += &format!("-p {} ", host.port);
    }
    if host.auth == "key" && !host.key_path.is_empty() {
        command += &format!("-i '{}' ", host.key_path.replace('\'', "''"));
    }
    if !host.user.is_empty() {
        command += &format!("{}@", host.user);
    }
    Some(command + &host.host)
}

impl Terminals {
    /// The host that Enter in the search box connects to.
    pub(super) fn first_match(&self, query: &str) -> Option<String> {
        let found = |h: &&Host| !query.is_empty() && view::matches(h, query);
        self.book.hosts.iter().find(found).map(|h| h.id.clone())
    }

    /// Groups that exist even without hosts.
    fn kept_groups(&self) -> Vec<String> {
        let list = self.book.extra.get("Groups").and_then(Value::as_array);
        list.into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect()
    }

    fn set_kept_groups(&mut self, groups: Vec<String>) {
        self.book.extra.insert("Groups".into(), groups.into());
    }

    /// Every group and its parents, sorted so that parents come first.
    fn all_groups(&self) -> Vec<String> {
        let mut all = BTreeSet::new();
        let hosts = self.book.hosts.iter().map(|h| h.group.clone());
        for group in hosts.chain(self.kept_groups()) {
            let parts: Vec<&str> = group.split('/').filter(|p| !p.is_empty()).collect();
            for n in 1..=parts.len() {
                all.insert(parts[..n].join("/"));
            }
        }
        let mut all: Vec<String> = all.into_iter().collect();
        all.sort_by_key(|g| g.split('/').map(str::to_lowercase).collect::<Vec<_>>());
        all
    }

    fn toggle_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_string());
        }
        cx.notify();
    }

    fn new_group(&mut self, parent: String, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        dialogs::form(
            "新建分组",
            &[("分组名称", String::new())],
            window,
            cx,
            move |v, _, cx| {
                let name = v[0].replace('/', "／");
                if name.is_empty() {
                    return false;
                }
                let path = if parent.is_empty() {
                    name
                } else {
                    format!("{parent}/{name}")
                };
                page.update(cx, |this, cx| {
                    let mut groups = this.kept_groups();
                    if !groups.contains(&path) {
                        groups.push(path);
                    }
                    this.set_kept_groups(groups);
                    this.collapsed.remove(&parent);
                    this.save(cx);
                })
                .is_ok()
            },
        );
    }

    fn move_group(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        for host in &mut self.book.hosts {
            host.group = moved(&host.group, from, to);
        }
        let mut groups: Vec<String> = self
            .kept_groups()
            .iter()
            .map(|g| moved(g, from, to))
            .filter(|g| !g.is_empty())
            .collect();
        groups.sort();
        groups.dedup();
        self.set_kept_groups(groups);
        self.save(cx);
    }

    fn rename_group(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        let old = leaf(&path).to_string();
        dialogs::form(
            "重命名分组",
            &[("新名称", old)],
            window,
            cx,
            move |v, _, cx| {
                let name = v[0].replace('/', "／");
                if name.is_empty() {
                    return false;
                }
                let to = match parent(&path) {
                    "" => name,
                    parent => format!("{parent}/{name}"),
                };
                page.update(cx, |this, cx| this.move_group(&path, &to, cx))
                    .is_ok()
            },
        );
    }

    fn delete_group(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        let count = self
            .book
            .hosts
            .iter()
            .filter(|h| within(&h.group, &path))
            .count();
        let target = match parent(&path) {
            "" => "最外层".to_string(),
            parent => format!("「{parent}」"),
        };
        let text = format!("删除分组「{path}」？里面的 {count} 台主机会移到{target}。");
        dialogs::confirm(text, window, cx, move |_, cx| {
            let _ = page.update(cx, |this, cx| {
                let parent = parent(&path).to_string();
                for host in &mut this.book.hosts {
                    if within(&host.group, &path) {
                        host.group = parent.clone();
                    }
                }
                let mut groups = this.kept_groups();
                groups.retain(|g| !within(g, &path));
                this.set_kept_groups(groups);
                this.save(cx);
            });
        });
    }

    fn connect_group(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .book
            .hosts
            .iter()
            .filter(|h| within(&h.group, path))
            .map(|h| h.id.clone())
            .collect();
        if ids.len() <= 8 {
            for id in ids {
                self.connect(&id, window, cx);
            }
            return;
        }
        let page = cx.entity().downgrade();
        let text = format!("要同时连接 {} 台主机吗？", ids.len());
        dialogs::confirm(text, window, cx, move |window, cx| {
            let _ = page.update(cx, |this, cx| {
                for id in &ids {
                    this.connect(id, window, cx);
                }
            });
        });
    }

    /// A drop on a group, or on a host (which also places the dragged host before it).
    fn drop_on(
        &mut self,
        dragged: &Dragged,
        group: &str,
        before: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        match dragged {
            Dragged::Host(id, _) => {
                if before == Some(id.as_str()) {
                    return;
                }
                let Some(from) = self.book.hosts.iter().position(|h| &h.id == id) else {
                    return;
                };
                let mut host = self.book.hosts.remove(from);
                host.group = group.to_string();
                let at = before
                    .and_then(|b| self.book.hosts.iter().position(|h| h.id == b))
                    .unwrap_or(self.book.hosts.len());
                self.book.hosts.insert(at, host);
                self.save(cx);
            }
            Dragged::Group(from) => {
                let to = match group {
                    "" => leaf(from).to_string(),
                    group => format!("{group}/{}", leaf(from)),
                };
                if !within(group, from) && &to != from {
                    self.move_group(from, &to, cx);
                }
            }
        }
    }

    fn copy_ssh(&mut self, id: &str, cx: &mut Context<Self>) {
        match self.book.host(id).and_then(ssh_command) {
            Some(command) => cx.write_to_clipboard(ClipboardItem::new_string(command)),
            None => self.error = Some("主机名或用户名里有特殊字符，没法生成 ssh 命令".into()),
        }
        cx.notify();
    }

    /// Runs the system `ssh` client in a local tab.
    fn open_system_ssh(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.book.host(id).cloned() else {
            return;
        };
        let Some(command) = ssh_command(&host) else {
            self.error = Some("主机名或用户名里有特殊字符，不能交给本地 ssh".into());
            return cx.notify();
        };
        let shell = shells::ALL
            .iter()
            .find(|s| matches!(s.id, "pwsh" | "powershell"));
        self.open_shell(shell.map_or("", |s| s.id), window, cx);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.session_name = Some(host.title().to_string());
        if let Some(view) = tab.view().cloned() {
            let bytes = format!("{command}\r").into_bytes();
            view.update(cx, |view, cx| view.send_input(bytes, cx));
        }
    }

    fn set_default_shell(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut settings = self.options();
        settings.default_shell = id.to_string();
        settings.store(&mut self.book);
        self.save(cx);
    }

    fn import_ssh_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        let path = PathBuf::from(&home).join(r".ssh\config");
        let read = move |path: PathBuf| {
            let user = std::env::var("USERNAME").unwrap_or_default().to_lowercase();
            let text = std::fs::read_to_string(path)?;
            Ok(import::ssh_config(&text, "ssh config", &user, &home))
        };
        if path.is_file() {
            self.finish_import(read(path), "~/.ssh/config", window, cx);
        } else {
            self.pick_and_import(false, Default::default(), "ssh config", read, window, cx);
        }
    }

    fn pick_and_import(
        &mut self,
        folder: bool,
        start: PathBuf,
        source: &'static str,
        read: impl Fn(PathBuf) -> std::io::Result<Vec<Host>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = crate::win::pick_paths(window, folder, false, start, &[]);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(paths) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_import(read(path), source, window, cx)
            });
        })
        .detach();
    }

    /// Adds the hosts that are not there yet and says how many.
    fn finish_import(
        &mut self,
        found: std::io::Result<Vec<Host>>,
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = Some(match found {
            Err(error) => format!("导入失败：{error}"),
            Ok(found) if found.is_empty() => format!("在 {source} 里没有找到主机"),
            Ok(found) => {
                let total = found.len();
                let added = merge(&mut self.book.hosts, found, &new_id());
                if added > 0 {
                    self.save(cx);
                    let new = &self.book.hosts[self.book.hosts.len() - added..];
                    let list: Vec<String> = new
                        .iter()
                        .map(|h| format!("{}  {}:{}  {}", h.title(), h.host, h.port, h.group))
                        .collect();
                    dialogs::list("导入完成", list, window, cx);
                }
                format!(
                    "从 {source} 导入了 {added} 台主机，跳过已存在的 {} 台。密码不会导入。",
                    total - added
                )
            }
        });
        cx.notify();
    }

    pub(super) fn import_menu(menu: PopupMenu, page: &Entity<Self>) -> PopupMenu {
        let menu = item(menu, page, "从 ~/.ssh/config 导入", |t, w, cx| {
            t.import_ssh_config(w, cx)
        });
        let menu = item(menu, page, "从 Xshell 导入…", |t, w, cx| {
            let read = |p: PathBuf| import::xshell(&p, "Xshell");
            let start = crate::win::xshell_sessions();
            t.pick_and_import(true, start, "Xshell", read, w, cx)
        });
        item(menu, page, "从 FinalShell 导入…", |t, w, cx| {
            let read = |p: PathBuf| import::finalshell(&p, "FinalShell");
            t.pick_and_import(true, r"C:\".into(), "FinalShell", read, w, cx)
        })
    }
}

/// Appends the new hosts with real ids; `jump_host_id` follows even when the jump host was
/// already there.
fn merge(hosts: &mut Vec<Host>, found: Vec<Host>, stamp: &str) -> usize {
    let same = |a: &Host, b: &Host| {
        a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port && a.user == b.user
    };
    let mut ids = HashMap::new();
    let mut added: Vec<Host> = Vec::new();
    for (index, mut host) in found.into_iter().enumerate() {
        let old = std::mem::take(&mut host.id);
        if let Some(existing) = hosts.iter().chain(&added).find(|h| same(h, &host)) {
            ids.insert(old, existing.id.clone());
            continue;
        }
        host.id = format!("{stamp}{index:x}");
        ids.insert(old, host.id.clone());
        added.push(host);
    }
    for host in &mut added {
        host.jump_host_id = ids.get(&host.jump_host_id).cloned().unwrap_or_default();
    }
    let count = added.len();
    hosts.append(&mut added);
    count
}

#[path = "sidebar_view.rs"]
mod view;

#[cfg(test)]
mod tests {
    #[test]
    fn folders_move() {
        assert_eq!(super::moved("a/b/c", "a/b", "x"), "x/c");
        assert_eq!(super::moved("a/bc", "a/b", "x"), "a/bc");
        assert_eq!(super::moved("a", "a", ""), "");
    }

    #[test]
    fn import_skips_known_hosts_and_keeps_jumps() {
        let mut hosts = Vec::new();
        let text = "Host j\n HostName 1.1.1.1\nHost w\n HostName 2.2.2.2\n ProxyJump j\n";
        let found = crate::import::ssh_config(text, "g", "u", "");
        assert_eq!(super::merge(&mut hosts, found[..1].to_vec(), "a"), 1);
        assert_eq!(super::merge(&mut hosts, found, "b"), 1);
        assert_eq!(hosts[1].jump_host_id, hosts[0].id);
    }
}
