//! The few WebDAV calls sync needs. They run on the shared tokio runtime.

use std::net::IpAddr;
use std::time::Duration;

use reqwest::{Method, RequestBuilder, StatusCode, Url, header};

const BAD_LOGIN: &str = "账号或密码不对（坚果云要用「应用密码」，不是登录密码）";

/// A file as downloaded: its content (None if missing) and its strong ETag if the server gave one.
#[derive(Clone, Default)]
pub struct DavFile {
    pub data: Option<Vec<u8>>,
    etag: Option<header::HeaderValue>,
}

#[derive(Clone)]
pub struct Dav {
    http: reqwest::Client,
    /// Ends with "/".
    root: Url,
    user: String,
    password: String,
}

/// Plain http is fine on this machine and the local network without asking.
pub fn is_local(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            IpAddr::V6(ip) => {
                let first = ip.segments()[0];
                ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xff80 == 0xfe80
            }
        };
    }
    let host = host.to_lowercase();
    !host.contains('.')
        || [".local", ".lan", ".home.arpa"]
            .iter()
            .any(|s| host.ends_with(s))
}

pub fn check_url(url: &str, allow_http: bool) -> Result<Url, String> {
    let parsed = Url::parse(url.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or("服务器地址要以 https:// 开头，例如 https://dav.jianguoyun.com/dav/")?;
    if parsed.scheme() == "http" && !allow_http && !is_local(&parsed) {
        return Err(
            "http:// 地址会明文发送账号密码，请改用 https://（或在设置里重新填写地址并确认使用 http）"
                .into(),
        );
    }
    Ok(parsed)
}

impl Dav {
    pub fn new(url: &str, folder: &str, user: &str, password: &str) -> Result<Self, String> {
        let folder = folder.trim().trim_matches('/');
        let mut root = url.trim().trim_end_matches('/').to_string() + "/";
        if !folder.is_empty() {
            root = root + folder + "/";
        }
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent("SeedToolBox")
                .timeout(Duration::from_secs(60))
                .build()
                .map_err(describe)?,
            root: Url::parse(&root).map_err(|e| format!("服务器地址不对：{e}"))?,
            user: user.into(),
            password: password.into(),
        })
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        self.root
            .join(path)
            .map_err(|e| format!("服务器地址不对：{e}"))
    }

    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        self.http
            .request(method, url)
            .basic_auth(&self.user, Some(&self.password))
    }

    pub async fn get(&self, path: &str) -> Result<DavFile, String> {
        let response = self
            .request(Method::GET, self.url(path)?)
            .send()
            .await
            .map_err(describe)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(DavFile::default());
        }
        check(response.status())?;
        // A weak tag can't be used with If-Match; compare the content instead.
        let etag = response
            .headers()
            .get(header::ETAG)
            .filter(|t| !t.as_bytes().starts_with(b"W/"))
            .cloned();
        let data = response.bytes().await.map_err(describe)?.to_vec();
        Ok(DavFile {
            data: Some(data),
            etag,
        })
    }

    pub async fn put(&self, path: &str, data: Vec<u8>) -> Result<(), String> {
        let response = self
            .request(Method::PUT, self.url(path)?)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(data)
            .send()
            .await
            .map_err(describe)?;
        check(response.status())
    }

    /// Writes only if nobody changed the file since `read`; false means download and merge again.
    pub async fn put_if_unchanged(
        &self,
        path: &str,
        data: Vec<u8>,
        read: &DavFile,
    ) -> Result<bool, String> {
        if read.etag.is_none() && read.data.is_some() && self.get(path).await?.data != read.data {
            return Ok(false);
        }
        let mut request = self
            .request(Method::PUT, self.url(path)?)
            .header(header::CONTENT_TYPE, "application/octet-stream");
        if let Some(etag) = &read.etag {
            request = request.header(header::IF_MATCH, etag);
        } else if read.data.is_none() {
            request = request.header(header::IF_NONE_MATCH, "*");
        }
        let response = request.body(data).send().await.map_err(describe)?;
        if response.status() == StatusCode::PRECONDITION_FAILED {
            return Ok(false);
        }
        check(response.status())?;
        Ok(true)
    }

    pub async fn delete(&self, path: &str) -> Result<(), String> {
        let response = self
            .request(Method::DELETE, self.url(path)?)
            .send()
            .await
            .map_err(describe)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        check(response.status())
    }

    /// Creates the folder (relative to the root, "" for the root) and its parents.
    pub async fn ensure_folder(&self, path: &str) -> Result<(), String> {
        let target = self.url(path)?;
        let mut current = target.clone();
        current.set_path("/");
        let mkcol = Method::from_bytes(b"MKCOL").expect("valid method");
        for part in target.path().split('/').filter(|p| !p.is_empty()) {
            current.set_path(&format!("{}{part}/", current.path()));
            let response = self
                .request(mkcol.clone(), current.clone())
                .send()
                .await
                .map_err(describe)?;
            // Parents the account can't create are fine; the next level decides.
            if response.status() == StatusCode::UNAUTHORIZED {
                return Err(BAD_LOGIN.into());
            }
        }
        Ok(())
    }
}

fn describe(e: reqwest::Error) -> String {
    if e.is_timeout() {
        return "连接超时".into();
    }
    let mut source: &dyn std::error::Error = &e;
    while let Some(next) = source.source() {
        source = next;
    }
    source.to_string()
}

fn check(status: StatusCode) -> Result<(), String> {
    if status.is_success() {
        return Ok(());
    }
    Err(match status.as_u16() {
        401 => BAD_LOGIN.into(),
        403 => "服务器拒绝访问（403），检查文件夹权限".into(),
        409 => "上级文件夹不存在（409）".into(),
        507 => "网盘空间不足".into(),
        429 | 503 => "请求太频繁，服务器暂时拒绝，稍后再试".into(),
        code => format!(
            "服务器返回 {code} {}",
            status.canonical_reason().unwrap_or_default()
        ),
    })
}
