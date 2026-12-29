//! Opens a remote file locally and uploads it back every time it is saved.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::*;

use crate::filepanel::{FilePanel, run};
use crate::sftp::{self, Progress};
use crate::win;

const IDLE_LIMIT: Duration = Duration::from_secs(4 * 3600);

/// Changes whenever the file is written.
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub fn new_folder() -> std::io::Result<PathBuf> {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let folder = std::env::temp_dir()
        .join("SeedToolBox")
        .join("sftp-edit")
        .join(format!("{unique:x}"));
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

impl FilePanel {
    pub fn edit(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        const LARGE: u64 = 50 << 20;
        let size = self.size_of(&name);
        if size <= LARGE {
            return self.edit_now(name, window, cx);
        }
        let panel = cx.entity().downgrade();
        let text = format!("{name} 有 {} MB，确定下载后打开编辑吗？", size >> 20);
        crate::dialogs::confirm(text, window, cx, move |window, cx| {
            // Fails only after the panel is gone.
            let _ = panel.update(cx, |this, cx| this.edit_now(name.clone(), window, cx));
        });
    }

    fn edit_now(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = self.files.clone() else {
            return;
        };
        let into = self.path.clone();
        let remote = sftp::join(&into, &name);
        let folder = match new_folder() {
            Ok(folder) => folder,
            Err(error) => {
                self.status = Some(format!("无法创建临时目录：{error}"));
                return;
            }
        };
        let local = folder.join(&name);
        self.status = Some(format!("正在打开 {name} …"));
        let fetch = {
            let files = files.clone();
            async move {
                let progress = Arc::new(Progress::default());
                files.download(&remote, &folder, &progress).await
            }
        };
        run(fetch, window, cx, move |this, result, window, cx| {
            if let Err(error) = result {
                this.status = Some(format!("打开失败：{error:#}"));
                cx.notify();
                return;
            }
            this.status = Some(format!("已打开 {name}，保存后会自动上传"));
            cx.notify();
            this.watch(local.clone(), into, name, window, cx);
            let opened = win::start(&local.display().to_string(), "", "", false);
            cx.spawn(async move |_, _| {
                // No program is registered for this extension.
                if let Ok(Err(_)) = opened.await {
                    let quoted = format!("\"{}\"", local.display());
                    let _ = win::start("notepad.exe", &quoted, "", false).await;
                }
            })
            .detach();
        });
    }

    /// Uploads `local` into `into` after each save, until the panel closes or the file goes idle.
    fn watch(
        &mut self,
        local: PathBuf,
        into: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone() else {
            return;
        };
        let mut uploaded = stamp(&local);
        cx.spawn_in(window, async move |this, cx| {
            let mut seen = uploaded;
            let mut active = Instant::now();
            while active.elapsed() < IDLE_LIMIT {
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                let now = stamp(&local);
                // Wait for one quiet interval so a half-written file is not sent.
                let settled = now == seen;
                seen = now;
                if now.is_some() && now != uploaded && settled {
                    uploaded = now;
                    active = Instant::now();
                    let (files, local, into) = (files.clone(), local.clone(), into.clone());
                    let name = name.clone();
                    let sent = this.update_in(cx, |_, window, cx| {
                        let work = async move {
                            let progress = Arc::new(Progress::default());
                            files.upload(&local, &into, &progress).await
                        };
                        run(work, window, cx, move |this, result, window, cx| {
                            this.refresh(window, cx);
                            this.status = Some(match result {
                                Ok(()) => format!("已上传 {name}"),
                                Err(error) => format!("上传 {name} 失败：{error:#}"),
                            });
                        });
                    });
                    if sent.is_err() {
                        break;
                    }
                } else if this.update(cx, |_, _| {}).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}
