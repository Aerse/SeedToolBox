//! "与本地文件比较" and "标记用于比较" of the file panel.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui_kit::*;

use super::{FilePanel, run, size_text};
use crate::sftp::{self, Entry, Files, Progress};
use crate::{dialogs, diffview, remote_edit};

const BIG: u64 = 5 * 1024 * 1024;

#[derive(Clone)]
struct Remote {
    files: Arc<Files>,
    path: String,
    title: String,
}

/// Kept across panels, so files on different servers can be compared.
static MARKED: Mutex<Option<Remote>> = Mutex::new(None);

fn marked() -> Option<Remote> {
    MARKED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn mark_label() -> String {
    match marked() {
        Some(m) => format!("与已标记的「{}」比较", m.title),
        None => "标记用于比较".into(),
    }
}

async fn fetch(remote: &Remote) -> anyhow::Result<String> {
    let folder = remote_edit::new_folder()?;
    let result = async {
        let progress = Progress::default();
        remote
            .files
            .download(&remote.path, &folder, &progress)
            .await?;
        let name = remote.path.rsplit('/').next().unwrap_or_default();
        let bytes = tokio::fs::read(folder.join(name)).await?;
        Ok(crate::import::decode(&bytes))
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&folder).await;
    result
}

enum Other {
    Local(PathBuf),
    Remote(Remote),
}

impl FilePanel {
    fn remote(&self, name: &str) -> Option<Remote> {
        let path = sftp::join(&self.path, name);
        Some(Remote {
            files: self.files.clone()?,
            title: format!("{}:{path}", self.server),
            path,
        })
    }

    /// Asks first when the file is large.
    fn unless_big(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if entry.size <= BIG {
            then(self, window, cx);
            return;
        }
        let panel = cx.entity().downgrade();
        let text = format!(
            "「{}」有 {}，确定要比较吗？",
            entry.name,
            size_text(entry.size)
        );
        dialogs::confirm(text, window, cx, move |window, cx| {
            let _ = panel.update(cx, |this, cx| then(this, window, cx));
        });
    }

    /// Reads both sides, then shows them in their own window.
    fn show(&mut self, left: Remote, right: Other, window: &mut Window, cx: &mut Context<Self>) {
        self.status = Some("正在读取文件…".into());
        cx.notify();
        let work = async move {
            let a = fetch(&left).await?;
            let (name, b) = match &right {
                Other::Remote(r) => (r.title.clone(), fetch(r).await?),
                Other::Local(path) => {
                    let bytes = tokio::fs::read(path).await?;
                    (path.display().to_string(), crate::import::decode(&bytes))
                }
            };
            Ok((format!("比较 {} ↔ {name}", left.title), a, b))
        };
        run(work, window, cx, |this, result, _, cx| {
            match result {
                Ok((title, a, b)) => {
                    this.status = None;
                    diffview::open_window(title, a, b, cx);
                }
                Err(error) => this.status = Some(format!("读取失败：{error:#}")),
            }
            cx.notify();
        });
    }

    pub(super) fn compare_local(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = entry.name.clone();
        self.unless_big(entry, window, cx, move |this, window, cx| {
            let Some(left) = this.remote(&name) else {
                return;
            };
            let picked = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(format!("选择要和「{name}」比较的本地文件").into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(paths))) = picked.await else {
                    return;
                };
                let Some(path) = paths.first().map(|p: &PathBuf| Path::to_path_buf(p)) else {
                    return;
                };
                let _ = this.update_in(cx, |this, window, cx| {
                    this.show(left, Other::Local(path), window, cx);
                });
            })
            .detach();
        });
    }

    pub(super) fn compare_marked(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = entry.name.clone();
        let Some(first) = marked() else {
            *MARKED.lock().unwrap_or_else(|e| e.into_inner()) = self.remote(&name);
            self.status = Some(format!(
                "已标记「{name}」，再右键另一个远程文件（可以在其他服务器上）选择比较"
            ));
            cx.notify();
            return;
        };
        self.unless_big(entry, window, cx, move |this, window, cx| {
            let Some(second) = this.remote(&name) else {
                return;
            };
            *MARKED.lock().unwrap_or_else(|e| e.into_inner()) = None;
            this.show(first.clone(), Other::Remote(second), window, cx);
        });
    }
}
