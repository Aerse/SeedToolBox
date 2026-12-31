//! Data\terminal.json, in the same format as the C# version. Secrets are DPAPI-protected base64.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
};

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Host {
    pub id: String,
    pub name: String,
    /// "a/b" nests.
    pub group: String,
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub serial_port: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub parity: String,
    pub stop_bits: String,
    pub flow_control: String,
    pub user: String,
    /// "password", "key" or "interactive".
    pub auth: String,
    pub password: String,
    pub key_path: String,
    pub key_passphrase: String,
    pub jump_host_id: String,
    pub proxy: String,
    pub proxy_host: String,
    pub proxy_port: u16,
    pub proxy_user: String,
    pub proxy_password: String,
    pub encoding: String,
    pub startup_command: String,
    pub keep_alive_seconds: u64,
    pub auto_reconnect: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Label colors, as the old version offers and stores them.
const COLORS: [(&str, &str); 8] = [
    ("无", ""),
    ("红", "#E74C3C"),
    ("橙", "#E67E22"),
    ("黄", "#F1C40F"),
    ("绿", "#2ECC71"),
    ("蓝", "#3498DB"),
    ("紫", "#9B59B6"),
    ("灰", "#95A5A6"),
];

pub const COLOR_NAMES: &[&str] = &["无", "红", "橙", "黄", "绿", "蓝", "紫", "灰"];

impl Host {
    fn color_text(&self) -> &str {
        self.extra
            .get("Color")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// The label color as 0xRRGGBB.
    pub fn color(&self) -> Option<u32> {
        u32::from_str_radix(self.color_text().strip_prefix('#')?, 16).ok()
    }

    /// "无" for none, and for a color that is not in the list.
    pub fn color_name(&self) -> &'static str {
        let text = self.color_text();
        let found = COLORS.iter().find(|c| c.1.eq_ignore_ascii_case(text));
        found.map_or("无", |c| c.0)
    }

    /// Leaves an unlisted color alone when its "无" is saved back.
    pub fn set_color(&mut self, name: &str) {
        if name != self.color_name()
            && let Some((_, value)) = COLORS.iter().find(|c| c.0 == name)
        {
            self.extra.insert("Color".into(), Value::from(*value));
        }
    }
}

/// Splits a pasted `user@host:port` into the address and the parts it carried.
pub fn split_address(text: &str) -> (String, Option<String>, Option<String>) {
    let text = text.trim();
    let (user, rest) = match text.rsplit_once('@') {
        Some((user, rest)) => (Some(user.to_string()), rest),
        None => (None, text),
    };
    // More than one colon is an IPv6 address, which takes a port only in brackets.
    let (address, port) = match rest.rsplit_once(':') {
        Some((a, p))
            if (a.ends_with(']') || !a.contains(':'))
                && !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (a, Some(p.to_string()))
        }
        _ => (rest, None),
    };
    let address = address.trim_start_matches('[').trim_end_matches(']');
    (address.to_string(), user, port)
}

#[cfg(test)]
mod address_tests {
    use super::split_address;

    #[test]
    fn splits_pasted_addresses() {
        let part = |s: &str| Some(s.to_string());
        assert_eq!(
            split_address("root@a.example:2222"),
            ("a.example".into(), part("root"), part("2222"))
        );
        assert_eq!(split_address("fe80::1"), ("fe80::1".into(), None, None));
        assert_eq!(split_address("[::1]:22"), ("::1".into(), None, part("22")));
    }
}

impl Default for Host {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            group: String::new(),
            protocol: "ssh".into(),
            host: String::new(),
            port: 22,
            serial_port: "COM1".into(),
            baud_rate: 115200,
            data_bits: 8,
            parity: "none".into(),
            stop_bits: "1".into(),
            flow_control: "none".into(),
            user: "root".into(),
            auth: "password".into(),
            password: String::new(),
            key_path: String::new(),
            key_passphrase: String::new(),
            jump_host_id: String::new(),
            proxy: "none".into(),
            proxy_host: String::new(),
            proxy_port: 1080,
            proxy_user: String::new(),
            proxy_password: String::new(),
            encoding: "utf-8".into(),
            startup_command: String::new(),
            keep_alive_seconds: 30,
            auto_reconnect: true,
            extra: Map::new(),
        }
    }
}

impl Host {
    /// File transfer and port forwarding exist only over SSH.
    pub fn is_ftp(&self) -> bool {
        matches!(self.protocol.as_str(), "ftp" | "ftps")
    }

    pub fn is_ssh(&self) -> bool {
        matches!(self.protocol.as_str(), "" | "ssh")
    }

    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.host
        } else {
            &self.name
        }
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase", default)]
pub struct Book {
    pub hosts: Vec<Host>,
    /// "host:port" to "<key type> SHA256:<fingerprint>".
    pub known_hosts: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
    /// Why terminal.json could not be loaded. Such a book is never written.
    #[serde(skip)]
    pub broken: Option<String>,
}

fn path() -> PathBuf {
    crate::store::data_dir().join("terminal.json")
}

impl Book {
    /// A missing file gives an empty book. So does one that cannot be read or
    /// parsed (also kept as .bad), but that book refuses to save over it.
    pub fn load() -> Self {
        Self::load_from(&path())
    }

    fn load_from(path: &Path) -> Self {
        let error = match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
                Ok(book) => return book,
                Err(error) => {
                    let _ = fs::copy(path, path.with_extension("json.bad"));
                    format!("{} 格式错误：{error}", path.display())
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let backup = path.with_extension("json.bak");
                if !backup.try_exists().unwrap_or(true) {
                    return Self::default();
                }
                format!(
                    "{} 不见了，备份是 {}，改回原名后重启",
                    path.display(),
                    backup.display()
                )
            }
            Err(error) => format!("无法读取 {}：{error}", path.display()),
        };
        Self {
            broken: Some(format!("{error}。本次改动不会保存，处理后请重启")),
            ..Self::default()
        }
    }

    /// Keeps the previous version as .bak.
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&path())
    }

    fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(error) = &self.broken {
            return Err(io::Error::other(error.clone()));
        }
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_string_pretty(self)?)?;
        if path.exists() {
            fs::copy(path, path.with_extension("json.bak"))?;
        }
        fs::rename(temporary, path)
    }

    pub fn host(&self, id: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }
}

pub(crate) fn dpapi(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    let source = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `source` outlives the call; `out` is copied and then freed with LocalFree.
    unsafe {
        if protect {
            CryptProtectData(&source, None, None, None, None, 0, &mut out).ok()?;
        } else {
            CryptUnprotectData(&source, None, None, None, None, 0, &mut out).ok()?;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Some(bytes)
    }
}

pub fn protect(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    dpapi(plain.as_bytes(), true)
        .map(|b| STANDARD.encode(b))
        .unwrap_or_default()
}

/// Empty if the secret was written by another Windows account.
pub fn reveal(stored: &str) -> String {
    if let Some(plain) = stored.strip_prefix("plain:") {
        return plain.to_string();
    }
    STANDARD
        .decode(stored)
        .ok()
        .filter(|b| !b.is_empty())
        .and_then(|b| dpapi(&b, false))
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_round_trip() {
        let stored = protect("p@ss 中");
        assert_ne!(stored, "p@ss 中");
        assert_eq!(reveal(&stored), "p@ss 中");
        assert_eq!(reveal("plain:x"), "x");
        assert_eq!(reveal(""), "");
    }

    #[test]
    fn unknown_fields_survive() {
        let json = r#"{"Version":1,"Snippets":[{"Id":"a"}],"Hosts":[{"Id":"h","Color":"red"}]}"#;
        let book: Book = serde_json::from_str(json).unwrap();
        let text = serde_json::to_string(&book).unwrap();
        assert!(text.contains("Snippets") && text.contains("Color"));
        assert_eq!(book.hosts[0].port, 22);
    }

    #[test]
    fn a_missing_book_with_a_backup_is_not_a_first_start() {
        let dir = crate::safefile::testing::folder("book-missing");
        fs::write(dir.join("terminal.json.bak"), "{}").unwrap();
        let book = Book::load_from(&dir.join("terminal.json"));
        assert!(book.broken.is_some());
        assert!(book.save_to(&dir.join("terminal.json")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_book_that_failed_to_load_is_never_written() {
        let dir = std::env::temp_dir().join(format!("book-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("terminal.json");

        let mut book = Book::load_from(&file);
        assert!(book.broken.is_none(), "a missing file is a fresh start");
        book.save_to(&file).unwrap();
        book.extra.insert("PanelWidth".into(), 300.into());
        book.save_to(&file).unwrap();
        let previous = fs::read_to_string(file.with_extension("json.bak")).unwrap();
        assert!(!previous.contains("PanelWidth"));

        fs::write(&file, "{ half written").unwrap();
        assert!(Book::load_from(&file).save_to(&file).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ half written");

        // A directory in the file's place stands in for a file that cannot be read.
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(Book::load_from(&file).broken.is_some());
        fs::remove_dir_all(dir).unwrap();
    }
}
