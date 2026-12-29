//! The parts of sync that live on disk: settings, state, the settings files, and applying what
//! was downloaded on the next start. Every function takes the Data folder, so tests use their own.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    pub enabled: bool,
    pub url: String,
    pub allow_http: bool,
    pub user: String,
    /// DPAPI protected.
    pub password: String,
    pub folder: String,
    /// DPAPI protected.
    pub passphrase: String,
    pub notes: bool,
    pub clipboard: bool,
    pub clipboard_images: bool,
    pub launcher: bool,
    pub settings: bool,
    /// 0 syncs only by hand.
    pub interval_minutes: u32,
    pub last_sync: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            url: "https://dav.jianguoyun.com/dav/".into(),
            allow_http: false,
            user: String::new(),
            password: String::new(),
            folder: "SeedToolBox".into(),
            passphrase: String::new(),
            notes: true,
            clipboard: true,
            clipboard_images: false,
            launcher: true,
            settings: true,
            interval_minutes: 10,
            last_sync: None,
        }
    }
}

impl Settings {
    pub fn ready(&self) -> bool {
        self.enabled
            && !self.url.trim().is_empty()
            && !self.user.trim().is_empty()
            && !self.passphrase.is_empty()
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct State {
    pub known_notes: BTreeSet<String>,
    pub known_clips: BTreeSet<String>,
    pub settings_local: BTreeMap<String, String>,
    pub settings_remote: BTreeMap<String, String>,
    pub uploaded_images: BTreeSet<String>,
    pub revisions: BTreeMap<String, i64>,
    pub pending_over: BTreeMap<String, String>,
}

/// An entry of settings.bin.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct SettingsFile {
    pub json: String,
    pub updated: String,
}

pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

pub fn load_state(data: &Path) -> State {
    fs::read(data.join("Sync/state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_state(data: &Path, state: &State) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(state)?;
    write_atomic(&data.join("Sync/state.json"), &json)
}

fn pending(data: &Path, name: &str) -> PathBuf {
    data.join("Sync/pending").join(format!("{name}.json"))
}

pub fn restart_needed(data: &Path) -> bool {
    fs::read_dir(data.join("Sync/pending")).is_ok_and(|mut d| d.next().is_some())
}

fn read_json(path: &Path) -> io::Result<Value> {
    let bytes = fs::read(path)?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    Ok(serde_json::from_slice(bytes)?)
}

const SECRET_FIELDS: [&str; 3] = ["Password", "KeyPassphrase", "ProxyPassword"];

fn secrets(root: &mut Value, change: impl Fn(&str) -> Option<String>) {
    let Some(hosts) = root.get_mut("Hosts").and_then(Value::as_array_mut) else {
        return;
    };
    for host in hosts {
        for field in SECRET_FIELDS {
            if let Some(value) = host.get_mut(field)
                && let Some(new) = value.as_str().and_then(&change)
            {
                *value = Value::String(new);
            }
        }
    }
}

/// The file as compared and synced; None if it doesn't exist.
pub fn local_json(data: &Path, name: &str) -> io::Result<Option<String>> {
    let path = data.join(format!("{name}.json"));
    if !path.exists() {
        return Ok(None);
    }
    let mut json = read_json(&path)?;
    // Window placement stays on each computer.
    if name == "launcher"
        && let Some(object) = json.as_object_mut()
    {
        object.shift_remove("Window");
    }
    // DPAPI only works on this computer; the sync encrypts the whole file anyway.
    if name == "terminal" {
        secrets(&mut json, |stored| {
            if stored.is_empty() || stored.starts_with("plain:") {
                return None;
            }
            // Undecryptable stays as it is, rather than syncing an empty password.
            let plain = crate::hosts::reveal(stored);
            (!plain.is_empty()).then(|| format!("plain:{plain}"))
        });
    }
    Ok(Some(serde_json::to_string(&json)?))
}

pub fn hash(text: Option<&str>) -> String {
    text.map(|t| STANDARD.encode(Sha256::digest(t.as_bytes())))
        .unwrap_or_default()
}

fn keep_conflict(data: &Path, file: &str, side: &str, json: &str) -> io::Result<()> {
    let value: Value = serde_json::from_str(json)?;
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    write_atomic(
        &data.join(format!("Sync/conflicts/{file}-{side}-{stamp}.json")),
        &serde_json::to_vec_pretty(&value)?,
    )
}

pub struct Merged {
    /// Something was downloaded to be applied on the next start.
    pub downloaded: bool,
    pub conflicts: usize,
}

/// Decides per settings file which side wins, changing `doc` (what goes back to the server).
pub fn merge_settings(
    data: &Path,
    names: &[&str],
    doc: &mut BTreeMap<String, SettingsFile>,
    state: &mut State,
) -> io::Result<Merged> {
    let mut result = Merged {
        downloaded: false,
        conflicts: 0,
    };
    for &file in names {
        // Waiting for a restart: the local file is out of date until then.
        if pending(data, file).exists() {
            continue;
        }
        let local = local_json(data, file)?;
        let theirs = doc.get(file).cloned();
        let local_hash = hash(local.as_deref());
        let remote_hash = hash(theirs.as_ref().map(|t| t.json.as_str()));
        if local_hash == remote_hash {
            state.settings_local.insert(file.into(), local_hash.clone());
            state.settings_remote.insert(file.into(), local_hash);
            continue;
        }
        let first_time = !state.settings_remote.contains_key(file);
        let local_changed = state.settings_local.get(file) != Some(&local_hash);
        let remote_changed = theirs.is_some()
            && (first_time || state.settings_remote.get(file) != Some(&remote_hash));
        let local_time: Option<DateTime<Utc>> = fs::metadata(data.join(format!("{file}.json")))
            .and_then(|m| m.modified())
            .ok()
            .map(Into::into);
        // A computer syncing for the first time takes what is there instead of pushing defaults.
        let take = theirs.as_ref().filter(|t| {
            remote_changed
                && (first_time
                    || !local_changed
                    || DateTime::parse_from_rfc3339(&t.updated)
                        .is_ok_and(|u| local_time.is_none_or(|l| u.to_utc() > l)))
        });
        if let Some(theirs) = take {
            // Changed on both sides: the clocks decide, so keep the losing copy.
            if let Some(local) = &local
                && local_changed
            {
                keep_conflict(data, file, "local", local)?;
                result.conflicts += usize::from(!first_time);
            }
            write_atomic(&pending(data, file), theirs.json.as_bytes())?;
            state.pending_over.insert(file.into(), local_hash);
            state
                .settings_local
                .insert(file.into(), remote_hash.clone());
            state.settings_remote.insert(file.into(), remote_hash);
            result.downloaded = true;
        } else if let Some(local) = local
            && local_changed
        {
            if remote_changed && let Some(theirs) = &theirs {
                keep_conflict(data, file, "remote", &theirs.json)?;
                result.conflicts += 1;
            }
            let updated = local_time.unwrap_or_else(Utc::now).to_rfc3339();
            doc.insert(
                file.into(),
                SettingsFile {
                    json: local,
                    updated,
                },
            );
            state.settings_local.insert(file.into(), local_hash.clone());
            state.settings_remote.insert(file.into(), local_hash);
        }
    }
    Ok(result)
}

/// Moves downloaded settings into place; call at startup before anything reads them. Returns the
/// files that were changed here after the download and therefore kept.
pub fn apply_pending(data: &Path) -> Vec<String> {
    let mut kept = Vec::new();
    let Ok(dir) = fs::read_dir(data.join("Sync/pending")) else {
        return kept;
    };
    let mut state = load_state(data);
    for entry in dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_stem().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        match apply_one(data, name, &path, &state) {
            Ok(true) => {}
            Ok(false) => kept.push(name.to_string()),
            Err(e) => {
                eprintln!("failed to apply synced {name}.json: {e}");
                continue;
            }
        }
        state.pending_over.remove(name);
    }
    if let Err(e) = save_state(data, &state) {
        eprintln!("failed to save sync state: {e}");
    }
    kept
}

/// Ok(false) keeps the local file, which was changed after the download.
fn apply_one(data: &Path, name: &str, path: &Path, state: &State) -> io::Result<bool> {
    let target = data.join(format!("{name}.json"));
    let local = local_json(data, name)?;
    if let Some(before) = state.pending_over.get(name)
        && hash(local.as_deref()) != *before
    {
        // The next sync sees the local change and uploads it.
        keep_conflict(data, name, "remote", &fs::read_to_string(path)?)?;
        fs::remove_file(path)?;
        return Ok(false);
    }
    let mut json = read_json(path)?;
    if name == "launcher"
        && target.exists()
        && let Some(window) = read_json(&target)?.get("Window")
        && let Some(object) = json.as_object_mut()
    {
        object.insert("Window".into(), window.clone());
    }
    if name == "terminal" {
        secrets(&mut json, |stored| {
            stored.strip_prefix("plain:").map(crate::hosts::protect)
        });
    }
    // The replaced file stays next to the conflicts, in case the download wasn't wanted.
    if target.exists() {
        let backup = data.join(format!("Sync/conflicts/{name}.before-sync.json"));
        write_atomic(&backup, &fs::read(&target)?)?;
    }
    write_atomic(&target, &serde_json::to_vec_pretty(&json)?)?;
    fs::remove_file(path)?;
    Ok(true)
}
