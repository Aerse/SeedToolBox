//! Command snippets, per-host command history and the suggestions built from them.
//! The stored form matches the C# version's terminal.json.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hosts::Book;

/// History entries kept per host.
const MAX_HISTORY: usize = 500;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub group: String,
    /// May contain `{{name}}` or `{{name:default}}` placeholders.
    pub command: String,
    pub description: String,
    /// Press Enter after sending.
    pub run: bool,
}

impl Default for Snippet {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            group: String::new(),
            command: String::new(),
            description: String::new(),
            run: true,
        }
    }
}

pub fn snippets(book: &Book) -> Vec<Snippet> {
    book.extra
        .get("Snippets")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

pub fn set_snippets(book: &mut Book, list: &[Snippet]) {
    let value = serde_json::to_value(list).unwrap_or_default();
    book.extra.insert("Snippets".into(), value);
}

/// Newest last. `key` is a host id, or "local".
pub fn history(book: &Book, key: &str) -> Vec<String> {
    book.extra
        .get("History")
        .and_then(|h| h.get(key))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

pub fn set_history(book: &mut Book, key: &str, list: Vec<String>) {
    let all = book.extra.entry("History").or_insert(Value::Null);
    if !all.is_object() {
        *all = Value::Object(Default::default());
    }
    if let Value::Object(all) = all {
        if list.is_empty() {
            all.remove(key);
        } else {
            all.insert(key.into(), list.into());
        }
    }
}

pub fn add_history(book: &mut Book, key: &str, command: &str) {
    let command = command.trim();
    if command.is_empty() || command.chars().count() > 2000 {
        return;
    }
    let mut list = history(book, key);
    list.retain(|c| c != command);
    list.push(command.into());
    let excess = list.len().saturating_sub(MAX_HISTORY);
    list.drain(..excess);
    set_history(book, key, list);
}

/// (name, default) of each distinct placeholder, in order of appearance.
pub fn placeholders(command: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    fill(command, |name, default| {
        if !found.iter().any(|(n, _)| n == name) {
            found.push((name.into(), default.into()));
        }
        String::new()
    });
    found
}

/// Replaces every placeholder with what `value` returns for (name, default).
pub fn fill(command: &str, mut value: impl FnMut(&str, &str) -> String) -> String {
    let (mut out, mut rest) = (String::new(), command);
    while let Some(start) = rest.find("{{") {
        let Some(length) = rest[start + 2..].find("}}") else {
            break;
        };
        let inner = &rest[start + 2..start + 2 + length];
        let (name, default) = inner.split_once(':').unwrap_or((inner, ""));
        let name = name.trim();
        if name.is_empty() || name.contains('}') {
            out.push_str(&rest[..start + 2]);
            rest = &rest[start + 2..];
            continue;
        }
        out.push_str(&rest[..start]);
        out.push_str(&value(name, default));
        rest = &rest[start + 4 + length..];
    }
    out.push_str(rest);
    out
}

/// The line being typed. None once it can no longer be followed (arrows, tab
/// completion, full-screen programs), until the next Enter.
pub struct Line(pub Option<String>);

impl Line {
    /// Follows input sent to the terminal; returns the commands it completed.
    pub fn track(&mut self, data: &str, full_screen: bool) -> Vec<String> {
        let mut done = Vec::new();
        if full_screen {
            self.0 = None;
            return done;
        }
        for ch in data.chars() {
            if ch == '\r' {
                done.extend(self.0.take().filter(|l| !l.trim().is_empty()));
                self.0 = Some(String::new());
                continue;
            }
            let Some(line) = &mut self.0 else { continue };
            match ch {
                '\x7f' | '\x08' => {
                    line.pop();
                }
                '\x03' | '\x15' => line.clear(),
                c if c < ' ' => self.0 = None,
                c => line.push(c),
            }
        }
        done
    }
}

const COMMON: &[&str] = &[
    "ls -la",
    "cd ..",
    "pwd",
    "df -h",
    "du -sh *",
    "free -h",
    "top",
    "htop",
    "ps aux | grep ",
    "kill -9 ",
    "tail -f ",
    "tail -n 200 ",
    "cat ",
    "less ",
    "grep -rn ",
    "find . -name ",
    "chmod +x ",
    "chown -R ",
    "mkdir -p ",
    "rm -rf ",
    "cp -r ",
    "mv ",
    "tar -zxvf ",
    "tar -zcvf ",
    "unzip ",
    "vim ",
    "nano ",
    "systemctl status ",
    "systemctl restart ",
    "systemctl stop ",
    "systemctl start ",
    "journalctl -u ",
    "journalctl -f",
    "netstat -tlnp",
    "ss -tlnp",
    "ip addr",
    "ping ",
    "curl -I ",
    "curl -s ",
    "wget ",
    "docker ps",
    "docker ps -a",
    "docker images",
    "docker logs -f ",
    "docker exec -it ",
    "docker compose up -d",
    "docker compose down",
    "docker compose logs -f",
    "git status",
    "git pull",
    "git log --oneline -20",
    "git diff",
    "sudo ",
    "apt update",
    "apt install ",
    "yum install ",
    "uname -a",
    "cat /etc/os-release",
    "history",
    "whoami",
    "uptime",
    "nginx -t",
    "nginx -s reload",
    "crontab -l",
    "crontab -e",
    "exit",
];

/// Up to six (command, source) pairs that continue `line`.
pub fn suggest(book: &Book, key: &str, line: &str) -> Vec<(String, &'static str)> {
    let mut list: Vec<(String, &'static str)> = Vec::new();
    if line.trim().chars().count() < 2 {
        return list;
    }
    let mut add = |command: &str, source| {
        if list.len() < 6
            && command.len() > line.len()
            && command.starts_with(line)
            && !list.iter().any(|(c, _)| c == command)
        {
            list.push((command.into(), source));
        }
    };
    history(book, key).iter().rev().for_each(|c| add(c, "历史"));
    for s in snippets(book) {
        if !s.command.contains("{{") && !s.command.contains('\n') {
            add(&s.command, "片段");
        }
    }
    if let Some(Value::Object(all)) = book.extra.get("History") {
        for other in all.keys().filter(|k| *k != key) {
            history(book, other)
                .iter()
                .rev()
                .for_each(|c| add(c, "其他主机"));
        }
    }
    if key != "local" {
        COMMON.iter().for_each(|c| add(c, "常用"));
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_placeholders() {
        let command = "ssh {{user:root}}@{{host}} # {{user}} {{}} {{open";
        let names = placeholders(command);
        assert_eq!(
            names,
            [("user".into(), "root".into()), ("host".into(), "".into())]
        );
        let out = fill(
            command,
            |n, d| if n == "host" { "h".into() } else { d.into() },
        );
        assert_eq!(out, "ssh root@h #  {{}} {{open");
    }

    #[test]
    fn follows_the_typed_line() {
        let mut line = Line(Some(String::new()));
        assert!(line.track("lz\x7fs -l", false).is_empty());
        assert_eq!(line.track("\r", false), ["ls -l"]);
        // An arrow key loses the line until the next Enter.
        assert!(line.track("ab\x1b[A\r", false).is_empty());
        assert_eq!(line.track("pwd\r", false), ["pwd"]);
        assert!(line.track("vim\r", true).is_empty());
    }

    #[test]
    fn history_is_deduplicated_and_suggested() {
        let mut book = Book::default();
        add_history(&mut book, "h", "git status");
        add_history(&mut book, "h", "git pull");
        add_history(&mut book, "h", " git status ");
        assert_eq!(history(&book, "h"), ["git pull", "git status"]);
        let found = suggest(&book, "h", "git ");
        assert_eq!(found[0], ("git status".into(), "历史"));
        assert_eq!(found[1], ("git pull".into(), "历史"));
        assert!(found.iter().any(|(_, s)| *s == "常用"));
        assert!(suggest(&book, "local", "zz").is_empty());
    }
}
