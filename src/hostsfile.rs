//! The system hosts file: parsing, editing, conflicts, backups and writing it (elevated if needed).

use std::fs;
use std::net::Ipv6Addr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine;
use fancy_regex::Regex;
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const KEPT_BACKUPS: usize = 20;

static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?<off>\s*#\s*)?(?<ip>(?:\d{1,3}\.){3}\d{1,3}|[0-9a-fA-F:]*:[0-9a-fA-F:.%\w]*)\s+(?<hosts>[^#]+?)\s*(?:#\s*(?<comment>.*))?$",
    )
    .expect("hosts line pattern")
});

/// One address line.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub enabled: bool,
    pub ip: String,
    pub hosts: String,
    pub comment: String,
    /// Line index in the file
    pub line: usize,
}

impl Entry {
    pub fn format(&self) -> String {
        let off = if self.enabled { "" } else { "# " };
        let mut line = format!("{off}{}\t{}", self.ip, self.hosts);
        if !self.comment.is_empty() {
            line.push_str("\t# ");
            line.push_str(&self.comment);
        }
        line
    }
}

pub fn is_address(ip: &str) -> bool {
    if ip.contains(':') {
        let address = ip.split_once('%').map_or(ip, |(address, _)| address);
        return address.parse::<Ipv6Addr>().is_ok();
    }
    // Leading zeros are accepted, unlike Ipv4Addr's own parser
    ip.split('.').count() == 4
        && ip
            .split('.')
            .all(|p| p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u8>().is_ok())
}

/// Single spaces between names, and no '#' which would start a comment.
pub fn clean_hosts(hosts: &str) -> String {
    hosts
        .replace('#', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse(lines: &[String]) -> Vec<Entry> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(line, text)| {
            let found = ENTRY.captures(text).ok().flatten()?;
            let group = |name| found.name(name).map_or("", |m| m.as_str()).trim();
            let ip = group("ip");
            is_address(ip).then(|| Entry {
                enabled: found.name("off").is_none(),
                ip: ip.into(),
                hosts: clean_hosts(group("hosts")),
                comment: group("comment").into(),
                line,
            })
        })
        .collect()
}

pub fn split(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .split('\n')
        .map(str::to_string)
        .collect()
}

/// Puts the entry after the last non-blank line.
pub fn append(lines: &mut Vec<String>, entry: &Entry) {
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.push(entry.format());
    lines.push(String::new());
}

/// Host names listed more than once among the enabled entries: the messages, and one per entry.
pub fn conflicts(entries: &[Entry]) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<(String, &str, Vec<usize>)> = Vec::new();
    for (index, entry) in entries.iter().enumerate().filter(|(_, e)| e.enabled) {
        for host in entry.hosts.split_whitespace() {
            let key = host.to_lowercase();
            match names.iter_mut().find(|n| n.0 == key) {
                Some(found) if !found.2.contains(&index) => found.2.push(index),
                Some(_) => {}
                None => names.push((key, host, vec![index])),
            }
        }
    }
    let mut problems = Vec::new();
    let mut warnings = vec![String::new(); entries.len()];
    for (_, host, at) in names.iter().filter(|n| n.2.len() > 1) {
        let ips: Vec<&str> = at.iter().map(|&i| entries[i].ip.as_str()).collect();
        let conflict = ips.iter().any(|ip| !ip.eq_ignore_ascii_case(ips[0]));
        // One IPv4 and one IPv6 address is the normal way to write a name
        if conflict && ips.len() == 2 && ips[0].contains(':') != ips[1].contains(':') {
            continue;
        }
        let text = if conflict {
            format!("冲突：{host} 指向 {}，只有第一条生效", ips.join("、"))
        } else {
            format!("重复：{host} 出现 {} 次", at.len())
        };
        for &i in at {
            if !warnings[i].is_empty() {
                warnings[i].push('；');
            }
            warnings[i].push_str(&text);
        }
        problems.push(text);
    }
    (problems, warnings)
}

/// How the file was read, so rewriting it keeps the encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Charset {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16,
    /// The system code page on Chinese Windows
    Gbk,
}

pub fn decode(bytes: &[u8]) -> (String, Charset) {
    let charset = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Charset::Utf8Bom
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        Charset::Utf16
    } else if std::str::from_utf8(bytes).is_ok() {
        Charset::Utf8
    } else {
        Charset::Gbk
    };
    (crate::import::decode(bytes), charset)
}

pub fn encode(text: &str, charset: Charset) -> Vec<u8> {
    match charset {
        Charset::Utf8 => text.as_bytes().to_vec(),
        Charset::Utf8Bom => [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        Charset::Utf16 => [0xFEFF]
            .into_iter()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect(),
        Charset::Gbk => encoding_rs::GBK.encode(text).0.into_owned(),
    }
}

pub fn system_path() -> PathBuf {
    // Lets a debug build be tried against a copy
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SEEDTOOLBOX_HOSTS") {
        return path.into();
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32\\drivers\\etc\\hosts")
}

/// Backups, newest first.
pub fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("hosts-"))
        })
        .collect();
    found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    found
}

pub fn backup(file: &Path, dir: &Path, stamp: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    if file.exists() {
        // Read and write, so the copy does not inherit a read-only attribute
        fs::write(dir.join(format!("hosts-{stamp}")), fs::read(file)?)?;
    }
    for old in backups(dir).into_iter().skip(KEPT_BACKUPS) {
        fs::remove_file(old)?;
    }
    Ok(())
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| r#"\/:*?"<>|"#.contains(c) || c.is_control())
}

pub fn profiles(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")))
        .filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned()))
        .collect();
    names.sort_by(|a, b| crate::rename::natural(a, b));
    names
}

/// Writes the file, asking for administrator rights when needed. Blocks; keep off the UI thread.
pub fn write(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if fs::write(target, bytes).is_ok() {
        let _ = std::process::Command::new("ipconfig")
            .arg("/flushdns")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        return Ok(());
    }
    write_elevated(target, bytes)
}

/// The staging file is writable by this user, so it could be swapped before the UAC prompt is accepted.
/// The elevated side reads it once, checks the hash of exactly those bytes and only then writes them.
fn script(staged: &Path, target: &Path, bytes: &[u8]) -> String {
    let quote = |p: &Path| p.display().to_string().replace('\'', "''");
    let hash: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    format!(
        "$b=[IO.File]::ReadAllBytes('{}');\
         $h=[BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($b)).Replace('-','');\
         if($h -ne '{hash}'){{exit 3}};\
         try{{[IO.File]::WriteAllBytes('{}',$b)}}catch{{exit 1}};\
         ipconfig /flushdns | Out-Null;exit 0",
        quote(staged),
        quote(target)
    )
}

fn write_elevated(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("SeedToolBox-{}-{nanos}", std::process::id()));
    let staged = dir.join("hosts");
    let fail = |e: std::io::Error| format!("保存失败：{e}");
    fs::create_dir(&dir).map_err(fail)?;
    let result = fs::write(&staged, bytes)
        .map_err(fail)
        .and_then(|()| run_elevated(&script(&staged, target, bytes)));
    // Still running: the elevated side has yet to read the staging file
    if !matches!(result, Ok(false)) {
        let _ = fs::remove_dir_all(&dir);
    }
    match result {
        Ok(true) => Ok(()),
        Ok(false) => {
            Err("写入仍在进行（可能被安全软件拦截或扫描），稍后点「重新载入」确认结果".into())
        }
        Err(error) => Err(error),
    }
}

/// Ok(false) means it is still running after a minute.
fn run_elevated(script: &str) -> Result<bool, String> {
    let utf16: Vec<u8> = std::ffi::OsStr::new(script)
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect();
    let arguments = HSTRING::from(format!(
        "-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}",
        base64::engine::general_purpose::STANDARD.encode(utf16)
    ));
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let program = HSTRING::from(format!(
        "{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
    ));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: this is a thread of our own; shell extensions expect a single-threaded apartment.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // SAFETY: every string outlives the call.
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        return Err(if error.code() == ERROR_CANCELLED.to_hresult() {
            "已取消：需要管理员权限才能保存".into()
        } else {
            format!("保存失败：{}", error.message())
        });
    }
    let process = info.hProcess;
    let mut code = 0;
    // SAFETY: the handle is ours until it is closed below.
    let finished = unsafe {
        let finished = WaitForSingleObject(process, 60_000) == WAIT_OBJECT_0;
        let read = !finished || GetExitCodeProcess(process, &mut code).is_ok();
        let _ = CloseHandle(process);
        if !read {
            return Err("保存失败：无法取得写入结果".into());
        }
        finished
    };
    match (finished, code) {
        (false, _) => Ok(false),
        (true, 0) => Ok(true),
        (true, 3) => Err("保存失败：中转文件在提权前被改动，已拒绝写入".into()),
        (true, code) => Err(format!("保存失败（错误码 {code}），文件可能被安全软件锁定")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        split(text)
    }

    #[test]
    fn parses_entries_and_skips_comments() {
        let all = lines(
            "# Copyright\r\n127.0.0.1  localhost   a.test # me\r\n#  10.0.0.1 off.test\r\n# cafe: note here\r\n::1 localhost\r\nfe80::1%lo0 z\r\n999.1.1.1 bad\r\n",
        );
        let found = parse(&all);
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].hosts, "localhost a.test");
        assert_eq!(found[0].comment, "me");
        assert_eq!((found[1].enabled, found[1].line), (false, 2));
        assert_eq!(found[1].format(), "# 10.0.0.1\toff.test");
        assert_eq!(found[2].ip, "::1");
    }

    #[test]
    fn append_drops_trailing_blanks() {
        let mut all = lines("1.1.1.1 a\n\n\n");
        let entry = parse(&lines("2.2.2.2 b # c")).remove(0);
        append(&mut all, &entry);
        assert_eq!(all, ["1.1.1.1 a", "2.2.2.2\tb\t# c", ""]);
    }

    #[test]
    fn conflicts_and_duplicates() {
        let found = parse(&lines(
            "1.1.1.1 a\n2.2.2.2 A\n3.3.3.3 b\n3.3.3.3 b\n127.0.0.1 l\n::1 l\n# 9.9.9.9 a",
        ));
        let (problems, warnings) = conflicts(&found);
        assert_eq!(
            problems,
            [
                "冲突：a 指向 1.1.1.1、2.2.2.2，只有第一条生效",
                "重复：b 出现 2 次"
            ]
        );
        assert!(warnings[4].is_empty() && warnings[6].is_empty());
    }

    #[test]
    fn keeps_the_encoding() {
        for bytes in [
            b"a\r\n".to_vec(),
            b"\xEF\xBB\xBFa".to_vec(),
            b"\xFF\xFEa\0".to_vec(),
            encoding_rs::GBK.encode("中文").0.into_owned(),
        ] {
            let (text, charset) = decode(&bytes);
            assert_eq!(encode(&text, charset), bytes);
        }
    }

    #[test]
    fn writes_and_keeps_twenty_backups() {
        let dir = std::env::temp_dir().join(format!("seed-hosts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hosts");
        fs::write(&file, "old").unwrap();
        for i in 0..23 {
            backup(&file, &dir.join("b"), &format!("{i:02}")).unwrap();
        }
        let found = backups(&dir.join("b"));
        assert_eq!(found.len(), 20);
        assert!(found[0].ends_with("hosts-22"));
        write(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn script_checks_the_hash_and_quotes() {
        let text = script(Path::new("C:\\o'x\\hosts"), Path::new("C:\\h"), b"abc");
        assert!(text.contains("'C:\\o''x\\hosts'"));
        assert!(text.contains("BA7816BF8F01CFEA414140DE5DAE2223"));
    }

    #[test]
    fn profile_names() {
        assert!(valid_name("公司 内网"));
        assert!(!valid_name("a/b") && !valid_name(""));
    }
}
