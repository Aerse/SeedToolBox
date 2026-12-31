//! `api.json`, readable and writable by both this program and the C# one.

use std::path::PathBuf;

use crate::safefile::SafeFile;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_HISTORY: usize = 300;

/// A 32 digit hex id, like .NET's `Guid.ToString("N")`.
pub fn new_id() -> String {
    let mut bytes = [0u8; 16];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A row in a params, headers, form or variables table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct KeyValue {
    pub enabled: bool,
    pub key: String,
    pub value: String,
    pub description: String,
    /// "text" or "file" (form-data only).
    pub r#type: String,
    pub secret: bool,
}

impl Default for KeyValue {
    fn default() -> Self {
        Self {
            enabled: true,
            key: String::new(),
            value: String::new(),
            description: String::new(),
            r#type: "text".into(),
            secret: false,
        }
    }
}

impl KeyValue {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            ..Self::default()
        }
    }
}

/// The enabled rows that have a name.
pub fn active(rows: &[KeyValue]) -> impl Iterator<Item = &KeyValue> {
    rows.iter().filter(|r| r.enabled && !r.key.is_empty())
}

pub const AUTH_TYPES: [(&str, &str); 5] = [
    ("inherit", "继承上级"),
    ("noauth", "无认证"),
    ("bearer", "Bearer Token"),
    ("basic", "Basic Auth"),
    ("apikey", "API Key"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Auth {
    pub r#type: String,
    pub token: String,
    pub username: String,
    pub password: String,
    pub key: String,
    pub value: String,
    /// An API key goes in "header" or "query".
    pub r#in: String,
}

impl Default for Auth {
    fn default() -> Self {
        Self::of("inherit")
    }
}

impl Auth {
    pub fn of(kind: &str) -> Self {
        Self {
            r#type: kind.into(),
            token: String::new(),
            username: String::new(),
            password: String::new(),
            key: String::new(),
            value: String::new(),
            r#in: "header".into(),
        }
    }
}

pub const BODY_MODES: [(&str, &str); 5] = [
    ("none", "无"),
    ("raw", "raw"),
    ("urlencoded", "x-www-form-urlencoded"),
    ("formdata", "form-data"),
    ("file", "二进制文件"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Body {
    pub mode: String,
    pub raw: String,
    /// Sets the default Content-Type of raw bodies.
    pub language: String,
    pub url_encoded: Vec<KeyValue>,
    pub form_data: Vec<KeyValue>,
    pub file: String,
}

impl Default for Body {
    fn default() -> Self {
        Self {
            mode: "none".into(),
            raw: String::new(),
            language: "json".into(),
            url_encoded: Vec::new(),
            form_data: Vec::new(),
            file: String::new(),
        }
    }
}

impl Body {
    pub fn content_type(&self) -> &'static str {
        match self.language.as_str() {
            "json" => "application/json",
            "xml" => "application/xml",
            "html" => "text/html",
            "javascript" => "application/javascript",
            _ => "text/plain",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Options {
    pub timeout_seconds: u64,
    pub follow_redirects: bool,
    pub ignore_ssl: bool,
    /// Empty uses the system proxy, "direct" none; otherwise host:port or a URL.
    pub proxy: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout_seconds: 60,
            follow_redirects: true,
            ignore_ssl: false,
            proxy: String::new(),
        }
    }
}

/// A saved response shown under its request.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Example {
    pub id: String,
    pub name: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<KeyValue>,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Request {
    pub id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: Body,
    pub auth: Auth,
    pub pre_script: String,
    pub test_script: String,
    pub options: Options,
    pub description: String,
    pub examples: Vec<Example>,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "新请求".into(),
            method: "GET".into(),
            url: String::new(),
            params: Vec::new(),
            headers: Vec::new(),
            body: Body::default(),
            auth: Auth::default(),
            pre_script: String::new(),
            test_script: String::new(),
            options: Options::default(),
            description: String::new(),
            examples: Vec::new(),
        }
    }
}

impl Request {
    /// Whether the editable part matches; the id and saved examples do not count.
    pub fn same_edit(&self, other: &Request) -> bool {
        let strip = |r: &Request| Request {
            id: String::new(),
            examples: Vec::new(),
            ..r.clone()
        };
        strip(self) == strip(other)
    }
}

/// A folder, or at the top level a collection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub description: String,
    pub folders: Vec<Folder>,
    pub requests: Vec<Request>,
    pub auth: Auth,
    pub pre_script: String,
    pub test_script: String,
    /// Collections only.
    pub variables: Vec<KeyValue>,
}

impl Default for Folder {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "新文件夹".into(),
            description: String::new(),
            folders: Vec::new(),
            requests: Vec::new(),
            auth: Auth::default(),
            pre_script: String::new(),
            test_script: String::new(),
            variables: Vec::new(),
        }
    }
}

impl Folder {
    pub fn collection(name: &str) -> Self {
        Self {
            name: name.into(),
            auth: Auth::of("noauth"),
            ..Self::default()
        }
    }

    /// Every request below, each with the folders leading to it, outermost (self) first.
    pub fn walk(&self) -> Vec<(Vec<&Folder>, &Request)> {
        fn visit<'a>(
            folder: &'a Folder,
            path: &mut Vec<&'a Folder>,
            out: &mut Vec<(Vec<&'a Folder>, &'a Request)>,
        ) {
            path.push(folder);
            out.extend(folder.requests.iter().map(|r| (path.clone(), r)));
            for child in &folder.folders {
                visit(child, path, out);
            }
            path.pop();
        }
        let mut out = Vec::new();
        visit(self, &mut Vec::new(), &mut out);
        out
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub variables: Vec<KeyValue>,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "新环境".into(),
            variables: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct HistoryEntry {
    pub time: String,
    pub request: Request,
    pub status: u16,
    pub milliseconds: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct TabState {
    /// The saved request the tab edits; empty for one not saved yet.
    pub request_id: String,
    pub draft: Request,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Data {
    pub version: u32,
    pub collections: Vec<Folder>,
    pub environments: Vec<Environment>,
    pub globals: Vec<KeyValue>,
    pub active_environment: String,
    pub history: Vec<HistoryEntry>,
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub side_by_side: bool,
    pub sidebar_width: f64,
}

impl Default for Data {
    fn default() -> Self {
        Self {
            version: 2,
            collections: Vec::new(),
            environments: Vec::new(),
            globals: Vec::new(),
            active_environment: String::new(),
            history: Vec::new(),
            tabs: Vec::new(),
            active_tab: 0,
            side_by_side: false,
            sidebar_width: 260.0,
        }
    }
}

const PREFIX: &str = "dpapi:";
const SECRET_HEADERS: [&str; 5] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "x-api-key",
    "api-key",
];

fn protect(value: &str) -> String {
    if value.is_empty() || value.starts_with(PREFIX) {
        return value.into();
    }
    format!("{PREFIX}{}", crate::hosts::protect(value))
}

/// What cannot be decrypted here (another Windows account) stays as it is, so that saving
/// does not lose it.
fn reveal(value: &str) -> String {
    let Some(stored) = value.strip_prefix(PREFIX) else {
        return value.into();
    };
    let plain = crate::hosts::reveal(stored);
    match plain.is_empty() && !stored.is_empty() {
        true => value.into(),
        false => plain,
    }
}

/// Applies `convert` to auth fields anywhere and to secret or credential rows.
fn secrets(value: &mut Value, convert: &dyn Fn(&str) -> String) {
    let apply = |value: Option<&mut Value>| {
        if let Some(Value::String(s)) = value {
            *s = convert(s);
        }
    };
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(auth)) = map.get_mut("Auth") {
                for name in ["Token", "Password", "Value"] {
                    apply(auth.get_mut(name));
                }
            }
            let secret = map.get("Secret").and_then(Value::as_bool);
            let credential = map
                .get("Key")
                .and_then(Value::as_str)
                .is_some_and(|k| SECRET_HEADERS.contains(&k.to_ascii_lowercase().as_str()));
            // A row written before rows had `Secret` is still a credential by its name.
            if secret == Some(true) || credential {
                apply(map.get_mut("Value"));
            }
            for child in map.values_mut() {
                secrets(child, convert);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| secrets(v, convert)),
        _ => {}
    }
}

/// "Name: value" or "name=value" lines of the first file version; `#` disables a row.
fn rows(text: &str, separator: char) -> Value {
    let rows: Vec<KeyValue> = text
        .lines()
        .filter_map(|raw| {
            let line = raw.trim();
            let off = line.starts_with('#') || line.starts_with("//");
            let line = line.trim_start_matches(['#', '/']).trim();
            let (key, value) = line.split_once(separator).filter(|p| !p.0.is_empty())?;
            Some(KeyValue {
                enabled: !off,
                ..KeyValue::new(key.trim(), value.trim())
            })
        })
        .collect();
    serde_json::to_value(rows).unwrap_or_default()
}

/// Version 1 kept headers, bodies and variables as plain text.
fn migrate(root: &mut Value) {
    let list = |v: &mut Value, name: &str| match v.get_mut(name) {
        Some(Value::Array(a)) => std::mem::take(a),
        _ => Vec::new(),
    };
    let mut collections = list(root, "Collections");
    for collection in &mut collections {
        let mut requests = list(collection, "Requests");
        for r in &mut requests {
            if let Some(text) = r["Headers"].as_str() {
                r["Headers"] = rows(text, ':');
            }
            if let Some(text) = r["Body"].as_str() {
                let start = text.trim_start();
                let body = Body {
                    mode: if text.is_empty() { "none" } else { "raw" }.into(),
                    language: if start.starts_with(['{', '[']) {
                        "json"
                    } else if start.starts_with('<') {
                        "xml"
                    } else {
                        "text"
                    }
                    .into(),
                    raw: text.into(),
                    ..Body::default()
                };
                r["Body"] = serde_json::to_value(body).unwrap_or_default();
            }
            if let Some(url) = r["Url"].as_str() {
                r["Params"] = serde_json::to_value(super::url::parse(url)).unwrap_or_default();
            }
        }
        collection["Requests"] = requests.into();
    }
    root["Collections"] = collections.into();
    let active = root["ActiveEnvironment"].as_str().unwrap_or("").to_string();
    let mut environments = list(root, "Environments");
    for e in &mut environments {
        if let Some(text) = e["Variables"].as_str() {
            e["Variables"] = rows(text, '=');
        }
        if e["Id"].is_null() {
            e["Id"] = new_id().into();
        }
        // Version 1 picked the active environment by name
        if e["Name"].as_str() == Some(active.as_str()) {
            root["ActiveEnvironment"] = e["Id"].clone();
        }
    }
    root["Environments"] = environments.into();
    root["Version"] = 2.into();
}

pub fn parse(json: &str) -> Result<Data, String> {
    let mut root: Value =
        serde_json::from_str(json.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if !root.is_object() {
        return Err("不是 API 数据文件".into());
    }
    if root["Version"].as_u64().unwrap_or(0) < 2 {
        migrate(&mut root);
    }
    secrets(&mut root, &reveal);
    serde_json::from_value(root).map_err(|e| e.to_string())
}

/// [`parse`] with an error that does not quote the file, which holds tokens.
pub fn checked(json: &str) -> Result<Data, &'static str> {
    parse(json).map_err(|_| "不是可识别的 API 数据")
}

/// The file as stored: history cut to its limit, secrets encrypted.
pub fn stored(data: &Data) -> std::io::Result<String> {
    let mut root = serde_json::to_value(data)?;
    if let Some(Value::Array(history)) = root.get_mut("History") {
        let extra = history.len().saturating_sub(MAX_HISTORY);
        history.drain(..extra);
    }
    let failed = std::cell::Cell::new(false);
    secrets(&mut root, &|value| {
        let sealed = protect(value);
        failed.set(failed.get() || sealed == PREFIX && value != PREFIX);
        sealed
    });
    if failed.get() {
        return Err(std::io::Error::other("密钥加密失败"));
    }
    Ok(serde_json::to_string_pretty(&root)?)
}

/// The previous version, with anything an older version left in plain text encrypted.
fn sealed(previous: &[u8]) -> Vec<u8> {
    let text = previous.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(previous);
    let Ok(mut root) = serde_json::from_slice::<Value>(text) else {
        return previous.to_vec();
    };
    if root.is_object() && root["Version"].as_u64().unwrap_or(0) < 2 {
        migrate(&mut root);
    }
    let before = root.clone();
    secrets(&mut root, &protect);
    match root == before {
        true => previous.to_vec(),
        false => serde_json::to_vec_pretty(&root).unwrap_or_else(|_| previous.to_vec()),
    }
}

/// The value is None on a first start and when the file cannot be used.
pub fn open(path: PathBuf) -> (SafeFile, Option<Data>) {
    SafeFile::open(path, checked)
}

pub fn save(data: &Data, file: &mut SafeFile) -> std::io::Result<()> {
    file.write_keeping(&stored(data)?, sealed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safefile::testing;

    #[test]
    fn secrets_are_encrypted_on_disk() {
        let mut request = Request::default();
        request.auth.token = "tok".into();
        request
            .headers
            .push(KeyValue::new("Authorization", "Bearer x"));
        request.headers.push(KeyValue::new("Accept", "a"));
        let mut collection = Folder::collection("c");
        collection.requests.push(request.clone());
        let data = Data {
            collections: vec![collection],
            ..Data::default()
        };
        let dir = testing::folder("api");
        let path = dir.join("api.json");
        save(&data, &mut open(path.clone()).0).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("\"tok\"") && !text.contains("Bearer x"),
            "{text}"
        );
        assert!(text.contains("\"a\""));
        assert_eq!(open(path).1.unwrap().collections[0].requests[0], request);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_or_locked_file_is_not_replaced_by_an_empty_one() {
        let dir = testing::folder("api-bad");
        let path = dir.join("api.json");
        std::fs::write(&path, r#"{"Version":2,"Collections":"secret-marker"}"#).unwrap();
        let (mut file, value) = open(path.clone());
        assert!(value.is_none());
        assert!(!file.explain().unwrap().contains("secret-marker"));
        assert!(save(&Data::default(), &mut file).is_err());
        std::fs::write(&path, r#"{"Version":2}"#).unwrap();
        let held = testing::lock(&path);
        let (mut file, _) = open(path.clone());
        drop(held);
        assert!(save(&Data::default(), &mut file).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"Version":2}"#);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_backup_holds_no_plain_secret_and_foreign_ones_survive() {
        let dir = testing::folder("api-secrets");
        let path = dir.join("api.json");
        let old = r#"{"Version":2,"Globals":[],"Collections":[{"Name":"c","Auth":{"Token":"plain-marker"},"Requests":[{"Auth":{"Password":"dpapi:not-ours"}}]}]}"#;
        std::fs::write(&path, old).unwrap();
        let (mut file, data) = open(path.clone());
        let data = data.unwrap();
        assert_eq!(
            data.collections[0].requests[0].auth.password,
            "dpapi:not-ours"
        );
        save(&data, &mut file).unwrap();
        for name in ["api.json", "api.json.bak"] {
            let text = std::fs::read_to_string(dir.join(name)).unwrap();
            assert!(!text.contains("plain-marker"), "{name}");
            assert!(text.contains("dpapi:not-ours"), "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_backup_of_an_old_format_holds_no_plain_secret() {
        for old in [
            r#"{"Collections":[{"Name":"c","Requests":[{"Headers":"Authorization: plain-marker"}]}]}"#,
            r#"{"Version":2,"Globals":[{"Key":"Authorization","Value":"plain-marker"}]}"#,
        ] {
            let kept = String::from_utf8(sealed(old.as_bytes())).unwrap();
            assert!(!kept.contains("plain-marker"), "{kept}");
        }
        let harmless = br#"{"Collections":[{"Name":"c","Requests":[{"Headers":"A: 1"}]}]}"#;
        assert_eq!(sealed(harmless), harmless);
    }

    #[test]
    fn version_one_is_migrated() {
        let data = parse(
            r##"{"Collections":[{"Name":"c","Requests":[{"Url":"http://x/?a=1","Headers":"A: 1\n#B: 2","Body":"{}"}]}],"Environments":[{"Name":"dev","Variables":"k=v"}],"ActiveEnvironment":"dev"}"##,
        )
        .unwrap();
        let request = &data.collections[0].requests[0];
        assert_eq!(request.headers.len(), 2);
        assert!(!request.headers[1].enabled);
        assert_eq!(request.body.mode, "raw");
        assert_eq!(request.params[0], KeyValue::new("a", "1"));
        assert_eq!(data.active_environment, data.environments[0].id);
        assert_eq!(data.environments[0].variables[0].value, "v");
    }
}
