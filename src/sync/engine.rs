//! One sync run. It runs on tokio; the lists owned by the UI are read and changed by asking it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::NaiveDateTime;
use futures::channel::{mpsc, oneshot};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::crypto::Crypto;
use super::dav::{Dav, DavFile};
use super::files::{self, Settings, SettingsFile, State};
use super::merge::{Changes, Item, ListDoc, merge, parse_time};
use crate::cliphistory::Entry;

const MAX_IMAGE: u64 = 8 * 1024 * 1024;
const BUSY: &str = "其他电脑也在同步，云端文件一直在变，稍后再试";

/// A note as it travels; where it sits on the desktop stays on each computer.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct NoteDoc {
    pub id: String,
    pub text: String,
    pub color: usize,
    pub created: String,
    pub updated: String,
    pub left: String,
    pub top: String,
}

impl Default for NoteDoc {
    fn default() -> Self {
        Self {
            id: String::new(),
            text: String::new(),
            color: 0,
            created: String::new(),
            updated: String::new(),
            left: "NaN".into(),
            top: "NaN".into(),
        }
    }
}

impl Item for NoteDoc {
    fn id(&self) -> &str {
        &self.id
    }
    fn time(&self) -> NaiveDateTime {
        parse_time(&self.updated)
    }
}

impl Item for Entry {
    fn id(&self) -> &str {
        &self.id
    }
    fn time(&self) -> NaiveDateTime {
        parse_time(&self.time)
    }
}

pub struct Clips {
    pub entries: Vec<Entry>,
    pub max_items: usize,
    /// Dropped by the size limit or expiry: not deletions to pass on.
    pub trimmed: Vec<String>,
}

pub enum Request {
    Notes(oneshot::Sender<Vec<NoteDoc>>),
    /// Replies with the notes after the change.
    ApplyNotes(Changes<NoteDoc>, oneshot::Sender<Vec<NoteDoc>>),
    Clips(oneshot::Sender<Clips>),
    /// Replies with the entries after the change and the ids dropped as duplicates.
    ApplyClips(Changes<Entry>, oneshot::Sender<(Vec<Entry>, Vec<String>)>),
}

pub struct Engine {
    pub data: PathBuf,
    pub dav: Dav,
    pub crypto: Crypto,
    pub settings: Settings,
    pub ui: mpsc::UnboundedSender<Request>,
}

pub struct Report {
    /// The lists that changed here.
    pub updated: Vec<&'static str>,
    pub conflicts: usize,
}

struct Remote<T> {
    file: DavFile,
    value: Option<T>,
    revision: i64,
    legacy: bool,
}

fn image_path(hash: &str) -> String {
    format!("clipboard-images/{hash}.bin")
}

/// Ids and hashes become file and server paths.
fn safe(text: &str, extra: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn io_error(e: std::io::Error) -> String {
    e.to_string()
}

impl Engine {
    async fn ask<T>(&self, make: impl FnOnce(oneshot::Sender<T>) -> Request) -> Result<T, String> {
        let (sender, receiver) = oneshot::channel();
        let closed = || "程序正在退出".to_string();
        self.ui.unbounded_send(make(sender)).map_err(|_| closed())?;
        receiver.await.map_err(|_| closed())
    }

    pub async fn run(&mut self) -> Result<Report, String> {
        self.dav.ensure_folder("").await?;
        let mut state = files::load_state(&self.data).map_err(io_error)?;
        let mut report = Report {
            updated: Vec::new(),
            conflicts: 0,
        };
        // Each step saves what it did, so a later failure doesn't forget an earlier upload.
        if self.settings.notes {
            if self.notes(&mut state).await? {
                report.updated.push("笔记");
            }
            files::save_state(&self.data, &state).map_err(io_error)?;
        }
        if self.settings.clipboard {
            if self.clipboard(&mut state).await? {
                report.updated.push("剪贴板");
            }
            files::save_state(&self.data, &state).map_err(io_error)?;
        }
        report.conflicts = self.settings_files(&mut state).await?;
        files::save_state(&self.data, &state).map_err(io_error)?;
        Ok(report)
    }

    async fn download<T: DeserializeOwned>(
        &mut self,
        state: &mut State,
        name: &str,
    ) -> Result<Remote<T>, String> {
        let file = self.dav.get(name).await?;
        let mut remote = Remote {
            file,
            value: None,
            revision: 0,
            legacy: false,
        };
        let Some(blob) = &remote.file.data else {
            return Ok(remote);
        };
        let opened = self.crypto.decrypt(blob, name)?;
        let seen = state.revisions.get(name).copied().unwrap_or(0);
        if opened.revision < seen {
            return Err(format!(
                "云端的 {name} 比上次同步时还旧，可能被换回了旧版本；确认无误的话换个云端文件夹重新同步"
            ));
        }
        state.revisions.insert(name.into(), opened.revision);
        remote.revision = opened.revision;
        remote.legacy = opened.legacy;
        remote.value = Some(
            serde_json::from_slice(&opened.data)
                .map_err(|e| format!("云端的 {name} 读不懂：{e}"))?,
        );
        Ok(remote)
    }

    /// Uploads if `doc` differs from the server's copy; false means merge again.
    async fn upload<T: Serialize>(
        &mut self,
        state: &mut State,
        name: &str,
        read: &Remote<T>,
        doc: &T,
    ) -> Result<bool, String> {
        let json = |v: &T| serde_json::to_value(v).map_err(|e| e.to_string());
        let value = json(doc)?;
        if !read.legacy
            && let Some(old) = &read.value
            && json(old)? == value
        {
            return Ok(true);
        }
        let revision = state
            .revisions
            .get(name)
            .copied()
            .unwrap_or(0)
            .max(read.revision)
            + 1;
        let bytes = value.to_string().into_bytes();
        let blob = self.crypto.encrypt(&bytes, name, revision);
        if !self.dav.put_if_unchanged(name, blob, &read.file).await? {
            return Ok(false);
        }
        state.revisions.insert(name.into(), revision);
        Ok(true)
    }

    async fn notes(&mut self, state: &mut State) -> Result<bool, String> {
        const NAME: &str = "notes.bin";
        let mut changed = false;
        for _ in 0..3 {
            let read: Remote<ListDoc<NoteDoc>> = self.download(state, NAME).await?;
            let mut local = self.ask(Request::Notes).await?;
            let remote = read.value.clone().unwrap_or_default();
            let (changes, deleted) = merge(&local, &remote, &state.known_notes);
            if !changes.is_empty() {
                changed = true;
                local = self.ask(|r| Request::ApplyNotes(changes, r)).await?;
            }
            let ids: BTreeSet<String> = local.iter().map(|n| n.id.clone()).collect();
            let doc = ListDoc {
                items: local,
                deleted,
            };
            if self.upload(state, NAME, &read, &doc).await? {
                state.known_notes = ids;
                return Ok(changed);
            }
        }
        Err(BUSY.into())
    }

    async fn clipboard(&mut self, state: &mut State) -> Result<bool, String> {
        let mut changed = false;
        for _ in 0..3 {
            if let Some(done) = self.clipboard_once(state, &mut changed).await? {
                return Ok(done);
            }
        }
        Err(BUSY.into())
    }

    async fn clipboard_once(
        &mut self,
        state: &mut State,
        changed: &mut bool,
    ) -> Result<Option<bool>, String> {
        const NAME: &str = "clipboard.bin";
        let images = self.settings.clipboard_images;
        let folder = self.data.join("Clipboard");
        let read: Remote<ListDoc<Entry>> = self.download(state, NAME).await?;
        let clips = self.ask(Request::Clips).await?;
        for id in &clips.trimmed {
            state.known_clips.remove(id);
        }
        let mut remote = read.value.clone().unwrap_or_default();
        // While images aren't synced here, the server's stay as they are.
        let mut server_images = Vec::new();
        if !images {
            server_images = remote.items.extract_if(.., |e| e.image.is_some()).collect();
        }
        let (local, skipped): (Vec<Entry>, Vec<Entry>) = clips
            .entries
            .into_iter()
            .partition(|e| images || e.image.is_none());
        // Unsynced images stay out of the known list, so they don't look deleted later.
        let mut known = state.known_clips.clone();
        for e in &skipped {
            known.remove(&e.id);
        }
        let (mut changes, mut deleted) = merge(&local, &remote, &known);
        changes
            .add
            .retain(|e| safe(&e.id, "-") && safe(&e.hash, "+/="));
        // Older than what this computer keeps: leave them on the server for computers that keep
        // more, instead of adding them only to trim them again.
        let keep = clips.max_items.max(10);
        let mut newest: Vec<NaiveDateTime> = local
            .iter()
            .chain(&changes.add)
            .filter(|e| !e.pinned)
            .map(Item::time)
            .collect();
        newest.sort_unstable_by(|a, b| b.cmp(a));
        let oldest_kept = newest.get(keep - 1).copied();
        let beyond: Vec<Entry> = changes
            .add
            .extract_if(.., |e| {
                !e.pinned && oldest_kept.is_some_and(|t| e.time() < t)
            })
            .collect();

        // Pictures first, so an entry is only added once its file is here.
        let mut fetched = Vec::new();
        for mut entry in std::mem::take(&mut changes.add) {
            if entry.image.is_some() {
                let path = image_path(&entry.hash);
                let Some(blob) = self.dav.get(&path).await?.data else {
                    continue;
                };
                let png = self.crypto.decrypt(&blob, &path)?.data;
                let file = format!("{}.png", entry.id);
                files::write_atomic(&folder.join(&file), &png).map_err(io_error)?;
                entry.image = Some(file);
                state.uploaded_images.insert(entry.hash.clone());
            }
            entry.html = None;
            entry.rtf = None;
            fetched.push(entry);
        }
        changes.add = fetched;
        let removed_images: Vec<String> = local
            .iter()
            .filter(|e| e.image.is_some() && changes.remove.contains(&e.id))
            .map(|e| e.hash.clone())
            .collect();

        let mut entries = local;
        if !changes.is_empty() {
            *changed = true;
            let (all, duplicates) = self.ask(|r| Request::ApplyClips(changes, r)).await?;
            entries = all;
            for id in duplicates {
                deleted.insert(id, super::merge::now());
            }
        }
        for hash in removed_images {
            if safe(&hash, "+/=") {
                self.dav.delete(&image_path(&hash)).await?;
                state.uploaded_images.remove(&hash);
            }
        }

        entries.retain(|e| images || e.image.is_none());
        if images {
            let mut synced = Vec::with_capacity(entries.len());
            for entry in entries {
                if let Some(image) = &entry.image
                    && !state.uploaded_images.contains(&entry.hash)
                {
                    let file = folder.join(image);
                    if !safe(&entry.hash, "+/=")
                        || std::fs::metadata(&file).map_or(true, |m| m.len() > MAX_IMAGE)
                    {
                        continue;
                    }
                    let path = image_path(&entry.hash);
                    let png = std::fs::read(&file).map_err(io_error)?;
                    self.dav.ensure_folder("clipboard-images/").await?;
                    let blob = self.crypto.encrypt(&png, &path, 0);
                    self.dav.put(&path, blob).await?;
                    state.uploaded_images.insert(entry.hash.clone());
                }
                synced.push(entry);
            }
            entries = synced;
        }
        let ids: BTreeSet<String> = entries.iter().map(|e| e.id.clone()).collect();
        // Rich formats can be megabytes; the text is what matters on the other computer.
        for e in &mut entries {
            e.html = None;
            e.rtf = None;
        }
        entries.extend(
            server_images
                .into_iter()
                .chain(beyond)
                .filter(|e| !deleted.contains_key(&e.id)),
        );
        let doc = ListDoc {
            items: entries,
            deleted,
        };
        if !self.upload(state, NAME, &read, &doc).await? {
            return Ok(None);
        }
        state.known_clips = ids;
        Ok(Some(*changed))
    }

    /// Returns how many settings files were changed on both sides.
    async fn settings_files(&mut self, state: &mut State) -> Result<usize, String> {
        const NAME: &str = "settings.bin";
        let mut names: Vec<&str> = Vec::new();
        if self.settings.settings {
            names.extend(["clipboard", "screentools", "module-hotkeys", "terminal"]);
        }
        if self.settings.launcher {
            names.push("launcher");
        }
        if names.is_empty() {
            return Ok(0);
        }
        let mut conflicts = 0;
        for _ in 0..3 {
            let read: Remote<BTreeMap<String, SettingsFile>> = self.download(state, NAME).await?;
            let mut doc = read.value.clone().unwrap_or_default();
            let merged =
                files::merge_settings(&self.data, &names, &mut doc, state).map_err(io_error)?;
            conflicts += merged.conflicts;
            if self.upload(state, NAME, &read, &doc).await? {
                return Ok(conflicts);
            }
        }
        Err(BUSY.into())
    }
}

#[cfg(test)]
#[path = "engine_test.rs"]
mod tests;
