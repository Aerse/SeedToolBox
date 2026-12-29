//! The HTTP request tester.

use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Method, Url};

const LIMIT: usize = 2 * 1024 * 1024;

pub struct Response {
    pub text: String,
    pub status: String,
    pub failed: bool,
}

struct Request {
    method: Method,
    url: Url,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: String,
}

fn parse(method: &str, url: &str, headers: &str, body: &str) -> Result<Request, String> {
    let url = url.trim();
    let url = Url::parse(url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or("URL 应以 http:// 或 https:// 开头")?;
    let method = method.trim().to_uppercase();
    if method.is_empty() {
        return Err("请输入请求方法".into());
    }
    let method = Method::from_bytes(method.as_bytes()).map_err(|_| "请求方法不正确")?;
    let mut list = Vec::new();
    for line in headers.lines().filter(|l| !l.trim().is_empty()) {
        let bad = || format!("请求头格式不正确：{line}");
        let (name, value) = line.split_once(':').ok_or_else(bad)?;
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| bad())?;
        let value = HeaderValue::from_bytes(value.trim().as_bytes()).map_err(|_| bad())?;
        list.push((name, value));
    }
    if !body.is_empty() && !list.iter().any(|(n, _)| n == CONTENT_TYPE) {
        let kind = if body.trim_start().starts_with(['{', '[']) {
            "application/json; charset=utf-8"
        } else {
            "text/plain; charset=utf-8"
        };
        list.push((CONTENT_TYPE, HeaderValue::from_static(kind)));
    }
    Ok(Request {
        method,
        url,
        headers: list,
        body: body.into(),
    })
}

pub fn decode(bytes: &[u8], content_type: &str) -> String {
    content_type
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case("charset"))
        .and_then(|(_, v)| encoding_rs::Encoding::for_label(v.trim_matches('"').as_bytes()))
        .map_or_else(
            || crate::import::decode(bytes),
            |e| e.decode(bytes).0.into_owned(),
        )
}

fn error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        return "请求超时（60 秒）".into();
    }
    // The outer message only repeats the URL; the cause is at the bottom
    let mut cause: &dyn std::error::Error = &e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    format!("请求失败：{cause}")
}

pub async fn send(
    method: String,
    url: String,
    headers: String,
    body: String,
) -> Result<Response, String> {
    let request = parse(&method, &url, &headers, &body)?;
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(error)?;
    let mut builder = client.request(request.method, request.url);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    if !request.body.is_empty() {
        builder = builder.body(request.body);
    }
    let started = Instant::now();
    let mut response = builder.send().await.map_err(error)?;
    let first = started.elapsed().as_millis();
    let status = response.status();
    let reason = status.canonical_reason().unwrap_or("");
    let version = format!("{:?}", response.version());
    let mut text = format!("{version} {} {reason}\n", status.as_u16());
    for (name, value) in response.headers() {
        text += &format!("{name}: {}\n", String::from_utf8_lossy(value.as_bytes()));
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(error)? {
        data.extend_from_slice(&chunk);
        if data.len() > LIMIT {
            break;
        }
    }
    let cut = data.len() > LIMIT;
    data.truncate(LIMIT);
    text.push('\n');
    text += &decode(&data, &content_type);
    if cut {
        text += "\n（内容超过 2 MB，已截断）";
    }
    let size = if cut {
        "超过 2 MB".into()
    } else {
        crate::hashview::size_text(data.len() as u64)
    };
    Ok(Response {
        text,
        status: format!(
            "{} {reason}  首字节 {first} ms，总计 {} ms，{size}",
            status.as_u16(),
            started.elapsed().as_millis()
        ),
        failed: status.as_u16() >= 400,
    })
}

pub async fn public_ip() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(error)?;
    let response = client
        .get("https://api.ipify.org")
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(error)?;
    Ok(response.text().await.map_err(error)?.trim().to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    #[test]
    fn talks_to_a_local_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut buffer = [0; 1024];
            while !seen.ends_with(b"{\"a\":1}") {
                let n = socket.read(&mut buffer).unwrap();
                assert!(n > 0);
                seen.extend_from_slice(&buffer[..n]);
            }
            socket
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /y\r\nContent-Type: text/plain; charset=gbk\r\n\
                      Content-Length: 4\r\nConnection: close\r\n\r\n\xd6\xd0\xce\xc4",
                )
                .unwrap();
            String::from_utf8(seen).unwrap()
        });
        let send = super::send("post".into(), url, "X-Test: 1".into(), "{\"a\":1}".into());
        let response = crate::ssh::RUNTIME.block_on(send).unwrap();
        let seen = server.join().unwrap().to_lowercase();
        assert!(
            seen.starts_with("post /x ") && seen.contains("x-test: 1"),
            "{seen}"
        );
        assert!(seen.contains("content-type: application/json"), "{seen}");
        assert!(
            response.text.starts_with("HTTP/1.1 302 Found\n"),
            "{}",
            response.text
        );
        assert!(response.text.ends_with("\n\n中文"));
        assert!(!response.failed);
    }

    #[test]
    fn rejects_bad_input() {
        let check = |m: &str, u: &str, h: &str| super::parse(m, u, h, "").err().unwrap();
        assert!(check("GET", "ftp://x", "").contains("http://"));
        assert_eq!(check(" ", "http://x", ""), "请输入请求方法");
        assert!(check("GET", "http://x", "oops").starts_with("请求头格式不正确"));
    }
}
