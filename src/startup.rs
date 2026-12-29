//! Run keys and Startup folders. Disabling moves the entry aside so it can be restored.

use std::path::{Path, PathBuf};

use base64::Engine;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::*;
use windows::core::HSTRING;

use crate::envvars::{Key, Raw, line, open, quoted, raw_values, text};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const DISABLED: &str = r"Software\SeedToolBox disabled\Run";
const DISABLED32: &str = r"Software\SeedToolBox disabled\Run32";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    UserRun,
    MachineRun,
    MachineRun32,
    UserFolder,
    CommonFolder,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::UserRun => "HKCU Run",
            Source::MachineRun => "HKLM Run",
            Source::MachineRun32 => "HKLM Run（32 位）",
            Source::UserFolder => "启动文件夹（当前用户）",
            Source::CommonFolder => "启动文件夹（所有用户）",
        }
    }

    fn machine(self) -> bool {
        matches!(
            self,
            Source::MachineRun | Source::MachineRun32 | Source::CommonFolder
        )
    }

    fn folder(self) -> bool {
        matches!(self, Source::UserFolder | Source::CommonFolder)
    }

    /// The live key and where disabled values go.
    fn keys(self) -> (&'static str, &'static str) {
        if self == Source::MachineRun32 {
            (RUN32, DISABLED32)
        } else {
            (RUN, DISABLED)
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub source: Source,
    pub enabled: bool,
    pub name: String,
    /// The command line, or the file's full path for folder items.
    pub command: String,
    /// Also disabled in Task Manager (StartupApproved).
    pub approved_off: bool,
}

impl Item {
    pub fn state(&self) -> &'static str {
        match (self.enabled, self.approved_off) {
            (false, _) => "已禁用",
            (true, true) => "已在任务管理器中禁用",
            (true, false) => "启用",
        }
    }
}

fn values(system: bool, path: &str) -> Vec<Raw> {
    open(system, path, false).map_or_else(|_| Vec::new(), |key| raw_values(&key))
}

/// The Startup folder, and where its disabled files go.
fn folders(source: Source) -> (PathBuf, PathBuf) {
    let (variable, name) = if source == Source::CommonFolder {
        ("ProgramData", "Common")
    } else {
        ("APPDATA", "User")
    };
    let startup = Path::new(&std::env::var(variable).unwrap_or_default())
        .join(r"Microsoft\Windows\Start Menu\Programs\Startup");
    (
        startup,
        crate::store::data_dir().join("startup-disabled").join(name),
    )
}

pub fn list() -> Vec<Item> {
    let mut items = Vec::new();
    for source in [Source::UserRun, Source::MachineRun, Source::MachineRun32] {
        let (live, disabled) = source.keys();
        for (path, enabled) in [(live, true), (disabled, false)] {
            for raw in values(source.machine(), path) {
                if raw.kind == REG_SZ || raw.kind == REG_EXPAND_SZ {
                    items.push(Item {
                        source,
                        enabled,
                        command: text(&raw.data),
                        name: raw.name,
                        approved_off: false,
                    });
                }
            }
        }
    }
    for source in [Source::UserFolder, Source::CommonFolder] {
        let (live, disabled) = folders(source);
        for (dir, enabled) in [(live, true), (disabled, false)] {
            for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                if name.eq_ignore_ascii_case("desktop.ini") || file.path().is_dir() {
                    continue;
                }
                items.push(Item {
                    source,
                    enabled,
                    name,
                    command: file.path().to_string_lossy().into_owned(),
                    approved_off: false,
                });
            }
        }
    }
    // Task Manager marks disabled items with an odd first byte.
    for item in items.iter_mut().filter(|i| i.enabled) {
        let sub = match item.source {
            Source::UserRun | Source::MachineRun => "Run",
            Source::MachineRun32 => "Run32",
            _ => "StartupFolder",
        };
        item.approved_off = values(item.source.machine(), &format!("{APPROVED}{sub}"))
            .iter()
            .any(|v| {
                v.name.eq_ignore_ascii_case(&item.name)
                    && v.data.first().is_some_and(|b| b & 1 == 1)
            });
    }
    items
}

/// The program a command line starts, if it can be found.
pub fn program(command: &str) -> Option<PathBuf> {
    let command = crate::win::expand(command.trim());
    if let Some(rest) = command.strip_prefix('"') {
        return rest.split_once('"').map(|(path, _)| PathBuf::from(path));
    }
    // Unquoted: take the longest prefix that is an existing file.
    let parts: Vec<&str> = command.split(' ').collect();
    (1..=parts.len()).rev().find_map(|n| {
        let candidate = parts[..n].join(" ");
        [candidate.clone(), format!("{candidate}.exe")]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
    })
}

pub fn startup_folder() -> PathBuf {
    folders(Source::UserFolder).0
}

fn check(code: windows::Win32::Foundation::WIN32_ERROR) -> Result<(), String> {
    if code == ERROR_SUCCESS || code == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(crate::win::error_text(code.0))
    }
}

/// Moves a value between the Run key and the disabled key. Blocks (UAC prompt for HKLM).
fn move_value(item: &Item, enable: bool) -> Result<(), String> {
    let (live, disabled) = item.source.keys();
    let (from, to) = if enable {
        (disabled, live)
    } else {
        (live, disabled)
    };
    let raw = values(item.source.machine(), from)
        .into_iter()
        .find(|v| v.name == item.name)
        .ok_or("找不到这一项，请刷新")?;
    if item.source.machine() {
        let root = "HKEY_LOCAL_MACHINE";
        return crate::elevate::import_reg(&format!(
            "Windows Registry Editor Version 5.00\r\n\r\n[{root}\\{to}]\r\n{}\r\n\
             [{root}\\{from}]\r\n{}=-\r\n",
            line(&raw.name, raw.kind, &raw.data),
            quoted(&raw.name)
        ));
    }
    let name = HSTRING::from(&raw.name);
    let mut handle = HKEY::default();
    // SAFETY: handle receives the key, closed by Key; name and data outlive the calls.
    unsafe {
        check(RegCreateKeyW(
            HKEY_CURRENT_USER,
            &HSTRING::from(to),
            &mut handle,
        ))?;
        let target = Key(handle);
        check(RegSetValueExW(
            target.0,
            &name,
            None,
            raw.kind,
            Some(&raw.data),
        ))?;
        let source = open(false, from, true)?;
        check(RegDeleteValueW(source.0, &name))
    }
}

fn move_file(item: &Item, enable: bool) -> Result<(), String> {
    let (live, disabled) = folders(item.source);
    let dir = if enable { live } else { disabled };
    let target = dir.join(&item.name);
    if target.exists() {
        return Err(format!("目标位置已有同名文件：{}", target.display()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let from = Path::new(&item.command);
    // rename cannot cross drives, and the data folder may be on another one.
    let moved = std::fs::rename(from, &target).or_else(|_| {
        std::fs::copy(from, &target)?;
        std::fs::remove_file(from).inspect_err(|_| {
            let _ = std::fs::remove_file(&target);
        })
    });
    match moved {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && item.source.machine() => {
            // Not through cmd, which would expand %...% in the paths.
            let quote = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
            let script = format!(
                "Move-Item -LiteralPath {} -Destination {} -ErrorAction Stop",
                quote(from),
                quote(&target)
            );
            let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
            crate::elevate::run(
                &crate::elevate::system32(r"WindowsPowerShell\v1.0\powershell.exe"),
                &format!(
                    "-NoProfile -NonInteractive -EncodedCommand {}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                ),
            )
        }
        other => other.map_err(|e| e.to_string()),
    }
}

pub fn set_enabled(item: &Item, enable: bool) -> Result<(), String> {
    if item.source.folder() {
        move_file(item, enable)
    } else {
        move_value(item, enable)
    }
}

/// One CSV field.
pub fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// The list as CSV with BOM, so spreadsheet programs read the Chinese.
pub fn csv(items: &[Item]) -> String {
    let mut out = String::from("\u{feff}状态,名称,位置,命令\r\n");
    for i in items {
        let row = [i.state(), &i.name, i.source.label(), &i.command].map(csv_field);
        out += &row.join(",");
        out += "\r\n";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Item, Source, csv, program};

    #[test]
    fn finds_programs() {
        let windows = std::env::var("SystemRoot").unwrap();
        let found = program(&format!("{windows}\\System32\\cmd /c x")).unwrap();
        assert!(found.to_string_lossy().ends_with("cmd.exe"));
        assert_eq!(
            program("\"C:\\a b\\c.exe\" -x").unwrap().to_string_lossy(),
            "C:\\a b\\c.exe"
        );
        assert!(program("no-such-program-stb").is_none());
    }

    #[test]
    fn exports_csv() {
        let item = Item {
            source: Source::UserRun,
            enabled: false,
            name: "a,b".into(),
            command: "\"x\"".into(),
            approved_off: false,
        };
        assert!(csv(&[item]).ends_with("已禁用,\"a,b\",HKCU Run,\"\"\"x\"\"\"\r\n"));
    }
}
