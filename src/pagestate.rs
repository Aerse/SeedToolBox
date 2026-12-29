//! Remembers what was typed and chosen on the tool pages between sessions, in
//! Data/pages.json. Values are stored by name, so rearranging a page keeps them.

use std::collections::BTreeMap;

use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::{App, AppContext, Context, Entity, Window};

/// Longer texts are not worth keeping.
pub const MAX_TEXT: usize = 100_000;
const FILE: &str = "pages";

#[derive(Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Page(BTreeMap<String, String>);

impl Page {
    pub fn put(&mut self, key: &str, value: impl ToString) {
        let value = value.to_string();
        if value.len() <= MAX_TEXT {
            self.0.insert(key.into(), value);
        }
    }

    pub fn input(&mut self, key: &str, input: &Entity<InputState>, cx: &App) {
        self.put(key, input.read(cx).value());
    }

    pub fn area(&mut self, key: &str, area: &Entity<TextareaState>, cx: &App) {
        self.put(key, area.read(cx).value());
    }

    /// Leaves `target` alone when nothing usable was saved.
    pub fn get<T: std::str::FromStr>(&self, key: &str, target: &mut T) {
        if let Some(value) = self.0.get(key).and_then(|v| v.parse().ok()) {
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
        if let Some(value) = self.0.get(key).cloned() {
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
        if let Some(value) = self.0.get(key).cloned() {
            area.update(cx, |area, cx| area.set_value(value, window, cx));
        }
    }
}

pub trait Persist: 'static + Sized {
    fn save(&self, page: &mut Page, cx: &App);
    fn load(&mut self, page: &Page, window: &mut Window, cx: &mut Context<Self>);
}

type Saver = (&'static str, Box<dyn Fn(&App) -> Page>);

/// The pages being remembered.
#[derive(Default)]
pub struct Pages {
    savers: Vec<Saver>,
    saved: BTreeMap<String, Page>,
}

impl Pages {
    pub fn load() -> Self {
        Self {
            savers: Vec::new(),
            saved: crate::store::load_json(FILE),
        }
    }

    /// Restores `view` and remembers it from now on.
    pub fn attach<V: Persist, C: AppContext>(
        &mut self,
        id: &'static str,
        view: &Entity<V>,
        window: &mut Window,
        cx: &mut C,
    ) {
        if let Some(page) = self.saved.get(id) {
            view.update(cx, |view, cx| view.load(page, window, cx));
        }
        let view = view.clone();
        self.savers.push((
            id,
            Box::new(move |cx| {
                let mut page = Page::default();
                view.read(cx).save(&mut page, cx);
                page
            }),
        ));
    }

    /// Writes the file if anything changed since the last call.
    pub fn flush(&mut self, cx: &App) {
        let mut changed = false;
        for (id, save) in &self.savers {
            let page = save(cx);
            if self.saved.get(*id) != Some(&page) {
                self.saved.insert(id.to_string(), page);
                changed = true;
            }
        }
        if changed && let Err(error) = crate::store::save_json(FILE, &self.saved) {
            eprintln!("saving page state: {error}");
        }
    }
}
