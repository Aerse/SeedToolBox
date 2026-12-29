//! Clipboard history kept in `Data\Clipboard`, readable by the C# version: history.json is
//! DPAPI-encrypted, settings are in clipboard.json.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{Context, Task, Window};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::clipwin::{self, Content, Put};
use crate::sync::{
    engine::Clips,
    merge::{Changes, Item},
};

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
static WRITTEN: Mutex<u64> = Mutex::new(0);

fn write(entries: &[Entry], version: u64) {
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if version <= *written {
        return;
    }
    let path = folder().join("history.json");
    let tmp = path.with_extension("json.tmp");
    let result = serde_json::to_vec(entries)
        .map_err(std::io::Error::other)
        .and_then(|json| {
            // History may hold passwords; only this Windows user can read it back.
            let data = crate::hosts::dpapi(&json, true)
                .ok_or_else(|| std::io::Error::other("DPAPI failed"))?;
            std::fs::create_dir_all(folder())?;
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, &path)
        });
    match result {
        Ok(()) => *written = version,
        Err(e) => eprintln!("failed to save clipboard history: {e}"),
    }
}

fn load() -> Vec<Entry> {
    let path = folder().join("history.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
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
        let _ = std::fs::rename(&path, path.with_extension(format!("json.bad-{stamp}")));
        return Vec::new();
    };
    entries.retain(|e| e.image.as_ref().is_none_or(|i| folder().join(i).is_file()));
    delete_orphans(&entries);
    entries
}

/// Pictures no entry refers to, left behind by a failed save or a crash.
fn delete_orphans(entries: &[Entry]) {
    let Ok(dir) = std::fs::read_dir(folder()) else {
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
    /// Newest first.
    pub entries: Vec<Entry>,
    /// What the watcher thread skips; None pauses it.
    ignored: Arc<Mutex<Option<Vec<String>>>>,
    /// Hash of our own write coming back, which keeps its place.
    copied: Option<String>,
    version: u64,
    save_task: Option<Task<()>>,
    /// Ids dropped by the size limit or expiry since sync last asked.
    trimmed: Vec<String>,
}

impl History {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let settings: Settings = crate::store::load_json("clipboard");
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
            if this.save_task.take().is_some() {
                write(&this.entries, this.version);
            }
            async {}
        })
        .detach();
        let mut this = Self {
            settings,
            entries: load(),
            ignored,
            copied: None,
            version: 0,
            save_task: None,
            trimmed: Vec::new(),
        };
        this.expire(cx);
        this
    }

    /// Writes history.json a second after the last change, off the UI thread.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.version += 1;
        let version = self.version;
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let Ok(snapshot) = this.update(cx, |this, _| this.entries.clone()) else {
                return;
            };
            cx.background_executor()
                .spawn(async move { write(&snapshot, version) })
                .await;
        }));
        cx.notify();
    }

    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = crate::store::save_json("clipboard", &self.settings) {
            eprintln!("failed to save clipboard settings: {e}");
        }
        if let Ok(mut ignored) = self.ignored.lock() {
            *ignored = self.settings.ignored();
        }
        self.expire(cx);
        cx.notify();
    }

    fn expire(&mut self, cx: &mut Context<Self>) {
        if self.settings.expire_days == 0 {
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
