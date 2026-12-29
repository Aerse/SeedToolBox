use futures::StreamExt;
use futures::channel::mpsc;

use super::*;
use crate::hosts::Host;
use crate::ssh::{Note, RUNTIME, tests::serve};

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("stb-sftp-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn files_go_up_and_down_and_are_removed() {
    RUNTIME.block_on(async {
        let port = serve().await;
        let target = Target {
            routes: Default::default(),
            chain: vec![Host {
                host: "127.0.0.1".into(),
                port,
                user: "u".into(),
                password: "plain:pw".into(),
                ..Default::default()
            }],
            known: Default::default(),
        };
        let (tx, mut rx) = mpsc::unbounded();
        tokio::spawn(async move {
            while let Some(note) = rx.next().await {
                if let Note::TrustKey { reply, .. } = note {
                    let _ = reply.send(true);
                }
            }
        });
        let files = Files::connect(&target, &tx).await.unwrap();

        // The test server's "/" is a shared folder per process.
        let local = scratch("local");
        let tree = local.join("tree");
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(tree.join("sub/big.bin"), &big).unwrap();
        std::fs::write(tree.join("a.txt"), "hello").unwrap();

        let progress = Progress::default();
        files.upload(&tree, "/", &progress).await.unwrap();
        // The folder travelled as one archive, which is removed afterwards.
        assert_eq!(progress.done.load(Relaxed), progress.total.load(Relaxed));
        assert!(progress.total.load(Relaxed) < 700_005);
        let root = files.list("/").await.unwrap();
        assert!(!root.iter().any(|e| e.name.starts_with(".stb-")));
        let listed = files.list("/tree").await.unwrap();
        let names: Vec<_> = listed.iter().map(|e| (e.name.as_str(), e.dir)).collect();
        assert_eq!(names, [("sub", true), ("a.txt", false)]);

        files.rename("/tree/a.txt", "/tree/b.txt").await.unwrap();
        files.create_file("/tree/new").await.unwrap();
        assert!(files.create_file("/tree/new").await.is_err());
        files.chmod("/tree/new", 0o640).await.unwrap();
        let sent = crate::ssh::tests::sftp_server::SET_MODES.lock().unwrap()["/tree/new"];
        assert_eq!(sent & 0o7777, 0o640);

        let down = scratch("down");
        let progress = Progress::default();
        files.download("/tree", &down, &progress).await.unwrap();
        assert_eq!(std::fs::read(down.join("tree/sub/big.bin")).unwrap(), big);
        assert_eq!(std::fs::read(down.join("tree/b.txt")).unwrap(), b"hello");

        let cancelled = Progress::default();
        cancelled.cancel.store(true, Relaxed);
        assert!(files.download("/tree", &down, &cancelled).await.is_err());

        files.remove("/tree").await.unwrap();
        assert!(!files.exists("/tree").await.unwrap());
        let _ = std::fs::remove_dir_all(&local);
        let _ = std::fs::remove_dir_all(&down);
    });
}

#[test]
fn paths_and_hostile_names() {
    assert_eq!(parent("/a/b"), "/a");
    assert_eq!(parent("/a"), "/");
    assert_eq!(join("/", "x"), "/x");
    for name in ["..", "a/b", "a\\b", "c:x", ""] {
        assert!(safe_name(name).is_err(), "{name}");
    }
}
