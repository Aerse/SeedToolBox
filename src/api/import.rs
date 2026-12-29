//! Postman collections and environments, and cURL command lines.

use serde_json::{Map, Value, json};

use super::model::{Auth, Body, Environment, Example, Folder, KeyValue, Request, new_id};
use super::url;

const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";

pub fn is_collection(v: &Value) -> bool {
    v["info"].is_object() && v["item"].is_array()
}

pub fn is_environment(v: &Value) -> bool {
    v["values"].is_array() && v.get("info").is_none()
}

/// A string, a `{content}` description, a scalar, or compact JSON.
fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(o) if o.contains_key("content") => text(&o["content"]),
        other => other.to_string(),
    }
}

fn or(v: &Value, fallback: &str) -> String {
    Some(text(v))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.into())
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn pretty(raw: &str) -> String {
    let t = raw.trim_start();
    if (t.starts_with('{') || t.starts_with('['))
        && let Ok(v) = serde_json::from_str::<Value>(raw)
    {
        return serde_json::to_string_pretty(&v).unwrap_or_else(|_| raw.into());
    }
    raw.into()
}

fn rows(v: &Value) -> Vec<KeyValue> {
    list(v)
        .map(|r| KeyValue {
            enabled: r["disabled"] != true,
            description: text(&r["description"]),
            ..KeyValue::new(text(&r["key"]), text(&r["value"]))
        })
        .collect()
}

fn script(events: &Value, listen: &str) -> String {
    list(events)
        .filter(|e| e["listen"] == listen)
        .map(|e| match &e["script"]["exec"] {
            Value::Array(lines) => lines.iter().map(text).collect::<Vec<_>>().join("\r\n"),
            other => text(other),
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}

fn auth(v: &Value, unsupported: &mut Vec<String>) -> Auth {
    let kind = text(&v["type"]);
    match kind.as_str() {
        "" | "inherit" => Auth::of("inherit"),
        "noauth" => Auth::of("noauth"),
        "bearer" | "basic" | "apikey" => {
            let fields = &v[kind.as_str()];
            let get = |name: &str| match fields {
                Value::Array(a) => a
                    .iter()
                    .find(|f| f["key"] == name)
                    .map(|f| text(&f["value"]))
                    .unwrap_or_default(),
                object => text(&object[name]),
            };
            let mut auth = Auth::of(&kind);
            match kind.as_str() {
                "bearer" => auth.token = get("token"),
                "basic" => {
                    auth.username = get("username");
                    auth.password = get("password");
                }
                _ => {
                    auth.key = get("key");
                    auth.value = get("value");
                    if get("in") == "query" {
                        auth.r#in = "query".into();
                    }
                }
            }
            auth
        }
        other => {
            if !unsupported.iter().any(|u| u == other) {
                unsupported.push(other.into());
            }
            Auth::of("noauth")
        }
    }
}

fn body(v: &Value) -> Body {
    let mut body = Body::default();
    match v["mode"].as_str().unwrap_or("") {
        "raw" => {
            body.mode = "raw".into();
            body.raw = text(&v["raw"]);
            let t = body.raw.trim_start();
            let guess = if t.starts_with('{') || t.starts_with('[') {
                "json"
            } else {
                "text"
            };
            body.language = or(&v["options"]["raw"]["language"], guess);
        }
        "urlencoded" => {
            body.mode = "urlencoded".into();
            body.url_encoded = rows(&v["urlencoded"]);
        }
        "formdata" => {
            body.mode = "formdata".into();
            body.form_data = rows(&v["formdata"]);
            for (field, source) in body.form_data.iter_mut().zip(list(&v["formdata"])) {
                if source["type"] == "file" {
                    field.r#type = "file".into();
                    field.value = match &source["src"] {
                        Value::Array(a) => a.first().map(text).unwrap_or_default(),
                        other => text(other),
                    };
                }
            }
        }
        "file" => {
            body.mode = "file".into();
            body.file = text(&v["file"]["src"]);
        }
        "graphql" => {
            let variables = match &v["graphql"]["variables"] {
                Value::String(s) if s.trim().is_empty() => json!({}),
                Value::String(s) => {
                    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
                }
                other => other.clone(),
            };
            body.mode = "raw".into();
            body.language = "json".into();
            let query = json!({"query": text(&v["graphql"]["query"]), "variables": variables});
            body.raw = serde_json::to_string_pretty(&query).unwrap_or_default();
        }
        _ => {}
    }
    body
}

fn header_rows(v: &Value) -> Vec<KeyValue> {
    match v {
        Value::String(lines) => lines
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| KeyValue::new(k.trim(), v.trim()))
            .collect(),
        other => rows(other),
    }
}

fn request(item: &Value, unsupported: &mut Vec<String>) -> Request {
    let source = &item["request"];
    let mut request = Request {
        id: new_id(),
        name: or(&item["name"], "请求"),
        auth: Auth::of("inherit"),
        pre_script: script(&item["event"], "prerequest"),
        test_script: script(&item["event"], "test"),
        ..Request::default()
    };
    request.method = or(&source["method"], "GET").to_uppercase();
    let address = &source["url"];
    request.url = match source {
        Value::String(s) => s.clone(),
        _ if address.is_string() => text(address),
        _ => text(&address["raw"]),
    };
    request.params = url::parse(&request.url);
    for q in rows(&address["query"]).into_iter().filter(|r| !r.enabled) {
        request.params.push(q);
    }
    request.headers = header_rows(&source["header"]);
    request.description = text(&source["description"]);
    if source["description"].is_null() {
        request.description = text(&item["description"]);
    }
    if !source["auth"].is_null() {
        request.auth = auth(&source["auth"], unsupported);
    }
    request.body = body(&source["body"]);
    request.examples = list(&item["response"])
        .map(|r| Example {
            id: new_id(),
            name: or(&r["name"], "示例"),
            status_text: text(&r["status"]),
            status: r["code"].as_u64().unwrap_or(0) as u16,
            headers: header_rows(&r["header"]),
            body: text(&r["body"]),
        })
        .collect();
    request
}

fn items(v: &Value, into: &mut Folder, unsupported: &mut Vec<String>) {
    for item in list(v) {
        if item["item"].is_array() {
            let mut folder = Folder {
                id: new_id(),
                name: or(&item["name"], "文件夹"),
                description: text(&item["description"]),
                auth: auth(&item["auth"], unsupported),
                pre_script: script(&item["event"], "prerequest"),
                test_script: script(&item["event"], "test"),
                ..Folder::default()
            };
            items(&item["item"], &mut folder, unsupported);
            into.folders.push(folder);
        } else {
            into.requests.push(request(item, unsupported));
        }
    }
}

/// The collection, with the auth types found that are not supported.
pub fn read_collection(v: &Value) -> (Folder, Vec<String>) {
    let mut unsupported = Vec::new();
    let mut collection = Folder::collection(&or(&v["info"]["name"], "导入的集合"));
    collection.description = text(&v["info"]["description"]);
    if !v["auth"].is_null() {
        collection.auth = auth(&v["auth"], &mut unsupported);
    }
    collection.pre_script = script(&v["event"], "prerequest");
    collection.test_script = script(&v["event"], "test");
    collection.variables = rows(&v["variable"]);
    items(&v["item"], &mut collection, &mut unsupported);
    (collection, unsupported)
}

pub fn read_environment(v: &Value) -> Environment {
    Environment {
        id: new_id(),
        name: or(&v["name"], "导入的环境"),
        variables: list(&v["values"])
            .map(|r| KeyValue {
                enabled: r["enabled"] != false,
                secret: r["type"] == "secret",
                ..KeyValue::new(text(&r["key"]), text(&r["value"]))
            })
            .collect(),
    }
}

fn set(object: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    object.insert(key.into(), value.into());
}

fn write_row(r: &KeyValue) -> Value {
    let mut row = Map::new();
    set(&mut row, "key", r.key.clone());
    set(&mut row, "value", r.value.clone());
    if !r.description.is_empty() {
        set(&mut row, "description", r.description.clone());
    }
    if !r.enabled {
        set(&mut row, "disabled", true);
    }
    row.into()
}

fn write_rows(rows: &[KeyValue]) -> Vec<Value> {
    rows.iter()
        .filter(|r| !r.key.is_empty() || !r.value.is_empty())
        .map(write_row)
        .collect()
}

fn write_auth(auth: &Auth) -> Option<Value> {
    let kind = auth.r#type.as_str();
    let fields: &[(&str, &str)] = match kind {
        "noauth" => return Some(json!({"type": "noauth"})),
        "bearer" => &[("token", &auth.token)],
        "basic" => &[("username", &auth.username), ("password", &auth.password)],
        "apikey" => &[
            ("key", &auth.key),
            ("value", &auth.value),
            ("in", &auth.r#in),
        ],
        _ => return None,
    };
    let fields: Vec<Value> = fields
        .iter()
        .map(|(k, v)| json!({"key": k, "value": v, "type": "string"}))
        .collect();
    let mut out = Map::new();
    set(&mut out, "type", kind);
    set(&mut out, kind, fields);
    Some(out.into())
}

fn write_events(into: &mut Map<String, Value>, before: &str, after: &str) {
    let events: Vec<Value> = [("prerequest", before), ("test", after)]
        .into_iter()
        .filter(|(_, code)| !code.trim().is_empty())
        .map(|(listen, code)| {
            let exec: Vec<&str> = code.lines().collect();
            json!({"listen": listen, "script": {"type": "text/javascript", "exec": exec}})
        })
        .collect();
    if !events.is_empty() {
        set(into, "event", events);
    }
}

fn write_url(r: &Request) -> Value {
    let address = r.url.as_str();
    let (protocol, rest) = match address.split_once("://") {
        Some((p, rest)) => (p, rest),
        None => ("", address),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, p),
        _ => (authority, ""),
    };
    let path = tail.split(['?', '#']).next().unwrap_or("");
    let mut out = Map::new();
    set(&mut out, "raw", address);
    if !protocol.is_empty() {
        set(&mut out, "protocol", protocol);
    }
    let host: Vec<&str> = if host.starts_with("{{") {
        vec![host]
    } else {
        host.split('.').collect()
    };
    set(&mut out, "host", host);
    if !port.is_empty() {
        set(&mut out, "port", port);
    }
    if let Some(path) = path.strip_prefix('/') {
        set(&mut out, "path", path.split('/').collect::<Vec<_>>());
    }
    let mut query = url::parse(address);
    query.extend(r.params.iter().filter(|p| !p.enabled).cloned());
    if !query.is_empty() {
        set(&mut out, "query", write_rows(&query));
    }
    out.into()
}

fn write_body(body: &Body) -> Option<Value> {
    Some(match body.mode.as_str() {
        "raw" => json!({"mode": "raw", "raw": body.raw,
            "options": {"raw": {"language": body.language}}}),
        "urlencoded" => json!({"mode": "urlencoded", "urlencoded": write_rows(&body.url_encoded)}),
        "formdata" => {
            let fields: Vec<Value> = body
                .form_data
                .iter()
                .filter(|r| !r.key.is_empty() || !r.value.is_empty())
                .map(|r| {
                    let file = r.r#type == "file";
                    let mut row = write_row(r);
                    if let Value::Object(row) = &mut row {
                        set(row, "type", if file { "file" } else { "text" });
                        if file {
                            row.remove("value");
                            set(row, "src", r.value.clone());
                        }
                    }
                    row
                })
                .collect();
            json!({"mode": "formdata", "formdata": fields})
        }
        "file" => json!({"mode": "file", "file": {"src": body.file}}),
        _ => return None,
    })
}

fn write_request(r: &Request) -> Value {
    let mut request = Map::new();
    set(&mut request, "method", r.method.clone());
    set(&mut request, "url", write_url(r));
    set(&mut request, "header", write_rows(&r.headers));
    if !r.description.is_empty() {
        set(&mut request, "description", r.description.clone());
    }
    if let Some(auth) = write_auth(&r.auth) {
        set(&mut request, "auth", auth);
    }
    if let Some(body) = write_body(&r.body) {
        set(&mut request, "body", body);
    }
    let examples: Vec<Value> = r
        .examples
        .iter()
        .map(|e| {
            json!({"name": e.name, "code": e.status, "status": e.status_text, "header": write_rows(&e.headers),
                "body": e.body, "originalRequest": request.clone()})
        })
        .collect();
    let mut item = Map::new();
    set(&mut item, "name", r.name.clone());
    write_events(&mut item, &r.pre_script, &r.test_script);
    set(&mut item, "request", request);
    set(&mut item, "response", examples);
    item.into()
}

fn write_items(folder: &Folder) -> Vec<Value> {
    let folders = folder.folders.iter().map(|f| {
        let mut item = Map::new();
        set(&mut item, "name", f.name.clone());
        set(&mut item, "item", write_items(f));
        if !f.description.is_empty() {
            set(&mut item, "description", f.description.clone());
        }
        if let Some(auth) = write_auth(&f.auth) {
            set(&mut item, "auth", auth);
        }
        write_events(&mut item, &f.pre_script, &f.test_script);
        Value::from(item)
    });
    folders
        .chain(folder.requests.iter().map(write_request))
        .collect()
}

pub fn write_collection(c: &Folder) -> Value {
    let id = format!("{:0<32}", c.id);
    let guid = format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..32]
    );
    let mut out = Map::new();
    set(
        &mut out,
        "info",
        json!({"_postman_id": guid, "name": c.name, "description": c.description, "schema": SCHEMA}),
    );
    set(&mut out, "item", write_items(c));
    if let Some(auth) = write_auth(&c.auth) {
        set(&mut out, "auth", auth);
    }
    write_events(&mut out, &c.pre_script, &c.test_script);
    set(&mut out, "variable", write_rows(&c.variables));
    out.into()
}

/// `scope` is "environment" or "globals".
pub fn write_environment(name: &str, variables: &[KeyValue], scope: &str) -> Value {
    let values: Vec<Value> = variables
        .iter()
        .filter(|r| !r.key.is_empty())
        .map(|r| {
            let kind = if r.secret { "secret" } else { "default" };
            json!({"key": r.key, "value": r.value, "type": kind, "enabled": r.enabled})
        })
        .collect();
    json!({"id": new_id(), "name": name, "values": values,
        "_postman_variable_scope": scope, "_postman_exported_using": "SeedToolBox"})
}

/// Splits a command line the way bash, or Chrome's cmd export, quotes it.
fn tokens(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if c.is_whitespace() {
            out.extend(word.take());
            continue;
        }
        let word = word.get_or_insert_default();
        match c {
            '\'' => {
                while i < chars.len() && chars[i] != '\'' {
                    word.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                while i < chars.len() && chars[i] != '"' {
                    let next = chars.get(i + 1);
                    if (matches!(chars[i], '\\' | '^') && next == Some(&'"'))
                        || (chars[i] == '\\' && next == Some(&'\\'))
                    {
                        i += 1;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '$' if chars.get(i) == Some(&'\'') => i = ansi(&chars, i + 1, word),
            '\\' if i < chars.len() => {
                word.push(chars[i]);
                i += 1;
            }
            _ => word.push(c),
        }
    }
    out.extend(word);
    out
}

/// The body of a `$'…'` string; returns the position after its closing quote.
fn ansi(chars: &[char], mut i: usize, word: &mut String) -> usize {
    // Chrome writes characters outside the BMP as two surrogate escapes
    let mut units: Vec<u16> = Vec::new();
    let flush = |units: &mut Vec<u16>, word: &mut String| {
        word.push_str(&String::from_utf16_lossy(units));
        units.clear();
    };
    while i < chars.len() && chars[i] != '\'' {
        if chars[i] != '\\' || i + 1 >= chars.len() {
            flush(&mut units, word);
            word.push(chars[i]);
            i += 1;
            continue;
        }
        let c = chars[i + 1];
        i += 2;
        let digits = match c {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => 0,
        };
        if digits > 0 {
            let hex: String = chars[i..]
                .iter()
                .take(digits)
                .take_while(|d| d.is_ascii_hexdigit())
                .collect();
            i += hex.len();
            match u32::from_str_radix(&hex, 16) {
                Ok(code) if code <= 0xFFFF => units.push(code as u16),
                Ok(code) => {
                    flush(&mut units, word);
                    word.extend(char::from_u32(code));
                }
                Err(_) => word.push(c),
            }
            continue;
        }
        flush(&mut units, word);
        word.push(match c {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'v' => '\x0b',
            'e' => '\x1b',
            other => other,
        });
    }
    flush(&mut units, word);
    i + 1
}

/// Joins continued lines and, for cmd.exe quoting, removes its carets.
fn unwrapped(command: &str) -> String {
    let mut text = command.replace("\r\n", "\n");
    let cmd = text.contains("^\"");
    if cmd {
        // Chrome writes a newline inside a value as ^ and a blank line
        text = text.replace("^\n\n", "\n").replace("^\n", " ");
        let mut plain = String::with_capacity(text.len());
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '^' => plain.extend(chars.next()),
                c => plain.push(c),
            }
        }
        return plain;
    }
    text.replace("\\\n", " ").replace("^\n", " ")
}

/// The request a cURL command line makes; none when it is not one.
pub fn parse_curl(command: &str) -> Option<Request> {
    let joined = unwrapped(command.trim());
    let words = tokens(&joined);
    let first = words.first()?.to_lowercase();
    let program = first.rsplit(['\\', '/']).next().unwrap_or("");
    if !matches!(program, "curl" | "curl.exe") {
        return None;
    }

    let mut request = Request {
        id: new_id(),
        method: String::new(),
        auth: Auth::of("noauth"),
        ..Request::default()
    };
    request.options.follow_redirects = false;
    let mut address = String::new();
    let mut data: Vec<String> = Vec::new();
    let mut json_body = false;
    let mut get = false;
    let mut words = words.into_iter().skip(1);
    while let Some(word) = words.next() {
        let mut take = || words.next().unwrap_or_default();
        match word.as_str() {
            "-X" | "--request" => request.method = take().to_uppercase(),
            "-H" | "--header" => {
                let header = take();
                if let Some((k, v)) = header.split_once(':') {
                    request.headers.push(KeyValue::new(k.trim(), v.trim()));
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-ascii" => data.push(take()),
            "--data-urlencode" => {
                let value = take();
                data.push(match value.split_once('=') {
                    Some(("", v)) => url::escape(v),
                    Some((k, v)) => format!("{k}={}", url::escape(v)),
                    None => url::escape(&value),
                });
            }
            "--json" => {
                data.push(take());
                json_body = true;
            }
            "-F" | "--form" | "--form-string" => {
                let value = take();
                let Some((k, v)) = value.split_once('=') else {
                    continue;
                };
                let mut field = KeyValue::new(k, v);
                if word != "--form-string"
                    && let Some(file) = v.strip_prefix('@')
                {
                    field.r#type = "file".into();
                    field.value = file
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim_matches('"')
                        .into();
                }
                request.body.mode = "formdata".into();
                request.body.form_data.push(field);
            }
            "-u" | "--user" => {
                let value = take();
                let (user, password) = value.split_once(':').unwrap_or((&value, ""));
                request.auth = Auth::of("basic");
                request.auth.username = user.into();
                request.auth.password = password.into();
            }
            "-A" | "--user-agent" => request.headers.push(KeyValue::new("User-Agent", take())),
            "-b" | "--cookie" => request.headers.push(KeyValue::new("Cookie", take())),
            "-e" | "--referer" => request.headers.push(KeyValue::new("Referer", take())),
            "--url" => address = take(),
            "-I" | "--head" => request.method = "HEAD".into(),
            "-G" | "--get" => get = true,
            "-k" | "--insecure" => request.options.ignore_ssl = true,
            "-L" | "--location" => request.options.follow_redirects = true,
            "-x" | "--proxy" => request.options.proxy = take(),
            "-m" | "--max-time" => {
                if let Ok(seconds) = take().parse::<f64>() {
                    request.options.timeout_seconds = (seconds.ceil() as u64).max(1);
                }
            }
            "-o" | "--output" | "--connect-timeout" | "-w" | "--write-out" | "--retry" | "-c"
            | "--cookie-jar" => {
                take();
            }
            flag if flag.starts_with('-') => {}
            _ if address.is_empty() => address = word,
            _ => {}
        }
    }
    if address.is_empty() {
        return None;
    }
    if json_body {
        for name in ["Content-Type", "Accept"] {
            if !request
                .headers
                .iter()
                .any(|h| h.key.eq_ignore_ascii_case(name))
            {
                request
                    .headers
                    .push(KeyValue::new(name, "application/json"));
            }
        }
    }
    if get {
        for part in data.drain(..) {
            let separator = if address.contains('?') { '&' } else { '?' };
            address = format!("{address}{separator}{part}");
        }
    }
    if !data.is_empty() {
        let joined = data.join("&");
        let kind = request
            .headers
            .iter()
            .find(|h| h.key.eq_ignore_ascii_case("Content-Type"))
            .map(|h| h.value.to_lowercase())
            .unwrap_or_default();
        let start = joined.trim_start();
        let form = kind.contains("x-www-form-urlencoded")
            || (kind.is_empty() && !start.starts_with(['{', '[', '<']) && joined.contains('='));
        if form {
            request.body.mode = "urlencoded".into();
            request.body.url_encoded = joined
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    let plain = |s: &str| {
                        crate::codec::decode(0, &s.replace('+', " "), 0)
                            .unwrap_or_else(|_| s.to_string())
                    };
                    KeyValue::new(plain(k), plain(v))
                })
                .collect();
            request
                .headers
                .retain(|h| !h.key.eq_ignore_ascii_case("Content-Type"));
        } else {
            request.body.mode = "raw".into();
            request.body.language = if kind.contains("xml") || start.starts_with('<') {
                "xml"
            } else if kind.contains("json") || start.starts_with(['{', '[']) {
                "json"
            } else {
                "text"
            }
            .into();
            request.body.raw = pretty(&joined);
        }
    }
    if request.method.is_empty() {
        let has_body = request.body.mode != "none";
        request.method = if has_body { "POST" } else { "GET" }.into();
    }
    request.params = url::parse(&address);
    request.name = reqwest::Url::parse(&address)
        .map(|u| u.path().to_string())
        .ok()
        .filter(|p| p.len() > 1)
        .unwrap_or_else(|| address.clone());
    request.url = address;
    Some(request)
}

#[cfg(test)]
mod tests {
    #[test]
    fn curl_from_browsers() {
        use super::*;
        let r = parse_curl(
            "curl 'https://x.test/a/b?q=1' \\\n  -H 'Content-Type: application/json' \\\n  --data-raw $'{\"a\":\"\\ud83d\\ude00\\n\"}' -L -k",
        )
        .unwrap();
        assert_eq!((r.method.as_str(), r.name.as_str()), ("POST", "/a/b"));
        assert!(r.options.follow_redirects && r.options.ignore_ssl);
        assert!(r.body.raw.contains('\u{1F600}'));
        assert_eq!(r.params[0].key, "q");

        let r = parse_curl("curl.exe ^\"http://x.test^\" -d ^\"a=1&b=c+d^\"").unwrap();
        assert_eq!(r.body.mode, "urlencoded");
        assert_eq!(r.body.url_encoded[1].value, "c d");

        let r = parse_curl("curl -G x.test -d a=1 -F f=@\"C:/p.txt\";type=text/plain -u me:pw")
            .unwrap();
        assert_eq!(r.url, "x.test?a=1");
        assert_eq!(r.body.form_data[0].value, "C:/p.txt");
        assert_eq!(r.auth.password, "pw");
        assert!(parse_curl("wget http://x").is_none());
    }

    #[test]
    fn postman_round_trip() {
        use super::*;
        let source = json!({"info": {"name": "C"}, "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "t"}]},
        "item": [{"name": "F", "item": [{"name": "R", "event": [{"listen": "test", "script": {"exec": ["a", "b"]}}],
            "request": {"method": "post", "url": {"raw": "{{h}}/p?x=1", "query": [{"key": "y", "value": "2", "disabled": true}]},
                "auth": {"type": "oauth2"},
                "body": {"mode": "formdata", "formdata": [{"key": "f", "type": "file", "src": ["a.txt"]}]}},
            "response": [{"name": "ok", "code": 200, "body": "hi"}]}]}]});
        assert!(is_collection(&source) && !is_environment(&source));
        let (collection, unsupported) = read_collection(&source);
        assert_eq!(unsupported, ["oauth2"]);
        let written = write_collection(&collection);
        let (again, _) = read_collection(&written);
        let request = &again.folders[0].requests[0];
        assert_eq!(request.method, "POST");
        assert_eq!(request.test_script, "a\r\nb");
        assert_eq!(request.params.len(), 2);
        assert_eq!(request.body.form_data[0].value, "a.txt");
        assert_eq!(request.examples[0].status, 200);
        assert_eq!(again.auth.token, "t");

        let env = write_environment("e", &[KeyValue::new("k", "v")], "environment");
        assert!(is_environment(&env));
        assert_eq!(read_environment(&env).variables[0].value, "v");
    }
}
