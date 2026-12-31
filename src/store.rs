//! Data\launcher.json, in the same format as the C# version. Unknown fields survive a save.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use gpui_kit::{Context, Div, Stateful, Task, Window};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::{
    recovery::Recover,
    safefile::{Backoff, SafeFile, Trouble},
};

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
    load_from(&data_dir().join("launcher.json"))
}

fn load_from(path: &Path) -> Result<Data, String> {
    match fs::read_to_string(path) {
        Ok(json) => parse(&json).map_err(|e| format!("{} 格式错误：{e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let backup = path.with_extension("json.bak");
            if backup.try_exists().unwrap_or(true) {
                Err(format!(
                    "{} 不见了，备份是 {}，改回原名后重启",
                    path.display(),
                    backup.display()
                ))
            } else {
                Ok(Data::default())
            }
        }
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

/// Parses a settings file. The error says where, not what: the text may be private.
pub fn parse_json<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| format!("第 {} 行第 {} 列看不懂", e.line(), e.column()))
}

fn json_path(name: &str) -> PathBuf {
    data_dir().join(format!("{name}.json"))
}

/// Opens a settings file for whoever keeps its value and saves it later. While the file
/// cannot be used the value shown is the previous version's, or the defaults, and the
/// [`SafeFile`] refuses to write either of them.
pub fn open_at<T: DeserializeOwned + Default>(path: PathBuf) -> (SafeFile, T) {
    let (file, value) = SafeFile::open(path, parse_json::<T>);
    let value = value.or_else(|| file.trouble().and_then(|_| file.backup(parse_json::<T>)));
    (file, value.unwrap_or_default())
}

/// [`open_at`] for `Data/<name>.json`.
pub fn open_json<T: DeserializeOwned + Default>(name: &str) -> (SafeFile, T) {
    open_at(json_path(name))
}

/// Reads `Data/<name>.json` for a look only.
pub fn load_json<T: DeserializeOwned + Default>(name: &str) -> T {
    open_json(name).1
}

pub fn write_json<T: Serialize>(file: &mut SafeFile, value: &T) -> io::Result<()> {
    file.write(&serde_json::to_string_pretty(value)?)
}

/// Makes a damaged settings file usable again, keeping the damaged copy. Only for
/// settings the user can simply choose again; a file that cannot be read is left alone.
pub fn heal(file: &mut SafeFile) -> io::Result<()> {
    match file.trouble() {
        None => Ok(()),
        Some(Trouble::Broken(_) | Trouble::Missing) => {
            if file.has_backup(parse_json::<Value>) {
                file.restore_backup(parse_json::<Value>).map(|_| ())
            } else {
                file.start_over()
            }
        }
        Some(_) => Err(io::Error::other(file.explain().unwrap_or_default())),
    }
}

/// Reads, changes and writes in one go, for settings nothing keeps in memory.
pub fn update_at<T: DeserializeOwned + Serialize + Default>(
    path: PathBuf,
    change: impl FnOnce(&mut T),
) -> io::Result<T> {
    let (mut file, mut value) = open_at::<T>(path);
    heal(&mut file)?;
    change(&mut value);
    write_json(&mut file, &value)?;
    Ok(value)
}

/// [`update_at`] for `Data/<name>.json`.
pub fn update_json<T: DeserializeOwned + Serialize + Default>(
    name: &str,
    change: impl FnOnce(&mut T),
) -> io::Result<T> {
    update_at(json_path(name), change)
}

/// Takes the way out the user chose and returns the value to use from now on.
pub fn recover<T: DeserializeOwned + Default>(
    file: &mut SafeFile,
    way: Recover,
) -> Result<T, String> {
    match way {
        Recover::Retry => {
            let (read, value) = open_at(file.path().to_path_buf());
            *file = read;
            Ok(value)
        }
        Recover::Backup => file
            .restore_backup(parse_json::<T>)
            .map_err(|e| format!("恢复失败：{e}")),
        Recover::Empty => file
            .start_over()
            .map(|()| T::default())
            .map_err(|e| format!("操作失败：{e}")),
    }
}

/// A settings file kept with its value in memory, and how the last save went.
#[derive(Clone)]
pub struct Kept {
    pub file: SafeFile,
    pub failed: Option<String>,
    backoff: Backoff,
    backup: bool,
}

impl Kept {
    pub fn open<T: DeserializeOwned + Default>(path: PathBuf) -> (Self, T) {
        let (file, value) = open_at(path);
        let kept = Kept {
            backup: file.has_backup(parse_json::<T>),
            file,
            failed: None,
            backoff: Backoff::default(),
        };
        (kept, value)
    }

    /// [`Self::open`] for `Data/<name>.json`.
    pub fn json<T: DeserializeOwned + Default>(name: &str) -> (Self, T) {
        Self::open(json_path(name))
    }

    /// Nothing read from the file can be trusted, so there is nothing to edit.
    pub fn locked(&self) -> bool {
        crate::recovery::locked(&self.file)
    }

    /// Why nothing is being saved, in words.
    pub fn explain(&self) -> Option<String> {
        self.file.explain()
    }

    pub fn save<T: Serialize>(&mut self, value: &T) -> bool {
        match write_json(&mut self.file, value) {
            Ok(()) => {
                self.failed = None;
                self.backoff.succeeded();
                true
            }
            Err(e) => {
                self.failed = Some(e.to_string());
                self.backoff.failed();
                false
            }
        }
    }

    /// Saves settings the user can choose again: a damaged file is set aside first. One
    /// that could not be read is read again into `value` instead of being replaced.
    pub fn save_over<T: DeserializeOwned + Serialize + Default>(
        &mut self,
        value: &mut T,
    ) -> Result<(), String> {
        if matches!(
            self.file.trouble(),
            Some(Trouble::Unreadable(_) | Trouble::Changed)
        ) {
            self.failed = None;
            *value = self.recover(Recover::Retry, value)?;
            return Err(self
                .explain()
                .unwrap_or_else(|| "原设置刚才读不出，现在读回来了，请再改一次".to_string()));
        }
        heal(&mut self.file).map_err(|e| format!("保存失败：{e}"))?;
        match self.save(value) {
            true => Ok(()),
            false => Err(format!(
                "保存失败：{}",
                self.failed.as_deref().unwrap_or("")
            )),
        }
    }

    /// A save failed and trying again could work.
    pub fn retrying(&self) -> bool {
        self.failed.is_some() && self.file.trouble().is_none()
    }

    /// [`Self::retrying`], and the wait is over.
    pub fn retry_due(&self) -> bool {
        self.retrying() && !self.backoff.waiting()
    }

    /// [`recover`]. Changes in `current` that were never saved are kept beside the file.
    pub fn recover<T: DeserializeOwned + Serialize + Default>(
        &mut self,
        way: Recover,
        current: &T,
    ) -> Result<T, String> {
        if self.failed.is_some() && !self.locked() {
            let json = serde_json::to_vec_pretty(current).map_err(|e| e.to_string())?;
            set_unsaved(self.file.path(), &json)
                .map_err(|e| format!("未保存的改动另存失败，没有重读：{e}"))?;
        }
        let value = recover(&mut self.file, way)?;
        self.backup = self.file.has_backup(parse_json::<T>);
        self.failed = None;
        self.backoff.succeeded();
        Ok(value)
    }

    /// The bar to show on the page of this file, if anything is wrong.
    pub fn bar<V: 'static>(
        &self,
        cx: &mut Context<V>,
        act: impl Fn(&mut V, Recover, &mut Window, &mut Context<V>) + Clone + 'static,
    ) -> Option<Stateful<Div>> {
        let failed = self.failed.as_deref().filter(|_| !self.locked());
        crate::recovery::bar(&self.file, self.backup, true, failed, cx, act)
    }

    /// Saves on the way out what is `pending` or failed before, and if that is not
    /// possible puts it beside the file and says so.
    /// False if `value` did not reach the file.
    pub fn close<T: Serialize>(&mut self, value: &T, pending: bool) -> bool {
        if (pending || self.failed.is_some()) && !self.locked() && !self.save(value) {
            let json = serde_json::to_vec_pretty(value).unwrap_or_default();
            rescue(self.file.path(), &json, self.failed.as_deref());
            return false;
        }
        true
    }
}

/// A name next to `path` for changes that could not go into it.
fn unsaved(path: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S%3f");
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".unsaved-{stamp}"));
    name.into()
}

/// Keeps changes that could not go into `path` in a file next to it.
pub fn set_unsaved(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(unsaved(path), bytes)
}

/// Writes `bytes` beside `path`, which could not be saved, and tells the user.
pub fn rescue(path: &Path, bytes: &[u8], why: Option<&str>) {
    let copy = unsaved(path);
    let why = why.unwrap_or("未知原因");
    let message = match fs::write(&copy, bytes) {
        Ok(()) => format!(
            "退出时没能保存 {}：{why}\n\n改动另存到了 {}，请在需要时手动改回原名。",
            path.display(),
            copy.display()
        ),
        Err(e) => format!(
            "退出时没能保存 {}：{why}\n另存一份也失败了：{e}\n最近的改动会丢失。",
            path.display()
        ),
    };
    // No window to answer in the tests.
    if !cfg!(test) {
        crate::win::alert(&message);
    }
}

/// Runs `tick` every second until it says nothing is left to retry.
pub fn retry_until<V: 'static>(
    cx: &mut Context<V>,
    tick: fn(&mut V, &mut Context<V>) -> bool,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this.update(cx, tick).unwrap_or(true) {
                break;
            }
        }
    })
}

/// Writes a list nobody would miss. Anything the user typed goes through [`open_json`].
pub fn save_cache<T: Serialize>(name: &str, value: &T) -> io::Result<()> {
    let path = json_path(name);
    let temp = path.with_extension("json.tmp");
    fs::create_dir_all(data_dir())?;
    fs::write(&temp, serde_json::to_string_pretty(value)?)?;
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

    use super::*;
    use crate::safefile::testing;
    use std::fs;

    #[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
    #[serde(default)]
    struct Sample {
        n: u32,
    }

    fn text(path: &std::path::Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_settings_file_is_created_and_read_back() {
        let dir = testing::folder("json-first");
        let path = dir.join("a.json");
        let (mut file, value) = open_at::<Sample>(path.clone());
        assert!(value == Sample::default() && file.trouble().is_none());
        write_json(&mut file, &Sample { n: 1 }).unwrap();
        write_json(&mut file, &Sample { n: 2 }).unwrap();
        // Saving the same again keeps the previous version.
        write_json(&mut file, &Sample { n: 2 }).unwrap();
        assert_eq!(open_at::<Sample>(path.clone()).1, Sample { n: 2 });
        assert!(text(&dir.join("a.json.bak")).contains("1"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_read_failure_never_lets_the_defaults_replace_the_file() {
        let dir = testing::folder("json-locked");
        let path = dir.join("a.json");
        fs::write(&path, r#"{"n":7}"#).unwrap();
        let held = testing::lock(&path);
        let (mut file, value) = open_at::<Sample>(path.clone());
        assert_eq!(value, Sample::default());
        assert!(update_at::<Sample>(path.clone(), |s| s.n = 1).is_err());
        drop(held);
        assert!(write_json(&mut file, &value).is_err());
        assert_eq!(text(&path), r#"{"n":7}"#);
        assert_eq!(
            recover::<Sample>(&mut file, Recover::Retry).unwrap(),
            Sample { n: 7 }
        );
        write_json(&mut file, &Sample { n: 8 }).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_file_shows_the_backup_and_keeps_both() {
        let dir = testing::folder("json-broken");
        let path = dir.join("a.json");
        fs::write(&path, r#"{"n":"private"#).unwrap();
        fs::write(dir.join("a.json.bak"), r#"{"n":3}"#).unwrap();
        let (mut file, value) = open_at::<Sample>(path.clone());
        assert_eq!(value, Sample { n: 3 });
        assert!(matches!(file.trouble(), Some(Trouble::Broken(e)) if !e.contains("private")));
        assert!(write_json(&mut file, &value).is_err());
        assert_eq!(text(&dir.join("a.json.bak")), r#"{"n":3}"#);
        assert_eq!(
            recover::<Sample>(&mut file, Recover::Backup).unwrap(),
            Sample { n: 3 }
        );
        write_json(&mut file, &Sample { n: 4 }).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_write_can_be_repeated() {
        let dir = testing::folder("json-pinned");
        let path = dir.join("a.json");
        fs::write(&path, r#"{"n":1}"#).unwrap();
        let (mut file, _) = open_at::<Sample>(path.clone());
        let held = testing::pin(&path);
        assert!(write_json(&mut file, &Sample { n: 2 }).is_err());
        assert_eq!(text(&path), r#"{"n":1}"#);
        drop(held);
        write_json(&mut file, &Sample { n: 2 }).unwrap();
        assert_eq!(open_at::<Sample>(path).1, Sample { n: 2 });
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn choosing_again_sets_a_damaged_file_aside() {
        let dir = testing::folder("json-heal");
        let path = dir.join("a.json");
        fs::write(&path, "half").unwrap();
        fs::write(dir.join("a.json.bak"), r#"{"n":3}"#).unwrap();
        let (mut kept, mut value) = Kept::open::<Sample>(path.clone());
        value.n += 1;
        kept.save_over(&mut value).unwrap();
        assert_eq!(open_at::<Sample>(path.clone()).1, Sample { n: 4 });
        assert!(text(&dir.join("a.json.bak")).contains("3"));
        let aside = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.to_string_lossy().contains(".broken-"))
            .unwrap();
        assert_eq!(text(&aside), "half");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn choosing_again_reads_an_unreadable_file_first() {
        let dir = testing::folder("json-reread");
        let path = dir.join("a.json");
        fs::write(&path, r#"{"n":7}"#).unwrap();
        let held = testing::lock(&path);
        let (mut kept, mut value) = Kept::open::<Sample>(path.clone());
        value.n = 1;
        assert!(kept.save_over(&mut value).is_err());
        drop(held);
        // The first try after it is free only reads the real settings back.
        value.n = 1;
        assert!(kept.save_over(&mut value).is_err());
        assert_eq!(value, Sample { n: 7 });
        assert_eq!(text(&path), r#"{"n":7}"#);
        value.n = 8;
        kept.save_over(&mut value).unwrap();
        assert_eq!(open_at::<Sample>(path).1, Sample { n: 8 });
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_launcher_file_with_a_backup_is_an_error() {
        let dir = testing::folder("launcher-missing");
        let path = dir.join("launcher.json");
        assert!(load_from(&path).is_ok());
        fs::write(dir.join("launcher.json.bak"), "{}").unwrap();
        assert!(load_from(&path).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
