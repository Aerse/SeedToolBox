//! TCP connection to a host, optionally through a SOCKS4/SOCKS5/HTTP proxy.

use anyhow::{Context as _, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::hosts::{Host, reveal};

pub async fn open(host: &Host) -> anyhow::Result<TcpStream> {
    if host.proxy.is_empty() || host.proxy == "none" {
        let stream = TcpStream::connect((host.host.as_str(), host.port))
            .await
            .with_context(|| format!("无法连接 {}:{}", host.host, host.port))?;
        stream.set_nodelay(true)?;
        return Ok(stream);
    }
    let mut stream = TcpStream::connect((host.proxy_host.as_str(), host.proxy_port))
        .await
        .with_context(|| format!("无法连接代理 {}:{}", host.proxy_host, host.proxy_port))?;
    stream.set_nodelay(true)?;
    let (user, password) = (host.proxy_user.as_str(), reveal(&host.proxy_password));
    match host.proxy.as_str() {
        "socks5" => socks5(&mut stream, &host.host, host.port, user, &password).await?,
        "socks4" => socks4(&mut stream, &host.host, host.port, user).await?,
        "http" => http(&mut stream, &host.host, host.port, user, &password).await?,
        other => bail!("未知代理类型 {other}"),
    }
    Ok(stream)
}

async fn socks5(
    s: &mut TcpStream,
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> anyhow::Result<()> {
    let method = if user.is_empty() { 0 } else { 2 };
    s.write_all(&[5, 1, method]).await?;
    let mut reply = [0; 2];
    s.read_exact(&mut reply).await?;
    if reply != [5, method] {
        bail!("代理不接受该认证方式");
    }
    if method == 2 {
        let mut request = vec![1, u8::try_from(user.len())?];
        request.extend(user.as_bytes());
        request.push(u8::try_from(password.len())?);
        request.extend(password.as_bytes());
        s.write_all(&request).await?;
        s.read_exact(&mut reply).await?;
        if reply[1] != 0 {
            bail!("代理认证失败");
        }
    }
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len())?];
    request.extend(host.as_bytes());
    request.extend(port.to_be_bytes());
    s.write_all(&request).await?;
    let mut head = [0; 4];
    s.read_exact(&mut head).await?;
    if head[1] != 0 {
        bail!("代理连接目标失败（{}）", head[1]);
    }
    let address = match head[3] {
        1 => 4,
        4 => 16,
        _ => usize::from(s.read_u8().await?),
    };
    s.read_exact(&mut vec![0; address + 2]).await?;
    Ok(())
}

async fn socks4(s: &mut TcpStream, host: &str, port: u16, user: &str) -> anyhow::Result<()> {
    let mut request = vec![4, 1];
    request.extend(port.to_be_bytes());
    // SOCKS4a: an impossible address makes the proxy resolve the name that follows.
    request.extend([0, 0, 0, 1]);
    request.extend(user.as_bytes());
    request.push(0);
    request.extend(host.as_bytes());
    request.push(0);
    s.write_all(&request).await?;
    let mut reply = [0; 8];
    s.read_exact(&mut reply).await?;
    if reply[1] != 0x5a {
        bail!("代理连接目标失败");
    }
    Ok(())
}

async fn http(
    s: &mut TcpStream,
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> anyhow::Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut request = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if !user.is_empty() {
        let token = STANDARD.encode(format!("{user}:{password}"));
        request.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    request.push_str("\r\n");
    s.write_all(request.as_bytes()).await?;
    // Byte by byte, so nothing of the SSH banner that follows is swallowed.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await?);
        if head.len() > 8192 {
            bail!("代理响应过长");
        }
    }
    let status = String::from_utf8_lossy(&head);
    if status.split_whitespace().nth(1) != Some("200") {
        bail!("代理拒绝：{}", status.lines().next().unwrap_or(""));
    }
    Ok(())
}
