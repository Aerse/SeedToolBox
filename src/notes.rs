//! Quick notes: notes.json (the old app's format), the list page and the desktop stickies.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{Local, NaiveDateTime};
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::recovery::Recover;
use crate::safefile::Trouble;
use crate::store::Kept;
use crate::sync::{engine::NoteDoc, merge::Changes};
use crate::{dialogs, store, win};

/// Name and background of a sticky note; `Note::color` is the index.
const COLORS: [(&str, u32); 6] = [
    ("黄", 0xFFF4B8),
    ("绿", 0xD9F5D0),
    ("蓝", 0xD6E9FF),
    ("粉", 0xFFDDE6),
    ("紫", 0xE8DDFF),
    ("灰", 0xEDEDED),
];

/// Newtonsoft writes an unplaced window's position as the string "NaN".
fn read_position<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(value.as_f64().filter(|v| v.is_finite()))
}

fn write_position<S: Serializer>(value: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(v) => s.serialize_f64(*v),
        None => s.serialize_str("NaN"),
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "PascalCase", default)]
struct Note {
    id: String,
    text: String,
    color: usize,
    open: bool,
    topmost: bool,
    #[serde(deserialize_with = "read_position", serialize_with = "write_position")]
    left: Option<f64>,
    #[serde(deserialize_with = "read_position", serialize_with = "write_position")]
    top: Option<f64>,
    width: f64,
    height: f64,
    created: String,
    updated: String,
}

impl Default for Note {
    fn default() -> Self {
        Self {
            id: crate::api::model::new_id(),
            text: String::new(),
            color: 0,
            open: false,
            topmost: false,
            left: None,
            top: None,
            width: 280.,
            height: 240.,
            created: stamp(),
            updated: stamp(),
        }
    }
}

impl Note {
    fn title(&self) -> String {
        self.text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("（空白笔记）")
            .into()
    }

    fn background(&self) -> Rgba {
        rgb(COLORS[self.color.min(COLORS.len() - 1)].1)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct File {
    hotkey: String,
    page_hotkey: String,
    notes: Vec<Note>,
}

impl Default for File {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Shift+N".into(),
            page_hotkey: String::new(),
            notes: Vec::new(),
        }
    }
}

fn stamp() -> String {
    Local::now()
        .naive_local()
        .format("%Y-%m-%dT%H:%M:%S%.3f")
        .to_string()
}

/// "2026-01-02 03:04" from the stored time, with or without an offset.
fn short_time(text: &str) -> String {
    let start = text.get(..19).unwrap_or(text);
    start
        .parse::<NaiveDateTime>()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// The saved "new note" and "open the notes page" hotkeys.
pub fn saved_hotkeys() -> [String; 2] {
    let file: File = store::load_json("notes");
    [file.hotkey, file.page_hotkey]
}

fn forget_synced(path: &std::path::Path) -> std::io::Result<()> {
    match path.parent() {
        Some(data) => crate::sync::files::forget_known(data, true, false),
        None => Ok(()),
    }
}

pub struct Notes {
    file: File,
    kept: Kept,
    retry: Option<Task<()>>,
    _reread: Option<Task<()>>,
    windows: HashMap<String, AnyWindowHandle>,
    save_task: Option<Task<()>>,
    _quit: Subscription,
}

impl Notes {
    /// Whether the latest changes are not on disk.
    pub fn failing(&self) -> bool {
        self.kept.failed.is_some()
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let quit = cx.on_app_quit(|this, _| {
            let pending = this.save_task.take().is_some();
            // What the next start will not find was not deleted by the user.
            if !this.kept.close(&this.file, pending)
                && let Err(e) = forget_synced(this.kept.file.path())
            {
                crate::diag::error("sync", "forget-notes", crate::diag::Cause::io(&e));
            }
            async {}
        });
        Self::open(Kept::json("notes"), quit, cx)
    }

    fn open((kept, file): (Kept, File), quit: Subscription, cx: &mut Context<Self>) -> Self {
        if !kept.locked()
            && !kept.file.path().exists()
            && let Err(e) = forget_synced(kept.file.path())
        {
            crate::diag::error("sync", "forget-notes", crate::diag::Cause::io(&e));
        }
        // Another program may only be holding the file for a moment.
        let reread = matches!(kept.file.trouble(), Some(Trouble::Unreadable(_))).then(|| {
            store::retry_until(cx, |this: &mut Self, cx| {
                if this.locked() {
                    let (kept, file) = Kept::open(this.kept.file.path().to_path_buf());
                    let lost = !kept.file.path().exists();
                    if !kept.locked() && (!lost || forget_synced(kept.file.path()).is_ok()) {
                        (this.kept, this.file) = (kept, file);
                        this.restore(cx);
                        cx.notify();
                    }
                }
                !this.locked()
            })
        });
        Self {
            _reread: reread,
            file,
            kept,
            retry: None,
            windows: HashMap::new(),
            save_task: None,
            _quit: quit,
        }
    }

    /// Whether notes.json could not be read, so that nothing may be changed.
    pub fn locked(&self) -> bool {
        self.kept.locked()
    }

    /// Why notes cannot be saved, in words.
    pub fn trouble(&self) -> Option<String> {
        self.kept.explain()
    }

    pub fn recover(&mut self, way: Recover, cx: &mut Context<Self>) {
        // Before the list is replaced: sync must not take what is missing as deleted.
        // Reading again does that too once the file is no longer the one we knew.
        let replaced = !matches!(way, Recover::Retry)
            || matches!(
                self.kept.file.trouble(),
                Some(Trouble::Changed | Trouble::Broken(_) | Trouble::Missing)
            );
        if replaced && let Err(e) = forget_synced(self.kept.file.path()) {
            return crate::toast::show(format!("同步记录更新失败，没有执行：{e}"), cx);
        }
        match self.kept.recover(way, &self.file) {
            Ok(file) => {
                if !self.kept.file.path().exists()
                    && let Err(e) = forget_synced(self.kept.file.path())
                {
                    crate::diag::error("sync", "forget-notes", crate::diag::Cause::io(&e));
                }
                // The stickies hold their own copy of the text.
                let open: Vec<String> = self.windows.keys().cloned().collect();
                for id in open {
                    self.close_window(&id, cx);
                }
                self.file = file;
                self.save_task = None;
                self.restore(cx);
            }
            Err(e) => crate::toast::show(e, cx),
        }
        cx.notify();
    }

    /// The texts of the "new note" and "open the notes page" hotkeys.
    pub fn hotkeys(&self) -> [String; 2] {
        [self.file.hotkey.clone(), self.file.page_hotkey.clone()]
    }

    pub fn set_hotkeys(&mut self, texts: [String; 2], cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        [self.file.hotkey, self.file.page_hotkey] = texts;
        self.changed(cx);
    }

    /// The notes as sync carries them.
    pub fn sync_list(&self) -> Vec<NoteDoc> {
        self.file
            .notes
            .iter()
            .map(|n| NoteDoc {
                id: n.id.clone(),
                text: n.text.clone(),
                color: n.color,
                created: n.created.clone(),
                updated: n.updated.clone(),
                ..Default::default()
            })
            .collect()
    }

    pub fn sync_apply(&mut self, changes: Changes<NoteDoc>, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        for id in &changes.remove {
            self.close_window(id, cx);
        }
        self.file.notes.retain(|n| !changes.remove.contains(&n.id));
        let mut reopen = Vec::new();
        for doc in changes.update {
            if let Some(note) = self.file.notes.iter_mut().find(|n| n.id == doc.id) {
                (note.text, note.color, note.updated) = (doc.text, doc.color, doc.updated);
                if self.windows.contains_key(&doc.id) {
                    reopen.push(doc.id);
                }
            }
        }
        for doc in changes.add {
            self.file.notes.push(Note {
                id: doc.id,
                text: doc.text,
                color: doc.color,
                created: doc.created,
                updated: doc.updated,
                ..Default::default()
            });
        }
        // A sticky window holds its own copy of the text, so it is opened afresh.
        for id in reopen {
            self.close_window(&id, cx);
            self.show(&id, false, cx);
        }
        self.changed(cx);
    }

    fn flush(&mut self, cx: &mut Context<Self>) {
        let before = self.kept.failed.clone();
        if !self.kept.save(&self.file)
            && self.kept.failed != before
            && let Some(error) = &self.kept.failed
        {
            crate::toast::show(format!("笔记还没有保存成功：{error}"), cx);
        }
        if self.kept.retrying() {
            self.retry = Some(store::retry_until(cx, |this: &mut Self, cx| {
                if this.kept.retry_due() && this.kept.save(&this.file) {
                    cx.notify();
                }
                !this.kept.retrying()
            }));
        }
        if before != self.kept.failed {
            cx.notify();
        }
    }

    /// Saves shortly after the last change.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.flush(cx);
                this.save_task = None;
            });
        }));
        cx.notify();
    }

    fn note(&self, id: &str) -> Option<&Note> {
        self.file.notes.iter().find(|n| n.id == id)
    }

    fn edit(&mut self, id: &str, cx: &mut Context<Self>, change: impl FnOnce(&mut Note)) {
        if self.locked() {
            return;
        }
        if let Some(note) = self.file.notes.iter_mut().find(|n| n.id == id) {
            change(note);
            self.changed(cx);
        }
    }

    fn set_text(&mut self, id: &str, text: String, cx: &mut Context<Self>) {
        if self.note(id).is_some_and(|n| n.text != text) {
            self.edit(id, cx, |n| {
                n.text = text;
                n.updated = stamp();
            });
        }
    }

    fn add(&mut self, cx: &mut Context<Self>) -> String {
        if self.locked() {
            crate::toast::show(self.trouble().unwrap_or_default(), cx);
            return String::new();
        }
        let note = Note {
            color: self.file.notes.len() % COLORS.len(),
            ..Default::default()
        };
        let id = note.id.clone();
        self.file.notes.insert(0, note);
        self.changed(cx);
        id
    }

    /// A new sticky note at the mouse pointer.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let id = self.add(cx);
        if id.is_empty() {
            return;
        }
        let (x, y) = win::cursor();
        self.edit(&id, cx, |n| {
            n.left = Some(x - 40.);
            n.top = Some(y - 20.);
        });
        self.show(&id, true, cx);
    }

    /// Opens the notes that were on the desktop when the app last ran.
    pub fn restore(&mut self, cx: &mut Context<Self>) {
        let open: Vec<String> = self
            .file
            .notes
            .iter()
            .filter(|n| n.open)
            .map(|n| n.id.clone())
            .collect();
        for id in open {
            self.show(&id, false, cx);
        }
    }

    fn show(&mut self, id: &str, activate: bool, cx: &mut Context<Self>) {
        if let Some(window) = self.windows.get(id).copied()
            && window.update(cx, |_, window, _| win::show(window)).is_ok()
        {
            return;
        }
        let Some(note) = self.note(id) else {
            return;
        };
        let size = size(px(note.width as f32), px(note.height as f32));
        let saved = note
            .left
            .zip(note.top)
            .map(|(x, y)| point(px(x as f32), px(y as f32)));
        // Keep the drag strip on a screen.
        let visible = saved.filter(|origin| {
            let strip = point(origin.x + px(60.), origin.y + px(10.));
            cx.displays().iter().any(|d| d.bounds().contains(&strip))
        });
        let bounds = match visible {
            Some(origin) => Bounds::new(origin, size),
            None => Bounds::centered(None, size, cx),
        };
        let topmost = note.topmost;
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("快速笔记".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: crate::win::display_of(bounds, cx),
            window_min_size: Some(gpui_kit::size(px(180.), px(120.))),
            focus: activate,
            is_minimizable: false,
            ..Default::default()
        };
        let notes = cx.entity();
        let key = id.to_string();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            win::make_tool_window(window);
            if topmost {
                win::set_topmost(window, true);
            }
            cx.new(|cx| Sticky::new(notes, key, activate, window, cx))
        });
        let key = id.to_string();
        cx.spawn(async move |this, cx| {
            if let Ok((window, _)) = opened.await {
                let _ = this.update(cx, |this, _| this.windows.insert(key, window));
            }
        })
        .detach();
        self.edit(id, cx, |n| n.open = true);
    }

    /// Closes the window if there is one, leaving the note's "open" flag alone.
    fn close_window(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(window) = self.windows.remove(id) {
            // Deferred: the caller may be inside that very window.
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    /// Takes the note off the desktop; it stays in the list.
    fn hide(&mut self, id: &str, cx: &mut Context<Self>) {
        self.close_window(id, cx);
        self.edit(id, cx, |n| n.open = false);
    }

    fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        self.close_window(id, cx);
        self.file.notes.retain(|n| n.id != id);
        self.changed(cx);
    }

    /// Hides every showing note, or brings back those marked open.
    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let showing: Vec<String> = self.windows.keys().cloned().collect();
        if !showing.is_empty() {
            for id in showing {
                self.close_window(&id, cx);
            }
        } else if self.file.notes.iter().any(|n| n.open) {
            self.restore(cx);
        } else {
            self.create(cx);
        }
    }
}

/// Asks first unless the note is empty.
fn delete(notes: &Entity<Notes>, id: &str, window: &mut Window, cx: &mut App) {
    let Some(note) = notes.read(cx).note(id) else {
        return;
    };
    let (empty, title) = (note.text.trim().is_empty(), note.title());
    let (notes, id) = (notes.clone(), id.to_string());
    if empty {
        notes.update(cx, |notes, cx| notes.remove(&id, cx));
        return;
    }
    let mut short: String = title.chars().take(20).collect();
    if short != title {
        short.push('…');
    }
    dialogs::confirm(
        format!("删除笔记“{short}”？"),
        window,
        cx,
        move |_, cx| {
            notes.update(cx, |notes, cx| notes.remove(&id, cx));
        },
    );
}

/// A sticky note on the desktop.
struct Sticky {
    notes: Entity<Notes>,
    id: String,
    text: Entity<TextareaState>,
    colors: bool,
    _subscriptions: Vec<Subscription>,
}

impl Sticky {
    fn new(
        notes: Entity<Notes>,
        id: String,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = notes.read(cx).note(&id).map(|n| n.text.clone());
        let text = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_value(initial.unwrap_or_default(), window, cx);
            state
        });
        if activate {
            text.update(cx, |state, cx| state.focus(window, cx));
        }
        let subscriptions = vec![
            cx.subscribe(&text, |this: &mut Self, text, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = text.read(cx).value().to_string();
                    this.notes
                        .update(cx, |notes, cx| notes.set_text(&this.id, value, cx));
                }
            }),
            // Picks up edits made on the notes page.
            cx.observe_in(&notes, window, |this, notes, window, cx| {
                if let Some(note) = notes.read(cx).note(&this.id)
                    && note.text.as_str() != this.text.read(cx).value().as_ref()
                {
                    let value = note.text.clone();
                    this.text
                        .update(cx, |state, cx| state.set_value(value, window, cx));
                }
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                let bounds = window.bounds();
                let x = f32::from(bounds.origin.x) as f64;
                let y = f32::from(bounds.origin.y) as f64;
                let width = f32::from(bounds.size.width) as f64;
                let height = f32::from(bounds.size.height) as f64;
                this.notes.update(cx, |notes, cx| {
                    notes.edit(&this.id, cx, |n| {
                        (n.left, n.top) = (Some(x), Some(y));
                        (n.width, n.height) = (width, height);
                    })
                });
            }),
        ];
        // Alt+F4 puts the note away like the button does.
        let (weak, key) = (notes.downgrade(), id.clone());
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak.update(cx, |notes, cx| notes.hide(&key, cx));
            false
        });
        Self {
            notes,
            id,
            text,
            colors: false,
            _subscriptions: subscriptions,
        }
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        self.notes.update(cx, |notes, cx| notes.create(cx));
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.notes.update(cx, |notes, cx| notes.hide(&self.id, cx));
    }
}

impl Render for Sticky {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(note) = self.notes.read(cx).note(&self.id) else {
            return div();
        };
        let (background, topmost) = (note.background(), note.topmost);
        // The paper is light whatever the theme, so the ink is fixed.
        let style = ButtonCustomVariant::new(cx)
            .foreground(rgb(0x222222).into())
            .hover(rgba(0x00000018).into())
            .active(rgba(0x00000030).into());
        let button = |id: &'static str, label: &'static str| {
            Button::new(id).label(label).custom(style).xsmall()
        };
        let bar = div()
            .h(px(30.))
            .flex_none()
            .flex()
            .items_center()
            .px_1()
            .bg(rgba(0x00000018))
            .child(button("new", "＋").on_click(cx.listener(|this, _, _, cx| this.create(cx))))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                button("color", "颜色").on_click(cx.listener(|this, _, _, cx| {
                    this.colors = !this.colors;
                    cx.notify();
                })),
            )
            .child(
                button("pin", if topmost { "取消置顶" } else { "置顶" }).on_click(cx.listener(
                    move |this, _, window, cx| {
                        win::set_topmost(window, !topmost);
                        this.notes.update(cx, |notes, cx| {
                            notes.edit(&this.id, cx, |n| n.topmost = !topmost)
                        });
                    },
                )),
            )
            .child(button("delete", "删除").on_click(
                cx.listener(|this, _, window, cx| delete(&this.notes, &this.id, window, cx)),
            ))
            .child(button("hide", "收起").on_click(cx.listener(|this, _, _, cx| this.hide(cx))));
        let swatches = (0..COLORS.len()).map(|i| {
            div()
                .id(SharedString::from(COLORS[i].0))
                .size(px(20.))
                .rounded_full()
                .border_1()
                .border_color(rgb(0x888888))
                .bg(rgb(COLORS[i].1))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.colors = false;
                    this.notes
                        .update(cx, |notes, cx| notes.edit(&this.id, cx, |n| n.color = i));
                }))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(rgb(0x222222))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if !key.modifiers.control || key.modifiers.shift || key.modifiers.alt {
                    return;
                }
                match key.key.as_str() {
                    "n" => this.create(cx),
                    "w" => this.hide(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(bar)
            .when(self.colors, |root| {
                root.child(div().flex().gap_2().p_2().children(swatches))
            })
            .child(
                div().flex_1().min_h_0().p_1().child(
                    Textarea::new(&self.text)
                        .disabled(self.notes.read(cx).locked())
                        .appearance(false)
                        .h_full()
                        .text_color(rgb(0x222222)),
                ),
            )
    }
}

/// The list of every note with an editor for the selected one.
pub struct NotesPage {
    notes: Entity<Notes>,
    search: Entity<InputState>,
    editor: Entity<TextareaState>,
    selected: Option<String>,
    /// List order, kept while typing so the list does not jump under the caret.
    order: Vec<String>,
    _subscriptions: Vec<Subscription>,
}

impl NotesPage {
    pub fn new(notes: Entity<Notes>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索"));
        let editor = cx.new(|cx| TextareaState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh(true, window, cx);
                }
            }),
            cx.subscribe(&editor, |this: &mut Self, editor, event, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(id) = this.selected.clone()
                {
                    let value = editor.read(cx).value().to_string();
                    this.notes
                        .update(cx, |notes, cx| notes.set_text(&id, value, cx));
                }
            }),
            cx.observe_in(&notes, window, |this, _, window, cx| {
                let typing = this.editor.focus_handle(cx).is_focused(window);
                this.refresh(!typing, window, cx);
            }),
        ];
        let mut page = Self {
            notes,
            search,
            editor,
            selected: None,
            order: Vec::new(),
            _subscriptions: subscriptions,
        };
        page.refresh(true, window, cx);
        page
    }

    fn refresh(&mut self, reorder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let file = &self.notes.read(cx).file;
        if reorder {
            let mut found: Vec<&Note> = file
                .notes
                .iter()
                .filter(|n| n.text.to_lowercase().contains(&query))
                .collect();
            found.sort_by(|a, b| b.updated.cmp(&a.updated));
            self.order = found.iter().map(|n| n.id.clone()).collect();
        } else {
            self.order
                .retain(|id| file.notes.iter().any(|n| n.id == *id));
        }
        if !self
            .selected
            .as_ref()
            .is_some_and(|s| self.order.contains(s))
        {
            self.selected = self.order.first().cloned();
        }
        let text = self
            .selected
            .as_ref()
            .and_then(|id| self.notes.read(cx).note(id))
            .map(|n| n.text.clone())
            .unwrap_or_default();
        if text.as_str() != self.editor.read(cx).value().as_ref() {
            self.editor
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        cx.notify();
    }
}

impl Render for NotesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let notes = self.notes.read(cx);
        let gray = rgb(crate::style::MUTED);
        let selected = self.selected.as_ref().and_then(|id| notes.note(id));
        let on_desktop = selected.is_some_and(|n| n.open);
        let info = match selected {
            Some(n) => format!(
                "创建于 {}，{} 字",
                short_time(&n.created),
                n.text.chars().count()
            ),
            None if notes.file.notes.is_empty() => "还没有笔记，点“新建”或按快捷键试试".into(),
            None => String::new(),
        };
        let hint = format!(
            "在任意位置按 {} 新建便签，内容自动保存；便签可以贴在桌面上、置顶、换颜色",
            notes.file.hotkey
        );
        let rows: Vec<(String, String, String, Rgba)> = self
            .order
            .iter()
            .filter_map(|id| notes.note(id))
            .map(|n| {
                let mut time = short_time(&n.updated);
                if n.open {
                    time.push_str("  · 在桌面上");
                }
                (n.id.clone(), n.title(), time, n.background())
            })
            .collect();
        let has = selected.is_some();
        let locked = notes.locked();
        let kept = notes.kept.clone();
        let bar = kept.bar(cx, |this: &mut Self, way, _, cx| {
            this.notes.update(cx, |notes, cx| notes.recover(way, cx));
        });
        let list = rows.into_iter().map(|(id, title, time, color)| {
            let chosen = self.selected.as_ref() == Some(&id);
            div()
                .id(SharedString::from(id.clone()))
                .flex()
                .flex_none()
                .gap_2()
                .p_2()
                .rounded_md()
                .when(chosen, |row| row.bg(rgb(crate::style::ACCENT_SOFT)))
                .child(div().w(px(4.)).flex_none().rounded_sm().bg(color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(title))
                        .child(div().text_xs().text_color(gray).child(time)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected = Some(id.clone());
                    this.refresh(false, window, cx);
                }))
        });
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label).small();
        let toolbar =
            div()
                .flex()
                .gap_2()
                .child(div().w(px(200.)).child(Input::new(&self.search)))
                .child(button("new", "新建").primary().on_click(cx.listener(
                    |this, _, window, cx| {
                        let id = this.notes.update(cx, |notes, cx| notes.add(cx));
                        this.selected = Some(id);
                        this.search
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.refresh(true, window, cx);
                        this.editor.update(cx, |state, cx| state.focus(window, cx));
                    },
                )))
                .when(has, |bar| {
                    bar.child(
                        button(
                            "desk",
                            if on_desktop {
                                "从桌面收起"
                            } else {
                                "贴到桌面"
                            },
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(id) = this.selected.clone() else {
                                return;
                            };
                            this.notes.update(cx, |notes, cx| {
                                if on_desktop {
                                    notes.hide(&id, cx);
                                } else {
                                    notes.show(&id, true, cx);
                                }
                            });
                        })),
                    )
                    .child(
                        button("copy", "复制").on_click(cx.listener(|this, _, _, cx| {
                            let text = this.editor.read(cx).value().to_string();
                            if !text.is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            }
                        })),
                    )
                    .child(
                        button("delete", "删除").on_click(cx.listener(|this, _, window, cx| {
                            if let Some(id) = this.selected.clone() {
                                delete(&this.notes, &id, window, cx);
                            }
                        })),
                    )
                })
                .child(
                    button("all", "全部显示 / 隐藏").on_click(cx.listener(|this, _, _, cx| {
                        this.notes.update(cx, |notes, cx| notes.toggle_all(cx));
                    })),
                );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .children(bar)
            .child(div().text_xs().text_color(gray).child(hint))
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .id("note-list")
                            .w(px(280.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .children(list),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().flex_1().min_h_0().when(has, |area| {
                                area.child(Textarea::new(&self.editor).h_full().disabled(locked))
                            }))
                            .child(div().text_xs().text_color(gray).child(info)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_old_notes() {
        let json = r#"{"Hotkey":"Alt+Shift+N","Notes":[{"Id":"a","Text":"\n 标题 \n内容","Left":"NaN","Top":12.5,"Updated":"2026-01-02T03:04:05.1234567+08:00"}]}"#;
        let file: super::File = serde_json::from_str(json).unwrap();
        let note = &file.notes[0];
        assert_eq!(note.title(), "标题");
        assert_eq!((note.left, note.top, note.width), (None, Some(12.5), 280.));
        assert_eq!(super::short_time(&note.updated), "2026-01-02 03:04");
        let out = serde_json::to_value(&file).unwrap();
        assert_eq!(out["Notes"][0]["Left"], "NaN");
    }
}

#[cfg(test)]
#[path = "notes_test.rs"]
mod file_tests;
