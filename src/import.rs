//! Host lists from OpenSSH, Xshell and FinalShell. Saved passwords never come across.

use std::{collections::HashMap, fs, io, path::Path, path::PathBuf};

use serde_json::Value;

use crate::hosts::Host;

/// `jump_host_id` refers to the temporary `id` given here; the caller assigns real ones.
pub fn ssh_config(text: &str, group: &str, user: &str, home: &str) -> Vec<Host> {
    let mut hosts: Vec<Host> = Vec::new();
    let mut jumps: Vec<(usize, String)> = Vec::new();
    let mut current = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once([' ', '\t', '=']) else {
            continue;
        };
        let value = value
            .trim()
            .trim_start_matches('=')
            .trim()
            .trim_matches('"');
        let key = key.to_ascii_lowercase();
        if key == "host" {
            // Wildcard blocks are defaults, not hosts.
            let name = value
                .split_whitespace()
                .find(|n| !n.contains(['*', '?', '!']));
            current = name.map(|name| {
                hosts.push(Host {
                    id: hosts.len().to_string(),
                    name: name.into(),
                    host: name.into(),
                    group: group.into(),
                    user: user.into(),
                    ..Host::default()
                });
                hosts.len() - 1
            });
            continue;
        }
        if key == "match" {
            current = None;
        }
        let Some(index) = current else { continue };
        let host = &mut hosts[index];
        match key.as_str() {
            "hostname" => host.host = value.into(),
            "port" => host.port = value.parse().unwrap_or(host.port),
            "user" => host.user = value.into(),
            "identityfile" => {
                host.auth = "key".into();
                host.key_path = match value.strip_prefix('~') {
                    Some(rest) => format!("{home}{}", rest.replace('/', "\\")),
                    None => value.into(),
                };
            }
            "proxyjump" => {
                let first = value.split(',').next().unwrap_or("").trim();
                jumps.push((index, first.into()));
            }
            "serveraliveinterval" => {
                host.keep_alive_seconds = value.parse().unwrap_or(host.keep_alive_seconds);
            }
            _ => {}
        }
    }
    for (index, jump) in jumps {
        let target = jump_name(&jump);
        let found = hosts
            .iter()
            .position(|h| h.name == target || h.host == target);
        if let Some(found) = found.filter(|&f| f != index) {
            hosts[index].jump_host_id = found.to_string();
        }
    }
    hosts
}

/// The host part of `[user@]host[:port]`.
fn jump_name(text: &str) -> &str {
    let target = text.rsplit('@').next().unwrap_or(text);
    if let Some(rest) = target.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match target.split_once(':') {
        // A bare IPv6 address has several colons and is left alone.
        Some((host, port)) if !port.contains(':') => host,
        _ => target,
    }
}

pub fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return encoding_rs::UTF_16LE.decode(rest).0.into_owned();
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
    }
}

fn files(folder: &Path, depth: u8, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            if depth < 16 {
                files(&entry.path(), depth + 1, out)?;
            }
        } else {
            out.push(entry.path());
        }
    }
    Ok(())
}

fn join_group(group: &str, sub: &str) -> String {
    if sub.is_empty() {
        group.into()
    } else {
        format!("{group}/{sub}")
    }
}

/// One .xsh (INI) file per session; sub-folders are groups.
pub fn xshell(folder: &Path, group: &str) -> io::Result<Vec<Host>> {
    let mut all = Vec::new();
    files(folder, 0, &mut all)?;
    let xsh = |p: &&PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xsh"));
    let mut hosts = Vec::new();
    for file in all.iter().filter(xsh) {
        let text = decode(&fs::read(file)?);
        let mut ini = HashMap::new();
        let mut section = String::new();
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.to_ascii_lowercase();
            } else if let Some((key, value)) = line.split_once('=') {
                let key = format!("{section}/{}", key.trim().to_ascii_lowercase());
                ini.insert(key, value.trim().to_string());
            }
        }
        let get = |key: &str| ini.get(key).map_or("", String::as_str);
        let protocol = match get("connection/protocol").to_ascii_uppercase().as_str() {
            "" | "SSH" => "ssh",
            "TELNET" => "telnet",
            "SERIAL" => "serial",
            _ => continue,
        };
        let address = get("connection/host");
        if address.is_empty() && protocol != "serial" {
            continue;
        }
        let relative = file
            .parent()
            .and_then(|p| p.strip_prefix(folder).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let mut host = Host {
            name: file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            host: address.into(),
            protocol: protocol.into(),
            port: get("connection/port")
                .parse()
                .unwrap_or(if protocol == "telnet" { 23 } else { 22 }),
            group: join_group(group, &relative),
            ..Host::default()
        };
        let user = get("connection:authentication/username");
        if !user.is_empty() {
            host.user = user.into();
        }
        if protocol == "serial" {
            let com = get("connection:serial/port").to_ascii_uppercase();
            if com.starts_with("COM") {
                host.serial_port = com;
            }
            if let Ok(baud @ 1..) = get("connection:serial/baudrate").parse() {
                host.baud_rate = baud;
            }
            if host.host.is_empty() {
                host.host = host.serial_port.clone();
            }
        }
        if protocol == "ssh"
            && (get("connection:authentication/method") == "1"
                || !get("connection:authentication/userkey").is_empty())
        {
            host.auth = "key".into();
        }
        hosts.push(host);
    }
    Ok(hosts)
}

/// conn/**/*_connect_config.json, with folders described by the other .json files.
pub fn finalshell(folder: &Path, group: &str) -> io::Result<Vec<Host>> {
    let mut all = Vec::new();
    files(folder, 0, &mut all)?;
    let json = |p: &PathBuf| -> Option<Value> {
        let text = decode(&fs::read(p).ok()?);
        serde_json::from_str(&text).ok()
    };
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or("").to_string();
    let (connections, others): (Vec<PathBuf>, Vec<PathBuf>) = all
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .partition(|p| p.to_string_lossy().ends_with("_connect_config.json"));
    let folders: HashMap<String, (String, String)> = others
        .iter()
        .filter_map(json)
        .filter(|v| v["host"].is_null() && v["id"].is_string() && v["name"].is_string())
        .map(|v| (text(&v, "id"), (text(&v, "name"), text(&v, "parent_id"))))
        .collect();
    let mut hosts = Vec::new();
    for value in connections.iter().filter_map(json) {
        let address = text(&value, "host");
        // 100 is SSH; RDP and so on can't be opened here.
        let kind = value["conection_type"].as_i64().unwrap_or(100);
        if address.is_empty() || kind != 100 {
            continue;
        }
        let mut parts = Vec::new();
        let mut parent = text(&value, "parent_id");
        while let Some((name, next)) = folders.get(&parent).filter(|_| parts.len() < 10) {
            parts.insert(0, name.as_str());
            parent = next.clone();
        }
        let mut host = Host {
            name: text(&value, "name"),
            host: address,
            port: value["port"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(22),
            group: join_group(group, &parts.join("/")),
            ..Host::default()
        };
        if !text(&value, "user_name").is_empty() {
            host.user = text(&value, "user_name");
        }
        if value["authentication_type"].as_i64() == Some(2) {
            host.auth = "key".into();
        }
        let notes = text(&value, "description");
        if !notes.is_empty() {
            host.extra.insert("Notes".into(), Value::from(notes));
        }
        hosts.push(host);
    }
    Ok(hosts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ssh_config() {
        let text = "Host *\n  User x\nHost jump\n HostName 10.0.0.1\n Port 2222\n\
                    Host web w2\n  HostName=10.0.0.2\n  ProxyJump me@jump:2222\n  IdentityFile ~/.ssh/id\n";
        let hosts = ssh_config(text, "g", "me", "C:\\u");
        assert_eq!(hosts.len(), 2);
        assert_eq!((hosts[0].port, hosts[0].user.as_str()), (2222, "me"));
        assert_eq!(hosts[1].jump_host_id, hosts[0].id);
        assert_eq!(hosts[1].key_path, "C:\\u\\.ssh\\id");
        assert_eq!(jump_name("[::1]:22"), "::1");
        assert_eq!(jump_name("fe80::1"), "fe80::1");
    }

    #[test]
    fn reads_xshell_and_finalshell() {
        let root = std::env::temp_dir().join(format!("stb-import-{}", std::process::id()));
        let sub = root.join("组");
        fs::create_dir_all(&sub).unwrap();
        let xsh = "[CONNECTION]\r\nHost=h1\r\nPort=2200\r\n[CONNECTION:AUTHENTICATION]\r\nUserName=bob\r\n";
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(xsh.encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(sub.join("s.xsh"), utf16).unwrap();
        fs::write(root.join("f_folder.json"), r#"{"id":"f","name":"prod"}"#).unwrap();
        fs::write(
            root.join("a_connect_config.json"),
            r#"{"host":"h2","parent_id":"f","conection_type":100,"authentication_type":2}"#,
        )
        .unwrap();
        let x = xshell(&root, "X").unwrap();
        let f = finalshell(&root, "F").unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            (x[0].group.as_str(), x[0].port, x[0].user.as_str()),
            ("X/组", 2200, "bob")
        );
        assert_eq!((f[0].group.as_str(), f[0].auth.as_str()), ("F/prod", "key"));
    }
}
