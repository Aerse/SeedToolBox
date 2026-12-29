//! Port forwarding over an established SSH session: local (-L), remote (-R) and SOCKS (-D).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, bail};
use russh::client::Handle;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use crate::hosts::Host;
use crate::ssh::Client;

/// One rule, in the same JSON shape as the C# version.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Spec {
    pub id: String,
    pub name: String,
    /// "L", "R" or "D".
    pub kind: String,
    pub bind_host: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
    pub auto_start: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: "L".into(),
            bind_host: "127.0.0.1".into(),
            bind_port: 8080,
            target_host: "127.0.0.1".into(),
            target_port: 80,
            auto_start: false,
        }
    }
}

impl Spec {
    pub fn describe(&self) -> String {
        let bind = format!("{}:{}", self.bind_host, self.bind_port);
        let target = format!("{}:{}", self.target_host, self.target_port);
        match self.kind.as_str() {
            "R" => format!("远程 {bind} → 本机 {target}"),
            "D" => format!("SOCKS 代理 {bind}"),
            _ => format!("本机 {bind} → 远程 {target}"),
        }
    }
}

pub fn specs(host: &Host) -> Vec<Spec> {
    host.extra
        .get("Tunnels")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// The host editor's form of the rules: one per line,
/// `L 127.0.0.1:8080 localhost:80 自动 #名称` (D has no target).
pub fn to_lines(specs: &[Spec]) -> String {
    let line = |s: &Spec| {
        let mut line = format!("{} {}:{}", s.kind, s.bind_host, s.bind_port);
        if s.kind != "D" {
            line += &format!(" {}:{}", s.target_host, s.target_port);
        }
        if s.auto_start {
            line += " 自动";
        }
        if !s.name.is_empty() {
            line += &format!(" #{}", s.name);
        }
        line
    };
    specs.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// Reads [`to_lines`] back. A rule listening where an old one did keeps its id;
/// the others have an empty one. The error is the first bad line.
pub fn parse_lines(text: &str, old: &[Spec]) -> Result<Vec<Spec>, String> {
    let address = |text: &str| {
        let (host, port) = text.rsplit_once(':')?;
        let port = port.parse::<u16>().ok().filter(|p| *p > 0)?;
        (!host.is_empty()).then(|| (host.to_string(), port))
    };
    let parse = |line: &str| {
        let (rule, name) = line.split_once(" #").unwrap_or((line, ""));
        let mut words: Vec<&str> = rule.split_whitespace().collect();
        let auto_start = words.last() == Some(&"自动");
        if auto_start {
            words.pop();
        }
        let kind = words.first()?.to_uppercase();
        let expected = match kind.as_str() {
            "L" | "R" => 3,
            "D" => 2,
            _ => return None,
        };
        if words.len() != expected {
            return None;
        }
        let (bind_host, bind_port) = address(words[1])?;
        let mut spec = Spec {
            id: String::new(),
            name: name.trim().to_string(),
            kind,
            bind_host,
            bind_port,
            auto_start,
            ..Spec::default()
        };
        if expected == 3 {
            (spec.target_host, spec.target_port) = address(words[2])?;
        }
        let same = old.iter().find(|o| {
            o.kind == spec.kind && o.bind_host == spec.bind_host && o.bind_port == spec.bind_port
        });
        if let Some(same) = same {
            spec.id = same.id.clone();
            if spec.kind == "D" {
                spec.target_host = same.target_host.clone();
                spec.target_port = same.target_port;
            }
        }
        Some(spec)
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| parse(l).ok_or_else(|| l.to_string()))
        .collect()
}

/// Server port of each remote forward to where its connections go.
pub type Routes = Arc<Mutex<HashMap<u32, (String, u16)>>>;

fn routes_lock(routes: &Routes) -> std::sync::MutexGuard<'_, HashMap<u32, (String, u16)>> {
    routes
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A started rule. Dropping it stops listening.
pub enum Running {
    /// The listener task; its connections end with it.
    Listening(JoinHandle<()>),
    Remote {
        session: Arc<Handle<Client>>,
        routes: Routes,
        address: String,
        port: u32,
    },
}

impl Drop for Running {
    fn drop(&mut self) {
        match self {
            Self::Listening(task) => task.abort(),
            Self::Remote {
                session,
                routes,
                address,
                port,
            } => {
                routes_lock(routes).remove(port);
                let (session, address, port) = (session.clone(), address.clone(), *port);
                crate::ssh::RUNTIME.spawn(async move {
                    // Fails when the session is already gone, which also ends the forward.
                    let _ = session.cancel_tcpip_forward(address, port).await;
                });
            }
        }
    }
}

pub async fn start(
    session: Arc<Handle<Client>>,
    routes: Routes,
    spec: Spec,
) -> anyhow::Result<Running> {
    if spec.kind == "R" {
        let asked = u32::from(spec.bind_port);
        // The route is in place before the server can open a connection.
        routes_lock(&routes).insert(asked, (spec.target_host.clone(), spec.target_port));
        if let Err(error) = session.tcpip_forward(spec.bind_host.clone(), asked).await {
            routes_lock(&routes).remove(&asked);
            return Err(error).context("服务器拒绝了远程转发");
        }
        return Ok(Running::Remote {
            session,
            routes,
            address: spec.bind_host,
            port: asked,
        });
    }
    let listener = TcpListener::bind((spec.bind_host.as_str(), spec.bind_port))
        .await
        .with_context(|| format!("无法监听 {}:{}", spec.bind_host, spec.bind_port))?;
    Ok(Running::Listening(tokio::spawn(async move {
        let mut connections = JoinSet::new();
        while let Ok((stream, from)) = listener.accept().await {
            while connections.try_join_next().is_some() {}
            let (session, spec) = (session.clone(), spec.clone());
            connections.spawn(async move {
                // A failed connection just closes, as with OpenSSH.
                let _ = serve(session, spec, stream, from).await;
            });
        }
    })))
}

async fn serve(
    session: Arc<Handle<Client>>,
    spec: Spec,
    mut stream: TcpStream,
    from: std::net::SocketAddr,
) -> anyhow::Result<()> {
    let socks = if spec.kind == "D" {
        Some(socks_request(&mut stream).await?)
    } else {
        None
    };
    let (host, port) = match &socks {
        Some(request) => (request.host.clone(), request.port),
        None => (spec.target_host, spec.target_port),
    };
    let channel = session
        .channel_open_direct_tcpip(host, port.into(), from.ip().to_string(), from.port().into())
        .await;
    if let Some(request) = socks {
        let reply: &[u8] = match (request.version, channel.is_ok()) {
            (5, true) => &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
            (5, false) => &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0],
            (_, true) => &[0, 90, 0, 0, 0, 0, 0, 0],
            (_, false) => &[0, 91, 0, 0, 0, 0, 0, 0],
        };
        stream.write_all(reply).await?;
    }
    let mut remote = channel?.into_stream();
    tokio::io::copy_bidirectional(&mut stream, &mut remote).await?;
    Ok(())
}

struct SocksRequest {
    version: u8,
    host: String,
    port: u16,
}

async fn text_until_nul(stream: &mut TcpStream) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    loop {
        match stream.read_u8().await? {
            0 => return Ok(String::from_utf8(bytes)?),
            _ if bytes.len() >= 255 => bail!("SOCKS 字段过长"),
            byte => bytes.push(byte),
        }
    }
}

async fn socks_name(stream: &mut TcpStream) -> anyhow::Result<String> {
    let mut name = vec![0; usize::from(stream.read_u8().await?)];
    stream.read_exact(&mut name).await?;
    Ok(String::from_utf8(name)?)
}

/// Reads a CONNECT request, SOCKS5 without authentication or SOCKS4/4a.
async fn socks_request(stream: &mut TcpStream) -> anyhow::Result<SocksRequest> {
    let version = stream.read_u8().await?;
    if version == 4 {
        let command = stream.read_u8().await?;
        let port = stream.read_u16().await?;
        let mut ip = [0; 4];
        stream.read_exact(&mut ip).await?;
        text_until_nul(stream).await?;
        // 0.0.0.x means the name follows (4a).
        let host = if ip[..3] == [0, 0, 0] && ip[3] != 0 {
            text_until_nul(stream).await?
        } else {
            Ipv4Addr::from(ip).to_string()
        };
        if command != 1 {
            bail!("只支持 CONNECT");
        }
        return Ok(SocksRequest {
            version,
            host,
            port,
        });
    }
    if version != 5 {
        bail!("不是 SOCKS 请求");
    }
    let mut methods = vec![0; usize::from(stream.read_u8().await?)];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        stream.write_all(&[5, 0xff]).await?;
        bail!("客户端要求认证");
    }
    stream.write_all(&[5, 0]).await?;
    let mut head = [0; 4];
    stream.read_exact(&mut head).await?;
    let host = match head[3] {
        1 => {
            let mut ip = [0; 4];
            stream.read_exact(&mut ip).await?;
            IpAddr::from(ip).to_string()
        }
        3 => socks_name(stream).await?,
        4 => {
            let mut ip = [0; 16];
            stream.read_exact(&mut ip).await?;
            Ipv6Addr::from(ip).to_string()
        }
        _ => bail!("地址类型不支持"),
    };
    let port = stream.read_u16().await?;
    if head[1] != 1 {
        stream.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        bail!("只支持 CONNECT");
    }
    Ok(SocksRequest {
        version,
        host,
        port,
    })
}

#[cfg(test)]
mod line_tests {
    #[test]
    fn round_trip_keeps_ids() {
        let text =
            "L 127.0.0.1:8080 db:5432 自动 #数据库\nD 127.0.0.1:1080\nR ::1:9000 localhost:80";
        let mut specs = super::parse_lines(text, &[]).unwrap();
        specs[0].id = "a".into();
        assert_eq!(super::to_lines(&specs), text);
        assert_eq!(super::parse_lines(text, &specs).unwrap(), specs);
        assert!(super::parse_lines("L 127.0.0.1:0 a:1", &[]).is_err());
        assert!(super::parse_lines("X 1:1", &[]).is_err());
    }
}
