//! Remembers what was typed and chosen on the tool pages between sessions, in
//! Data/pages.json. Values are stored by name, so rearranging a page keeps them.
//! Pages and values this version does not know stay in the file as they are.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{App, Context, Entity, Window};
use serde_json::{Map, Value};

use crate::recovery::{self, Recover};
use crate::safefile::{Backoff, SafeFile};

/// Longer texts are not worth keeping.
pub const MAX_TEXT: usize = 100_000;

type Stored = BTreeMap<String, Value>;

/// What one page has to remember; None for a value that is to be forgotten.
#[derive(Default, Clone, PartialEq)]
pub struct Page(BTreeMap<String, Option<String>>);

impl Page {
    pub fn put(&mut self, key: &str, value: impl ToString) {
        let value = value.to_string();
        let value = (value.len() <= MAX_TEXT).then_some(value);
        self.0.insert(key.into(), value);
    }

    /// Drops a value kept earlier that no longer applies.
    pub fn forget(&mut self, key: &str) {
        self.0.insert(key.into(), None);
    }

    fn value(&self, key: &str) -> Option<&String> {
        self.0.get(key)?.as_ref()
    }

    fn from_stored(stored: &Value) -> Option<Page> {
        let values = stored.as_object()?.iter();
        let text = |(k, v): (&String, &Value)| Some((k.clone(), Some(v.as_str()?.to_string())));
        Some(Page(values.filter_map(text).collect()))
    }

    pub fn input(&mut self, key: &str, input: &Entity<InputState>, cx: &App) {
        self.put(key, input.read(cx).value());
    }

    pub fn area(&mut self, key: &str, area: &Entity<TextareaState>, cx: &App) {
        self.put(key, area.read(cx).value());
    }

    /// Leaves `target` alone when nothing usable was saved.
    pub fn get<T: std::str::FromStr>(&self, key: &str, target: &mut T) {
        if let Some(value) = self.value(key).and_then(|v| v.parse().ok()) {
            *target = value;
        }
    }

    /// A choice among `count` options.
    pub fn choice(&self, key: &str, count: usize, target: &mut usize) {
        let mut value = *target;
        self.get(key, &mut value);
        if value < count {
            *target = value;
        }
    }

    pub fn set_input(
        &self,
        key: &str,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(value) = self.value(key).cloned() {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    pub fn set_area(
        &self,
        key: &str,
        area: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(value) = self.value(key).cloned() {
            area.update(cx, |area, cx| area.set_value(value, window, cx));
        }
    }
}

pub trait Persist: 'static + Sized {
    fn save(&self, page: &mut Page, cx: &App);
    fn load(&mut self, page: &Page, window: &mut Window, cx: &mut Context<Self>);
}

type Loader = Box<dyn Fn(&Page, &mut Window, &mut App)>;

struct Attached {
    id: &'static str,
    save: Box<dyn Fn(&App) -> Page>,
    load: Loader,
    /// The page as last taken over, to tell what the user changed.
    seen: Page,
}

/// The parser's own message may quote what was typed, so only the place is reported.
fn parse(json: &str) -> Result<Stored, String> {
    serde_json::from_str(json)
        .map_err(|e: serde_json::Error| format!("第 {} 行第 {} 列无法识别", e.line(), e.column()))
}

/// Puts `page` into the file's entry `id`, leaving what it does not mention.
fn merge(stored: &mut Stored, id: &str, page: &Page) {
    let entry = stored
        .entry(id.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        // The old version's list of values by position: not ours to interpret or drop.
        let old = std::mem::replace(entry, Value::Object(Map::new()));
        let mut name = format!("{id}.legacy");
        while stored.contains_key(&name) {
            name.push('_');
        }
        stored.insert(name, old);
    }
    let Some(entry) = stored.get_mut(id).and_then(Value::as_object_mut) else {
        return;
    };
    for (key, value) in &page.0 {
        match value {
            Some(value) => entry.insert(key.clone(), value.clone().into()),
            None => entry.remove(key),
        };
    }
}

/// The values that differ from those in `seen`: what the user did to the page since.
fn changes(page: &Page, seen: &Page) -> Page {
    let differing = page.0.iter().filter(|(k, v)| seen.0.get(*k) != Some(*v));
    Page(differing.map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// The pages being remembered.
pub struct Pages {
    file: SafeFile,
    backup: bool,
    stored: Stored,
    attached: Vec<Attached>,
    /// Changes the file does not have yet, to survive reading it again.
    unsaved: BTreeMap<&'static str, Page>,
    /// Why the last save failed.
    error: Option<String>,
    retry: Backoff,
}

/// The file and what to show from it: its own content, else the backup's.
fn read(path: PathBuf) -> (SafeFile, bool, Stored) {
    let (file, stored) = SafeFile::open(path, parse);
    let backup = file.has_backup(parse);
    let stored = stored.unwrap_or_else(|| {
        let mut name = file.path().as_os_str().to_owned();
        name.push(".bak");
        let shown = file
            .trouble()
            .and_then(|_| std::fs::read_to_string(name).ok());
        shown
            .and_then(|json| parse(json.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    });
    (file, backup, stored)
}

impl Pages {
    pub fn load() -> Self {
        Self::open(crate::store::data_dir().join("pages.json"))
    }

    pub fn open(path: PathBuf) -> Self {
        let (file, backup, stored) = read(path);
        Self {
            file,
            backup,
            stored,
            attached: Vec::new(),
            unsaved: BTreeMap::new(),
            error: None,
            retry: Backoff::default(),
        }
    }

    /// Restores `view` and remembers it from now on.
    pub fn attach<V: Persist>(
        &mut self,
        id: &'static str,
        view: &Entity<V>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (saved, loaded) = (view.clone(), view.clone());
        let mut attached = Attached {
            id,
            save: Box::new(move |cx| {
                let mut page = Page::default();
                saved.read(cx).save(&mut page, cx);
                page
            }),
            load: Box::new(move |page, window, cx| {
                loaded.update(cx, |view, cx| view.load(page, window, cx));
            }),
            seen: Page::default(),
        };
        if let Some(page) = self.stored.get(id).and_then(Page::from_stored) {
            (attached.load)(&page, window, cx);
        }
        attached.seen = (attached.save)(cx);
        self.attached.push(attached);
    }

    /// Writes changes unless a failed write is being left alone. Returns a new failure.
    pub fn autosave(&mut self, cx: &App) -> Option<String> {
        self.collect(cx);
        if self.retry.waiting() {
            return None;
        }
        self.write()
    }

    /// Writes changes now. Returns a new failure.
    pub fn flush(&mut self, cx: &App) -> Option<String> {
        self.collect(cx);
        self.write()
    }

    fn collect(&mut self, cx: &App) {
        // Kept apart until the file can be used again.
        if self.file.trouble().is_some() {
            return;
        }
        for attached in &mut self.attached {
            let page = (attached.save)(cx);
            if page == attached.seen {
                continue;
            }
            let unsaved = self.unsaved.entry(attached.id).or_default();
            unsaved.0.extend(changes(&page, &attached.seen).0);
            merge(&mut self.stored, attached.id, &page);
            attached.seen = page;
        }
    }

    fn write(&mut self) -> Option<String> {
        if self.unsaved.is_empty() || self.file.trouble().is_some() {
            return None;
        }
        let result = serde_json::to_string_pretty(&self.stored)
            .map_err(std::io::Error::from)
            .and_then(|json| self.file.write(&json));
        match result {
            Ok(()) => {
                self.unsaved.clear();
                self.error = None;
                self.retry.succeeded();
                None
            }
            Err(error) => {
                self.retry.failed();
                let error = error.to_string();
                let new = self.error.as_ref() != Some(&error);
                self.error = Some(error.clone());
                new.then_some(error)
            }
        }
    }

    /// Whether the last save did not work.
    pub fn failing(&self) -> bool {
        self.error.is_some()
    }

    /// The warning above the page, while the file cannot be used or saved.
    pub fn bar<V: 'static>(
        &self,
        cx: &mut Context<V>,
        act: fn(&mut V, Recover, &mut Window, &mut Context<V>),
    ) -> Option<gpui_kit::Stateful<gpui_kit::Div>> {
        let failed = self.error.as_deref();
        recovery::bar(&self.file, self.backup, true, failed, cx, act)
    }

    /// Reads or replaces the file, then puts what the user changed on top of it.
    pub fn recover(&mut self, way: Recover, window: &mut Window, cx: &mut App) -> Option<String> {
        let result = match way {
            Recover::Retry => {
                let path = self.file.path().to_path_buf();
                (self.file, self.backup, self.stored) = read(path);
                Ok(())
            }
            Recover::Backup => self.file.restore_backup(parse).map(|s| self.stored = s),
            Recover::Empty => self.file.start_over().map(|()| self.stored.clear()),
        };
        if let Err(error) = result {
            return Some(error.to_string());
        }
        self.error = None;
        self.retry.succeeded();
        if self.file.trouble().is_some() {
            return None;
        }
        for attached in &mut self.attached {
            let typed = changes(&(attached.save)(cx), &attached.seen);
            let mut unsaved = self.unsaved.remove(attached.id).unwrap_or_default();
            unsaved.0.extend(typed.0);
            if !unsaved.0.is_empty() {
                merge(&mut self.stored, attached.id, &unsaved);
                self.unsaved.insert(attached.id, unsaved);
            }
            if let Some(page) = self.stored.get(attached.id).and_then(Page::from_stored) {
                (attached.load)(&page, window, cx);
            }
            attached.seen = (attached.save)(cx);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safefile::testing::{folder, lock, pin};
    use gpui_kit::{AppContext, TestAppContext, VisualTestContext};
    use std::fs;
    use std::path::Path;

    /// A page with one text field and one choice.
    struct Probe {
        input: Entity<InputState>,
        choice: String,
    }

    impl Persist for Probe {
        fn save(&self, page: &mut Page, cx: &App) {
            page.input("input", &self.input, cx);
            page.put("choice", &self.choice);
        }

        fn load(&mut self, page: &Page, window: &mut Window, cx: &mut Context<Self>) {
            page.set_input("input", &self.input, window, cx);
            page.get("choice", &mut self.choice);
        }
    }

    struct Blank;
    impl gpui_kit::Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui_kit::IntoElement {
            gpui_kit::Empty
        }
    }

    fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(gpui_kit::component::init);
        cx.add_window_view(|_, _| Blank).1
    }

    fn attach(pages: &mut Pages, id: &'static str, cx: &mut VisualTestContext) -> Entity<Probe> {
        cx.update(|window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx));
            let view = cx.new(|_| Probe {
                input,
                choice: "default".into(),
            });
            pages.attach(id, &view, window, cx);
            view
        })
    }

    fn typed(view: &Entity<Probe>, text: &str, cx: &mut VisualTestContext) {
        let text = text.to_string();
        cx.update(|window, cx| {
            let input = view.read(cx).input.clone();
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        });
    }

    fn shown(view: &Entity<Probe>, cx: &mut VisualTestContext) -> (String, String) {
        cx.update(|_, cx| {
            let view = view.read(cx);
            (view.input.read(cx).value().to_string(), view.choice.clone())
        })
    }

    fn flush(pages: &mut Pages, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| pages.flush(cx))
    }

    fn json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    const OBJECTS: [&str; 18] = [
        "diff",
        "encode",
        "base64",
        "time",
        "regex",
        "hash",
        "image",
        "rename",
        "duplicates",
        "diskusage",
        "compress",
        "format",
        "convert",
        "keep-awake",
        "env",
        "topmost",
        "processes",
        "color",
    ];
    const ARRAYS: [&str; 4] = ["reminders", "api", "monitor", "env-vars"];

    /// What an upgraded install has: 18 pages by name and 4 of the old positional lists.
    fn mixed(dir: &Path) -> (PathBuf, Value) {
        let mut all = Map::new();
        for id in OBJECTS {
            let page = serde_json::json!({"input": format!("{id} 中文"), "extra": "kept"});
            all.insert(id.into(), page);
        }
        for id in ARRAYS {
            all.insert(id.into(), serde_json::json!(["True", null, "2"]));
        }
        let path = dir.join("pages.json");
        let all = Value::Object(all);
        fs::write(&path, format!("\u{feff}{all}")).unwrap();
        fs::write(
            dir.join("pages.json.bak"),
            r#"{"compress":{"input":"stale"}}"#,
        )
        .unwrap();
        (path, all)
    }

    fn files(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn only_what_the_user_changed_is_replayed() {
        let mut seen = Page::default();
        seen.put("left", "");
        seen.put("right", "r");
        seen.forget("file1");
        let mut page = seen.clone();
        page.put("left", "typed");
        // "file1" was not kept before either, so a stored one stays.
        let changed = changes(&page, &seen);
        assert_eq!(changed.0.keys().collect::<Vec<_>>(), ["left"]);
        page.forget("right");
        assert_eq!(changes(&page, &seen).0["right"], None);
    }

    #[gpui_kit::test]
    fn old_and_new_pages_share_a_file(cx: &mut TestAppContext) {
        let dir = folder("pages-mixed");
        let (path, all) = mixed(&dir);
        let original = fs::read(&path).unwrap();
        let cx = window(cx);
        let mut pages = Pages::open(path.clone());
        let views: Vec<_> = OBJECTS
            .iter()
            .map(|id| attach(&mut pages, id, cx))
            .collect();
        for (id, view) in OBJECTS.iter().zip(&views) {
            assert_eq!(shown(view, cx).0, format!("{id} 中文"));
        }
        // Opening and closing writes nothing.
        assert_eq!(flush(&mut pages, cx), None);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(files(&dir), 2);

        typed(&views[10], "changed", cx);
        assert_eq!(flush(&mut pages, cx), None);
        let mut expected = all;
        expected["compress"]["input"] = "changed".into();
        expected["compress"]["choice"] = "default".into();
        assert_eq!(json(&path), expected);
        assert_eq!(fs::read(dir.join("pages.json.bak")).unwrap(), original);
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn one_odd_page_does_not_cost_the_others(cx: &mut TestAppContext) {
        let dir = folder("pages-odd");
        let path = dir.join("pages.json");
        fs::write(
            &path,
            r#"{"diff":["old"],"hash":{"input":"h","choice":7},"time":"?","new-page":{"a":1}}"#,
        )
        .unwrap();
        let cx = window(cx);
        let mut pages = Pages::open(path.clone());
        let diff = attach(&mut pages, "diff", cx);
        let hash = attach(&mut pages, "hash", cx);
        assert_eq!(shown(&hash, cx), ("h".into(), "default".into()));
        typed(&diff, "d", cx);
        typed(&hash, "i", cx);
        assert_eq!(flush(&mut pages, cx), None);
        let saved = json(&path);
        assert_eq!(saved["diff"]["input"], "d");
        assert_eq!(saved["diff.legacy"], serde_json::json!(["old"]));
        assert_eq!(saved["hash"]["input"], "i");
        assert_eq!(saved["time"], "?");
        assert_eq!(saved["new-page"]["a"], 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn long_texts_are_not_kept(cx: &mut TestAppContext) {
        let dir = folder("pages-long");
        let path = dir.join("pages.json");
        fs::write(&path, "{}").unwrap();
        let cx = window(cx);
        let mut pages = Pages::open(path.clone());
        let view = attach(&mut pages, "diff", cx);
        typed(&view, &"x".repeat(MAX_TEXT), cx);
        flush(&mut pages, cx);
        assert_eq!(
            json(&path)["diff"]["input"].as_str().unwrap().len(),
            MAX_TEXT
        );
        // One byte more is not kept, and the shorter earlier text does not stand in for it.
        typed(&view, &"x".repeat(MAX_TEXT + 1), cx);
        flush(&mut pages, cx);
        assert!(json(&path)["diff"].get("input").is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn a_damaged_file_is_shown_from_the_backup_and_not_written(cx: &mut TestAppContext) {
        let dir = folder("pages-cut");
        let path = dir.join("pages.json");
        let cut = r#"{"diff":{"input":"ne"#;
        fs::write(&path, cut).unwrap();
        fs::write(dir.join("pages.json.bak"), r#"{"diff":{"input":"old"}}"#).unwrap();
        let cx = window(cx);
        let mut pages = Pages::open(path.clone());
        let view = attach(&mut pages, "diff", cx);
        assert_eq!(shown(&view, cx).0, "old");
        typed(&view, "typed", cx);
        assert_eq!(flush(&mut pages, cx), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), cut);
        assert_eq!(files(&dir), 2);

        // Restoring keeps what was typed since, and writes it.
        cx.update(|window, cx| pages.recover(Recover::Backup, window, cx));
        assert_eq!(shown(&view, cx).0, "typed");
        flush(&mut pages, cx);
        assert_eq!(json(&path)["diff"]["input"], "typed");
        assert_eq!(files(&dir), 3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn a_locked_file_fills_the_pages_once_it_can_be_read(cx: &mut TestAppContext) {
        let dir = folder("pages-locked");
        let path = dir.join("pages.json");
        let original = r#"{"diff":{"input":"mine"}}"#;
        fs::write(&path, original).unwrap();
        let cx = window(cx);
        let held = lock(&path);
        let mut pages = Pages::open(path.clone());
        let view = attach(&mut pages, "diff", cx);
        drop(held);
        flush(&mut pages, cx);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        cx.update(|window, cx| pages.recover(Recover::Retry, window, cx));
        assert_eq!(shown(&view, cx).0, "mine");
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn typing_while_locked_keeps_the_other_fields(cx: &mut TestAppContext) {
        let dir = folder("pages-typed");
        let path = dir.join("pages.json");
        fs::write(&path, r#"{"diff":{"input":"mine","choice":"kept"}}"#).unwrap();
        let cx = window(cx);
        let held = lock(&path);
        let mut pages = Pages::open(path.clone());
        let view = attach(&mut pages, "diff", cx);
        drop(held);
        typed(&view, "typed", cx);
        flush(&mut pages, cx);
        cx.update(|window, cx| pages.recover(Recover::Retry, window, cx));
        assert_eq!(shown(&view, cx), ("typed".into(), "kept".into()));
        flush(&mut pages, cx);
        let saved = json(&path);
        assert_eq!(saved["diff"]["input"], "typed");
        assert_eq!(saved["diff"]["choice"], "kept");
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn rereading_a_file_changed_elsewhere_keeps_both_edits(cx: &mut TestAppContext) {
        let dir = folder("pages-changed");
        let path = dir.join("pages.json");
        fs::write(&path, "{}").unwrap();
        let cx = window(cx);
        let mut pages = Pages::open(path.clone());
        let view = attach(&mut pages, "diff", cx);
        fs::write(&path, r#"{"diff":{"choice":"theirs"}}"#).unwrap();
        typed(&view, "mine", cx);
        assert!(flush(&mut pages, cx).is_some());
        assert_eq!(json(&path)["diff"]["choice"], "theirs");
        cx.update(|window, cx| pages.recover(Recover::Retry, window, cx));
        assert_eq!(flush(&mut pages, cx), None);
        let saved = json(&path);
        assert_eq!(saved["diff"]["input"], "mine");
        assert_eq!(saved["diff"]["choice"], "theirs");
        fs::remove_dir_all(dir).unwrap();
    }

    #[gpui_kit::test]
    fn a_failed_save_is_repeated_without_new_input(cx: &mut TestAppContext) {
        let dir = folder("pages-retry");
        let path = dir.join("pages.json");
        fs::write(&path, "{}").unwrap();
        let cx = window(cx);
        let mut pages = Pages::open(path.clone());
        let view = attach(&mut pages, "diff", cx);
        typed(&view, "once", cx);
        let held = pin(&path);
        assert!(cx.update(|_, cx| pages.autosave(cx)).is_some());
        assert!(pages.failing());
        drop(held);
        // Left alone for two seconds, then written without another keystroke.
        assert!(cx.update(|_, cx| pages.autosave(cx)).is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        std::thread::sleep(std::time::Duration::from_millis(2100));
        cx.update(|_, cx| pages.autosave(cx));
        assert!(!pages.failing());
        assert_eq!(json(&path)["diff"]["input"], "once");
        fs::remove_dir_all(dir).unwrap();
    }
}
