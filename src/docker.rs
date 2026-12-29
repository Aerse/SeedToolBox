//! Reading what the docker CLI prints on a server.

use std::collections::HashMap;

#[derive(Clone, Default)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: String,
    pub cpu: String,
    pub memory: String,
}

impl Container {
    pub fn running(&self) -> bool {
        self.state == "running"
    }
}

#[derive(Clone)]
pub struct Image {
    pub id: String,
    pub name: String,
    pub size: String,
    pub created: String,
}

pub fn ps(all: bool) -> String {
    let all = if all { "-a " } else { "" };
    format!(
        "ps {all}--no-trunc --format '{{{{.ID}}}}\t{{{{.Names}}}}\t{{{{.Image}}}}\t{{{{.State}}}}\t{{{{.Status}}}}\t{{{{.Ports}}}}'"
    )
}

pub const IMAGES: &str =
    "images --format '{{.ID}}\t{{.Repository}}:{{.Tag}}\t{{.Size}}\t{{.CreatedSince}}'";
pub const STATS: &str =
    "stats --no-stream --no-trunc --format '{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}'";

pub fn missing(output: &str) -> bool {
    output.contains("command not found") || output.contains("docker: not found")
}

/// The socket needs root.
pub fn denied(output: &str) -> bool {
    output.contains("permission denied") && output.contains("docker")
}

/// `sudo -n` could not run without a password.
pub fn sudo_refused(output: &str) -> bool {
    output.contains("a password is required") || output.contains("sudo:")
}

/// Why `ps` output is not a list, when it is not.
pub fn problem(ps: &str) -> Option<String> {
    let lower = ps.to_lowercase();
    if missing(ps) {
        Some("这台服务器上没有 docker 命令".into())
    } else if denied(ps) {
        Some("没有权限访问 Docker：把当前用户加入 docker 组，或者允许免密 sudo".into())
    } else if lower.starts_with("cannot connect") || lower.starts_with("error") {
        Some(ps.trim().into())
    } else {
        None
    }
}

fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines()
        .filter(|l| l.contains('\t'))
        .map(|l| l.trim_end_matches('\r').split('\t').collect())
}

fn short(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

/// "0.0.0.0:8080->80/tcp, :::8080->80/tcp" shortened to "8080→80".
fn ports(text: &str) -> String {
    let mut seen: Vec<String> = Vec::new();
    for port in text.split(", ").filter(|p| !p.is_empty()) {
        let mut port = port.to_string();
        for (from, to) in [
            ("0.0.0.0:", ""),
            (":::", ""),
            ("[::]:", ""),
            ("->", "→"),
            ("/tcp", ""),
        ] {
            port = port.replace(from, to);
        }
        if !seen.contains(&port) {
            seen.push(port);
        }
    }
    seen.join(", ")
}

/// Running ones first, then by name.
pub fn containers(ps: &str, stats: &str) -> Vec<Container> {
    let usage: HashMap<&str, (&str, &str)> = rows(stats)
        .filter(|r| r.len() >= 3)
        .map(|r| (r[0], (r[1], r[2])))
        .collect();
    let mut list: Vec<Container> = rows(ps)
        .filter(|r| r.len() >= 5)
        .map(|r| {
            let (cpu, memory) = usage.get(r[0]).copied().unwrap_or_default();
            Container {
                id: short(r[0]),
                name: r[1].into(),
                image: if r[2].starts_with("sha256:") {
                    short(r[2])
                } else {
                    r[2].into()
                },
                state: r[3].into(),
                status: r[4].into(),
                ports: ports(r.get(5).copied().unwrap_or("")),
                cpu: cpu.into(),
                memory: memory.into(),
            }
        })
        .collect();
    list.sort_by_key(|c| (!c.running(), c.name.clone()));
    list
}

pub fn images(text: &str) -> Vec<Image> {
    rows(text)
        .filter(|r| r.len() >= 4)
        .map(|r| Image {
            id: short(r[0]),
            name: r[1].into(),
            size: r[2].into(),
            created: r[3].into(),
        })
        .collect()
}

/// A single shell word.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_and_images() {
        let ps_text = "bbbbbbbbbbbbbbbb\tweb\tnginx:latest\texited\tExited (0)\t\r\n\
            aaaaaaaaaaaaaaaa\tdb\tsha256:0123456789abcdef\trunning\tUp 2 days\t0.0.0.0:5432->5432/tcp, :::5432->5432/tcp\n";
        let list = containers(ps_text, "aaaaaaaaaaaaaaaa\t1.5%\t20MiB / 1GiB\n");
        assert_eq!(
            (list[0].name.as_str(), list[1].name.as_str()),
            ("db", "web")
        );
        assert_eq!(
            (list[0].id.as_str(), list[0].image.as_str()),
            ("aaaaaaaaaaaa", "0123456789ab")
        );
        assert_eq!(
            (list[0].ports.as_str(), list[0].cpu.as_str()),
            ("5432→5432", "1.5%")
        );
        let found = images("sha256:ffffffffffffffff\tredis:7\t40MB\t3 days ago\n");
        assert_eq!(
            (found[0].id.as_str(), found[0].name.as_str()),
            ("ffffffffffff", "redis:7")
        );
        assert!(ps(true).contains("-a ") && ps(false).contains("'{{.ID}}\t"));
    }

    #[test]
    fn says_why_there_is_no_list() {
        assert!(problem("sh: docker: not found").is_some());
        assert!(problem("permission denied while connecting to the docker socket").is_some());
        assert!(problem("Cannot connect to the Docker daemon").is_some());
        assert_eq!(problem(""), None);
        assert_eq!(quote("a'b"), "'a'\\''b'");
    }
}
