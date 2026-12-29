//! The SSH session against a throwaway server on 127.0.0.1.

use std::sync::Arc;

use futures::StreamExt;
use russh::keys::{Algorithm, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};

use super::*;

#[derive(Default)]
struct Server {
    /// The session channel; data on forwarding channels is not echoed.
    shell: Option<ChannelId>,
    /// Session channels kept until a subsystem asks for one.
    channels: std::collections::HashMap<ChannelId, Channel<Msg>>,
}

#[path = "sftp_server.rs"]
pub(crate) mod sftp_server;

/// The folder the test server's SFTP shows as "/".
fn served() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("stb-served-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

impl server::Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, russh::Error> {
        Ok(if (user, password) == ("u", "pw") {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    /// Any key with a valid signature; russh has already checked the signature.
    async fn auth_publickey(
        &mut self,
        user: &str,
        _: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, russh::Error> {
        Ok(if user == "u" {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    /// "ki" is asked for its password, "otp" for a one-time code.
    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, russh::Error> {
        let (prompt, echo, expected) = match user {
            "ki" => ("Password: ", false, "pw"),
            "otp" => ("验证码：", true, "1234"),
            _ => return Ok(Auth::reject()),
        };
        Ok(match response {
            None => Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts: vec![(prompt.into(), echo)].into(),
            },
            Some(mut answers) => match answers.next() {
                Some(answer) if answer.as_ref() == expected.as_bytes() => Auth::Accept,
                _ => Auth::reject(),
            },
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), russh::Error> {
        self.shell = Some(channel.id());
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        s: &mut Session,
    ) -> Result<(), russh::Error> {
        let Some(channel) = self.channels.remove(&id).filter(|_| name == "sftp") else {
            return s.channel_failure(id);
        };
        self.shell = None;
        s.channel_success(id)?;
        let disk = sftp_server::Disk::new(served());
        tokio::spawn(russh_sftp::server::run(channel.into_stream(), disk));
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), russh::Error> {
        let mut target = tokio::net::TcpStream::connect((host, port as u16)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
        });
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        s: &mut Session,
    ) -> Result<bool, russh::Error> {
        let Ok(listener) = tokio::net::TcpListener::bind((address, *port as u16)).await else {
            return Ok(false);
        };
        let (handle, address, port) = (s.handle(), address.to_string(), *port);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let opened =
                    handle.channel_open_forwarded_tcpip(address.clone(), port, "127.0.0.1", 0);
                let Ok(channel) = opened.await else { break };
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut socket).await;
                });
            }
        });
        Ok(true)
    }

    async fn shell_request(&mut self, id: ChannelId, s: &mut Session) -> Result<(), russh::Error> {
        self.channels.remove(&id);
        s.data(id, b"ready\r\n".to_vec())
    }

    async fn data(
        &mut self,
        id: ChannelId,
        data: &[u8],
        s: &mut Session,
    ) -> Result<(), russh::Error> {
        if self.shell != Some(id) {
            return Ok(());
        }
        // Ends the whole session, as a broken link would.
        if data == b"drop\r" {
            return Err(russh::Error::Disconnect);
        }
        if data == b"`" {
            // For trying directory following and links by hand.
            let text = b"\x1b]7;file://h/sub\x07\r\nsee http://127.0.0.1:1/link here\r\n";
            return s.data(id, text.to_vec());
        }
        if data == b"exit\r" {
            return s.close(id);
        }
        s.data(id, data.to_vec())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        s: &mut Session,
    ) -> Result<(), russh::Error> {
        self.shell = None;
        self.channels.remove(&id);
        s.channel_success(id)?;
        let output = answer(&String::from_utf8_lossy(data));
        s.data(id, output.into_bytes())?;
        s.exit_status_request(id, 0)?;
        s.eof(id)?;
        s.close(id)
    }

    async fn window_change_request(
        &mut self,
        id: ChannelId,
        cols: u32,
        lines: u32,
        _: u32,
        _: u32,
        s: &mut Session,
    ) -> Result<(), russh::Error> {
        s.data(id, format!("size {cols}x{lines}").into_bytes())
    }
}

/// Runs the packing commands on the served folder with the local tar.
fn fake_tar(command: &str) -> String {
    let words: Vec<&str> = command.split('\'').skip(1).step_by(2).collect();
    let path = |p: &str| served().join(p.trim_start_matches('/'));
    let mut tar = std::process::Command::new("C:/Windows/System32/tar.exe");
    if command.starts_with("cd ") {
        tar.arg("-xzf")
            .arg(path(words[1]))
            .arg("-C")
            .arg(path(words[0]));
    } else {
        std::fs::create_dir_all(path("/tmp")).unwrap();
        tar.arg("-czf")
            .arg(path(words[0]))
            .arg("-C")
            .arg(path(words[1]))
            .arg(words[2]);
    }
    let ok = tar.status().is_ok_and(|s| s.success());
    if ok && command.starts_with("cd ") {
        std::fs::remove_file(path(words[1])).unwrap();
    }
    format!("__rc={}\n", u8::from(!ok))
}

/// What the pretend server prints for a command.
fn answer(command: &str) -> String {
    if command == "command -v tar" && std::env::var_os("STB_TEST_NO_TAR").is_none() {
        return "/usr/bin/tar\n".into();
    }
    if command.contains("tar -") {
        return fake_tar(command);
    }
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static TICK: AtomicU64 = AtomicU64::new(0);
    if command.starts_with("head -1 /proc/stat") {
        return crate::monitor::example(TICK.fetch_add(1, Relaxed));
    }
    if command.starts_with("docker ps") {
        return "aaaaaaaaaaaaaaaa\tweb\tnginx:latest\trunning\tUp 2 days\t0.0.0.0:8080->80/tcp\n\
                bbbbbbbbbbbbbbbb\tjob\tredis:7\texited\tExited (0) 1 hour ago\t\n"
            .into();
    }
    if command.starts_with("docker images") {
        return "cccccccccccccccc\tnginx:latest\t142MB\t2 weeks ago\n".into();
    }
    if command.starts_with("docker stats") {
        return "aaaaaaaaaaaaaaaa\t0.50%\t12MiB / 8GiB\n".into();
    }
    if command.starts_with("docker ") {
        return "__rc=0\n".into();
    }
    format!("ran {command}\n")
}

pub async fn serve() -> u16 {
    serve_with(russh::Preferred::DEFAULT).await
}

async fn serve_with(preferred: russh::Preferred) -> u16 {
    let mut config = server::Config::default();
    config.preferred = preferred;
    config
        .keys
        .push(PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap());
    config.auth_rejection_time = std::time::Duration::from_millis(10);
    let config = Arc::new(config);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(session) = server::run_stream(config, socket, Server::default()).await {
                    let _ = session.await;
                }
            });
        }
    });
    port
}

fn host(port: u16, password: &str) -> Host {
    Host {
        host: "127.0.0.1".into(),
        port,
        user: "u".into(),
        password: format!("plain:{password}"),
        ..Default::default()
    }
}

/// Reads notes until the output contains `wanted`, accepting every host key.
async fn expect(
    rx: &mut mpsc::UnboundedReceiver<Note>,
    wanted: &str,
    trusted: &mut Vec<(String, String)>,
) {
    let mut seen = String::new();
    let wait = async {
        while let Some(note) = rx.next().await {
            match note {
                Note::Output(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                Note::Closed(message) => seen.push_str(&message),
                Note::TrustKey {
                    address,
                    key,
                    reply,
                    ..
                } => {
                    trusted.push((address, key));
                    reply.send(true).unwrap();
                }
                _ => {}
            }
            if seen.contains(wanted) {
                return;
            }
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(10), wait).await;
    assert!(result.is_ok() && seen.contains(wanted), "got: {seen}");
}

#[test]
fn shell_through_a_jump_host() {
    RUNTIME.block_on(async {
        let (jump, last) = (serve().await, serve().await);
        let target = Target {
            routes: Default::default(),
            chain: vec![host(jump, "pw"), host(last, "pw")],
            known: Default::default(),
        };
        let (tx, mut rx) = mpsc::unbounded();
        let input = open(target, Default::default(), (80, 24), tx);
        let mut trusted = Vec::new();
        expect(&mut rx, "ready", &mut trusted).await;
        assert_eq!(trusted.len(), 2);
        input.send(Input::Data(b"hello".to_vec())).unwrap();
        expect(&mut rx, "hello", &mut trusted).await;
        input.send(Input::Resize(100, 30)).unwrap();
        expect(&mut rx, "size 100x30", &mut trusted).await;
        input.send(Input::Data(b"exit\r".to_vec())).unwrap();
        expect(&mut rx, "连接已关闭", &mut trusted).await;
    });
}

#[test]
fn known_key_is_not_asked_and_wrong_password_fails() {
    RUNTIME.block_on(async {
        let port = serve().await;
        let connect = |password: &str, known| {
            let target = Target {
                routes: Default::default(),
                chain: vec![host(port, password)],
                known,
            };
            let (tx, rx) = mpsc::unbounded();
            (open(target, Default::default(), (80, 24), tx), rx)
        };
        let (_input, mut rx) = connect("pw", Default::default());
        let mut trusted = Vec::new();
        expect(&mut rx, "ready", &mut trusted).await;
        let known = trusted.iter().cloned().collect();
        let (_input, mut rx) = connect("pw", known);
        let mut again = Vec::new();
        expect(&mut rx, "ready", &mut again).await;
        assert!(again.is_empty());
        let (_input, mut rx) = connect("no", trusted.into_iter().collect());
        // Keyboard-interactive is refused too.
        expect(&mut rx, "认证失败", &mut again).await;
    });
}

/// A server for driving the UI by hand: `cargo test serve_for_ui -- --ignored`.
#[test]
#[ignore]
fn serve_for_ui() {
    RUNTIME.block_on(async {
        println!("listening on {}", serve().await);
        tokio::time::sleep(Duration::from_secs(1200)).await;
    });
}

async fn free_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

async fn echoes(stream: &mut tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    stream.write_all(b"ping").await.unwrap();
    let mut back = [0; 4];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
}

#[test]
fn local_socks_and_remote_forwarding() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    RUNTIME.block_on(async {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = echo.accept().await {
                tokio::spawn(async move {
                    let (mut read, mut write) = socket.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        let (local, socks, remote) = (free_port().await, free_port().await, free_port().await);
        let rule = |id: &str, bind: u16| {
            serde_json::json!({"Id": id, "Kind": id, "BindPort": bind,
                "TargetPort": target, "AutoStart": true})
        };
        let mut host = host(serve().await, "pw");
        host.extra.insert(
            "Tunnels".into(),
            vec![rule("L", local), rule("D", socks), rule("R", remote)].into(),
        );
        let (tx, mut rx) = mpsc::unbounded();
        let input = open(
            Target {
                routes: Default::default(),
                chain: vec![host],
                known: Default::default(),
            },
            Default::default(),
            (80, 24),
            tx,
        );
        let mut running = 0;
        while running < 3 {
            match tokio::time::timeout(Duration::from_secs(10), rx.next())
                .await
                .unwrap()
                .unwrap()
            {
                Note::TrustKey { reply, .. } => reply.send(true).unwrap(),
                Note::Tunnel { error, spec, .. } => {
                    assert_eq!(error, None, "{}", spec.kind);
                    running += 1;
                }
                _ => {}
            }
        }
        for port in [local, remote] {
            echoes(&mut TcpStream::connect(("127.0.0.1", port)).await.unwrap()).await;
        }
        let [high, low] = target.to_be_bytes();
        let mut v5 = TcpStream::connect(("127.0.0.1", socks)).await.unwrap();
        v5.write_all(&[5, 1, 0, 5, 1, 0, 3, 9]).await.unwrap();
        v5.write_all(b"127.0.0.1").await.unwrap();
        v5.write_all(&[high, low]).await.unwrap();
        let mut reply = [0; 12];
        v5.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[..4], [5, 0, 5, 0]);
        echoes(&mut v5).await;
        let mut v4 = TcpStream::connect(("127.0.0.1", socks)).await.unwrap();
        v4.write_all(&[4, 1, high, low, 127, 0, 0, 1, 0])
            .await
            .unwrap();
        let mut reply = [0; 8];
        v4.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[1], 90);
        echoes(&mut v4).await;
        input.send(Input::StopTunnel("L".into())).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(TcpStream::connect(("127.0.0.1", local)).await.is_err());
    });
}

#[test]
fn commands_run_on_the_shell_s_connection() {
    RUNTIME.block_on(async {
        let shared = Shared::default();
        assert!(exec(&shared, "true", 5).await.is_err());
        let target = Target {
            routes: Default::default(),
            chain: vec![host(serve().await, "pw")],
            known: Default::default(),
        };
        let (tx, mut rx) = mpsc::unbounded();
        let _input = open(target, shared.clone(), (80, 24), tx);
        expect(&mut rx, "ready", &mut Vec::new()).await;
        assert_eq!(exec(&shared, "uname", 5).await.unwrap(), "ran uname\n");
    });
}

#[test]
fn a_second_shell_reuses_the_connection() {
    RUNTIME.block_on(async {
        let port = serve().await;
        let shared = Shared::default();
        let start = || {
            let target = Target {
                routes: Default::default(),
                chain: vec![host(port, "pw")],
                known: Default::default(),
            };
            let (tx, rx) = mpsc::unbounded();
            (open(target, shared.clone(), (80, 24), tx), rx)
        };
        let (first, mut rx) = start();
        let mut trusted = Vec::new();
        expect(&mut rx, "ready", &mut trusted).await;
        let (second, mut rx2) = start();
        let mut again = Vec::new();
        expect(&mut rx2, "ready", &mut again).await;
        // A new login would have asked about the unknown key again.
        assert_eq!((trusted.len(), again.len()), (1, 0));
        // The connection outlives the shell that made it.
        drop(first);
        second.send(Input::Data(b"still".to_vec())).unwrap();
        expect(&mut rx2, "still", &mut again).await;
    });
}

#[test]
fn proxy_encoding_and_startup_command() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    RUNTIME.block_on(async {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let used = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = used.clone();
        tokio::spawn(async move {
            let (mut client, _) = proxy.accept().await.unwrap();
            // A SOCKS5 CONNECT without authentication, to a host name.
            let mut greeting = [0; 3];
            client.read_exact(&mut greeting).await.unwrap();
            client.write_all(&[5, 0]).await.unwrap();
            let mut head = [0; 5];
            client.read_exact(&mut head).await.unwrap();
            let mut rest = vec![0; usize::from(head[4]) + 2];
            client.read_exact(&mut rest).await.unwrap();
            let port = u16::from_be_bytes([rest[rest.len() - 2], rest[rest.len() - 1]]);
            let mut server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            client
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            seen.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        });
        let mut host = host(serve().await, "pw");
        host.proxy = "socks5".into();
        host.proxy_host = "127.0.0.1".into();
        host.proxy_port = proxy_port;
        host.encoding = "gbk".into();
        host.startup_command = "echo 中文".into();
        let target = Target {
            routes: Default::default(),
            chain: vec![host],
            known: Default::default(),
        };
        let (tx, mut rx) = mpsc::unbounded();
        let input = open(target, Default::default(), (80, 24), tx);
        // The server echoes the GBK bytes, which must come back as the same text.
        expect(&mut rx, "echo 中文", &mut Vec::new()).await;
        assert!(used.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(
            encode(Some(encoding_rs::GBK), "中".into()),
            vec![0xD6, 0xD0]
        );
        input.send(Input::Data(b"exit\r".to_vec())).unwrap();
    });
}

#[test]
fn a_broken_link_is_told_apart_from_exit() {
    RUNTIME.block_on(async {
        let target = Target {
            routes: Default::default(),
            chain: vec![host(serve().await, "pw")],
            known: Default::default(),
        };
        let (tx, mut rx) = mpsc::unbounded();
        let input = open(target, Default::default(), (80, 24), tx);
        let mut trusted = Vec::new();
        expect(&mut rx, "ready", &mut trusted).await;
        input.send(Input::Data(b"drop\r".to_vec())).unwrap();
        expect(&mut rx, "连接已断开", &mut trusted).await;
    });
}

/// Connects, answering each question with `answer`; returns the questions asked.
async fn login(host: Host, answer: &str, wanted: &str) -> Vec<(String, bool)> {
    let target = Target {
        routes: Default::default(),
        chain: vec![host],
        known: Default::default(),
    };
    let (tx, mut rx) = mpsc::unbounded();
    let _input = open(target, Default::default(), (80, 24), tx);
    let (mut seen, mut asked) = (String::new(), Vec::new());
    let wait = async {
        while let Some(note) = rx.next().await {
            match note {
                Note::Output(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                Note::Closed(message) => seen.push_str(&message),
                Note::TrustKey { reply, .. } => reply.send(true).unwrap(),
                Note::Ask {
                    title,
                    secret,
                    reply,
                } => {
                    asked.push((title, secret));
                    reply.send(answer.to_string()).unwrap();
                }
                _ => {}
            }
            if seen.contains(wanted) {
                return;
            }
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(10), wait).await;
    assert!(result.is_ok() && seen.contains(wanted), "got: {seen}");
    asked
}

#[test]
fn private_key_with_and_without_a_passphrase() {
    RUNTIME.block_on(async {
        let port = serve().await;
        for (name, kind, phrase, asks) in [
            ("plain", "ed25519", "", 0),
            ("locked", "ed25519", "open", 1),
            ("rsa", "rsa", "open", 1),
            ("ecdsa", "ecdsa", "", 0),
        ] {
            let path = std::env::temp_dir().join(format!("stb-{name}-{}", std::process::id()));
            let made = std::process::Command::new("ssh-keygen")
                .args(["-q", "-t", kind, "-N", phrase, "-f"])
                .arg(&path)
                .status()
                .unwrap();
            assert!(made.success());
            let mut with_key = host(port, "");
            with_key.auth = "key".into();
            with_key.key_path = path.display().to_string();
            let asked = login(with_key.clone(), "open", "ready").await;
            assert_eq!(asked.len(), asks);
            // A saved passphrase is used without asking.
            with_key.key_passphrase = "plain:open".into();
            assert!(login(with_key, "", "ready").await.is_empty());
            std::fs::remove_file(path.with_extension("pub")).unwrap();
            std::fs::remove_file(path).unwrap();
        }
    });
}

#[test]
fn keyboard_interactive_login() {
    RUNTIME.block_on(async {
        let port = serve().await;
        // A server with only keyboard-interactive gets the saved password.
        let mut saved = host(port, "pw");
        saved.user = "ki".into();
        assert!(login(saved, "", "ready").await.is_empty());
        // Other questions are put to the user, never answered with the password.
        let mut code = host(port, "pw");
        code.user = "otp".into();
        let asked = login(code.clone(), "1234", "ready").await;
        assert_eq!(asked, [("验证码：".to_string(), false)]);
        login(code, "0000", "认证失败").await;
    });
}

/// A server that only has what old devices have.
#[test]
fn old_algorithms_still_connect() {
    use russh::{Preferred, cipher, kex, mac};
    RUNTIME.block_on(async {
        let port = serve_with(Preferred {
            kex: vec![kex::DH_G1_SHA1].into(),
            cipher: vec![cipher::AES_128_CBC].into(),
            mac: vec![mac::HMAC_SHA1].into(),
            ..Preferred::DEFAULT
        })
        .await;
        assert!(login(host(port, "pw"), "", "ready").await.is_empty());
    });
}
