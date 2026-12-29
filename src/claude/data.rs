//! `claude-workbench.json` and what Claude Code leaves under `~/.claude`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hosts;

const FILE: &str = "claude-workbench.json";
const PREFIX: &str = "dpapi:";

#[derive(Serialize, Deserialize, Clone)]
#[serde(default, rename_all = "PascalCase")]
pub struct Data {
    pub default_command: String,
    pub shell: String,
    pub restore_on_startup: bool,
    pub auto_arrange: bool,
    pub folders: Vec<Folder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<Value>,
    pub parked: Vec<Parked>,
    /// The windows that were open, to bring back next time.
    pub open: Vec<OpenPane>,
    pub window_bounds: Option<[f64; 4]>,
    pub window_maximized: bool,
    pub sidebar_width: f64,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Default for Data {
    fn default() -> Self {
        Data {
            default_command: "claude".into(),
            shell: "powershell".into(),
            restore_on_startup: false,
            auto_arrange: true,
            folders: Vec::new(),
            layout: None,
            parked: Vec::new(),
            open: Vec::new(),
            window_bounds: None,
            window_maximized: false,
            sidebar_width: 220.,
            other: Map::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default, rename_all = "PascalCase")]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub path: String,
    pub command: String,
    #[serde(rename = "Continue")]
    pub resume: bool,
    /// Left, top, width and height as shares of the area.
    pub window: Option<[f64; 4]>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Default for Folder {
    fn default() -> Self {
        Folder {
            id: String::new(),
            name: String::new(),
            path: String::new(),
            command: String::new(),
            resume: true,
            window: None,
            other: Map::new(),
        }
    }
}

impl Folder {
    pub fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let path = self.path.trim_end_matches(['\\', '/']);
        let last = path.rsplit(['\\', '/']).next().unwrap_or_default();
        if last.is_empty() {
            self.path.clone()
        } else {
            last.to_string()
        }
    }
}

/// A tab to reopen the next time its folder is shown.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Parked {
    pub id: String,
    pub folder: String,
    pub session_id: Option<String>,
    pub shell: bool,
}

/// A folder window that was open; its tabs are among the parked ones.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct OpenPane {
    pub folder: String,
    /// Id of the tab that was showing.
    pub active: String,
    pub minimized: bool,
    pub maximized: bool,
    /// Height in the stack, the topmost largest.
    pub z: usize,
}

/// A stored command in clear text; `fallback` if it was encrypted for someone else.
fn reveal(stored: &str, fallback: &str) -> String {
    let Some(code) = stored.strip_prefix(PREFIX) else {
        return stored.to_string();
    };
    STANDARD
        .decode(code)
        .ok()
        .and_then(|bytes| hosts::dpapi(&bytes, false))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| fallback.to_string())
}

fn conceal(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    format!("{PREFIX}{}", hosts::protect(plain))
}

/// Commands may hold tokens, so they are only clear text in memory.
pub fn parse(json: &str) -> serde_json::Result<Data> {
    let mut data: Data = serde_json::from_str(json.trim_start_matches('\u{feff}'))?;
    data.default_command = reveal(&data.default_command, "claude");
    for folder in &mut data.folders {
        folder.command = reveal(&folder.command, "");
    }
    if let Some(layout) = data.layout.take() {
        migrate(&layout, &mut data);
    }
    Ok(data)
}

pub fn serialize(data: &Data) -> serde_json::Result<String> {
    let mut stored = data.clone();
    stored.default_command = conceal(&stored.default_command);
    for folder in &mut stored.folders {
        folder.command = conceal(&folder.command);
    }
    serde_json::to_string_pretty(&stored)
}

/// The split layout of older versions becomes parked tabs.
fn migrate(node: &Value, data: &mut Data) {
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    if let Some(tabs) = node.get("Tabs").and_then(Value::as_array) {
        for tab in tabs {
            if tab.get("Shell").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Ok(parked) = serde_json::from_value::<Parked>(tab.clone()) {
                data.parked.push(parked);
            }
        }
    }
    if let Some(id) = text(node, "Folder")
        && let Some(folder) = data.folders.iter().find(|f| f.id == id)
    {
        data.parked.push(Parked {
            id: new_guid().replace('-', ""),
            session_id: latest_conversation(&folder.path),
            folder: id,
            shell: false,
        });
    }
    for child in ["A", "B"] {
        if let Some(child) = node.get(child).filter(|v| v.is_object()) {
            migrate(child, data);
        }
    }
}

pub fn load(dir: &Path) -> Data {
    let path = dir.join(FILE);
    let Ok(json) = std::fs::read_to_string(&path) else {
        return Data::default();
    };
    parse(&json).unwrap_or_else(|_| {
        let _ = std::fs::copy(&path, dir.join(format!("{FILE}.bad")));
        Data::default()
    })
}

pub fn save(dir: &Path, data: &Data) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serialize(data)?)?;
    std::fs::rename(temp, dir.join(FILE))
}

pub fn new_guid() -> String {
    // SAFETY: CoCreateGuid only writes the returned value.
    let guid = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap_or_default();
    let v = guid.to_u128();
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (v >> 96) as u32,
        (v >> 80) as u16,
        (v >> 64) as u16,
        (v >> 48) as u16,
        v as u64 & 0xffff_ffff_ffff
    )
}

fn claude_home() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".claude")
}

/// The directory name Claude Code keeps a folder's conversations under.
fn project_key(folder: &str) -> String {
    folder
        .trim_end_matches(['\\', '/'])
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn has_conversation(id: &str) -> bool {
    let name = format!("{id}.jsonl");
    std::fs::read_dir(claude_home().join("projects"))
        .is_ok_and(|dirs| dirs.flatten().any(|d| d.path().join(&name).is_file()))
}

pub fn latest_conversation(folder: &str) -> Option<String> {
    let dir = claude_home().join("projects").join(project_key(folder));
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .and_then(|p| Some(p.file_stem()?.to_str()?.to_string()))
}

/// Process id → session id of the Claude Code processes now running.
pub fn running_conversations() -> BTreeMap<u32, String> {
    let Ok(files) = std::fs::read_dir(claude_home().join("sessions")) else {
        return BTreeMap::new();
    };
    files
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| {
            let value: Value =
                serde_json::from_str(&std::fs::read_to_string(f.path()).ok()?).ok()?;
            let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
            Some((pid, value.get("sessionId")?.as_str()?.to_string()))
        })
        .collect()
}

/// Whether `pid` descends from (or is) `ancestor`.
pub fn descends(
    parents: &std::collections::HashMap<u32, u32>,
    mut pid: u32,
    ancestor: u32,
) -> bool {
    for _ in 0..=16 {
        if pid == ancestor {
            return true;
        }
        match parents.get(&pid) {
            Some(&parent) => pid = parent,
            None => break,
        }
    }
    false
}

/// What the shell is asked to run; `resume` continues the conversation `id`.
pub fn command_line(data: &Data, folder: &Folder, id: &str, resume: bool) -> String {
    let command = if folder.command.trim().is_empty() {
        data.default_command.trim()
    } else {
        folder.command.trim()
    };
    let flag = if resume { "--resume" } else { "--session-id" };
    format!("{command} {flag} {id}")
}

/// The shell's arguments for running `command` and staying open afterwards; an empty
/// command gives a plain shell. Either way `CLAUDE*` variables of this process are dropped,
/// so a toolbox started from inside Claude Code does not pass its session on.
pub fn shell_args(shell: &str, command: &str) -> Vec<String> {
    if shell == "cmd" {
        let clear = "for /f \"delims==\" %v in ('set CLAUDE 2^>nul') do @set \"%v=\"";
        let line = if command.is_empty() {
            clear.to_string()
        } else {
            format!("{clear} & {command}")
        };
        return vec!["/k".into(), line];
    }
    let script = format!("Remove-Item Env:CLAUDE*; {command}");
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    vec![
        "-NoLogo".into(),
        "-NoExit".into(),
        "-EncodedCommand".into(),
        STANDARD.encode(utf16),
    ]
}

/// The line that does the same by hand in another terminal.
pub fn copy_line(shell: &str, path: &str, command: &str) -> String {
    if shell == "cmd" {
        format!("cd /d \"{path}\" && {command}")
    } else {
        format!("cd \"{path}\"; {command}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_encrypted_on_disk() {
        let json = r#"{"DefaultCommand":"claude --a","Extra":1,
            "Folders":[{"Id":"f","Path":"D:\\x\\proj\\","Command":"claude --token s"}]}"#;
        let data = parse(json).unwrap();
        let out = serialize(&data).unwrap();
        assert!(!out.contains("token") && !out.contains("--a"));
        let back = parse(&out).unwrap();
        assert_eq!(back.folders[0].command, "claude --token s");
        assert_eq!(back.default_command, "claude --a");
        assert_eq!(back.folders[0].title(), "proj");
        assert!(back.folders[0].resume && back.auto_arrange);
        assert_eq!(back.other["Extra"], 1);
    }

    #[test]
    fn old_layouts_are_parked() {
        let json = r#"{"Layout":{"Vertical":true,
            "A":{"Tabs":[{"Id":"1","Folder":"f","SessionId":"s"},{"Id":"2","Shell":true}]},
            "B":{"Tabs":[]}}}"#;
        let data = parse(json).unwrap();
        assert_eq!(data.parked.len(), 1);
        assert_eq!(data.parked[0].session_id.as_deref(), Some("s"));
        assert!(data.layout.is_none());
    }

    #[test]
    fn command_building() {
        let data = Data::default();
        let folder = Folder::default();
        assert_eq!(
            command_line(&data, &folder, "i", false),
            "claude --session-id i"
        );
        assert_eq!(command_line(&data, &folder, "i", true), "claude --resume i");
        assert!(shell_args("cmd", "a b")[1].ends_with("do @set \"%v=\" & a b"));
        assert_eq!(shell_args("pwsh", "a").len(), 4);
        assert_eq!(project_key("D:\\Git\\项目_1\\"), "D--Git----1");
    }

    #[test]
    fn process_ancestry() {
        let parents = [(3, 2), (2, 1)].into();
        assert!(descends(&parents, 3, 1));
        assert!(!descends(&parents, 1, 3));
        assert_eq!(new_guid().len(), 36);
    }
}
