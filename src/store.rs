//! Data\launcher.json, in the same format as the C# version. Unknown fields survive a save.

use std::{fs, io, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Item {
    pub name: String,
    pub path: String,
    pub arguments: String,
    pub working_directory: String,
    pub run_as_admin: bool,
    pub icon_path: String,
    pub remarks: String,
    pub run_count: u32,
    pub last_run: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Item {
    pub fn hotkey(&self) -> &str {
        self.extra
            .get("Hotkey")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    pub fn set_hotkey(&mut self, text: &str) {
        self.extra.insert("Hotkey".into(), Value::from(text));
    }
}

impl Group {
    /// "Large", "Small" or "List", as the C# version writes it.
    pub fn view(&self) -> &str {
        self.extra
            .get("View")
            .and_then(Value::as_str)
            .unwrap_or("Large")
    }

    pub fn set_view(&mut self, view: &str) {
        self.extra.insert("View".into(), Value::from(view));
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Group {
    pub name: String,
    pub items: Vec<Item>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Engine {
    pub prefix: String,
    pub name: String,
    pub url: String,
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new("", "", "")
    }
}

impl Engine {
    fn new(prefix: &str, name: &str, url: &str) -> Self {
        Self {
            prefix: prefix.into(),
            name: name.into(),
            url: url.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Data {
    pub groups: Vec<Group>,
    pub hotkey: String,
    pub search_engines: Vec<Engine>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Data {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            hotkey: "Ctrl+Q".into(),
            search_engines: vec![
                Engine::new("g", "Google", "https://www.google.com/search?q={0}"),
                Engine::new("bd", "百度", "https://www.baidu.com/s?wd={0}"),
                Engine::new("bing", "必应", "https://www.bing.com/search?q={0}"),
            ],
            extra: Map::new(),
        }
    }
}

impl Data {
    fn window(&self, key: &str) -> Option<&Value> {
        self.extra.get("Window")?.get(key)
    }

    pub fn set_window(&mut self, key: &str, value: Value) {
        let window = self
            .extra
            .entry("Window")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(map) = window.as_object_mut() {
            map.insert(key.into(), value);
        }
    }

    /// The toolbox's last page and whether its sidebar is collapsed.
    pub fn toolbox_state(&self) -> (Option<String>, bool) {
        let page = self.window("LastPage").and_then(Value::as_str);
        let collapsed = self.window("NavCollapsed").and_then(Value::as_bool);
        (page.map(str::to_string), collapsed.unwrap_or(false))
    }

    pub fn size_locked(&self) -> bool {
        self.window("SizeLocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// (left, top) if saved, and (width, height).
    pub fn window_bounds(&self) -> (Option<(f32, f32)>, (f32, f32)) {
        let number = |key| self.window(key).and_then(Value::as_f64).map(|v| v as f32);
        let size = (
            number("Width").unwrap_or(460.).max(360.),
            number("Height").unwrap_or(640.).max(360.),
        );
        (number("Left").zip(number("Top")), size)
    }
}

/// The portable data folder next to the exe.
pub fn data_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().map(|p| p.join("Data")).unwrap_or_default()
}

pub fn parse(json: &str) -> serde_json::Result<Data> {
    serde_json::from_str(json.trim_start_matches('\u{feff}'))
}

/// A missing file gives the defaults; a broken one is an error, so it is never overwritten.
pub fn load() -> Result<Data, String> {
    let path = data_dir().join("launcher.json");
    match fs::read_to_string(&path) {
        Ok(json) => parse(&json).map_err(|e| format!("{} 格式错误：{e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Data::default()),
        Err(e) => Err(format!("无法读取 {}：{e}", path.display())),
    }
}

/// Writes a temporary file first and keeps the previous version as .bak.
pub fn save(data: &Data) -> io::Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir)?;
    let path = dir.join("launcher.json");
    let temp = dir.join("launcher.json.tmp");
    fs::write(&temp, serde_json::to_string_pretty(data)?)?;
    if path.exists() {
        fs::copy(&path, dir.join("launcher.json.bak"))?;
    }
    fs::rename(temp, path)
}

/// Reads `Data/<name>.json` as the old app did: a broken file is copied aside and the
/// previous version (.bak) is used instead.
pub fn load_json<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    let path = data_dir().join(format!("{name}.json"));
    let read = |path: &PathBuf| -> Option<serde_json::Result<T>> {
        let json = fs::read_to_string(path).ok()?;
        Some(serde_json::from_str(json.trim_start_matches('\u{feff}')))
    };
    match read(&path) {
        Some(Ok(value)) => return value,
        Some(Err(_)) => {
            let stamp = chrono::Local::now().format("%Y%m%d%H%M%S");
            let _ = fs::copy(
                &path,
                data_dir().join(format!("{name}.json.broken-{stamp}")),
            );
        }
        None => {}
    }
    let backup = data_dir().join(format!("{name}.json.bak"));
    read(&backup).and_then(Result::ok).unwrap_or_default()
}

/// Writes `Data/<name>.json` the way [`save`] writes the launcher.
pub fn save_json<T: serde::Serialize>(name: &str, value: &T) -> io::Result<()> {
    let dir = data_dir();
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.json"));
    let temp = dir.join(format!("{name}.json.tmp"));
    fs::write(&temp, serde_json::to_string_pretty(value)?)?;
    if path.exists() {
        fs::copy(&path, dir.join(format!("{name}.json.bak")))?;
    }
    fs::rename(temp, path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_unknown_fields() {
        let json = "\u{feff}{\"Groups\":[{\"Name\":\"a\",\"View\":\"List\",\"Items\":[{\"Name\":\"n\",\"Hotkey\":\"F2\"}]}],\"Window\":{\"Width\":460.0}}";
        let out = serde_json::to_value(super::parse(json).unwrap()).unwrap();
        assert_eq!(out["Window"]["Width"], 460.0);
        assert_eq!(out["Groups"][0]["View"], "List");
        assert_eq!(out["Groups"][0]["Items"][0]["Hotkey"], "F2");
    }
}
