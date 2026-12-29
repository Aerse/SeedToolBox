//! The UI side of sync: settings, when to run, and serving the engine's requests.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use futures::{StreamExt, channel::mpsc};
use gpui_kit::{Context, Entity, Task};

use super::crypto::Crypto;
use super::dav::{self, Dav};
use super::engine::{Engine, Report, Request};
use super::files::Settings;
use crate::cliphistory::History;
use crate::hosts;
use crate::notes::Notes;

/// Set at startup: downloaded settings that lost against local edits.
pub static KEPT: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

pub struct Syncer {
    pub settings: Settings,
    pub status: String,
    pub running: bool,
    /// Downloaded settings wait for a restart.
    pub restart: bool,
    notes: Entity<Notes>,
    clipboard: Entity<History>,
    /// What the lists looked like when last seen.
    seen: u64,
    soon: Option<Task<()>>,
    timer: Option<Task<()>>,
}

impl Syncer {
    pub fn new(notes: Entity<Notes>, clipboard: Entity<History>, cx: &mut Context<Self>) -> Self {
        cx.observe(&notes, |this, _, cx| this.changed(cx)).detach();
        cx.observe(&clipboard, |this, _, cx| this.changed(cx))
            .detach();
        let kept = KEPT.get().filter(|k| !k.is_empty()).map(|k| {
            format!(
                "云端下载的设置（{}）在本机又改过，保留了本机的改动，下次同步时上传；下载的那份存在 Data\\Sync\\conflicts",
                k.join("、")
            )
        });
        let mut this = Self {
            settings: crate::store::load_json("sync"),
            status: kept.unwrap_or_default(),
            running: false,
            restart: super::files::restart_needed(&crate::store::data_dir()),
            notes,
            clipboard,
            seen: 0,
            soon: None,
            timer: None,
        };
        this.seen = this.fingerprint(cx);
        this.schedule(cx);
        if this.settings.ready() {
            // The lists are still being set up.
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.sync(cx)))
                .detach();
        }
        this
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = crate::store::save_json("sync", &self.settings) {
            self.status = format!("无法保存同步设置：{e}");
        }
        self.schedule(cx);
        cx.notify();
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        let minutes = u64::from(self.settings.interval_minutes);
        self.timer = (minutes > 0 && self.settings.ready()).then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(minutes * 60))
                        .await;
                    if this.update(cx, |this, cx| this.sync(cx)).is_err() {
                        break;
                    }
                }
            })
        });
    }

    fn fingerprint(&self, cx: &Context<Self>) -> u64 {
        let mut hasher = DefaultHasher::new();
        for n in self.notes.read(cx).sync_list() {
            (n.id, n.updated, n.color).hash(&mut hasher);
        }
        for e in &self.clipboard.read(cx).entries {
            (&e.id, &e.hash, &e.time, e.pinned, &e.tags).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Syncs a while after the last edit.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let now = self.fingerprint(cx);
        if now == self.seen {
            return;
        }
        self.seen = now;
        // Changes made by a running sync are not edits to pass on.
        if self.running || self.settings.interval_minutes == 0 || !self.settings.ready() {
            return;
        }
        self.soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(20))
                .await;
            let _ = this.update(cx, |this, cx| this.sync(cx));
        }));
    }

    fn engine(&self) -> Result<(Engine, mpsc::UnboundedReceiver<Request>), String> {
        let s = &self.settings;
        if !s.ready() {
            return Err("请先开启同步，并填写地址、账号和同步密码".into());
        }
        let passphrase = hosts::reveal(&s.passphrase);
        if passphrase.is_empty() {
            return Err("同步密码无法读取（换了 Windows 账号？），请重新填写".into());
        }
        let url = dav::check_url(&s.url, s.allow_http)?;
        let dav = Dav::new(
            url.as_str(),
            &s.folder,
            &s.user,
            &hosts::reveal(&s.password),
        )?;
        let (ui, requests) = mpsc::unbounded();
        let engine = Engine {
            data: crate::store::data_dir(),
            dav,
            crypto: Crypto::new(&passphrase),
            settings: s.clone(),
            ui,
        };
        Ok((engine, requests))
    }

    pub fn sync(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        self.soon = None;
        let (mut engine, mut requests) = match self.engine() {
            Ok(parts) => parts,
            Err(e) => {
                self.status = e;
                cx.notify();
                return;
            }
        };
        self.running = true;
        self.status = "正在同步…".into();
        cx.notify();
        let run = crate::ssh::RUNTIME.spawn(async move { engine.run().await });
        cx.spawn(async move |this, cx| {
            // Ends when the engine is done and dropped.
            while let Some(request) = requests.next().await {
                if this.update(cx, |this, cx| this.serve(request, cx)).is_err() {
                    return;
                }
            }
            let result = run.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| this.finished(result, cx));
        })
        .detach();
    }

    fn serve(&mut self, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Notes(reply) => {
                let _ = reply.send(self.notes.read(cx).sync_list());
            }
            Request::ApplyNotes(changes, reply) => {
                let list = self.notes.update(cx, |notes, cx| {
                    notes.sync_apply(changes, cx);
                    notes.sync_list()
                });
                let _ = reply.send(list);
            }
            Request::Clips(reply) => {
                let _ = reply.send(self.clipboard.read(cx).sync_snapshot());
            }
            Request::ApplyClips(changes, reply) => {
                let done = self
                    .clipboard
                    .update(cx, |history, cx| history.sync_apply(changes, cx));
                let _ = reply.send(done);
            }
        }
    }

    fn finished(&mut self, result: Result<Report, String>, cx: &mut Context<Self>) {
        self.running = false;
        self.restart = super::files::restart_needed(&crate::store::data_dir());
        self.status = match result {
            Ok(report) => {
                let now = chrono::Local::now();
                self.settings.last_sync = Some(now.format("%Y-%m-%d %H:%M").to_string());
                // Only the time: the settings may have been edited meanwhile, and are current.
                let _ = crate::store::save_json("sync", &self.settings);
                let mut text = format!("已同步 {}", now.format("%H:%M"));
                if !report.updated.is_empty() {
                    text += &format!("，更新了{}", report.updated.join("、"));
                }
                if self.restart {
                    text += "；云端的设置已下载，重启程序后生效";
                }
                if report.conflicts > 0 {
                    text += &format!(
                        "；{} 个设置两台电脑都改过，没采用的一份存在 Data\\Sync\\conflicts",
                        report.conflicts
                    );
                }
                text
            }
            Err(e) => format!("同步失败：{e}"),
        };
        cx.notify();
    }
}
