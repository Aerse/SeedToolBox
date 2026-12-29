//! Installed applications (Start menu and desktop shortcuts) and file search.

use std::{collections::HashSet, os::windows::process::CommandExt, path::Path, process::Command};

use crate::win::expand;

const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone)]
pub struct App {
    pub name: String,
    pub path: String,
}

fn is_uninstaller(name: &str) -> bool {
    let name = name.to_lowercase();
    ["uninstall", "卸载"]
        .iter()
        .any(|word| name.starts_with(word) || name.ends_with(word))
}

fn walk(dir: &Path, depth: u8, seen: &mut HashSet<String>, out: &mut Vec<App>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 6 {
                walk(&path, depth + 1, seen, out);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            let Some(name) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            if !is_uninstaller(&name) && seen.insert(name.to_lowercase()) {
                out.push(App {
                    name,
                    path: path.display().to_string(),
                });
            }
        }
    }
}

pub fn scan() -> Vec<App> {
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for root in [
        r"%APPDATA%\Microsoft\Windows\Start Menu",
        r"%ProgramData%\Microsoft\Windows\Start Menu",
        r"%USERPROFILE%\Desktop",
        r"%PUBLIC%\Desktop",
    ] {
        walk(Path::new(&expand(root)), 0, &mut seen, &mut out);
    }
    out
}

fn lines(mut command: Command) -> Option<Vec<String>> {
    let output = command.creation_flags(NO_WINDOW).output().ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string)
            .collect()
    })
}

/// Everything's es.exe when present, otherwise the Windows Search index.
/// Returns the engine name and up to 30 paths. Blocks, so call it off the UI thread.
pub fn find_files(query: &str) -> (&'static str, Vec<String>) {
    let installed = expand(r"%ProgramFiles%\Everything\es.exe");
    for es in ["es.exe", installed.as_str()] {
        let mut command = Command::new(es);
        // es.exe writes UTF-8 with this switch.
        command.args(["-cp", "65001", "-n", "30", query]);
        if let Some(found) = lines(command) {
            return ("Everything", found);
        }
    }
    let like: String = query
        .split_whitespace()
        .map(|word| {
            let word = word.replace('\'', "''").replace('[', "[[]");
            let word = word.replace('%', "[%]").replace('_', "[_]");
            format!("System.FileName LIKE '%{word}%' AND ")
        })
        .collect();
    let sql = format!(
        "SELECT TOP 30 System.ItemUrl FROM SYSTEMINDEX WHERE {like}SCOPE='file:' \
         ORDER BY System.DateModified DESC"
    );
    // The query goes through an environment variable so it is never parsed as script.
    let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
        $c=New-Object -ComObject ADODB.Connection;\
        $c.Open(\"Provider=Search.CollatorDSO;Extended Properties='Application=Windows';\");\
        $r=$c.Execute($env:SEED_SQL);\
        while(-not $r.EOF){$r.Fields.Item(0).Value;$r.MoveNext()}";
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("SEED_SQL", sql);
    let found = lines(command).unwrap_or_default();
    (
        "Windows 搜索",
        found.iter().map(|url| url_path(url)).collect(),
    )
}

/// Windows Search gives `file:C:/a/b`; `ItemPathDisplay` would be localized.
fn url_path(url: &str) -> String {
    url.strip_prefix("file:").unwrap_or(url).replace('/', "\\")
}

#[cfg(test)]
mod tests {
    #[test]
    fn turns_search_urls_into_paths() {
        assert_eq!(
            super::url_path("file:C:/Users/a b/c.txt"),
            r"C:\Users\a b\c.txt"
        );
    }

    #[test]
    fn spots_uninstallers() {
        assert!(super::is_uninstaller("Uninstall Foo"));
        assert!(super::is_uninstaller("卸载微信"));
        assert!(!super::is_uninstaller("Geek Uninstaller Pro"));
    }
}
