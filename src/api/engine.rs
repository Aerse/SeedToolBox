//! Fills in a request, sends it, and runs its scripts around that.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest_cookie_store::{CookieStore, CookieStoreMutex};

use super::model::{Auth, Body, Folder, Options, Request, active, new_id};
use super::script::{Host, Info, TestResult};
use super::url;
use super::vars::Variables;

const MAX_BODY: usize = 50 * 1024 * 1024;

/// Cookies are kept for the whole run of the program and shared by all requests.
static JAR: LazyLock<Arc<CookieStoreMutex>> =
    LazyLock::new(|| Arc::new(CookieStoreMutex::new(CookieStore::default())));
type Clients = Mutex<HashMap<(bool, bool, String), reqwest::Client>>;
static CLIENTS: LazyLock<Clients> = LazyLock::new(Default::default);

/// A request with variables filled in and auth applied.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub options: Options,
}

impl Prepared {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .rev()
            .find(|h| h.0.eq_ignore_ascii_case(name))
            .map(|h| h.1.as_str())
    }

    /// The body as text, for code generation; none for files and forms.
    pub fn body_text(&self) -> Option<String> {
        match self.body.mode.as_str() {
            "raw" => Some(self.body.raw.clone()),
            "urlencoded" => Some(url::form(active(&self.body.url_encoded))),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: String,
    pub http_only: bool,
    pub secure: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub version: String,
    pub final_url: String,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<Cookie>,
    pub bytes: Arc<Vec<u8>>,
    pub text: String,
    /// The media type alone.
    pub content_type: String,
    pub milliseconds: u64,
}

impl Response {
    /// An image with no text to show; SVG is XML and stays readable.
    pub fn is_bitmap(&self) -> bool {
        self.content_type.starts_with("image/") && !self.content_type.contains("svg")
    }
}

/// The request's own auth, or the nearest folder's when it inherits.
pub fn resolve_auth(own: &Auth, path: &[&Folder]) -> Auth {
    if own.r#type != "inherit" {
        return own.clone();
    }
    path.iter()
        .rev()
        .map(|f| &f.auth)
        .find(|a| a.r#type != "inherit")
        .cloned()
        .unwrap_or_else(|| Auth::of("noauth"))
}

fn has_scheme(text: &str) -> bool {
    text.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    })
}

pub fn prepare(
    request: &Request,
    auth: &Auth,
    vars: &Variables,
    missing: &mut BTreeSet<String>,
) -> Result<Prepared, String> {
    let mut x = |text: &str| vars.expand(text, missing);
    let method = match request.method.trim() {
        "" => "GET".to_string(),
        m => m.to_uppercase(),
    };
    if reqwest::Method::from_bytes(method.as_bytes()).is_err() {
        return Err(format!("请求方法不对：{method}"));
    }
    let mut options = request.options.clone();
    options.proxy = x(&options.proxy);
    let mut address = x(request.url.trim());
    if !address.is_empty() && !has_scheme(&address) {
        address = format!("http://{address}");
    }
    let mut headers: Vec<(String, String)> = active(&request.headers)
        .map(|h| (x(&h.key), x(&h.value)))
        .collect();
    let has = |headers: &[(String, String)], name: &str| {
        headers.iter().any(|h| h.0.eq_ignore_ascii_case(name))
    };
    match auth.r#type.as_str() {
        "bearer" if !auth.token.is_empty() && !has(&headers, "Authorization") => {
            headers.push(("Authorization".into(), format!("Bearer {}", x(&auth.token))));
        }
        "basic" if !has(&headers, "Authorization") => {
            let pair = format!("{}:{}", x(&auth.username), x(&auth.password));
            let code = base64::engine::general_purpose::STANDARD.encode(pair);
            headers.push(("Authorization".into(), format!("Basic {code}")));
        }
        "apikey" if !auth.key.is_empty() => {
            let (key, value) = (x(&auth.key), x(&auth.value));
            if auth.r#in == "query" {
                address = url::append(&address, &key, &value);
            } else if !has(&headers, &key) {
                headers.push((key, value));
            }
        }
        _ => {}
    }
    let mut body = request.body.clone();
    body.raw = x(&body.raw);
    body.file = x(&body.file);
    for field in body.url_encoded.iter_mut().chain(&mut body.form_data) {
        field.key = x(&field.key);
        field.value = x(&field.value);
    }
    if !has(&headers, "Content-Type") {
        if body.mode == "raw" && !body.raw.is_empty() {
            headers.push(("Content-Type".into(), body.content_type().into()));
        } else if body.mode == "urlencoded" {
            let form = "application/x-www-form-urlencoded";
            headers.push(("Content-Type".into(), form.into()));
        }
    }
    for (name, value) in [("User-Agent", "SeedToolBox"), ("Accept", "*/*")] {
        if !has(&headers, name) {
            headers.push((name.into(), value.into()));
        }
    }
    Ok(Prepared {
        method,
        url: address,
        headers,
        body,
        options,
    })
}

pub fn mime_of(path: &str) -> &'static str {
    let extension = Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" | "log" | "csv" => "text/plain",
        "html" | "htm" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn read(path: &str, what: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|_| format!("找不到{what}：{path}"))
}

/// The body bytes, and the Content-Type to use when it must replace the headers'.
fn content(p: &Prepared) -> Result<(Option<Vec<u8>>, Option<String>), String> {
    let quoted = |s: &str| s.replace('"', "\\\"").replace(['\r', '\n'], " ");
    Ok(match p.body.mode.as_str() {
        "raw" if !p.body.raw.is_empty() => (Some(p.body.raw.clone().into_bytes()), None),
        "urlencoded" => (
            Some(url::form(active(&p.body.url_encoded)).into_bytes()),
            None,
        ),
        "formdata" => {
            let boundary = format!("----SeedToolBox{}", new_id());
            let mut out = Vec::new();
            for f in active(&p.body.form_data) {
                let mut head = format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"",
                    quoted(&f.key)
                );
                let data = if f.r#type == "file" {
                    let name = Path::new(&f.value)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    head.push_str(&format!(
                        "; filename=\"{}\"\r\nContent-Type: {}",
                        quoted(&name),
                        mime_of(&f.value)
                    ));
                    read(&f.value, "表单里的文件")?
                } else {
                    head.push_str("\r\nContent-Type: text/plain; charset=utf-8");
                    f.value.clone().into_bytes()
                };
                out.extend_from_slice(head.as_bytes());
                out.extend_from_slice(b"\r\n\r\n");
                out.extend(data);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            let kind = format!("multipart/form-data; boundary={boundary}");
            (Some(out), Some(kind))
        }
        "file" if !p.body.file.is_empty() => {
            let data = read(&p.body.file, "要发送的文件")?;
            let kind = p
                .header("Content-Type")
                .is_none()
                .then(|| mime_of(&p.body.file).to_string());
            (Some(data), kind)
        }
        _ => (None, None),
    })
}

fn client(options: &Options) -> Result<reqwest::Client, String> {
    let proxy = options.proxy.trim().to_string();
    let key = (options.follow_redirects, options.ignore_ssl, proxy.clone());
    let mut clients = CLIENTS.lock().map_err(|e| e.to_string())?;
    if let Some(client) = clients.get(&key) {
        return Ok(client.clone());
    }
    let redirects = if options.follow_redirects {
        reqwest::redirect::Policy::limited(10)
    } else {
        reqwest::redirect::Policy::none()
    };
    let mut builder = reqwest::Client::builder()
        .redirect(redirects)
        .cookie_provider(JAR.clone())
        .gzip(true)
        .deflate(true)
        .danger_accept_invalid_certs(options.ignore_ssl);
    if proxy.eq_ignore_ascii_case("direct") {
        builder = builder.no_proxy();
    } else if !proxy.is_empty() {
        let address = if proxy.contains("://") {
            proxy
        } else {
            format!("http://{proxy}")
        };
        let proxy = reqwest::Proxy::all(&address).map_err(|e| format!("代理不对：{e}"))?;
        builder = builder.proxy(proxy);
    }
    let client = builder.build().map_err(|e| e.to_string())?;
    clients.insert(key, client.clone());
    Ok(client)
}

fn failure(error: reqwest::Error) -> String {
    let mut cause: &dyn std::error::Error = &error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    format!("请求失败：{cause}")
}

fn cookies(address: &reqwest::Url) -> Vec<Cookie> {
    let Ok(jar) = JAR.lock() else {
        return Vec::new();
    };
    jar.matches(address)
        .into_iter()
        .map(|c| Cookie {
            name: c.name().into(),
            value: c.value().into(),
            domain: c
                .domain()
                .map(str::to_string)
                .unwrap_or_else(|| address.host_str().unwrap_or("").into()),
            path: c.path().unwrap_or("/").into(),
            expires: match c.expires_datetime() {
                Some(t) => chrono::DateTime::from_timestamp(t.unix_timestamp(), 0)
                    .map(|t| {
                        t.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default(),
                None => "会话".into(),
            },
            http_only: c.http_only().unwrap_or(false),
            secure: c.secure().unwrap_or(false),
        })
        .collect()
}

pub async fn send(p: &Prepared) -> Result<Response, String> {
    let address = reqwest::Url::parse(&p.url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| format!("URL 不对，应以 http:// 或 https:// 开头：{}", p.url))?;
    let (body, content_type) = content(p)?;
    let mut headers = HeaderMap::new();
    for (name, value) in &p.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("请求头名称不对：{name}"))?;
        let value = HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| format!("请求头的值不对：{name}"))?;
        headers.append(name, value);
    }
    if let Some(kind) = content_type {
        let value = HeaderValue::from_str(&kind).map_err(|e| e.to_string())?;
        headers.insert(CONTENT_TYPE, value);
    }
    let method = reqwest::Method::from_bytes(p.method.as_bytes()).map_err(|e| e.to_string())?;
    let mut request = client(&p.options)?
        .request(method, address)
        .headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }

    let start = Instant::now();
    let exchange = async {
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status();
        let version = format!("{:?}", response.version()).replace("HTTP/", "");
        let final_url = response.url().clone();
        let headers: Vec<(String, String)> = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into()))
            .collect();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failure)? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err("响应超过 50 MB，已停止接收".to_string());
            }
        }
        let full_type = headers
            .iter()
            .find(|h| h.0 == "content-type")
            .map_or("", |h| h.1.as_str());
        let mut result = Response {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or("").into(),
            version,
            content_type: full_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_lowercase(),
            milliseconds: start.elapsed().as_millis() as u64,
            cookies: cookies(&final_url),
            final_url: final_url.into(),
            ..Response::default()
        };
        if !result.is_bitmap() {
            result.text = crate::nethttp::decode(&bytes, full_type);
        }
        result.headers = headers;
        result.bytes = Arc::new(bytes);
        Ok(result)
    };
    match p.options.timeout_seconds {
        0 => exchange.await,
        seconds => tokio::time::timeout(Duration::from_secs(seconds), exchange)
            .await
            .unwrap_or_else(|_| Err(format!("请求超时（{seconds} 秒）"))),
    }
}

/// Where a request runs.
#[derive(Clone, Default)]
pub struct Context {
    /// The collection and folders above the request, outermost first; only
    /// their auth and scripts are used.
    pub path: Vec<Folder>,
    pub vars: Variables,
    pub info: Info,
}

impl Context {
    /// Copies what is needed of the folders, leaving their contents behind.
    pub fn set_path(&mut self, path: &[&Folder]) {
        self.path = path
            .iter()
            .map(|f| Folder {
                name: f.name.clone(),
                auth: f.auth.clone(),
                pre_script: f.pre_script.clone(),
                test_script: f.test_script.clone(),
                ..Folder::default()
            })
            .collect();
    }
}

/// Everything one run of a request produced.
#[derive(Clone, Default)]
pub struct Outcome {
    pub request: Option<Prepared>,
    pub response: Option<Response>,
    pub tests: Vec<TestResult>,
    pub console: Vec<String>,
    pub missing: BTreeSet<String>,
    pub error: Option<String>,
    pub next_request: Option<String>,
    pub skipped: bool,
    /// The variables as the scripts left them.
    pub vars: Variables,
}

/// Runs one script off the async threads and collects what it did.
async fn script(code: String, mut host: Host, outcome: &mut Outcome) -> (Host, bool) {
    let ok;
    (host, ok) = tokio::task::spawn_blocking(move || super::script::run(&code, host))
        .await
        .expect("script thread");
    outcome.console.append(&mut host.console);
    outcome.tests.append(&mut host.tests);
    if let Some(error) = host.error.take() {
        outcome.error = Some(error);
    }
    if let Some(next) = host.next_request.take() {
        outcome.next_request = Some(next);
    }
    outcome.skipped |= host.skipped;
    (host, ok)
}

/// Pre-request scripts, variables, auth, sending and tests, as Postman runs them.
pub async fn execute(request: Request, context: Context) -> Outcome {
    let mut outcome = Outcome::default();
    let mut info = context.info.clone();
    info.request_name = request.name.clone();
    let scripts = |of: fn(&Folder) -> &String, own: &String| -> Vec<String> {
        context
            .path
            .iter()
            .map(of)
            .chain([own])
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect()
    };
    let before = scripts(|f| &f.pre_script, &request.pre_script);
    let after = scripts(|f| &f.test_script, &request.test_script);

    let mut host = Host::new(context.vars, request, info);
    for code in before {
        let ok;
        (host, ok) = script(code, host, &mut outcome).await;
        if !ok || outcome.skipped {
            outcome.vars = host.vars;
            return outcome;
        }
    }

    let path: Vec<&Folder> = context.path.iter().collect();
    let auth = resolve_auth(&host.request.auth, &path);
    let prepared = match prepare(&host.request, &auth, &host.vars, &mut outcome.missing) {
        Ok(p) => p,
        Err(e) => {
            outcome.error = Some(e);
            outcome.vars = host.vars;
            return outcome;
        }
    };
    outcome.request = Some(prepared.clone());
    match send(&prepared).await {
        Ok(response) => {
            outcome.response = Some(response.clone());
            host.sent = Some((prepared, response));
            for code in after {
                let ok;
                (host, ok) = script(code, host, &mut outcome).await;
                if !ok {
                    break;
                }
            }
        }
        Err(e) => outcome.error = Some(e),
    }
    outcome.vars = host.vars;
    outcome
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::super::model::KeyValue;

    /// Answers each connection with the request it received as the body.
    fn echo_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut data = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    let n = stream.read(&mut buffer).unwrap_or(0);
                    data.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&data);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        if n == 0 {
                            break;
                        }
                        continue;
                    };
                    let length = head
                        .lines()
                        .find_map(|l| {
                            l.to_lowercase()
                                .strip_prefix("content-length:")?
                                .trim()
                                .parse()
                                .ok()
                        })
                        .unwrap_or(0usize);
                    if body.len() >= length || n == 0 {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: text/plain; charset=utf-8\r\n\
                     Set-Cookie: sid=7; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&data);
            }
        });
        format!("{address}")
    }

    #[test]
    fn runs_scripts_around_a_real_exchange() {
        use super::*;
        let mut request = Request {
            method: "post".into(),
            url: "{{host}}/p?q=1".into(),
            auth: Auth::default(),
            pre_script: "pm.variables.set('who', 'me')".into(),
            test_script: "pm.test('s', () => pm.response.to.have.status(201)); \
                          pm.globals.set('sid', pm.cookies.get('sid'))"
                .into(),
            ..Request::default()
        };
        request.options.proxy = "direct".into();
        request.body.mode = "urlencoded".into();
        request.body.url_encoded = vec![KeyValue::new("name", "{{who}} 中")];
        let mut folder = Folder::collection("c");
        folder.auth = Auth::of("basic");
        folder.auth.username = "u".into();
        folder.auth.password = "p".into();
        let mut context = Context::default();
        context.set_path(&[&folder]);
        context.vars.globals = vec![KeyValue::new("host", echo_server())];

        let outcome = crate::ssh::RUNTIME.block_on(execute(request, context));
        assert_eq!(outcome.error, None);
        let response = outcome.response.unwrap();
        let echoed = response.text.to_lowercase();
        assert!(echoed.starts_with("post /p?q=1 http/1.1"), "{echoed}");
        assert!(echoed.contains("authorization: basic dtpw"));
        assert!(echoed.contains("user-agent: seedtoolbox"));
        assert!(response.text.ends_with("name=me%20%E4%B8%AD"));
        assert_eq!(response.cookies[0].value, "7");
        assert!(outcome.tests[0].passed);
        assert_eq!(outcome.vars.globals[1].value, "7");
        assert!(outcome.missing.is_empty());
    }

    #[test]
    fn multipart_and_bad_input() {
        use super::*;
        let mut request = Request {
            url: "x.invalid".into(),
            ..Request::default()
        };
        request.body.mode = "formdata".into();
        request.body.form_data = vec![KeyValue::new("a", "1")];
        let p = prepare(
            &request,
            &Auth::of("noauth"),
            &Variables::default(),
            &mut Default::default(),
        )
        .unwrap();
        assert_eq!(p.url, "http://x.invalid");
        let (body, kind) = content(&p).unwrap();
        let body = String::from_utf8(body.unwrap()).unwrap();
        assert!(body.contains("name=\"a\"") && kind.unwrap().contains("boundary=----SeedToolBox"));
        request.method = "a b".into();
        assert!(
            prepare(
                &request,
                &Auth::of("noauth"),
                &Variables::default(),
                &mut Default::default()
            )
            .is_err()
        );
    }
}
