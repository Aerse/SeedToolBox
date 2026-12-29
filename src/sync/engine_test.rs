//! Two computers syncing through an in-memory WebDAV server on 127.0.0.1.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use futures::{StreamExt, channel::mpsc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::super::crypto::Crypto;
use super::super::dav::Dav;
use super::super::files::Settings;
use super::{Clips, Engine, NoteDoc, Request};
use crate::cliphistory::Entry;

type Files = Arc<Mutex<HashMap<String, (Vec<u8>, u64)>>>;

async fn serve(mut socket: TcpStream, files: Files) {
    let mut data = Vec::new();
    let mut buffer = [0; 8192];
    let (head, mut body) = loop {
        let n = socket.read(&mut buffer).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        data.extend_from_slice(&buffer[..n]);
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..at]).to_lowercase();
            break (head, data[at + 4..].to_vec());
        }
    };
    let header = |name: &str| {
        head.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .map(|v| v.trim().to_string())
    };
    let length: usize = header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while body.len() < length {
        let n = socket.read(&mut buffer).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        body.extend_from_slice(&buffer[..n]);
    }
    let mut parts = head.split_whitespace();
    let (method, path) = (parts.next().unwrap(), parts.next().unwrap().to_string());
    let (status, etag, reply) = {
        let mut files = files.lock().unwrap();
        let old = files.get(&path).map(|f| f.1);
        let tag = old.map(|v| format!("\"{v}\""));
        match method {
            "mkcol" => (201, None, Vec::new()),
            "get" => match files.get(&path) {
                Some((bytes, _)) => (200, tag, bytes.clone()),
                None => (404, None, Vec::new()),
            },
            "put" => {
                let stale = header("if-match").is_some_and(|m| Some(m) != tag)
                    || (header("if-none-match").is_some() && old.is_some());
                if stale {
                    (412, None, Vec::new())
                } else {
                    files.insert(path, (body, old.unwrap_or(0) + 1));
                    (201, None, Vec::new())
                }
            }
            "delete" => {
                files.remove(&path);
                (204, None, Vec::new())
            }
            _ => (405, None, Vec::new()),
        }
    };
    let etag = etag.map_or(String::new(), |t| format!("ETag: {t}\r\n"));
    let head = format!(
        "HTTP/1.1 {status} X\r\n{etag}Content-Length: {}\r\nConnection: close\r\n\r\n",
        reply.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(&reply).await;
}

#[derive(Default)]
struct Computer {
    notes: Vec<NoteDoc>,
    clips: Vec<Entry>,
}

async fn sync(url: &str, data: &Path, computer: &mut Computer) -> Result<usize, String> {
    let (ui, mut requests) = mpsc::unbounded();
    let settings = Settings {
        clipboard_images: true,
        ..Default::default()
    };
    let mut engine = Engine {
        data: data.into(),
        dav: Dav::new(url, "SeedToolBox", "u", "p")?,
        crypto: Crypto::new("secret"),
        settings,
        ui,
    };
    let run = tokio::spawn(async move { engine.run().await });
    while let Some(request) = requests.next().await {
        match request {
            Request::Notes(reply) => drop(reply.send(computer.notes.clone())),
            Request::ApplyNotes(changes, reply) => {
                computer.notes.retain(|n| !changes.remove.contains(&n.id));
                for new in changes.update {
                    computer.notes.retain(|n| n.id != new.id);
                    computer.notes.push(new);
                }
                computer.notes.extend(changes.add);
                drop(reply.send(computer.notes.clone()));
            }
            Request::Clips(reply) => drop(reply.send(Clips {
                entries: computer.clips.clone(),
                max_items: 300,
                trimmed: Vec::new(),
            })),
            Request::ApplyClips(changes, reply) => {
                computer.clips.retain(|e| !changes.remove.contains(&e.id));
                computer.clips.extend(changes.add);
                drop(reply.send((computer.clips.clone(), Vec::new())));
            }
        }
    }
    run.await.unwrap().map(|r| r.conflicts)
}

#[test]
fn two_computers_share_notes_clips_images_and_settings() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/dav/", listener.local_addr().unwrap());
        let files = Files::default();
        let shared = files.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, shared.clone()));
            }
        });
        let root = std::env::temp_dir().join(format!("sync-test-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(a.join("Clipboard")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("Clipboard/i1.png"), b"picture").unwrap();
        std::fs::write(a.join("launcher.json"), r#"{"Hotkey":"Alt+Q"}"#).unwrap();

        let mut first = Computer::default();
        first.notes.push(NoteDoc {
            id: "n1".into(),
            text: "hello".into(),
            updated: "2026-01-01T10:00:00".into(),
            ..Default::default()
        });
        first.clips.push(Entry {
            id: "i1".into(),
            image: Some("i1.png".into()),
            hash: "iabc=".into(),
            time: "2026-01-01T10:00:00+08:00".into(),
            ..Default::default()
        });
        sync(&url, &a, &mut first).await.unwrap();
        // Nothing readable reaches the server.
        for (bytes, _) in files.lock().unwrap().values() {
            assert!(!bytes.windows(5).any(|w| w == b"hello" || w == b"pictu"));
        }

        let mut second = Computer::default();
        sync(&url, &b, &mut second).await.unwrap();
        assert_eq!(second.notes[0].text, "hello");
        assert_eq!(
            std::fs::read(b.join("Clipboard/i1.png")).unwrap(),
            b"picture"
        );
        assert!(super::super::files::restart_needed(&b));
        super::super::files::apply_pending(&b);
        let launcher = std::fs::read_to_string(b.join("launcher.json")).unwrap();
        assert!(launcher.contains("Alt+Q"), "{launcher}");

        // Deleting on one computer deletes on the other.
        second.notes.clear();
        second.clips.clear();
        sync(&url, &b, &mut second).await.unwrap();
        sync(&url, &a, &mut first).await.unwrap();
        assert!(first.notes.is_empty());
        assert!(first.clips.is_empty());
        let _ = std::fs::remove_dir_all(root);
    });
}
