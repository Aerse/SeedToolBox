//! User and system environment variables in the registry, with .reg backups.

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, LPARAM, WPARAM,
};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

const USER_KEY: &str = "Environment";
const SYSTEM_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
/// Backups kept per scope.
const KEPT: usize = 30;

#[derive(Clone, PartialEq, Debug)]
pub struct Var {
    pub name: String,
    pub value: String,
    /// Stored as REG_EXPAND_SZ.
    pub expand: bool,
}

pub struct Raw {
    pub name: String,
    pub kind: REG_VALUE_TYPE,
    pub data: Vec<u8>,
}

pub struct Key(pub HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by us.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

pub fn open(system: bool, key: &str, write: bool) -> Result<Key, String> {
    let root = if system {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    };
    let access = if write {
        KEY_READ | KEY_WRITE | KEY_WOW64_64KEY
    } else {
        KEY_READ | KEY_WOW64_64KEY
    };
    let mut handle = HKEY::default();
    // SAFETY: the name outlives the call and handle receives the result.
    let code = unsafe { RegOpenKeyExW(root, &HSTRING::from(key), None, access, &mut handle) };
    if code != ERROR_SUCCESS {
        return Err(crate::win::error_text(code.0));
    }
    Ok(Key(handle))
}

pub fn raw_values(key: &Key) -> Vec<Raw> {
    let mut values = Vec::new();
    // Names are at most 16383 characters.
    let mut name = vec![0u16; 16384];
    let mut data = vec![0u8; 70_000];
    for index in 0.. {
        let (mut name_len, mut data_len) = (name.len() as u32, data.len() as u32);
        let mut kind = 0u32;
        // SAFETY: both buffers have the sizes passed.
        let code = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if code != ERROR_SUCCESS {
            break;
        }
        if name_len > 0 {
            values.push(Raw {
                name: String::from_utf16_lossy(&name[..name_len as usize]),
                kind: REG_VALUE_TYPE(kind),
                data: data[..data_len as usize].to_vec(),
            });
        }
    }
    values
}

pub fn text(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let end = units.iter().rposition(|&u| u != 0).map_or(0, |i| i + 1);
    String::from_utf16_lossy(&units[..end])
}

fn read_key(system: bool, path: &str) -> Result<Vec<Var>, String> {
    let mut list: Vec<Var> = raw_values(&open(system, path, false)?)
        .into_iter()
        .map(|raw| Var {
            value: if raw.kind == REG_MULTI_SZ {
                text(&raw.data).replace('\0', ";")
            } else {
                text(&raw.data)
            },
            name: raw.name,
            expand: raw.kind == REG_EXPAND_SZ,
        })
        .collect();
    list.sort_by_key(|v| v.name.to_lowercase());
    Ok(list)
}

pub fn read(system: bool) -> Result<Vec<Var>, String> {
    read_key(system, if system { SYSTEM_KEY } else { USER_KEY })
}

pub fn quoted(name: &str) -> String {
    let escaped = name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

fn hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn utf16z(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// One `"name"=data` line of a .reg file.
pub fn line(name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> String {
    let value = match kind {
        REG_SZ if !text(data).contains(['\r', '\n']) => quoted(&text(data)),
        REG_SZ => format!("hex(1):{}", hex(data)),
        REG_DWORD if data.len() >= 4 => format!(
            "dword:{:08x}",
            u32::from_le_bytes([data[0], data[1], data[2], data[3]])
        ),
        REG_BINARY => format!("hex:{}", hex(data)),
        other => format!("hex({:x}):{}", other.0, hex(data)),
    };
    format!("{}={value}\r\n", quoted(name))
}

fn header(system: bool) -> String {
    let (root, key) = if system {
        ("HKEY_LOCAL_MACHINE", SYSTEM_KEY)
    } else {
        ("HKEY_CURRENT_USER", USER_KEY)
    };
    format!("Windows Registry Editor Version 5.00\r\n\r\n[{root}\\{key}]\r\n")
}

/// Writes the whole scope as a .reg file that restores it on double click.
pub fn backup(system: bool) -> Result<std::path::PathBuf, String> {
    let key = open(system, if system { SYSTEM_KEY } else { USER_KEY }, false)?;
    let mut content = header(system);
    for raw in raw_values(&key) {
        content += &line(&raw.name, raw.kind, &raw.data);
    }
    let dir = backup_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法备份：{e}"))?;
    let prefix = if system { "system" } else { "user" };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let path = dir.join(format!("{prefix}-{stamp}.reg"));
    std::fs::write(&path, crate::elevate::reg_bytes(&content))
        .map_err(|e| format!("无法备份：{e}"))?;
    let mut old: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().starts_with(prefix))
        .map(|f| f.path())
        .collect();
    old.sort();
    for extra in old.iter().rev().skip(KEPT) {
        let _ = std::fs::remove_file(extra);
    }
    Ok(path)
}

pub fn backup_dir() -> std::path::PathBuf {
    crate::store::data_dir().join("env-backup")
}

/// A variable to write, or a name to delete.
pub enum Change {
    Set(Var),
    Delete(String),
}

fn write_key(path: &str, changes: &[Change]) -> Result<(), String> {
    let key = open(false, path, true)?;
    for change in changes {
        // SAFETY: names and data outlive the calls.
        let code = unsafe {
            match change {
                Change::Set(v) => RegSetValueExW(
                    key.0,
                    &HSTRING::from(&v.name),
                    None,
                    if v.expand { REG_EXPAND_SZ } else { REG_SZ },
                    Some(&utf16z(&v.value)),
                ),
                Change::Delete(name) => RegDeleteValueW(key.0, &HSTRING::from(name)),
            }
        };
        if code != ERROR_SUCCESS && code != ERROR_FILE_NOT_FOUND {
            let mut message = crate::win::error_text(code.0);
            if code == ERROR_ACCESS_DENIED {
                message += "可能被安全软件拦截了，请在它的提示里放行，或把本程序加入信任区";
            }
            return Err(message);
        }
    }
    Ok(())
}

fn system_reg(changes: &[Change]) -> String {
    let mut content = header(true);
    for change in changes {
        content += &match change {
            Change::Set(v) => {
                let kind = if v.expand { REG_EXPAND_SZ } else { REG_SZ };
                line(&v.name, kind, &utf16z(&v.value))
            }
            Change::Delete(name) => format!("{}=-\r\n", quoted(name)),
        };
    }
    content
}

/// Tells running programs that environment variables changed.
fn broadcast() {
    // SAFETY: the string is static and the call times out.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(PCWSTR(w!("Environment").as_ptr()).0 as isize),
            SMTO_ABORTIFHUNG,
            3000,
            None,
        );
    }
}

/// Backs up the scope, applies the changes and notifies. Returns the backup's file name.
/// Blocks (UAC prompt for system variables).
pub fn apply(system: bool, changes: Vec<Change>) -> Result<String, String> {
    let saved = backup(system)?;
    if system {
        crate::elevate::import_reg(&system_reg(&changes))?;
    } else {
        write_key(USER_KEY, &changes)?;
    }
    broadcast();
    Ok(saved
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned()))
}

/// PATH-like values are edited one entry per line.
pub fn looks_like_list(v: &Var) -> bool {
    let name = v.name.to_uppercase();
    name.ends_with("PATH")
        || name == "PATHEXT"
        || (v.value.contains(';') && v.value.split(';').filter(|s| s.contains('\\')).count() >= 2)
}

pub fn to_lines(value: &str) -> String {
    value
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn from_lines(value: &str) -> String {
    value
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(";")
}

/// What "检查路径" reports; Ok when every path exists and none repeats.
pub fn check_paths(value: &str) -> Result<String, String> {
    let entries: Vec<&str> = value.split(';').filter(|s| !s.is_empty()).collect();
    let missing: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|e| e.contains('\\') && !std::path::Path::new(&crate::win::expand(e)).exists())
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut repeated: Vec<String> = Vec::new();
    for entry in &entries {
        let full = crate::win::expand(entry).trim_end_matches('\\').to_string();
        if !seen.insert(full.to_lowercase()) && !repeated.contains(&full) {
            repeated.push(full);
        }
    }
    if missing.is_empty() && repeated.is_empty() {
        return Ok(format!("共 {} 项，路径都存在且没有重复", entries.len()));
    }
    let list = |items: Vec<&str>| {
        let more = if items.len() > 3 { "…" } else { "" };
        format!("{}{more}", items[..items.len().min(3)].join("；"))
    };
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("不存在 {} 项：{}", missing.len(), list(missing)));
    }
    if !repeated.is_empty() {
        let items = repeated.iter().map(String::as_str).collect();
        parts.push(format!("重复 {} 项：{}", repeated.len(), list(items)));
    }
    Err(parts.join("  "))
}

#[cfg(test)]
#[path = "envvars_test.rs"]
mod tests;
