//! SSH shell sessions on a background tokio runtime. The UI talks to them through channels only.

use std::{collections::HashMap, sync::Arc, sync::LazyLock, time::Duration};

use anyhow::{Context as _, bail};
use futures::channel::{mpsc, oneshot};
use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
use russh::{ChannelMsg, Disconnect};
use tokio::sync::mpsc as tokio_mpsc;

use crate::hosts::{Host, reveal};
use crate::tunnel;

pub static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime")
});

/// What the session asks of the UI.
pub enum Note {
    Status(String),
    Output(Vec<u8>),
    /// Dropping the sender means the user cancelled.
    Ask {
        title: String,
        secret: bool,
        reply: oneshot::Sender<String>,
    },
    /// First connection, or a changed key when `known` is set.
    TrustKey {
        address: String,
        key: String,
        known: Option<String>,
        reply: oneshot::Sender<bool>,
    },
    Closed(String),
    /// A yes or no question; dropping the sender means no.
    Confirm {
        text: String,
        reply: oneshot::Sender<bool>,
    },
    /// A forwarding rule started (None), stopped or failed to start.
    Tunnel {
        spec: tunnel::Spec,
        running: bool,
        error: Option<String>,
    },
}

pub enum Input {
    Data(Vec<u8>),
    Resize(u16, u16),
    /// Stop converting the host's encoding while a file transfer runs.
    Binary(bool),
    StartTunnel(tunnel::Spec),
    /// By rule id.
    StopTunnel(String),
}

pub type Notes = mpsc::UnboundedSender<Note>;

pub struct Client {
    address: String,
    known: Option<String>,
    notes: Notes,
    routes: tunnel::Routes,
}

impl client::Handler for Client {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> anyhow::Result<bool> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            bail!("不支持服务器证书");
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        // The key type name differs between libraries; the fingerprint is what matters.
        if self
            .known
            .as_deref()
            .is_some_and(|k| k.split_whitespace().last() == Some(fingerprint.as_str()))
        {
            return Ok(true);
        }
        let (reply, answer) = oneshot::channel();
        let _ = self.notes.unbounded_send(Note::TrustKey {
            address: self.address.clone(),
            key: format!("{} {fingerprint}", key.algorithm()),
            known: self.known.clone(),
            reply,
        });
        Ok(answer.await.unwrap_or(false))
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _: &str,
        connected_port: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> anyhow::Result<()> {
        let route = self
            .routes
            .lock()
            .ok()
            .and_then(|routes| routes.get(&connected_port).cloned());
        // Dropping the reply rejects a port nobody asked for.
        let Some(target) = route else {
            return Ok(());
        };
        // Connecting must not stall the session.
        tokio::spawn(async move {
            let Ok(mut local) = tokio::net::TcpStream::connect(target).await else {
                return;
            };
            reply.accept().await;
            let mut remote = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
        });
        Ok(())
    }
}

async fn ask(notes: &Notes, title: String, secret: bool) -> anyhow::Result<String> {
    let (reply, answer) = oneshot::channel();
    let _ = notes.unbounded_send(Note::Ask {
        title,
        secret,
        reply,
    });
    answer.await.ok().context("已取消")
}

async fn authenticate(
    session: &mut Handle<Client>,
    host: &Host,
    notes: &Notes,
) -> anyhow::Result<()> {
    let user = host.user.clone();
    let mut password = reveal(&host.password);
    if host.auth == "key" {
        let path = expand_home(&host.key_path);
        let mut passphrase = reveal(&host.key_passphrase);
        let key = loop {
            let phrase = (!passphrase.is_empty()).then_some(passphrase.as_str());
            match load_secret_key(&path, phrase) {
                Ok(key) => break key,
                Err(russh::keys::Error::KeyIsEncrypted) => {
                    passphrase = ask(notes, format!("私钥 {path} 的口令"), true).await?;
                    if passphrase.is_empty() {
                        bail!("私钥需要口令");
                    }
                }
                Err(error) => bail!("无法读取私钥 {path}：{error}"),
            }
        };
        let hash = session.best_supported_rsa_hash().await?.flatten();
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        if session.authenticate_publickey(&user, key).await?.success() {
            return Ok(());
        }
        bail!("公钥认证被拒绝");
    }
    if host.auth == "password" {
        if password.is_empty() {
            password = ask(notes, format!("{user}@{} 的密码", host.host), true).await?;
        }
        if session
            .authenticate_password(&user, password.clone())
            .await?
            .success()
        {
            return Ok(());
        }
    }
    let mut response = session
        .authenticate_keyboard_interactive_start(&user, None::<String>)
        .await?;
    let mut saved_used = false;
    for _ in 0..8 {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(()),
            KeyboardInteractiveAuthResponse::Failure { .. } => break,
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let mut answers = Vec::new();
                for prompt in &prompts {
                    if !saved_used
                        && prompts.len() == 1
                        && plain_password_prompt(&prompt.prompt)
                        && !password.is_empty()
                    {
                        answers.push(password.clone());
                        continue;
                    }
                    answers.push(ask(notes, prompt.prompt.clone(), !prompt.echo).await?);
                }
                saved_used = true;
                response = session
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    bail!("认证失败，请检查用户名和密码")
}

/// The defaults, then what old servers and switches still need, least preferred.
fn algorithms() -> russh::Preferred {
    use russh::{Preferred, cipher, kex, mac};
    let mut preferred = Preferred::DEFAULT;
    preferred.kex.to_mut().extend([
        kex::DH_G16_SHA512,
        kex::DH_GEX_SHA1,
        kex::DH_G14_SHA1,
        kex::DH_G1_SHA1,
    ]);
    preferred.cipher.to_mut().extend([
        cipher::AES_256_CBC,
        cipher::AES_192_CBC,
        cipher::AES_128_CBC,
        cipher::TRIPLE_DES_CBC,
    ]);
    preferred
        .mac
        .to_mut()
        .extend([mac::HMAC_SHA1_ETM, mac::HMAC_SHA1]);
    preferred
}

/// The saved password must not be sent to a change-password or one-time-code prompt.
fn plain_password_prompt(prompt: &str) -> bool {
    let p = prompt.to_lowercase();
    p.contains("password")
        && ![
            "new", "retype", "again", "current", "old", "code", "token", "otp",
        ]
        .iter()
        .any(|w| p.contains(w))
}

fn expand_home(path: &str) -> String {
    match path.strip_prefix('~') {
        Some(rest) => format!("{}{rest}", std::env::var("USERPROFILE").unwrap_or_default()),
        None => path.to_string(),
    }
}

pub struct Target {
    /// Jump hosts first, the destination last.
    pub chain: Vec<Host>,
    /// "host:port" to the remembered key.
    pub known: std::collections::BTreeMap<String, String>,
    /// Remote forwards of the destination session.
    pub routes: tunnel::Routes,
}

pub type Sessions = Vec<Arc<Handle<Client>>>;

/// A logged in connection that several shells can use.
pub struct Connection {
    sessions: Sessions,
    routes: tunnel::Routes,
}

impl Connection {
    pub fn sessions(&self) -> &Sessions {
        &self.sessions
    }
}

/// Where the terminals of one session find each other's connection. It closes with the last one.
pub type Shared = Arc<tokio::sync::Mutex<std::sync::Weak<Connection>>>;

/// Runs a command on its own channel of the live connection and returns what it prints.
pub async fn exec(shared: &Shared, command: &str, seconds: u64) -> anyhow::Result<String> {
    // The lock is not held while the command runs.
    let connection = shared.lock().await.upgrade();
    let Some(session) = connection.as_ref().and_then(|c| c.sessions.last()) else {
        bail!("没有连接");
    };
    exec_on(session, command, seconds).await
}

/// The same on a session the caller holds.
pub async fn exec_on(
    session: &Handle<Client>,
    command: &str,
    seconds: u64,
) -> anyhow::Result<String> {
    let run = async {
        let mut channel = session.channel_open_session().await?;
        channel.exec(true, command).await?;
        let mut output = Vec::new();
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => output.extend_from_slice(&data),
                ChannelMsg::Failure => bail!("服务器拒绝执行命令"),
                ChannelMsg::Close => break,
                _ => {}
            }
            if output.len() > 4_000_000 {
                bail!("输出太多");
            }
        }
        anyhow::Ok(String::from_utf8_lossy(&output).into_owned())
    };
    tokio::time::timeout(Duration::from_secs(seconds), run)
        .await
        .map_err(|_| anyhow::anyhow!("命令超时"))?
}

/// The live connection in `shared`, or a new one. True when it is new.
pub async fn join(
    target: &Target,
    shared: &Shared,
    notes: &Notes,
) -> anyhow::Result<(Arc<Connection>, bool)> {
    // Held while logging in, so a second shell waits instead of asking again.
    let mut slot = shared.lock().await;
    if let Some(open) = slot.upgrade()
        && open.sessions.last().is_some_and(|s| !s.is_closed())
    {
        return Ok((open, false));
    }
    let connection = Arc::new(Connection {
        sessions: connect(target, notes).await?,
        routes: target.routes.clone(),
    });
    *slot = Arc::downgrade(&connection);
    Ok((connection, true))
}

/// Connects through the chain. Earlier sessions must stay alive as long as the last one.
pub async fn connect(target: &Target, notes: &Notes) -> anyhow::Result<Sessions> {
    let mut sessions = Sessions::new();
    for host in &target.chain {
        let address = format!("{}:{}", host.host, host.port);
        let _ = notes.unbounded_send(Note::Status(format!("正在连接 {address} …")));
        let keepalive = host.keep_alive_seconds;
        let mut config = client::Config::default();
        config.keepalive_interval = (keepalive > 0).then(|| Duration::from_secs(keepalive));
        config.nodelay = true;
        config.preferred = algorithms();
        let config = Arc::new(config);
        let handler = Client {
            known: target.known.get(&address).cloned(),
            address: address.clone(),
            notes: notes.clone(),
            routes: target.routes.clone(),
        };
        // Only the network part is timed: the key prompt may wait for the user.
        let stream = tokio::time::timeout(Duration::from_secs(15), async {
            anyhow::Ok(match sessions.last() {
                Some(jump) => {
                    let channel = jump
                        .channel_open_direct_tcpip(
                            host.host.clone(),
                            host.port.into(),
                            "127.0.0.1",
                            0,
                        )
                        .await?;
                    Box::new(channel.into_stream()) as Box<dyn Stream>
                }
                None => Box::new(crate::proxy::open(host).await?),
            })
        })
        .await
        .map_err(|_| anyhow::anyhow!("连接 {address} 超时"))??;
        let mut session = client::connect_stream(config, stream, handler).await?;
        authenticate(&mut session, host, notes).await?;
        sessions.push(Arc::new(session));
    }
    Ok(sessions)
}

pub trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

async fn shell(
    target: Target,
    shared: Shared,
    size: (u16, u16),
    notes: &Notes,
    input: &mut tokio_mpsc::UnboundedReceiver<Input>,
) -> anyhow::Result<()> {
    let mut size = size;
    let joining = join(&target, &shared, notes);
    tokio::pin!(joining);
    let (connection, fresh) = loop {
        tokio::select! {
            joined = &mut joining => break joined?,
            message = input.recv() => match message {
                Some(Input::Resize(cols, lines)) => size = (cols, lines),
                Some(_) => {}
                // The terminal gave up waiting.
                None => return Ok(()),
            },
        }
    };
    let (Some(session), Some(host)) = (connection.sessions.last(), target.chain.last()) else {
        bail!("没有主机");
    };
    let channel = session.channel_open_session().await?;
    let (mut reader, writer) = channel.split();
    writer
        .request_pty(
            false,
            "xterm-256color",
            size.0.into(),
            size.1.into(),
            0,
            0,
            &[],
        )
        .await?;
    writer.request_shell(false).await?;
    let encoding = encoding_rs::Encoding::for_label(host.encoding.as_bytes())
        .filter(|e| *e != encoding_rs::UTF_8);
    let mut decoder = encoding.map(|e| e.new_decoder_without_bom_handling());
    let mut binary = false;
    if !host.startup_command.is_empty() {
        let line = format!("{}\r", host.startup_command);
        writer
            .data_bytes(encode(encoding, line.into_bytes()))
            .await?;
    }
    let _ = notes.unbounded_send(Note::Status(String::new()));
    let mut tunnels = HashMap::new();
    let (started, mut starts) = tokio_mpsc::unbounded_channel();
    let start = |spec: tunnel::Spec| {
        let (session, routes, started) =
            (session.clone(), connection.routes.clone(), started.clone());
        tokio::spawn(async move {
            let result = tunnel::start(session, routes, spec.clone()).await;
            // Fails only after the shell has ended, which drops the forward.
            let _ = started.send((spec, result));
        });
    };
    tunnel::specs(host)
        .into_iter()
        // The first shell of a connection has already started them.
        .filter(|spec| fresh && spec.auto_start)
        .for_each(&start);
    let mut lost = false;
    loop {
        tokio::select! {
            Some((spec, result)) = starts.recv() => {
                let error = match result {
                    Ok(running) => {
                        tunnels.insert(spec.id.clone(), running);
                        None
                    }
                    Err(error) => Some(format!("{error:#}")),
                };
                let running = tunnels.contains_key(&spec.id);
                let _ = notes.unbounded_send(Note::Tunnel { spec, running, error });
            }
            message = reader.wait() => match message {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    let bytes = match &mut decoder {
                        Some(decoder) if !binary => decode(decoder, &data),
                        _ => data.to_vec(),
                    };
                    if notes.unbounded_send(Note::Output(bytes)).is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::Close) => break,
                // The channel ended without the server closing it: the link broke.
                None => {
                    lost = true;
                    break;
                }
                _ => {}
            },
            message = input.recv() => match message {
                Some(Input::Data(bytes)) => {
                    let encoding = encoding.filter(|_| !binary);
                    writer.data_bytes(encode(encoding, bytes)).await?;
                }
                Some(Input::Binary(on)) => binary = on,
                Some(Input::Resize(cols, lines)) => {
                    writer.window_change(cols.into(), lines.into(), 0, 0).await?;
                }
                Some(Input::StartTunnel(spec)) => {
                    if !tunnels.contains_key(&spec.id) {
                        start(spec);
                    }
                }
                Some(Input::StopTunnel(id)) => {
                    tunnels.remove(&id);
                    let spec = tunnel::Spec { id, ..Default::default() };
                    let _ = notes.unbounded_send(Note::Tunnel { spec, running: false, error: None });
                }
                // The view is gone.
                None => break,
            },
        }
    }
    drop(tunnels);
    if let Some(last) = Arc::into_inner(connection)
        && let Some(session) = last.sessions.last()
    {
        let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
    }
    anyhow::ensure!(!lost, "连接已断开");
    Ok(())
}

pub fn decode(decoder: &mut encoding_rs::Decoder, data: &[u8]) -> Vec<u8> {
    let size = decoder.max_utf8_buffer_length(data.len()).unwrap_or(0);
    let mut text = String::with_capacity(size);
    let _ = decoder.decode_to_string(data, &mut text, false);
    text.into_bytes()
}

pub fn encode(encoding: Option<&'static encoding_rs::Encoding>, bytes: Vec<u8>) -> Vec<u8> {
    let Some(encoding) = encoding else {
        return bytes;
    };
    match String::from_utf8(bytes) {
        Ok(text) => encoding.encode(&text).0.into_owned(),
        Err(error) => error.into_bytes(),
    }
}

/// Runs a shell until it closes; drop the returned sender to end it.
pub fn open(
    target: Target,
    shared: Shared,
    size: (u16, u16),
    notes: Notes,
) -> tokio_mpsc::UnboundedSender<Input> {
    let (sender, mut input) = tokio_mpsc::unbounded_channel();
    RUNTIME.spawn(async move {
        let message = match shell(target, shared, size, &notes, &mut input).await {
            Ok(()) => "连接已关闭".to_string(),
            Err(error) => format!("{error:#}"),
        };
        let _ = notes.unbounded_send(Note::Closed(message));
    });
    sender
}

#[cfg(test)]
#[path = "ssh_test.rs"]
pub mod tests;
