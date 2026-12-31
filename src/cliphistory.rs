//! Clipboard history kept in `Data\Clipboard`, readable by the C# version: history.json is
//! DPAPI-encrypted, settings are in clipboard.json.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{Context, Task, Window};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::clipwin::{self, Content, Put};
use crate::recovery::Recover;
use crate::store::Kept;
use crate::sync::{
    engine::Clips,
    merge::{Changes, Item},
};
use crate::win;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    pub hotkey: String,
    /// False while recording is paused.
    pub enabled: bool,
    pub max_items: usize,
    pub auto_paste: bool,
    /// Unpinned entries older than this many days are deleted; 0 keeps them.
    pub expire_days: u32,
    pub ignored_processes: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Shift+V".into(),
            enabled: true,
            max_items: 300,
            auto_paste: true,
            expire_days: 0,
            ignored_processes: "KeePass.exe, KeePassXC.exe, 1Password.exe, Bitwarden.exe".into(),
        }
    }
}

impl Settings {
    fn ignored(&self) -> Option<Vec<String>> {
        self.enabled.then(|| {
            self.ignored_processes
                .split([',', ';', '\n', '\r'])
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .collect()
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Entry {
    pub id: String,
    /// Text (for files, the paths one per line); None for an image.
    pub text: Option<String>,
    /// PNG file name under the history folder.
    pub image: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
    pub files: Option<Vec<String>>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub tags: Vec<String>,
    /// Content hash: a repeated copy moves to the top instead of being added again.
    pub hash: String,
    pub time: String,
    pub pinned: bool,
}

fn nullable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

fn hash(kind: char, data: &[u8]) -> String {
    format!("{kind}{}", STANDARD.encode(Sha1::digest(data)))
}

fn now() -> String {
    chrono::Local::now().to_rfc3339()
}

pub fn folder() -> PathBuf {
    crate::store::data_dir().join("Clipboard")
}

/// The version guards against an older snapshot overwriting a newer one.
static WRITTEN: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

fn write(folder: &Path, entries: &[Entry], version: u64) -> Result<(), String> {
    let mut versions = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    let written = versions.entry(folder.to_path_buf()).or_default();
    if version <= *written {
        return Ok(());
    }
    let path = folder.join("history.json");
    let tmp = path.with_extension("json.tmp");
    let result = serde_json::to_vec(entries)
        .map_err(std::io::Error::other)
        .and_then(|json| {
            // History may hold passwords; only this Windows user can read it back.
            let data = crate::hosts::dpapi(&json, true)
                .ok_or_else(|| std::io::Error::other("DPAPI failed"))?;
            std::fs::create_dir_all(folder)?;
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, &path)
        });
    result.map_err(|e| e.to_string())?;
    *written = version;
    Ok(())
}

/// Call when history.json may have been lost or set aside: sync must not take what is
/// missing from it as deleted.
fn forget_if_lost(folder: &Path) -> Result<(), String> {
    if folder.join("history.json").exists() {
        return Ok(());
    }
    match folder.parent() {
        Some(data) => crate::sync::files::forget_known(data, false, true)
            .map_err(|e| format!("同步记录更新失败：{e}")),
        None => Ok(()),
    }
}

/// `new`, recorded while the file could not be read, ahead of what it holds.
fn merged(mut saved: Vec<Entry>, new: Vec<Entry>) -> Vec<Entry> {
    for mut entry in new.into_iter().rev() {
        if let Some(at) = saved.iter().position(|e| e.hash == entry.hash) {
            let old = saved.remove(at);
            entry.pinned |= old.pinned;
            if entry.tags.is_empty() {
                entry.tags = old.tags;
            }
        }
        saved.insert(0, entry);
    }
    saved
}

/// An error when the file is there but cannot be read, so that it is not replaced.
fn load(folder: &Path) -> Result<Vec<Entry>, String> {
    load_keeping(folder, &[])
}

/// [`load`], not deleting the pictures of `others`.
fn load_keeping(folder: &Path, others: &[Entry]) -> Result<Vec<Entry>, String> {
    let path = folder.join("history.json");
    let failed = |e: std::io::Error| format!("无法读取剪贴板历史 {}：{e}", path.display());
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
    };
    // Old versions wrote plain JSON.
    let json = match bytes.first() {
        Some(b'[' | 0xEF) => Some(bytes),
        _ => crate::hosts::dpapi(&bytes, false),
    };
    let parsed = json.and_then(|j| {
        let j = j.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&j);
        serde_json::from_slice::<Vec<Entry>>(j).ok()
    });
    let Some(mut entries) = parsed else {
        // Keep the unreadable file and its pictures instead of overwriting it.
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        std::fs::rename(&path, path.with_extension(format!("json.bad-{stamp}"))).map_err(failed)?;
        return Ok(Vec::new());
    };
    entries.retain(|e| e.image.as_ref().is_none_or(|i| folder.join(i).is_file()));
    let all: Vec<&Entry> = entries.iter().chain(others).collect();
    delete_orphans(folder, &all);
    Ok(entries)
}

/// Pictures no entry refers to, left behind by a failed save or a crash.
fn delete_orphans(folder: &Path, entries: &[&Entry]) {
    let Ok(dir) = std::fs::read_dir(folder) else {
        return;
    };
    for file in dir.flatten() {
        let name = file.file_name().to_string_lossy().to_lowercase();
        let used = entries
            .iter()
            .any(|e| e.image.as_ref().is_some_and(|i| i.to_lowercase() == name));
        if name.ends_with(".png") && !used {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// Updates and adds entries from another computer, keeping one per content.
fn apply_entries(entries: &mut Vec<Entry>, update: Vec<Entry>, add: Vec<Entry>) -> Vec<String> {
    let mut duplicates = Vec::new();
    for new in update {
        if let Some(e) = entries.iter_mut().find(|e| e.id == new.id) {
            if e.hash != new.hash && e.image.is_none() && new.image.is_none() {
                (e.text, e.files, e.hash) = (new.text, new.files, new.hash);
                (e.html, e.rtf) = (None, None);
            }
            (e.pinned, e.tags, e.time) = (new.pinned, new.tags, new.time);
        }
    }
    for mut new in add {
        if let Some(at) = entries.iter().position(|e| e.hash == new.hash) {
            let newer = new.time().max(entries[at].time()) == new.time();
            let dropped = if newer {
                new.pinned |= entries[at].pinned;
                std::mem::replace(&mut entries[at], new)
            } else {
                entries[at].pinned |= new.pinned;
                new
            };
            // Both may name the same picture only if they are the same entry.
            if let Some(image) = &dropped.image
                && entries[at].image.as_ref() != Some(image)
            {
                let _ = std::fs::remove_file(folder().join(image));
            }
            duplicates.push(dropped.id);
        } else {
            entries.push(new);
        }
    }
    entries.sort_by_key(|e| std::cmp::Reverse(e.time()));
    duplicates
}

pub struct History {
    pub settings: Settings,
    pub kept: Kept,
    /// Why history.json could not be read. It is not written until it has been.
    unread: Option<String>,
    /// Newest first.
    pub entries: Vec<Entry>,
    /// What the watcher thread skips; None pauses it.
    ignored: Arc<Mutex<Option<Vec<String>>>>,
    /// Hash of our own write coming back, which keeps its place.
    copied: Option<String>,
    version: u64,
    save_task: Option<Task<()>>,
    /// Where history.json and the pictures are.
    folder: PathBuf,
    /// Ids dropped by the size limit or expiry since sync last asked.
    trimmed: Vec<String>,
}

impl History {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (kept, settings): (Kept, Settings) = Kept::json("clipboard");
        let ignored = Arc::new(Mutex::new(settings.ignored()));
        let (sender, mut receiver) = mpsc::unbounded();
        let shared = ignored.clone();
        clipwin::watch(
            move || shared.lock().ok()?.clone(),
            move |content| sender.unbounded_send(content).is_ok(),
        );
        cx.spawn(async move |this, cx| {
            while let Some(content) = receiver.next().await {
                if this.update(cx, |this, cx| this.add(content, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(3600))
                    .await;
                if this.update(cx, |this, cx| this.expire(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.on_app_quit(|this, _| {
            this.close();
            async {}
        })
        .detach();
        let loaded = load(&folder()).and_then(|e| forget_if_lost(&folder()).map(|_| e));
        let (entries, unread) = match loaded {
            Ok(entries) => (entries, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let mut this = Self {
            settings,
            kept,
            unread,
            entries,
            ignored,
            copied: None,
            version: 0,
            save_task: None,
            folder: folder(),
            trimmed: Vec::new(),
        };
        if this.unread.is_some() {
            crate::store::retry_until(cx, |this: &mut Self, cx| this.retry_read(cx)).detach();
        }
        this.expire(cx);
        this
    }

    /// Writes on the way out what the file does not have yet.
    fn close(&mut self) {
        let mut pending = self.save_task.take().is_some();
        if self.unread.is_some() {
            if self.entries.is_empty() {
                return;
            }
            if !self.read_again(&self.folder.clone()) {
                win::alert("剪贴板历史一直读不出，这次运行中复制的内容没有保存。原有历史未改动。");
                return;
            }
            self.version += 1;
            pending = true;
        }
        if pending && let Err(e) = write(&self.folder, &self.entries, self.version) {
            // Not saved anywhere else: the history is private and only kept encrypted.
            let _ = crate::sync::files::forget_known(&crate::store::data_dir(), false, true);
            win::alert(&format!("最近的剪贴板记录没有保存成功：{e}"));
        }
    }

    /// Another try at a history that could not be read; true once it has been.
    fn retry_read(&mut self, cx: &mut Context<Self>) -> bool {
        if self.unread.is_some() && self.read_again(&self.folder.clone()) {
            self.expire(cx);
            // What was copied meanwhile is not in the file yet.
            self.changed(cx);
        }
        self.unread.is_none()
    }

    /// Writes history.json a second after the last change, off the UI thread.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.unread.is_some() && !self.read_again(&self.folder.clone()) {
            cx.notify();
            return;
        }
        self.version += 1;
        let version = self.version;
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let mut wait = Duration::from_secs(1);
            loop {
                cx.background_executor().timer(wait).await;
                let Ok((folder, snapshot)) =
                    this.update(cx, |this, _| (this.folder.clone(), this.entries.clone()))
                else {
                    return;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { write(&folder, &snapshot, version) })
                    .await;
                let Err(error) = result else { return };
                // Said at the first failure, then retried quietly, ever more slowly.
                if wait == Duration::from_secs(1) {
                    let text = format!("剪贴板历史没有保存成功：{error}");
                    if this
                        .update(cx, |_, cx| crate::toast::show(text, cx))
                        .is_err()
                    {
                        return;
                    }
                }
                wait = (wait * 2).min(Duration::from_secs(60));
            }
        }));
        cx.notify();
    }

    pub fn save_settings(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let saved = self.kept.save_over(&mut self.settings);
        if let Err(e) = &saved {
            crate::toast::show(e.clone(), cx);
        }
        self.apply_settings(cx);
        saved
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut ignored) = self.ignored.lock() {
            *ignored = self.settings.ignored();
        }
        self.expire(cx);
        cx.notify();
    }

    pub fn recover(&mut self, way: Recover, cx: &mut Context<Self>) {
        match self.kept.recover(way, &self.settings) {
            Ok(settings) => {
                self.settings = settings;
                self.apply_settings(cx);
            }
            Err(e) => crate::toast::show(e, cx),
        }
    }

    /// What keeps the history or its settings from being read, in words.
    pub fn trouble(&self) -> Option<String> {
        self.unread.clone().or_else(|| self.kept.explain())
    }

    /// Whether the history on disk has not been seen, so its absence means nothing.
    pub fn unread(&self) -> bool {
        self.unread.is_some()
    }

    /// Adds what was recorded meanwhile to what the file holds.
    fn read_again(&mut self, folder: &Path) -> bool {
        match load_keeping(folder, &self.entries)
            .and_then(|saved| forget_if_lost(folder).map(|_| saved))
        {
            Ok(saved) => {
                self.entries = merged(saved, std::mem::take(&mut self.entries));
                self.unread = None;
                true
            }
            Err(e) => {
                self.unread = Some(e);
                false
            }
        }
    }

    fn expire(&mut self, cx: &mut Context<Self>) {
        // Limits that were never read must not delete anything.
        if self.kept.locked() || self.settings.expire_days == 0 {
            return;
        }
        let limit = chrono::Local::now() - chrono::Days::new(self.settings.expire_days.into());
        let old = |e: &Entry| {
            !e.pinned && chrono::DateTime::parse_from_rfc3339(&e.time).is_ok_and(|t| t < limit)
        };
        let ids = self.entries.iter().filter(|e| old(e)).map(|e| e.id.clone());
        self.trimmed.extend(ids);
        self.remove_where(cx, old);
    }

    fn remove_where(&mut self, cx: &mut Context<Self>, gone: impl Fn(&Entry) -> bool) {
        let before = self.entries.len();
        self.entries.retain(|e| {
            let remove = gone(e);
            if remove && let Some(image) = &e.image {
                let _ = std::fs::remove_file(folder().join(image));
            }
            !remove
        });
        if self.entries.len() != before {
            self.changed(cx);
        }
    }

    fn add(&mut self, content: Content, cx: &mut Context<Self>) {
        let entry = match &content {
            Content::Text { text, html, rtf } => Entry {
                hash: hash('t', text.as_bytes()),
                text: Some(text.clone()),
                html: html.clone(),
                rtf: rtf.clone(),
                ..Default::default()
            },
            Content::Files(files) => {
                let text = files.join("\r\n");
                Entry {
                    hash: hash('f', text.as_bytes()),
                    text: Some(text),
                    files: Some(files.clone()),
                    ..Default::default()
                }
            }
            Content::Image { png, width, height } => Entry {
                hash: hash('i', png),
                image_width: *width,
                image_height: *height,
                ..Default::default()
            },
        };
        let copied = self.copied.take();
        if let Some(at) = self.entries.iter().position(|e| e.hash == entry.hash) {
            // The same text copied again from a rich source picks up its formatting.
            let existing = &mut self.entries[at];
            existing.html = entry.html.or(existing.html.take());
            existing.rtf = entry.rtf.or(existing.rtf.take());
            if copied.as_ref() != Some(&entry.hash) {
                let mut existing = self.entries.remove(at);
                existing.time = now();
                self.entries.insert(0, existing);
            }
            self.changed(cx);
            return;
        }
        let id = crate::api::model::new_id();
        let mut entry = Entry {
            id,
            time: now(),
            ..entry
        };
        if let Content::Image { png, .. } = content {
            let name = format!("{}.png", entry.id);
            let saved = std::fs::create_dir_all(folder())
                .and_then(|_| std::fs::write(folder().join(&name), png));
            if saved.is_err() {
                return;
            }
            entry.image = Some(name);
        }
        self.entries.insert(0, entry);
        self.trim(cx);
        self.changed(cx);
    }

    /// Pinned entries never age out and do not count against the limit.
    fn trim(&mut self, cx: &mut Context<Self>) {
        if self.kept.locked() {
            return;
        }
        let extra: Vec<String> = self
            .entries
            .iter()
            .filter(|e| !e.pinned)
            .skip(self.settings.max_items.max(10))
            .map(|e| e.id.clone())
            .collect();
        if !extra.is_empty() {
            self.trimmed.extend(extra.iter().cloned());
            self.remove_where(cx, |e| extra.contains(&e.id));
        }
    }

    pub fn sync_snapshot(&self) -> Clips {
        Clips {
            entries: self.entries.clone(),
            max_items: self.settings.max_items,
            trimmed: self.trimmed.clone(),
        }
    }

    /// Returns the entries afterwards and the ids dropped as duplicates.
    pub fn sync_apply(
        &mut self,
        changes: Changes<Entry>,
        cx: &mut Context<Self>,
    ) -> (Vec<Entry>, Vec<String>) {
        self.remove_where(cx, |e| changes.remove.contains(&e.id));
        let duplicates = apply_entries(&mut self.entries, changes.update, changes.add);
        self.trim(cx);
        self.changed(cx);
        (self.entries.clone(), duplicates)
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn remove(&mut self, ids: &[String], cx: &mut Context<Self>) {
        self.remove_where(cx, |e| ids.contains(&e.id));
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.remove_where(cx, |e| !e.pinned);
    }

    pub fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.pinned = !e.pinned;
            self.changed(cx);
        }
    }

    /// Rich formats and the file list no longer match the new text and are dropped.
    pub fn set_text(&mut self, id: &str, text: String, cx: &mut Context<Self>) {
        let Some(at) = self.entries.iter().position(|e| e.id == id) else {
            return;
        };
        let e = &mut self.entries[at];
        if e.image.is_some() || e.text.as_ref() == Some(&text) {
            return;
        }
        e.hash = hash('t', text.as_bytes());
        e.text = Some(text);
        (e.html, e.rtf, e.files) = (None, None, None);
        // Fold in entries that already have this text.
        let mut keep = self.entries[at].clone();
        for dup in &self.entries {
            if dup.id != keep.id && dup.hash == keep.hash {
                keep.pinned |= dup.pinned;
                for tag in &dup.tags {
                    if !keep.tags.contains(tag) {
                        keep.tags.push(tag.clone());
                    }
                }
            }
        }
        let hash = keep.hash.clone();
        self.entries[at] = keep;
        self.remove_where(cx, |e| e.hash == hash && e.id != id);
        self.changed(cx);
    }

    pub fn set_tags(&mut self, id: &str, text: &str, cx: &mut Context<Self>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.tags = parse_tags(text);
            self.changed(cx);
        }
    }

    pub fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self.entries.iter().flat_map(|e| e.tags.clone()).collect();
        tags.sort_by_key(|t| t.to_lowercase());
        tags.dedup_by_key(|t| t.to_lowercase());
        tags
    }

    /// Puts an entry back on the clipboard with all its formats, or only its text.
    pub fn copy(&mut self, id: &str, plain: bool, window: &Window) -> bool {
        let Some(e) = self.entry(id).cloned() else {
            return false;
        };
        let Some(owner) = crate::win::handle(window) else {
            return false;
        };
        let image = match &e.image {
            Some(name) if !plain => std::fs::read(folder().join(name)).ok(),
            _ => None,
        };
        let put = Put {
            text: e.text.as_deref(),
            html: e.html.as_deref().filter(|_| !plain),
            rtf: e.rtf.as_deref().filter(|_| !plain),
            files: e.files.as_deref().filter(|_| !plain).unwrap_or_default(),
            image,
        };
        // A plain copy of files lands as text, which hashes differently.
        self.copied = Some(match &e.text {
            Some(text) if plain || e.files.is_none() => hash('t', text.as_bytes()),
            _ => e.hash.clone(),
        });
        clipwin::write(owner, put)
    }

    /// The texts of several entries joined by new lines, in list order. Returns how many.
    pub fn copy_merged(&mut self, ids: &[String], window: &Window) -> usize {
        let texts: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| ids.contains(&e.id))
            .filter_map(|e| e.text.as_deref())
            .map(|t| t.trim_end_matches(['\r', '\n']))
            .collect();
        let count = texts.len();
        let text = texts.join("\r\n");
        let put = Put {
            text: Some(&text),
            ..Default::default()
        };
        match crate::win::handle(window) {
            Some(owner) if count > 0 && clipwin::write(owner, put) => count,
            _ => 0,
        }
    }

    /// The text entries as JSON for a .json path, otherwise as plain text.
    pub fn export(&self, path: &std::path::Path) -> std::io::Result<usize> {
        let entries: Vec<&Entry> = self.entries.iter().filter(|e| e.text.is_some()).collect();
        let json = path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("json"));
        std::fs::write(path, export_text(&entries, json))?;
        Ok(entries.len())
    }
}

fn export_text(entries: &[&Entry], json: bool) -> String {
    if json {
        let list: Vec<serde_json::Value> = entries
            .iter()
            .map(|e| {
                let mut v = serde_json::json!({
                    "Time": e.time,
                    "Kind": if e.files.is_some() { "files" } else { "text" },
                    "Text": e.text,
                });
                if let Some(files) = &e.files {
                    v["Files"] = files.clone().into();
                }
                v["Pinned"] = e.pinned.into();
                if !e.tags.is_empty() {
                    v["Tags"] = e.tags.clone().into();
                }
                v
            })
            .collect();
        return serde_json::to_string_pretty(&list).unwrap_or_default();
    }
    let mut out = String::new();
    for e in entries {
        // "2026-01-02T03:04:05..." shown as "2026-01-02 03:04:05".
        let time = e.time.get(..19).unwrap_or(&e.time).replace('T', " ");
        out.push_str(&format!("===== {time}"));
        if e.pinned {
            out.push_str(" [置顶]");
        }
        for tag in &e.tags {
            out.push_str(" #");
            out.push_str(tag);
        }
        out.push_str(" =====\r\n");
        out.push_str(e.text.as_deref().unwrap_or_default());
        out.push_str("\r\n\r\n");
    }
    out
}

/// "图片" and "文件" list only those kinds, "#x" searches tags only, anything else
/// searches text and tags.
pub fn matches(e: &Entry, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let tagged = |q: &str| e.tags.iter().any(|t| t.to_lowercase().contains(q));
    match query.as_str() {
        "" => true,
        "图片" => e.image.is_some(),
        "文件" => e.files.is_some(),
        _ => match query.strip_prefix('#') {
            Some(tag) => tagged(tag),
            None => {
                e.text
                    .as_ref()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
                    || tagged(&query)
            }
        },
    }
}

pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split([',', '，', ' ', ';']) {
        let tag = tag.trim().trim_start_matches('#');
        if !tag.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            tags.push(tag.to_string());
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_that_cannot_be_read_is_left_alone() {
        use crate::safefile::testing;
        let dir = testing::folder("clips");
        let path = dir.join("history.json");
        assert!(load(&dir).unwrap().is_empty());
        let saved = r#"[{"Id":"a","Text":"old","Hash":"h","Time":"2024-05-01T10:20:30+08:00","Pinned":true}]"#;
        std::fs::write(&path, saved).unwrap();
        std::fs::write(dir.join("kept.png"), "picture").unwrap();
        let held = testing::lock(&path);
        assert!(load(&dir).is_err());
        drop(held);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        assert!(dir.join("kept.png").exists());

        // What was recorded meanwhile goes on top and keeps the pin.
        let old = load(&dir).unwrap();
        let mut new = old[0].clone();
        new.pinned = false;
        let all = merged(old, vec![new]);
        assert_eq!(all.len(), 1);
        assert!(all[0].pinned);

        std::fs::write(&path, "[broken").unwrap();
        assert!(load(&dir).unwrap().is_empty());
        let aside = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().contains(".bad-"));
        assert!(aside);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn writes_report_failure_and_a_lost_history_is_not_a_deletion() {
        use crate::safefile::testing;
        use crate::sync::files::{State, load_state, save_state};
        let data = testing::folder("clips-write");
        let clips = data.join("Clipboard");
        write(&clips, &[], 1).unwrap();
        let held = testing::pin(&clips.join("history.json"));
        assert!(write(&clips, &[], 2).is_err());
        drop(held);
        write(&clips, &[], 2).unwrap();

        let state = State {
            known_clips: ["a".to_string()].into(),
            ..Default::default()
        };
        save_state(&data, &state).unwrap();
        forget_if_lost(&clips).unwrap();
        assert_eq!(load_state(&data).unwrap().known_clips.len(), 1);
        std::fs::remove_file(clips.join("history.json")).unwrap();
        forget_if_lost(&clips).unwrap();
        assert!(load_state(&data).unwrap().known_clips.is_empty());
        std::fs::remove_dir_all(data).unwrap();
    }

    #[gpui_kit::test]
    fn what_was_copied_while_unreadable_is_saved(cx: &mut gpui_kit::TestAppContext) {
        use crate::safefile::testing;
        use gpui_kit::AppContext as _;
        let dir = testing::folder("clips-later");
        let entry = |text: &str| Entry {
            text: Some(text.into()),
            hash: hash('t', text.as_bytes()),
            time: now(),
            ..Default::default()
        };
        write(&dir, &[entry("before")], 1000).unwrap();
        let (kept, settings) = Kept::open::<Settings>(dir.join("clipboard.json"));
        let history = cx.new(|_| History {
            settings,
            kept,
            unread: Some("locked".into()),
            entries: vec![entry("meanwhile")],
            ignored: Default::default(),
            copied: None,
            // Above what other tests have written.
            version: 1000,
            save_task: None,
            folder: dir.clone(),
            trimmed: Vec::new(),
        });
        cx.update(|cx| history.update(cx, |this, cx| assert!(this.retry_read(cx))));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        let saved = load(&dir).unwrap();
        let texts: Vec<_> = saved.iter().filter_map(|e| e.text.as_deref()).collect();
        assert_eq!(texts, ["meanwhile", "before"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reads_old_history_and_searches_it() {
        let old = r#"[{"Id":"a","Text":"Hello","Image":null,"Files":null,"Tags":null,
            "Hash":"t9/+e","Time":"2024-05-01T10:20:30.1234567+08:00","Pinned":true}]"#;
        let list: Vec<Entry> = serde_json::from_str(old).unwrap();
        let e = &list[0];
        assert!(e.pinned && e.tags.is_empty());
        assert!(chrono::DateTime::parse_from_rfc3339(&e.time).is_ok());
        assert!(matches(e, "hell") && !matches(e, "图片") && !matches(e, "#hell"));
        assert!(export_text(&[e], false).starts_with("===== 2024-05-01 10:20:30 [置顶]"));
        assert_eq!(parse_tags("#a, b A"), ["a", "b"]);
        // Same hash as the C# version: "t" + base64(SHA1(utf8)).
        assert_eq!(hash('t', b"abc"), "tqZk+NkcGgWq6PiVxeFDCbJzQ2J0=");
    }
}
