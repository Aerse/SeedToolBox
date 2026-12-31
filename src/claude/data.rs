//! `claude-workbench.json` and what Claude Code leaves under `~/.claude`.

use super::agent::Agent;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hosts;
use crate::safefile::SafeFile;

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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<Scene>,
    /// Agent of each parked tab, a second time: versions without agents drop it from
    /// the tab but keep this. Empty in memory.
    #[serde(rename = "TabAgents", skip_serializing_if = "BTreeMap::is_empty")]
    tab_agents: BTreeMap<String, String>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
    /// The default command as stored, when it could not be decrypted.
    #[serde(skip)]
    sealed: Option<String>,
    /// An older layout was converted, so the file is out of date.
    #[serde(skip)]
    pub migrated: bool,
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
            scenes: Vec::new(),
            tab_agents: BTreeMap::new(),
            other: Map::new(),
            sealed: None,
            migrated: false,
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
    /// The agent new tabs run; empty means Claude.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// Seconds since 1970 of the last time it was opened; none once removed from 最近.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
    /// The command as stored, when it could not be decrypted.
    #[serde(skip)]
    pub(super) sealed: Option<String>,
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
            agent: String::new(),
            favorite: false,
            group: String::new(),
            last_used: None,
            other: Map::new(),
            sealed: None,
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

/// A named set of project windows, to open together again.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Scene {
    pub name: String,
    pub auto_arrange: bool,
    /// Bottom of the stack first.
    pub panes: Vec<ScenePane>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct ScenePane {
    pub folder: String,
    /// Id of the tab that was showing.
    pub active: String,
    pub window: Option<[f64; 4]>,
    pub minimized: bool,
    pub maximized: bool,
}

/// A tab to reopen the next time its folder is shown.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct Parked {
    pub id: String,
    pub folder: String,
    pub session_id: Option<String>,
    pub shell: bool,
    /// Empty means Claude.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent: String,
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

/// A stored command in clear text; None if it was encrypted for someone else.
fn reveal(stored: &str) -> Option<String> {
    let Some(code) = stored.strip_prefix(PREFIX) else {
        return Some(stored.to_string());
    };
    STANDARD
        .decode(code)
        .ok()
        .and_then(|bytes| hosts::dpapi(&bytes, false))
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Shows `fallback` for a command that cannot be read, and remembers what was stored.
fn open_command(command: &mut String, fallback: &str) -> Option<String> {
    match reveal(command) {
        Some(plain) => {
            *command = plain;
            None
        }
        None => Some(std::mem::replace(command, fallback.to_string())),
    }
}

fn conceal(plain: &str) -> io::Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let code = hosts::protect(plain);
    if code.is_empty() {
        return Err(io::Error::other("无法加密启动命令"));
    }
    Ok(format!("{PREFIX}{code}"))
}

/// Commands may hold tokens, so they are only clear text in memory.
pub fn parse(json: &str) -> serde_json::Result<Data> {
    let mut data: Data = serde_json::from_str(json.trim_start_matches('\u{feff}'))?;
    data.sealed = open_command(&mut data.default_command, "claude");
    for folder in &mut data.folders {
        folder.sealed = open_command(&mut folder.command, "");
    }
    if let Some(layout) = data.layout.take() {
        migrate(&layout, &mut data);
        data.migrated = true;
    }
    let agents = std::mem::take(&mut data.tab_agents);
    for tab in &mut data.parked {
        if let Some(agent) = agents.get(&tab.id)
            && tab.agent.is_empty()
            && !tab.shell
        {
            tab.agent = agent.clone();
        }
    }
    Ok(data)
}

pub fn serialize(data: &Data) -> io::Result<String> {
    // An unreadable command goes back as it was, unless a new one was typed.
    let store = |command: &str, sealed: &Option<String>, fallback: &str| match sealed {
        Some(stored) if command == fallback => Ok(stored.clone()),
        _ => conceal(command),
    };
    let mut stored = data.clone();
    stored.default_command = store(&data.default_command, &data.sealed, "claude")?;
    for folder in &mut stored.folders {
        folder.command = store(&folder.command, &folder.sealed, "")?;
    }
    stored.tab_agents = stored
        .parked
        .iter()
        .filter(|p| !p.agent.is_empty())
        .map(|p| (p.id.clone(), p.agent.clone()))
        .collect();
    Ok(serde_json::to_string_pretty(&stored)?)
}

/// A hand-written file may hold commands in clear text; its backup must not.
fn seal(old: &[u8]) -> Vec<u8> {
    let text = old.strip_prefix(b"\xef\xbb\xbf").unwrap_or(old);
    let Ok(mut json) = serde_json::from_slice::<Value>(text) else {
        return old.to_vec();
    };
    let mut changed = false;
    let mut hide = |command: Option<&mut Value>| {
        if let Some(command) = command
            && let Some(plain) = command.as_str()
            && !plain.is_empty()
            && !plain.starts_with(PREFIX)
            && let Ok(code) = conceal(plain)
        {
            *command = code.into();
            changed = true;
        }
    };
    hide(json.get_mut("DefaultCommand"));
    for folder in json
        .get_mut("Folders")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        hide(folder.get_mut("Command"));
    }
    match serde_json::to_vec_pretty(&json) {
        Ok(sealed) if changed => sealed,
        _ => old.to_vec(),
    }
}

impl Data {
    pub fn set_default_command(&mut self, command: &str) {
        let command = if command.is_empty() {
            "claude"
        } else {
            command
        };
        // Once changed, what could not be decrypted is no longer wanted.
        if command != self.default_command {
            self.default_command = command.into();
            self.sealed = None;
        }
    }
}

impl Folder {
    pub fn set_command(&mut self, command: &str) {
        if command != self.command {
            self.command = command.into();
            self.sealed = None;
        }
    }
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
            agent: String::new(),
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

/// The workbench's file in the Data folder `dir`; the settings are None on a first start
/// and when the file cannot be used.
pub fn open(dir: &Path) -> (SafeFile, Option<Data>) {
    SafeFile::open(dir.join(FILE), checked)
}

/// [`parse`] for errors that are shown: the parser's own may quote a command.
pub fn checked(json: &str) -> Result<Data, String> {
    parse(json).map_err(|e| format!("第 {} 行第 {} 列无法识别", e.line(), e.column()))
}

pub fn save(file: &mut SafeFile, data: &Data) -> io::Result<()> {
    file.write_keeping(&serialize(data)?, seal)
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

/// Process id → session id and reported status of the Claude Code processes now running.
pub fn running_conversations() -> BTreeMap<u32, (String, Option<String>)> {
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
            let id = value.get("sessionId")?.as_str()?.to_string();
            let status = value.get("status").and_then(Value::as_str);
            Some((pid, (id, status.map(str::to_string))))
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

/// What starts `agent` in `folder`, before anything about the conversation. The
/// commands in the settings are Claude's.
pub fn base_command(data: &Data, folder: &Folder, agent: Agent) -> String {
    match agent {
        Agent::Claude if folder.command.trim().is_empty() => data.default_command.trim().into(),
        Agent::Claude => folder.command.trim().into(),
        _ => agent.command().into(),
    }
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
    } else if path.contains(['$', '`']) {
        // PowerShell would expand these inside double quotes.
        format!("cd '{}'; {command}", path.replace('\'', "''"))
    } else {
        format!("cd \"{path}\"; {command}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_keeps_its_agent_through_a_version_without_agents() {
        let data = parse(r#"{"Parked":[{"Id":"t","Folder":"f","Agent":"pi"}]}"#).unwrap();
        let mut old: Value = serde_json::from_str(&serialize(&data).unwrap()).unwrap();
        old["Parked"][0].as_object_mut().unwrap().remove("Agent");
        let back = parse(&old.to_string()).unwrap();
        assert_eq!(back.parked[0].agent, "pi");
        assert!(!serialize(&Data::default()).unwrap().contains("TabAgents"));
    }

    /// Runs the lines in a real PowerShell, with a function standing in for the CLI.
    #[test]
    fn a_fake_cli_gets_its_arguments_and_odd_paths_survive() {
        let dir = crate::safefile::testing::folder("agent cli 中 文 'q' $x `y");
        let fake = "function fakecli { \"[$($args -join '|')]\"; (Get-Location).Path }";
        let line = crate::claude::agent::Agent::Pi.line("fakecli", Some("a-1"), true, true);
        let script = format!(
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8; {fake}; {}",
            copy_line("powershell", &dir.display().to_string(), &line)
        );
        let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-EncodedCommand", &STANDARD.encode(utf16)])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("[--session-id|a-1]"), "{text}");
        assert_eq!(
            lines.next(),
            Some(dir.display().to_string().as_str()),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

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
    fn a_command_that_cannot_be_decrypted_goes_back_as_it_was() {
        let json = r#"{"DefaultCommand":"dpapi:AAAA",
            "Folders":[{"Id":"f","Command":"dpapi:BBBB"}]}"#;
        let mut data = parse(json).unwrap();
        assert_eq!(data.default_command, "claude");
        assert_eq!(data.folders[0].command, "");
        let out: Value = serde_json::from_str(&serialize(&data).unwrap()).unwrap();
        assert_eq!(out["DefaultCommand"], "dpapi:AAAA");
        assert_eq!(out["Folders"][0]["Command"], "dpapi:BBBB");
        // A command typed over it replaces it.
        data.folders[0].set_command("new");
        data.set_default_command("other");
        data.set_default_command("");
        let back = parse(&serialize(&data).unwrap()).unwrap();
        assert_eq!(back.folders[0].command, "new");
        assert_eq!(back.default_command, "claude");
    }

    #[test]
    fn a_backup_never_holds_a_command_in_clear_text() {
        let dir = crate::safefile::testing::folder("wb-seal");
        let hand = "\u{feff}{\"DefaultCommand\":\"run --key t0p-key\",\"Folders\":[{\"Command\":\"x t0p-key\"}]}";
        std::fs::write(dir.join(FILE), hand).unwrap();
        let (mut file, loaded) = open(&dir);
        save(&mut file, &loaded.unwrap()).unwrap();
        for name in [FILE.to_string(), format!("{FILE}.bak")] {
            let text = std::fs::read_to_string(dir.join(name)).unwrap();
            assert!(!text.contains("t0p-key"));
            assert_eq!(parse(&text).unwrap().folders[0].command, "x t0p-key");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn errors_do_not_quote_the_file() {
        let dir = crate::safefile::testing::folder("wb-quote");
        std::fs::write(dir.join(FILE), r#"{"Folders":"run --key t0p-key"}"#).unwrap();
        let (file, loaded) = open(&dir);
        assert!(loaded.is_none());
        assert!(!file.explain().unwrap().contains("t0p-key"));
        std::fs::remove_dir_all(dir).unwrap();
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
        use crate::claude::agent::Agent;
        let command = base_command(&data, &folder, Agent::Claude);
        let line = |resume| Agent::Claude.line(&command, Some("i"), true, resume);
        assert_eq!(line(false), "claude --session-id i");
        assert_eq!(line(true), "claude --resume i");
        // A command of the settings is Claude's alone.
        let custom = Folder {
            command: "claude --x".into(),
            ..Default::default()
        };
        assert_eq!(base_command(&data, &custom, Agent::Claude), "claude --x");
        assert_eq!(base_command(&data, &custom, Agent::Pi), "pi");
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
