use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;

use futures::channel::mpsc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::sftp::Files;
use crate::ssh::{RUNTIME, Target};

/// Path to contents; None is a folder.
type Tree = Arc<Mutex<BTreeMap<String, Option<Vec<u8>>>>>;

/// Just enough of an FTP server, in memory.
async fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tree = Tree::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(session(stream, tree.clone()));
        }
    });
    port
}

async fn session(stream: TcpStream, tree: Tree) -> std::io::Result<()> {
    let (read, mut out) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    out.write_all(b"220 ready\r\n").await?;
    let mut passive: Option<TcpListener> = None;
    let mut from = String::new();
    let mut cwd = String::from("/");
    while let Some(line) = lines.next_line().await? {
        let (verb, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let arg = arg.to_string();
        let has = |p: &str| tree.lock().unwrap().contains_key(p);
        let reply = match verb {
            "USER" => "331 password".into(),
            "PASS" => "230 ok".into(),
            "TYPE" | "NOOP" => "200 ok".into(),
            "PWD" => "257 \"/\"".into(),
            "CWD" if arg == "/" || has(&arg) => {
                cwd = arg;
                "250 ok".into()
            }
            "PASV" => {
                let data = TcpListener::bind("127.0.0.1:0").await?;
                let p = data.local_addr()?.port();
                passive = Some(data);
                format!(
                    "227 Entering Passive Mode (127,0,0,1,{},{})",
                    p >> 8,
                    p & 255
                )
            }
            "MLSD" | "RETR" | "STOR" => {
                let (mut data, _) = passive.take().unwrap().accept().await?;
                out.write_all(b"150 go\r\n").await?;
                match verb {
                    "STOR" => {
                        let mut body = Vec::new();
                        data.read_to_end(&mut body).await?;
                        tree.lock().unwrap().insert(arg, Some(body));
                    }
                    "RETR" => {
                        let body = tree.lock().unwrap().get(&arg).cloned().flatten();
                        data.write_all(&body.unwrap_or_default()).await?;
                    }
                    _ => {
                        let dir = cwd.clone();
                        let mut text = "type=cdir; .\r\n".to_string();
                        for (path, body) in tree.lock().unwrap().iter() {
                            if crate::sftp::parent(path) == dir {
                                let name = path.rsplit('/').next().unwrap();
                                let (kind, size) = match body {
                                    Some(b) => ("file", b.len()),
                                    None => ("dir", 0),
                                };
                                text +=
                                    &format!("type={kind};size={size};UNIX.mode=0644; {name}\r\n");
                            }
                        }
                        data.write_all(text.as_bytes()).await?;
                    }
                }
                data.shutdown().await?;
                "226 done".into()
            }
            "MKD" => {
                tree.lock().unwrap().insert(arg, None);
                "257 made".into()
            }
            "DELE" | "RMD" if has(&arg) => {
                tree.lock().unwrap().remove(&arg);
                "250 gone".into()
            }
            "RNFR" if has(&arg) => {
                from = arg;
                "350 to?".into()
            }
            "RNTO" => {
                let mut tree = tree.lock().unwrap();
                let body = tree.remove(&from).unwrap();
                tree.insert(arg, body);
                "250 renamed".into()
            }
            "SITE" => "200 ok".into(),
            _ => "550 no".into(),
        };
        out.write_all(format!("{reply}\r\n").as_bytes()).await?;
    }
    Ok(())
}

#[test]
fn lines_of_both_listing_kinds_are_read() {
    let entry = parse("type=dir;modify=20240102030405;UNIX.mode=0750; docs", true).unwrap();
    assert!(entry.dir && entry.name == "docs" && entry.mode == 0o750);
    assert!(parse("type=pdir; ..", true).is_none());
    let entry = parse("-rw-r--r-- 1 u g 12 Jan 02 2024 a b.txt", false).unwrap();
    assert_eq!((entry.name.as_str(), entry.size), ("a b.txt", 12));
    assert!(parse("total 4", false).is_none());
}

#[test]
fn files_go_up_and_down_over_ftp() {
    RUNTIME.block_on(async {
        let port = serve().await;
        let target = Target {
            routes: Default::default(),
            chain: vec![Host {
                protocol: "ftp".into(),
                user: String::new(),
                host: "127.0.0.1".into(),
                port,
                ..Default::default()
            }],
            known: Default::default(),
        };
        let (tx, _rx) = mpsc::unbounded();
        let files = Files::connect(&target, &tx).await.unwrap();

        let base = std::env::temp_dir().join(format!("stb-ftp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let tree = base.join("tree");
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(tree.join("sub/big.bin"), &big).unwrap();
        std::fs::write(tree.join("a.txt"), "hello").unwrap();

        let progress = Progress::default();
        files.upload(&tree, "/", &progress).await.unwrap();
        assert_eq!(progress.done.load(Relaxed), 700_005);
        let names: Vec<_> = files
            .list("/tree")
            .await
            .unwrap()
            .iter()
            .map(|e| (e.name.clone(), e.dir))
            .collect();
        assert_eq!(names, [("sub".into(), true), ("a.txt".into(), false)]);

        files.rename("/tree/a.txt", "/tree/b.txt").await.unwrap();
        files.create_file("/tree/new").await.unwrap();
        files.chmod("/tree/new", 0o600).await.unwrap();

        let down = base.join("down");
        std::fs::create_dir_all(&down).unwrap();
        files
            .download("/tree", &down, &Progress::default())
            .await
            .unwrap();
        assert_eq!(std::fs::read(down.join("tree/sub/big.bin")).unwrap(), big);
        assert_eq!(std::fs::read(down.join("tree/b.txt")).unwrap(), b"hello");

        let cancelled = Progress::default();
        cancelled.cancel.store(true, Relaxed);
        assert!(files.download("/tree", &down, &cancelled).await.is_err());

        files.remove("/tree").await.unwrap();
        assert!(files.list("/tree").await.is_err());
        let _ = std::fs::remove_dir_all(&base);
    });
}
