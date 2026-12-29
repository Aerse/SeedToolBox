//! The SFTP file browser shown in place of a session's terminal.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::dialogs::{self, Kind};
use crate::hosts::Host;
use crate::prompts;
use crate::sftp::{self, Entry, Files, Progress};
use crate::ssh::{self, Note, Target};
use crate::transfers::{self, State};

#[path = "compare.rs"]
mod compare;

/// One thing to transfer; `taken` describes what it would overwrite.
#[derive(Clone)]
struct Item {
    upload: bool,
    local: PathBuf,
    remote: String,
    taken: Option<String>,
    /// The local folder this file belongs to when a folder goes file by file.
    folder: Option<PathBuf>,
    /// Known for the files of a folder being downloaded, for the progress bar.
    size: u64,
}

fn folder_note(path: &dyn std::fmt::Display) -> String {
    format!("{path}（文件夹，同名文件会被覆盖）")
}

pub struct FilePanel {
    pub files: Option<Arc<Files>>,
    pub path: String,
    entries: Vec<Entry>,
    hidden: bool,
    /// The name of the clicked row, which the keys act on.
    selected: Option<String>,
    /// The last finished download, for opening its folder.
    downloaded: Option<PathBuf>,
    pub status: Option<String>,
    /// The running transfer.
    /// This panel's unfinished transfers.
    jobs: Vec<Arc<transfers::Job>>,
    server: String,
    pub trusted: Vec<(String, String)>,
    pub focus_handle: FocusHandle,
    /// Favourite folders of the host.
    pub favorites: Vec<String>,
    pub favorites_changed: bool,
    /// A folder the terminal should change into.
    pub cd: Option<String>,
    /// Whether to list the terminal's directory when it changes.
    pub following: bool,
    followed: Option<String>,
    /// Following was just turned on; the owner may need to set the shell up.
    pub wants_reports: bool,
    /// Whether there is a terminal to `cd` in; FTP has none.
    shell: bool,
}

/// Runs `work` on the network runtime and hands the result back on the UI thread.
pub fn run<T: Send + 'static>(
    work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    window: &mut Window,
    cx: &mut Context<FilePanel>,
    then: impl FnOnce(&mut FilePanel, anyhow::Result<T>, &mut Window, &mut Context<FilePanel>) + 'static,
) {
    let (sender, result) = oneshot::channel();
    ssh::RUNTIME.spawn(async move {
        let _ = sender.send(work.await);
    });
    cx.spawn_in(window, async move |this, cx| {
        if let Ok(result) = result.await {
            let _ = this.update_in(cx, |this, window, cx| then(this, result, window, cx));
        }
    })
    .detach();
}

pub fn size_text(size: u64) -> String {
    let mut value = size as f64;
    for unit in ["B", "K", "M", "G"] {
        if value < 1024. {
            return format!("{value:.*}{unit}", usize::from(unit != "B"));
        }
        value /= 1024.;
    }
    format!("{value:.1}T")
}

fn item(
    menu: PopupMenu,
    panel: &Entity<FilePanel>,
    label: impl Into<SharedString>,
    action: impl Fn(&mut FilePanel, &mut Window, &mut Context<FilePanel>) + 'static,
) -> PopupMenu {
    let panel = panel.clone();
    menu.item(
        PopupMenuItem::new(label.into()).on_click(move |_, window, cx| {
            panel.update(cx, |this, cx| action(this, window, cx));
        }),
    )
}

fn time_text(seconds: u32) -> String {
    chrono::DateTime::from_timestamp(seconds.into(), 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

impl FilePanel {
    pub fn new(
        chain: Vec<Host>,
        known: BTreeMap<String, String>,
        favorites: Vec<String>,
        shared: Option<crate::ssh::Shared>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (notes, mut incoming) = mpsc::unbounded();
        // Ends when the connection attempt drops the last sender.
        cx.spawn_in(window, async move |this, cx| {
            while let Some(note) = incoming.next().await {
                let _ = this.update_in(cx, |this, window, cx| this.note(note, window, cx));
            }
        })
        .detach();
        let shell = chain.last().is_some_and(Host::is_ssh);
        let server = chain.last().map(|h| h.name.clone()).unwrap_or_default();
        let target = Target {
            chain,
            known,
            routes: Default::default(),
        };
        run(
            async move {
                let files = Files::open(&target, shared.as_ref(), &notes).await?;
                let home = files.home().await?;
                Ok((Arc::new(files), home))
            },
            window,
            cx,
            |this, result, window, cx| match result {
                Ok((files, home)) => {
                    this.files = Some(files);
                    let start = this.followed.clone().filter(|_| this.following);
                    this.open(start.unwrap_or(home), window, cx);
                }
                Err(error) => {
                    this.status = Some(format!("{error:#}"));
                    cx.notify();
                }
            },
        );
        Self {
            files: None,
            path: String::new(),
            entries: Vec::new(),
            hidden: false,
            selected: None,
            downloaded: None,
            status: Some("正在连接 …".into()),
            jobs: Vec::new(),
            server,
            trusted: Vec::new(),
            focus_handle: cx.focus_handle(),
            favorites,
            favorites_changed: false,
            cd: None,
            following: true,
            followed: None,
            wants_reports: false,
            shell,
        }
    }

    fn note(&mut self, note: Note, window: &mut Window, cx: &mut Context<Self>) {
        match note {
            Note::Status(text) => self.status = Some(text),
            Note::Ask {
                title,
                secret,
                reply,
            } => prompts::ask(title, secret, reply, window, cx),
            Note::TrustKey {
                address,
                key,
                known,
                reply,
            } => {
                let panel = cx.entity().downgrade();
                let question = (address, key, known);
                prompts::trust_key(question, reply, window, cx, move |entry, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        this.trusted.push(entry);
                        cx.notify();
                    });
                });
            }
            Note::Confirm { text, reply } => prompts::confirm(text, reply, window, cx),
            Note::Output(_) | Note::Closed(_) | Note::Tunnel { .. } => {}
        }
        cx.notify();
    }

    /// Lists `path` and makes it the current folder.
    /// Lists the directory the terminal moved to.
    pub fn follow(&mut self, directory: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.followed.as_ref() == Some(&directory) {
            return;
        }
        self.followed = Some(directory.clone());
        if self.following && self.shell {
            self.open(directory, window, cx);
        }
    }

    fn open(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else {
            return;
        };
        // Callers that report an outcome set it after this.
        self.status = None;
        run(
            async move { Ok((files.list(&path).await?, path)) },
            window,
            cx,
            |this, result, _, cx| {
                match result {
                    Ok((entries, path)) => {
                        if path != this.path {
                            this.selected = None;
                        }
                        this.entries = entries;
                        this.path = path;
                    }
                    Err(error) => this.status = Some(format!("{error:#}")),
                }
                cx.notify();
            },
        );
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "f5" => return self.refresh(window, cx),
            "backspace" => return self.open(sftp::parent(&self.path), window, cx),
            _ => {}
        }
        let Some(name) = self.selected.clone() else {
            return;
        };
        let Some(entry) = self.entries.iter().find(|e| e.name == name) else {
            return;
        };
        match key {
            "enter" if entry.dir => self.open(sftp::join(&self.path, &name), window, cx),
            "enter" => self.edit(name, window, cx),
            "delete" => self.remove(name, window, cx),
            "f2" => self.rename(name, window, cx),
            _ => {}
        }
    }

    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open(self.path.clone(), window, cx);
    }

    /// Runs a file operation, then lists the folder again.
    fn change<F>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(Arc<Files>) -> F,
    ) where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let Some(files) = self.files.clone() else {
            return;
        };
        run(work(files), window, cx, |this, result, window, cx| {
            this.refresh(window, cx);
            if let Err(error) = result {
                this.status = Some(format!("{error:#}"));
            }
        });
    }

    /// Lists a transfer and reports here when it ends.
    fn transfer<F>(
        &mut self,
        (upload, local, remote): (bool, PathBuf, String),
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl Fn(Arc<Files>, Arc<Progress>) -> F + Send + Sync + 'static,
    ) where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let Some(files) = self.files.clone() else {
            return;
        };
        let name = local
            .file_name()
            .map_or_else(|| remote.clone(), |n| n.to_string_lossy().into_owned());
        let spec = transfers::Spec {
            upload,
            name,
            server: self.server.clone(),
            local,
            remote,
        };
        let job = transfers::start(spec, move |progress| work(files.clone(), progress));
        self.jobs.push(job.clone());
        cx.spawn_in(window, async move |this, cx| {
            while job.active() {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.jobs.retain(|j| !Arc::ptr_eq(j, &job));
                this.refresh(window, cx);
                let verb = if job.upload { "上传" } else { "下载" };
                let done = !job.upload && job.state() == State::Done;
                this.downloaded = done.then(|| job.local.clone());
                this.status = Some(match job.state() {
                    State::Failed(error) if error == "已取消" => {
                        format!("{verb} {} 已取消", job.name)
                    }
                    State::Failed(error) => format!("{verb} {} 失败：{error}", job.name),
                    _ => format!("{verb} {} 完成", job.name),
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn fetch(
        &mut self,
        remote: String,
        into: PathBuf,
        local: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = (false, local.clone(), remote.clone());
        self.transfer(what, window, cx, move |files, progress| {
            let (remote, local, into) = (remote.clone(), local.clone(), into.clone());
            async move { files.download_to(&remote, local, &into, &progress).await }
        });
    }

    /// A file goes through the save dialog, a folder through the folder picker.
    pub fn size_of(&self, name: &str) -> u64 {
        let entry = self.entries.iter().find(|e| e.name == name);
        entry.map_or(0, |e| e.size)
    }

    fn download(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let remote = sftp::join(&self.path, name);
        let name = name.to_string();
        let start = transfers::last_folder();
        if !self.entries.iter().any(|e| e.name == name && e.dir) {
            let picked = cx.prompt_for_new_path(&start, Some(&name));
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(local))) = picked.await else {
                    return;
                };
                let Some(into) = local.parent().map(PathBuf::from) else {
                    return;
                };
                let _ = this.update_in(cx, |this, window, cx| {
                    transfers::set_last_folder(into.clone());
                    this.fetch(remote, into, local, window, cx)
                });
            })
            .detach();
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("下载到这里".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(into) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.download_folder(remote, into, &name, window, cx)
            });
        })
        .detach();
    }

    /// Packed when both sides have tar, asking about the folder once; otherwise file
    /// by file, asking about each file already there.
    fn download_folder(
        &mut self,
        remote: String,
        into: PathBuf,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone() else {
            return;
        };
        transfers::set_last_folder(into.clone());
        let local = into.join(name);
        let check = async move {
            let mut queue = VecDeque::new();
            if files.packs().await {
                let taken = local.exists().then(|| folder_note(&local.display()));
                queue.push_back(Item {
                    upload: false,
                    local,
                    remote,
                    taken,
                    folder: None,
                    size: 0,
                });
            } else {
                let root = local.clone();
                for (remote, local, size) in files.tree(&remote, local).await? {
                    let taken = local.exists().then(|| local.display().to_string());
                    queue.push_back(Item {
                        upload: false,
                        local,
                        remote,
                        taken,
                        folder: Some(root.clone()),
                        size,
                    });
                }
            }
            Ok(queue)
        };
        run(check, window, cx, |this, checked, window, cx| {
            this.begin(checked, window, cx);
        });
    }

    /// Asks the server, not the listing, which names are taken: it may be out of date.
    fn upload(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let into = self.path.clone();
        self.upload_into(into, paths, window, cx);
    }

    fn upload_into(
        &mut self,
        into: String,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone() else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        let check = async move {
            let packs = paths.iter().any(|p| p.is_dir()) && files.packs().await;
            let mut queue = VecDeque::new();
            for local in paths {
                let name = local.file_name().unwrap_or_default().to_string_lossy();
                let remote = sftp::join(&into, &name);
                if local.is_dir() && !packs {
                    let root = local.clone();
                    for (local, remote) in files.mirror(&local, remote).await? {
                        let taken = files.exists(&remote).await?.then(|| remote.clone());
                        queue.push_back(Item {
                            upload: true,
                            local,
                            remote,
                            taken,
                            folder: Some(root.clone()),
                            size: 0,
                        });
                    }
                    continue;
                }
                let taken = files.exists(&remote).await.unwrap_or(false).then(|| {
                    if local.is_dir() {
                        folder_note(&remote)
                    } else {
                        remote.clone()
                    }
                });
                queue.push_back(Item {
                    upload: true,
                    local,
                    remote,
                    taken,
                    folder: None,
                    size: 0,
                });
            }
            Ok(queue)
        };
        run(check, window, cx, |this, checked, window, cx| {
            this.begin(checked, window, cx);
        });
    }

    fn begin(
        &mut self,
        checked: anyhow::Result<VecDeque<Item>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match checked {
            Ok(queue) => self.next_item(queue, Vec::new(), None, window, cx),
            Err(e) => self.status = Some(format!("传输失败：{e}")),
        }
        cx.notify();
    }

    /// Asks about each taken name unless `rest` answers, then transfers what was accepted.
    fn next_item(
        &mut self,
        mut queue: VecDeque<Item>,
        mut accepted: Vec<Item>,
        rest: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        while let Some(item) = queue.pop_front() {
            let Some(taken) = &item.taken else {
                accepted.push(item);
                continue;
            };
            if let Some(overwrite) = rest {
                if overwrite {
                    accepted.push(item);
                }
                continue;
            }
            let text = format!("已经存在：{taken}。要覆盖它吗？");
            let panel = cx.entity().downgrade();
            dialogs::conflict(text, window, cx, move |overwrite, all, window, cx| {
                let (queue, mut accepted, item) = (queue.clone(), accepted.clone(), item.clone());
                let panel = panel.clone();
                // The dialog is still closing; open the next one afterwards.
                window.defer(cx, move |window, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        if overwrite {
                            accepted.push(item);
                        }
                        let rest = all.then_some(overwrite);
                        this.next_item(queue, accepted, rest, window, cx);
                    });
                });
            });
            return;
        }
        self.go(accepted, window, cx);
    }

    /// One job per file or packed folder; the files of an unpacked folder share a job.
    fn go(&mut self, items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        let mut sizes: BTreeMap<PathBuf, u64> = BTreeMap::new();
        let mut folders: BTreeMap<(bool, PathBuf), Vec<(PathBuf, String)>> = BTreeMap::new();
        for item in items {
            if let Some(folder) = item.folder {
                *sizes.entry(folder.clone()).or_default() += item.size;
                let files = folders.entry((item.upload, folder)).or_default();
                files.push((item.local, item.remote));
            } else if item.upload {
                self.send(&sftp::parent(&item.remote), item.local, window, cx);
            } else if let Some(into) = item.local.parent().map(PathBuf::from) {
                self.fetch(item.remote, into, item.local, window, cx);
            }
        }
        for ((upload, folder), files) in folders {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            let remote = sftp::join(&self.path, &name);
            let what = (upload, folder.clone(), remote);
            let total = sizes.get(&folder).copied().unwrap_or(0);
            self.transfer(what, window, cx, move |server, progress| {
                let files = files.clone();
                async move {
                    if upload {
                        for (local, _) in &files {
                            let size = tokio::fs::metadata(local).await?.len();
                            progress.total.fetch_add(size, Relaxed);
                        }
                        server.put_files(files, &progress).await
                    } else {
                        progress.total.fetch_add(total, Relaxed);
                        let files = files.into_iter().map(|(l, r)| (r, l)).collect();
                        server.get_files(files, &progress).await
                    }
                }
            });
        }
    }

    fn send(&mut self, into: &str, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let into = into.to_string();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let what = (true, path.clone(), sftp::join(&into, &name));
        self.transfer(what, window, cx, move |files, progress| {
            let (path, into) = (path.clone(), into.clone());
            async move { files.upload(&path, &into, &progress).await }
        });
    }

    fn go_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else {
            return;
        };
        run(
            async move { files.home().await },
            window,
            cx,
            |this, result, window, cx| match result {
                Ok(home) => this.open(home, window, cx),
                Err(error) => {
                    this.status = Some(format!("{error:#}"));
                    cx.notify();
                }
            },
        );
    }

    /// Files picked for `into`, or for the folder on show.
    fn pick_upload(&mut self, into: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    let into = into.unwrap_or_else(|| this.path.clone());
                    this.upload_into(into, paths, window, cx)
                });
            }
        })
        .detach();
    }

    /// A one-field dialog whose answer becomes a file operation.
    fn prompt(
        &mut self,
        title: &'static str,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let panel = cx.entity().downgrade();
        let fields = [(title, value, Kind::Text)];
        dialogs::typed_form(title, &fields, window, cx, move |values, window, cx| {
            let value = values.into_iter().next().unwrap_or_default();
            if value.is_empty() {
                return false;
            }
            panel
                .update(cx, |this, cx| done(this, value, window, cx))
                .is_ok()
        });
    }

    fn create(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let title = if folder {
            "新建文件夹"
        } else {
            "新建文件"
        };
        self.prompt(
            title,
            String::new(),
            window,
            cx,
            move |this, name, w, cx| {
                let path = sftp::join(&this.path, &name);
                this.change(w, cx, |files| async move {
                    if folder {
                        files.create_dir(&path).await
                    } else {
                        files.create_file(&path).await
                    }
                });
            },
        );
    }

    fn rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let from = sftp::join(&self.path, &name);
        self.prompt("重命名", name, window, cx, move |this, name, w, cx| {
            let (from, to) = (from.clone(), sftp::join(&this.path, &name));
            this.change(w, cx, |files| async move {
                if files.exists(&to).await? {
                    anyhow::bail!("目标已存在");
                }
                files.rename(&from, &to).await
            });
        });
    }

    fn permissions(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let path = sftp::join(&self.path, &entry.name);
        let value = format!("{:o}", entry.mode);
        self.prompt(
            "权限（八进制）",
            value,
            window,
            cx,
            move |this, text, w, cx| {
                let Ok(mode) = u32::from_str_radix(&text, 8) else {
                    this.status = Some("权限要写成八进制，例如 755".into());
                    return;
                };
                let path = path.clone();
                this.change(w, cx, |files| async move {
                    files.chmod(&path, mode & 0o7777).await
                });
            },
        );
    }

    fn remove(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let path = sftp::join(&self.path, &name);
        let panel = cx.entity().downgrade();
        let folder = self.entries.iter().any(|e| e.name == name && e.dir);
        let note = if folder {
            "文件夹里的所有内容都会被删除。"
        } else {
            ""
        };
        let text = format!("删除服务器上的「{path}」？{note}无法恢复。");
        dialogs::confirm(text, window, cx, move |window, cx| {
            let path = path.clone();
            let _ = panel.update(cx, |this, cx| {
                this.change(window, cx, |files| async move { files.remove(&path).await });
            });
        });
    }

    /// Adds or removes a favourite folder.
    fn favorite(&mut self, path: String, cx: &mut Context<Self>) {
        match self.favorites.iter().position(|f| *f == path) {
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(path),
        }
        self.favorites_changed = true;
        cx.notify();
    }

    fn favorites_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = cx.entity();
        let (favorites, current) = (self.favorites.clone(), self.path.clone());
        Button::new("favorites")
            .label("收藏")
            .dropdown_menu(move |mut menu, _, _| {
                let toggle = if favorites.contains(&current) {
                    "取消收藏当前文件夹"
                } else {
                    "收藏当前文件夹"
                };
                let path = current.clone();
                menu = item(menu, &panel, toggle, move |t, _, cx| {
                    t.favorite(path.clone(), cx)
                });
                for path in &favorites {
                    let (panel, path) = (panel.clone(), path.clone());
                    menu = menu.item(PopupMenuItem::new(path.clone()).on_click(move |_, w, cx| {
                        panel.update(cx, |this, cx| this.open(path.clone(), w, cx));
                    }));
                }
                menu
            })
    }

    fn row(&self, index: usize, entry: Entry, cx: &mut Context<Self>) -> AnyElement {
        let shell = self.shell;
        let panel = cx.entity();
        let (name, menu_entry) = (entry.name.clone(), entry.clone());
        let dir = entry.dir;
        let label = format!("{} {}", if dir { "📁" } else { "📄" }, entry.name);
        let size = if dir {
            String::new()
        } else {
            size_text(entry.size)
        };
        let selected = self.selected.as_deref() == Some(entry.name.as_str());
        div()
            .id(("file", index))
            .when(selected, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
            .flex()
            .justify_between()
            .gap_2()
            .w_full()
            .h(px(24.))
            .px_2()
            .text_sm()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::style::HOVER)))
            .child(div().flex_1().min_w(px(90.)).truncate().child(label))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .gap_2()
                    .text_color(rgb(crate::style::MUTED))
                    .child(size)
                    .child(time_text(entry.modified)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.selected = Some(name.clone());
                cx.notify();
                if event.click_count() < 2 {
                    return;
                }
                if dir {
                    this.open(sftp::join(&this.path, &name), window, cx);
                } else {
                    this.edit(name.clone(), window, cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                let mut menu = menu;
                let e = menu_entry.clone();
                if dir {
                    menu = item(menu, &panel, "收藏这个文件夹", move |t, _, cx| {
                        t.favorite(sftp::join(&t.path, &e.name), cx)
                    });
                    let e = menu_entry.clone();
                    menu = item(menu, &panel, "上传到此文件夹…", move |t, w, cx| {
                        t.pick_upload(Some(sftp::join(&t.path, &e.name)), w, cx)
                    });
                    if shell {
                        let e = menu_entry.clone();
                        menu = item(menu, &panel, "在终端中进入", move |t, _, cx| {
                            t.cd = Some(sftp::join(&t.path, &e.name));
                            cx.notify();
                        });
                    }
                } else {
                    menu = item(
                        menu,
                        &panel,
                        "编辑（保存后自动上传）",
                        move |t, w, cx| t.edit(e.name.clone(), w, cx),
                    );
                    let e = menu_entry.clone();
                    menu = item(menu, &panel, "与本地文件比较…", move |t, w, cx| {
                        t.compare_local(&e, w, cx)
                    });
                    let e = menu_entry.clone();
                    menu = item(menu, &panel, compare::mark_label(), move |t, w, cx| {
                        t.compare_marked(&e, w, cx)
                    });
                }
                let e = menu_entry.clone();
                let menu = item(menu, &panel, "下载", move |t, w, cx| {
                    t.download(&e.name, w, cx)
                });
                let e = menu_entry.clone();
                let menu = item(menu, &panel, "重命名…", move |t, w, cx| {
                    t.rename(e.name.clone(), w, cx)
                });
                let e = menu_entry.clone();
                let menu = item(menu, &panel, "修改权限…", move |t, w, cx| {
                    t.permissions(&e, w, cx)
                });
                let e = menu_entry.clone();
                let menu = item(menu, &panel, "复制路径", move |t, _, cx| {
                    let path = sftp::join(&t.path, &e.name);
                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                });
                let e = menu_entry.clone();
                item(menu, &panel, "删除", move |t, w, cx| {
                    t.remove(e.name.clone(), w, cx)
                })
            })
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label);
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .p_1()
            .child(button("up", "上级").on_click(cx.listener(|this, _, w, cx| {
                this.open(sftp::parent(&this.path), w, cx);
            })))
            .child(
                button("home", "主目录").on_click(cx.listener(|this, _, w, cx| {
                    this.go_home(w, cx);
                })),
            )
            .child(
                button("refresh", "刷新").on_click(cx.listener(|this, _, w, cx| {
                    this.refresh(w, cx);
                })),
            )
            .child(
                button("upload", "上传").on_click(cx.listener(|this, _, w, cx| {
                    this.pick_upload(None, w, cx);
                })),
            )
            .child(
                button("mkdir", "新建夹").on_click(cx.listener(|this, _, w, cx| {
                    this.create(true, w, cx);
                })),
            )
            .child(
                button("touch", "新建").on_click(cx.listener(|this, _, w, cx| {
                    this.create(false, w, cx);
                })),
            )
            .child(
                button("hidden", if self.hidden { "藏隐" } else { "显隐" }).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.hidden = !this.hidden;
                        cx.notify();
                    },
                )),
            )
            .child(self.favorites_button(cx))
            .children(self.shell.then(|| {
                let label = if self.following {
                    "✓ 跟随"
                } else {
                    "跟随"
                };
                button("follow", label).on_click(cx.listener(|this, _, window, cx| {
                    this.following = !this.following;
                    this.wants_reports = this.following;
                    if let Some(at) = this.followed.clone().filter(|_| this.following) {
                        this.open(at, window, cx);
                    }
                    cx.notify();
                }))
            }))
            .children(self.shell.then(|| {
                button("cd", "终端进入").on_click(cx.listener(|this, _, _, cx| {
                    this.cd = Some(this.path.clone());
                    cx.notify();
                }))
            }))
            .child(
                button("goto", "跳转").on_click(cx.listener(|this, _, w, cx| {
                    let path = this.path.clone();
                    this.prompt("路径", path, w, cx, |this, path, w, cx| {
                        this.open(path, w, cx);
                    });
                })),
            )
    }
}

impl Render for FilePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: Vec<usize> = (0..self.entries.len())
            .filter(|&i| self.hidden || !self.entries[i].name.starts_with('.'))
            .collect();
        let folders = shown.iter().filter(|&&i| self.entries[i].dir).count();
        let mut count = format!("{folders} 个文件夹，{} 个文件", shown.len() - folders);
        let hidden = self.entries.len() - shown.len();
        if hidden > 0 {
            count += &format!("（隐藏了 {hidden} 个）");
        }
        let list = uniform_list(
            "files",
            shown.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| {
                        let index = *shown.get(row)?;
                        let entry = this.entries.get(index)?.clone();
                        Some(this.row(index, entry, cx))
                    })
                    .collect()
            }),
        );
        let running = self.jobs.iter().enumerate().map(|(i, job)| {
            let (done, total) = (
                job.progress.done.load(Relaxed),
                job.progress.total.load(Relaxed),
            );
            let verb = if job.upload { "上传" } else { "下载" };
            let text = format!(
                "{verb} {}  {} / {}",
                job.name,
                size_text(done),
                size_text(total)
            );
            let job = job.clone();
            div()
                .flex()
                .justify_between()
                .items_center()
                .px_2()
                .text_sm()
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(
                    Button::new(("stop", i))
                        .label("取消")
                        .on_click(move |_, _, _| job.cancel()),
                )
        });
        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(crate::style::CANVAS))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.upload(paths.paths().to_vec(), window, cx);
            }))
            .child(self.toolbar(cx))
            .child(
                div()
                    .px_2()
                    .text_sm()
                    .truncate()
                    .text_color(rgb(crate::style::MUTED))
                    .child(format!("{}  ·  {count}", self.path)),
            )
            .child(list.flex_1().min_h_0())
            .children(running)
            .children(self.status.clone().map(|s| {
                // Only while the line is still about that download.
                let folder = self.downloaded.clone().filter(|_| s.starts_with("下载 "));
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .bg(rgb(crate::style::BORDER))
                    .child(div().flex_1().min_w_0().child(s))
                    .children(folder.map(|path| {
                        Button::new("open-folder")
                            .label("打开文件夹")
                            .on_click(move |_, _, _| drop(crate::win::reveal(&path)))
                    }))
            }))
    }
}
