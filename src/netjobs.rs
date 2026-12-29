//! The long running network actions. Each reports text lines and stops when its task is aborted.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedSender;
use tokio::net::TcpStream;
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};

use crate::netcalc;
use crate::netping::{self, TTL_EXPIRED};

pub enum Out {
    Line(String),
    /// Progress shown next to the buttons
    Status(String),
}

pub type Sink = UnboundedSender<Out>;

fn line(sink: &Sink, text: impl Into<String>) {
    drop(sink.unbounded_send(Out::Line(text.into())));
}

async fn resolve(host: &str) -> Result<IpAddr, String> {
    let host = host.to_string();
    spawn_blocking(move || netping::resolve(&host))
        .await
        .map_err(|e| e.to_string())?
}

async fn echo(target: IpAddr, ttl: u8) -> Result<netping::Reply, u32> {
    spawn_blocking(move || netping::echo(target, ttl, 3000))
        .await
        .unwrap_or(Err(0))
}

pub async fn ping(sink: Sink, host: String, count: u32) {
    line(&sink, format!("Ping {host}："));
    let target = match resolve(&host).await {
        Ok(target) => target,
        Err(error) => return line(&sink, format!("  {error}\n")),
    };
    let mut times: Vec<u32> = Vec::new();
    for i in 0..count {
        if i > 0 {
            sleep(Duration::from_secs(1)).await;
        }
        match echo(target, 128).await {
            Ok(r) if r.status == 0 => {
                times.push(r.ms);
                let ttl = r.ttl.map(|t| format!("  TTL {t}")).unwrap_or_default();
                line(&sink, format!("  来自 {}：时间 {} ms{ttl}", r.from, r.ms));
            }
            Ok(r) => line(&sink, format!("  {}", netping::status_text(r.status))),
            Err(code) => line(&sink, format!("  {}", netping::status_text(code))),
        }
    }
    line(&sink, summary(count, &times));
}

fn summary(sent: u32, times: &[u32]) -> String {
    let lost = sent - times.len() as u32;
    let percent = (lost as f64 * 100. / sent.max(1) as f64).round();
    let mut text = format!(
        "  已发送 {sent}，已接收 {}，丢失 {lost}（{percent}% 丢失）",
        times.len()
    );
    if let (Some(min), Some(max)) = (times.iter().min(), times.iter().max()) {
        let average = (times.iter().sum::<u32>() as f64 / times.len() as f64).round();
        text += &format!("，最短 {min} ms，最长 {max} ms，平均 {average} ms");
    }
    text + "\n"
}

async fn connect(address: SocketAddr, limit: Duration) -> Result<(), String> {
    match timeout(limit, TcpStream::connect(address)).await {
        Err(_) => Err("超时（5 秒）".into()),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            Err("连接被拒绝（端口未开放）".into())
        }
        Ok(Err(e)) => Err(e.to_string()),
    }
}

pub async fn tcp_test(sink: Sink, host: String, port: u16) {
    let ip = match resolve(&host).await {
        Ok(ip) => ip,
        Err(error) => return line(&sink, format!("TCP {host}:{port}  ✗ {error}")),
    };
    let address = SocketAddr::new(ip, port);
    let started = Instant::now();
    let text = match connect(address, Duration::from_secs(5)).await {
        Ok(()) => format!(
            "✓ 可连接，用时 {} ms（{address}）",
            started.elapsed().as_millis()
        ),
        Err(error) => format!("✗ {error}"),
    };
    line(&sink, format!("TCP {host}:{port}  {text}"));
}

/// Name of `ip`, empty when there is none within 1.5 seconds.
async fn reverse(ip: IpAddr) -> String {
    let lookup = spawn_blocking(move || crate::netdns::reverse(ip));
    match timeout(Duration::from_millis(1500), lookup).await {
        Ok(Ok(name)) => name,
        _ => String::new(),
    }
}

pub async fn trace(sink: Sink, host: String) {
    let target = match resolve(&host).await {
        Ok(target) => target,
        Err(error) => return line(&sink, format!("{error}\n")),
    };
    line(&sink, format!("路由追踪 {host} [{target}]，最多 30 跳："));
    for ttl in 1..=30u8 {
        let started = Instant::now();
        let result = echo(target, ttl).await;
        let elapsed = started.elapsed().as_millis() as u32;
        match result {
            Ok(r) if r.status == 0 || r.status == TTL_EXPIRED => {
                // Expired replies carry no usable round trip time
                let ms = if r.status == 0 { r.ms } else { elapsed };
                let name = reverse(r.from).await;
                line(&sink, format!("  {ttl:>2}  {ms:>5} ms  {}  {name}", r.from));
                if r.status == 0 {
                    return line(&sink, "  追踪完成\n");
                }
            }
            Ok(r) => {
                let status = netping::status_text(r.status);
                line(&sink, format!("  {ttl:>2}      *     {status}"));
            }
            Err(code) => {
                let status = netping::status_text(code);
                line(&sink, format!("  {ttl:>2}      *     {status}"));
            }
        }
    }
    line(&sink, "  已达最大跳数\n");
}

pub async fn dns(sink: Sink, name: String, kind: String, server: String) {
    line(&sink, format!("查询 {name}（{kind}）…"));
    let addresses = kind.starts_with('A') && kind != "ANY";
    if addresses && server.is_empty() {
        let started = Instant::now();
        let target = name.clone();
        let found = spawn_blocking(move || {
            (target.as_str(), 0)
                .to_socket_addrs()
                .map(|a| a.map(|a| a.ip()).collect::<Vec<_>>())
        })
        .await;
        match found {
            Ok(Ok(mut list)) => {
                list.dedup();
                let ms = started.elapsed().as_millis();
                line(&sink, format!("  用时 {ms} ms，共 {} 个地址", list.len()));
                for ip in list {
                    let label = if ip.is_ipv4() { "A   " } else { "AAAA" };
                    line(&sink, format!("  {label}  {ip}"));
                }
            }
            Ok(Err(e)) => line(&sink, format!("  解析失败：{e}")),
            Err(e) => line(&sink, format!("  解析失败：{e}")),
        }
    } else {
        let kind = if addresses { "A".to_string() } else { kind };
        match nslookup(&kind, &name, &server).await {
            Ok(text) => line(&sink, text),
            Err(e) => line(&sink, format!("  解析失败：{e}")),
        }
    }
    line(&sink, "");
}

async fn nslookup(kind: &str, name: &str, server: &str) -> Result<String, String> {
    // A leading dash would be read by nslookup as an option
    if name.starts_with('-') || server.starts_with('-') {
        return Err("名称不能以 - 开头".into());
    }
    let mut command = tokio::process::Command::new("nslookup");
    command.arg(format!("-type={kind}")).arg(name);
    if !server.is_empty() {
        command.arg(server);
    }
    command
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(15), command.output())
        .await
        .map_err(|_| "超时（15 秒）".to_string())?
        .map_err(|e| e.to_string())?;
    Ok(answer(
        &crate::netdns::oem(&output.stdout),
        &crate::netdns::oem(&output.stderr),
    ))
}

/// Drops the block naming the server and indents what is left.
fn answer(stdout: &str, stderr: &str) -> String {
    let stdout = stdout.replace('\r', "");
    let body = stdout.split_once("\n\n").map_or(&*stdout, |(_, rest)| rest);
    let lines: Vec<String> = body
        .lines()
        .chain(stderr.lines())
        .filter(|l| !l.trim().is_empty())
        .map(|l| format!("  {l}"))
        .collect();
    if lines.is_empty() {
        "  没有结果".into()
    } else {
        lines.join("\n")
    }
}

pub async fn scan(
    sink: Sink,
    host: String,
    ports: Vec<u16>,
    limit: Duration,
    stop: Arc<AtomicBool>,
) {
    let ip = match resolve(&host).await {
        Ok(ip) => ip,
        Err(error) => return line(&sink, error),
    };
    let total = ports.len();
    line(&sink, format!("扫描 {host} [{ip}] 的 {total} 个端口…"));
    let started = Instant::now();
    let mut results = futures::stream::iter(ports)
        .map(|port| async move {
            let open = connect(SocketAddr::new(ip, port), limit).await.is_ok();
            (port, open)
        })
        .buffer_unordered(64);
    let (mut done, mut open) = (0, Vec::new());
    while let Some((port, is_open)) = results.next().await {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        done += 1;
        if is_open {
            open.push(port);
            line(
                &sink,
                format!("  {port:>5}  开放{}", netcalc::service(port)),
            );
        }
        if done % 16 == 0 || done == total {
            let text = format!("已扫描 {done}/{total}，开放 {}", open.len());
            drop(sink.unbounded_send(Out::Status(text)));
        }
    }
    let status = format!("已扫描 {done}/{total}，开放 {}", open.len());
    drop(sink.unbounded_send(Out::Status(status)));
    open.sort_unstable();
    let list: Vec<String> = open.iter().map(u16::to_string).collect();
    let mut text = format!(
        "{}：扫描 {done} 个端口，开放 {} 个，用时 {:.1} 秒",
        if done < total { "已停止" } else { "完成" },
        open.len(),
        started.elapsed().as_secs_f64()
    );
    if !list.is_empty() {
        text += &format!("：{}", list.join(", "));
    }
    line(&sink, text + "\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(job: impl AsyncFnOnce(Sink)) -> String {
        let (send, receive) = futures::channel::mpsc::unbounded();
        crate::ssh::RUNTIME.block_on(async {
            job(send).await;
            receive
                .filter_map(|o| async move {
                    match o {
                        Out::Line(l) => Some(l),
                        Out::Status(_) => None,
                    }
                })
                .collect::<Vec<_>>()
                .await
                .join("\n")
        })
    }

    #[test]
    fn scan_and_connect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let text = collect(async |s| {
            let stop = Default::default();
            scan(
                s,
                "127.0.0.1".into(),
                vec![port],
                Duration::from_secs(2),
                stop,
            )
            .await
        });
        assert!(text.contains(&format!("{port}  开放")), "{text}");
        assert!(text.contains("扫描 1 个端口，开放 1 个"), "{text}");
        let text = collect(async |s| tcp_test(s, "127.0.0.1".into(), port).await);
        assert!(text.contains("✓ 可连接"), "{text}");
    }

    #[test]
    fn ping_and_trace_loopback() {
        let text = collect(async |s| ping(s, "127.0.0.1".into(), 2).await);
        assert!(
            text.contains("已发送 2，已接收 2，丢失 0（0% 丢失）"),
            "{text}"
        );
        let text = collect(async |s| trace(s, "127.0.0.1".into()).await);
        assert!(text.contains("追踪完成"), "{text}");
    }

    #[test]
    fn nslookup_header_is_dropped() {
        let text = answer("服务器: x\r\nAddress: 1\r\n\r\nexample.com mx = 1\r\n", "");
        assert_eq!(text, "  example.com mx = 1");
        assert_eq!(answer("s\n\n\n", ""), "  没有结果");
    }
}
