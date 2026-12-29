//! Telnet and serial sessions. They speak the same notes and inputs as SSH.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc as tokio_mpsc;

use crate::hosts::{Host, reveal};
use crate::ssh::{Input, Note, Notes, RUNTIME, decode, encode};

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

#[derive(Default)]
enum State {
    #[default]
    Data,
    Command,
    Verb(u8),
    Sub,
    SubCommand,
}

/// The option negotiation of RFC 854, apart from the socket.
#[derive(Default)]
struct Telnet {
    state: State,
    sub: Vec<u8>,
    /// Options enabled on our side and on theirs.
    local: std::collections::HashSet<u8>,
    remote: std::collections::HashSet<u8>,
    size: (u16, u16),
}

impl Telnet {
    /// Splits received bytes into text for the screen and replies for the server.
    fn feed(&mut self, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut text, mut reply) = (Vec::new(), Vec::new());
        for &b in data {
            self.state = match std::mem::take(&mut self.state) {
                State::Data if b == IAC => State::Command,
                State::Data => {
                    text.push(b);
                    State::Data
                }
                State::Command => match b {
                    IAC => {
                        text.push(IAC);
                        State::Data
                    }
                    DO | DONT | WILL | WONT => State::Verb(b),
                    SB => {
                        self.sub.clear();
                        State::Sub
                    }
                    _ => State::Data,
                },
                State::Verb(verb) => {
                    self.negotiate(verb, b, &mut reply);
                    State::Data
                }
                State::Sub if b == IAC => State::SubCommand,
                State::Sub => {
                    self.sub.push(b);
                    State::Sub
                }
                State::SubCommand if b == SE => {
                    // Asked for the terminal type (SEND = 1): answer IS (0).
                    if self.sub.starts_with(&[TTYPE, 1]) {
                        reply.extend([IAC, SB, TTYPE, 0]);
                        reply.extend(b"XTERM-256COLOR");
                        reply.extend([IAC, SE]);
                    }
                    State::Data
                }
                State::SubCommand => {
                    self.sub.push(b);
                    State::Sub
                }
            };
        }
        (text, reply)
    }

    /// Answers only requests that change an option, so repeating hosts don't loop.
    fn negotiate(&mut self, verb: u8, option: u8, reply: &mut Vec<u8>) {
        match verb {
            DO if matches!(option, TTYPE | SGA | NAWS) => {
                if self.local.insert(option) {
                    reply.extend([IAC, WILL, option]);
                    if option == NAWS {
                        reply.extend(self.window());
                    }
                }
            }
            DO => reply.extend([IAC, WONT, option]),
            DONT if self.local.remove(&option) => reply.extend([IAC, WONT, option]),
            WILL if matches!(option, ECHO | SGA) => {
                if self.remote.insert(option) {
                    reply.extend([IAC, DO, option]);
                }
            }
            WILL => reply.extend([IAC, DONT, option]),
            WONT if self.remote.remove(&option) => reply.extend([IAC, DONT, option]),
            _ => {}
        }
    }

    fn window(&self) -> Vec<u8> {
        let mut out = vec![IAC, SB, NAWS];
        for value in [self.size.0, self.size.1] {
            out.extend(escape(&value.to_be_bytes()));
        }
        out.extend([IAC, SE]);
        out
    }

    fn resize(&mut self, size: (u16, u16)) -> Vec<u8> {
        self.size = size;
        if self.local.contains(&NAWS) {
            self.window()
        } else {
            Vec::new()
        }
    }
}

/// IAC in the data is doubled.
fn escape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        }
    }
    out
}

/// Answers the login prompts once each.
struct Login {
    user: Option<String>,
    password: Option<String>,
    recent: String,
}

impl Login {
    fn answer(&mut self, text: &[u8]) -> Option<String> {
        // Nothing to answer with, or already answered.
        self.password.as_ref()?;
        self.recent.push_str(&String::from_utf8_lossy(text));
        let extra = self.recent.chars().count().saturating_sub(200);
        self.recent = self.recent.chars().skip(extra).collect();
        let tail = self.recent.trim_end().to_lowercase();
        let user_prompt = ["login:", "username:", "user:"]
            .iter()
            .any(|p| tail.ends_with(p));
        let answer = if user_prompt {
            self.user.take()
        } else if tail.ends_with("password:") {
            self.password.take()
        } else {
            None
        };
        if answer.is_some() {
            self.recent.clear();
        }
        answer
    }
}

fn encoding_of(host: &Host) -> Option<&'static encoding_rs::Encoding> {
    encoding_rs::Encoding::for_label(host.encoding.as_bytes()).filter(|e| *e != encoding_rs::UTF_8)
}

/// Drop the returned sender to disconnect.
pub fn open(host: Host, size: (u16, u16), notes: Notes) -> tokio_mpsc::UnboundedSender<Input> {
    let (sender, input) = tokio_mpsc::unbounded_channel();
    RUNTIME.spawn(async move {
        let result = if host.protocol == "serial" {
            let notes = notes.clone();
            tokio::task::spawn_blocking(move || serial(&host, input, &notes))
                .await
                .unwrap_or_else(|e| Err(anyhow!(e)))
        } else {
            telnet(&host, size, input, &notes).await
        };
        let message = match result {
            Ok(()) => "连接已关闭".to_string(),
            Err(error) => format!("{error:#}"),
        };
        let _ = notes.unbounded_send(Note::Closed(message));
    });
    sender
}

async fn telnet(
    host: &Host,
    size: (u16, u16),
    mut input: tokio_mpsc::UnboundedReceiver<Input>,
    notes: &Notes,
) -> anyhow::Result<()> {
    let address = format!("{}:{}", host.host, host.port);
    let _ = notes.unbounded_send(Note::Status(format!("正在连接 {address} …")));
    let connect = tokio::net::TcpStream::connect((host.host.as_str(), host.port));
    let mut stream = tokio::time::timeout(Duration::from_secs(15), connect)
        .await
        .with_context(|| format!("连接 {address} 超时"))?
        .with_context(|| format!("连不上 {address}"))?;
    stream.set_nodelay(true)?;
    let _ = notes.unbounded_send(Note::Status(String::new()));
    let encoding = encoding_of(host);
    let mut decoder = encoding.map(|e| e.new_decoder_without_bom_handling());
    let mut protocol = Telnet {
        size,
        ..Default::default()
    };
    let password = reveal(&host.password);
    let mut login = Login {
        user: (!host.user.is_empty()).then(|| host.user.clone()),
        password: (!password.is_empty()).then_some(password),
        recent: String::new(),
    };
    let (mut reader, mut writer) = stream.split();
    let mut binary = false;
    let mut buffer = vec![0; 16 * 1024];
    loop {
        tokio::select! {
            read = reader.read(&mut buffer) => {
                let n = read?;
                if n == 0 {
                    return Ok(());
                }
                let (text, reply) = protocol.feed(&buffer[..n]);
                writer.write_all(&reply).await?;
                if let Some(answer) = login.answer(&text) {
                    let line = encode(encoding, format!("{answer}\r").into_bytes());
                    writer.write_all(&escape(&line)).await?;
                }
                if !text.is_empty() {
                    let text = match &mut decoder {
                        Some(decoder) if !binary => decode(decoder, &text),
                        _ => text,
                    };
                    if notes.unbounded_send(Note::Output(text)).is_err() {
                        return Ok(());
                    }
                }
            }
            message = input.recv() => match message {
                Some(Input::Data(bytes)) => {
                    let encoding = encoding.filter(|_| !binary);
                    writer.write_all(&escape(&encode(encoding, bytes))).await?;
                }
                Some(Input::Resize(cols, lines)) => {
                    writer.write_all(&protocol.resize((cols, lines))).await?;
                }
                Some(Input::Binary(on)) => binary = on,
                Some(_) => {}
                // The view is gone.
                None => return Ok(()),
            },
        }
    }
}

/// Mark and space parity and 1.5 stop bits, which the serial library cannot set.
fn uncommon_framing(
    port: &serialport::COMPort,
    parity: &str,
    stop_bits: &str,
) -> windows::core::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Devices::Communication::{
        DCB, GetCommState, MARKPARITY, ONE5STOPBITS, SPACEPARITY, SetCommState,
    };
    use windows::Win32::Foundation::HANDLE;

    let parity = match parity {
        "mark" => Some(MARKPARITY),
        "space" => Some(SPACEPARITY),
        _ => None,
    };
    if parity.is_none() && stop_bits != "1.5" {
        return Ok(());
    }
    let handle = HANDLE(port.as_raw_handle());
    let mut dcb = DCB {
        DCBlength: size_of::<DCB>() as u32,
        ..Default::default()
    };
    // SAFETY: the handle is the open port's and `dcb` outlives both calls.
    unsafe {
        GetCommState(handle, &mut dcb)?;
        if let Some(parity) = parity {
            dcb.Parity = parity;
            dcb._bitfield |= 0b10; // fParity
        }
        if stop_bits == "1.5" {
            dcb.StopBits = ONE5STOPBITS;
        }
        SetCommState(handle, &dcb)
    }
}

fn serial(
    host: &Host,
    mut input: tokio_mpsc::UnboundedReceiver<Input>,
    notes: &Notes,
) -> anyhow::Result<()> {
    use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};
    let port = serialport::new(&host.serial_port, host.baud_rate)
        .data_bits(match host.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        })
        .parity(match host.parity.as_str() {
            "odd" => Parity::Odd,
            "even" => Parity::Even,
            _ => Parity::None,
        })
        .stop_bits(match host.stop_bits.as_str() {
            "2" => StopBits::Two,
            _ => StopBits::One,
        })
        .flow_control(match host.flow_control.as_str() {
            "rtscts" => FlowControl::Hardware,
            "xonxoff" => FlowControl::Software,
            _ => FlowControl::None,
        })
        .timeout(Duration::from_millis(100))
        .open_native();
    let mut port = port.with_context(|| format!("打不开串口 {}", host.serial_port))?;
    uncommon_framing(&port, &host.parity, &host.stop_bits)
        .with_context(|| format!("串口 {} 不支持这组校验/停止位", host.serial_port))?;
    // Some boards only talk once these are raised; a port without them still works.
    let _ = port.write_data_terminal_ready(true);
    let mut writer = port.try_clone()?;
    let _ = notes.unbounded_send(Note::Status(String::new()));
    let encoding = encoding_of(host);
    let closed = Arc::new(AtomicBool::new(false));
    let stop = closed.clone();
    let binary = Arc::new(AtomicBool::new(false));
    let raw = binary.clone();
    let writing = std::thread::spawn(move || {
        while let Some(message) = input.blocking_recv() {
            match message {
                Input::Data(bytes) => {
                    let encoding = encoding.filter(|_| !raw.load(Ordering::Relaxed));
                    if writer.write_all(&encode(encoding, bytes)).is_err() {
                        break;
                    }
                }
                Input::Binary(on) => raw.store(on, Ordering::Relaxed),
                _ => {}
            }
        }
        stop.store(true, Ordering::Relaxed);
    });
    let mut decoder = encoding.map(|e| e.new_decoder_without_bom_handling());
    let mut buffer = [0; 4096];
    while !closed.load(Ordering::Relaxed) {
        match port.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                let text = match &mut decoder {
                    Some(decoder) if !binary.load(Ordering::Relaxed) => {
                        decode(decoder, &buffer[..n])
                    }
                    _ => buffer[..n].to_vec(),
                };
                if notes.unbounded_send(Note::Output(text)).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e).context("串口读取失败"),
        }
    }
    // The writer ends by itself when the view drops its sender.
    drop(writing);
    Ok(())
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::*;

    #[test]
    fn negotiates_options_once() {
        let mut telnet = Telnet {
            size: (80, 24),
            ..Default::default()
        };
        let (text, reply) = telnet.feed(&[b'a', IAC, DO, NAWS, IAC, IAC, IAC, WILL]);
        assert_eq!(text, [b'a', IAC]);
        assert_eq!(
            reply,
            [IAC, WILL, NAWS, IAC, SB, NAWS, 0, 80, 0, 24, IAC, SE]
        );
        // The command continues in the next packet; a repeated DO is ignored.
        let (_, reply) = telnet.feed(&[ECHO, IAC, DO, NAWS]);
        assert_eq!(reply, [IAC, DO, ECHO]);
    }

    #[test]
    fn logs_in_to_a_server() {
        let (sent, received) = std::sync::mpsc::channel();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            for prompt in ["login: ", "Password: "] {
                peer.write_all(prompt.as_bytes()).expect("prompt");
                let mut line = [0; 64];
                let n = peer.read(&mut line).expect("answer");
                let _ = sent.send(String::from_utf8_lossy(&line[..n]).into_owned());
            }
        });
        let host = Host {
            protocol: "telnet".into(),
            host: "127.0.0.1".into(),
            port,
            user: "someone".into(),
            password: crate::hosts::protect("secret"),
            ..Default::default()
        };
        let (notes, mut updates) = futures::channel::mpsc::unbounded();
        let _input = open(host, (80, 24), notes);
        let closed = futures::executor::block_on(async {
            while let Some(note) = updates.next().await {
                if let Note::Closed(message) = note {
                    return Some(message);
                }
            }
            None
        });
        assert!(closed.is_some());
        let answers: Vec<String> = received.try_iter().collect();
        assert_eq!(answers, ["someone\r", "secret\r"]);
    }
}
