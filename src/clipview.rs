//! The clipboard history page and the quick-paste window at the mouse pointer.

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Sizable, WindowExt};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::cliphistory::{Entry, History, folder, matches};
use crate::{clipwin, dialogs, win};

/// A context menu entry acting on `view`.
fn item<T: 'static>(
    menu: PopupMenu,
    view: &Entity<T>,
    label: &'static str,
    action: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> PopupMenu {
    let view = view.clone();
    menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
        view.update(cx, |this, cx| action(this, window, cx));
    }))
}

/// "刚刚", "5 分钟前", today's clock time, "昨天 …", then the date.
fn friendly_time(time: &str) -> String {
    use chrono::Datelike;
    let Ok(time) = chrono::DateTime::parse_from_rfc3339(time) else {
        return String::new();
    };
    let time = time.with_timezone(&chrono::Local);
    let now = chrono::Local::now();
    let span = now.signed_duration_since(time);
    let day = time.date_naive();
    if span.num_minutes() < 1 {
        "刚刚".into()
    } else if span.num_hours() < 1 {
        format!("{} 分钟前", span.num_minutes())
    } else if day == now.date_naive() {
        time.format("%H:%M").to_string()
    } else if Some(day) == now.date_naive().pred_opt() {
        time.format("昨天 %H:%M").to_string()
    } else if time.year() == now.year() {
        format!("{}月{}日", time.month(), time.day())
    } else {
        time.format("%Y-%-m-%-d").to_string()
    }
}

fn row(e: &Entry, number: Option<usize>, chosen: bool) -> Stateful<Div> {
    let gray = rgb(crate::style::MUTED);
    let body = match &e.image {
        Some(name) => div()
            .flex()
            .items_end()
            .gap_2()
            .child(img(folder().join(name)).max_h(px(72.)).max_w(px(200.)))
            .child(
                div()
                    .text_xs()
                    .text_color(gray)
                    .child(format!("{}×{}", e.image_width, e.image_height)),
            ),
        None if e.files.is_some() => {
            let files = e.files.as_deref().unwrap_or_default();
            let names: Vec<&str> = files
                .iter()
                .take(8)
                .map(|f| f.rsplit(['\\', '/']).next().unwrap_or(f))
                .collect();
            div().child(format!("[{} 个文件] {}", files.len(), names.join("、")))
        }
        None => {
            let text = e.text.as_deref().unwrap_or_default();
            let lines: Vec<&str> = text.trim().lines().take(3).collect();
            let preview: String = lines.join("\n").chars().take(200).collect();
            div().child(preview)
        }
    };
    let mut meta = div().flex().gap_2().text_xs().text_color(gray);
    if e.pinned {
        meta = meta.child(div().text_color(rgb(crate::style::ACCENT)).child("置顶"));
    }
    for tag in &e.tags {
        meta = meta.child(
            div()
                .text_color(rgb(crate::style::ACCENT))
                .child(format!("#{tag}")),
        );
    }
    if e.files.is_some() {
        meta = meta.child("文件");
    }
    if e.html.is_some() || e.rtf.is_some() {
        meta = meta.child("富文本");
    }
    let time = friendly_time(&e.time);
    let full = e.text.as_ref().filter(|t| !t.is_empty()).map(|t| {
        let mut shown: String = t.chars().take(2000).collect();
        if shown.len() < t.len() {
            shown.push('…');
        }
        SharedString::from(shown)
    });
    div()
        .id(SharedString::from(e.id.clone()))
        .flex()
        .flex_none()
        .gap_2()
        .p_2()
        .rounded_md()
        .cursor_pointer()
        .when(chosen, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
        .hover(|d| d.bg(rgb(crate::style::HOVER)))
        .when_some(full, |d, full| {
            d.tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        })
        .when_some(number, |d, n| {
            let n = if n <= 9 { n.to_string() } else { String::new() };
            d.child(div().w(px(12.)).text_xs().text_color(gray).child(n))
        })
        .child(div().flex_1().min_w_0().child(body).child(meta.child(time)))
}

pub struct Page {
    history: Entity<History>,
    search: Entity<InputState>,
    editor: Entity<TextareaState>,
    /// Selected ids; the last one clicked is the current entry.
    selected: Vec<String>,
    editing: Option<String>,
    status: String,
    /// Focus of the list, for its Delete and Enter keys.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Page {
    pub fn new(history: Entity<History>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索文字或标签，输入“图片”“文件”或 #标签")
        });
        let editor = cx.new(|cx| TextareaState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&search, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.observe(&history, |_, _, cx| cx.notify()),
        ];
        Self {
            history,
            search,
            editor,
            selected: Vec::new(),
            editing: None,
            status: String::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn current(&self, cx: &App) -> Option<Entry> {
        let history = self.history.read(cx);
        history.entry(self.selected.last()?).cloned()
    }

    fn visible(&self, cx: &App) -> Vec<Entry> {
        let query = self.search.read(cx).value();
        let history = self.history.read(cx);
        let mut found: Vec<Entry> = history
            .entries
            .iter()
            .filter(|e| matches(e, &query))
            .cloned()
            .collect();
        found.sort_by_key(|e| !e.pinned);
        found
    }

    /// Saves the text being edited, if any.
    fn commit(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.editing.take() {
            let text = self.editor.read(cx).value().to_string();
            self.history.update(cx, |h, cx| h.set_text(&id, text, cx));
            self.status = "已保存修改".into();
        }
    }

    /// A right click on an entry outside the selection selects it alone.
    fn aim(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.selected.iter().any(|s| s == id) {
            self.commit(cx);
            self.selected = vec![id.to_string()];
            cx.notify();
        }
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let ids = std::mem::take(&mut self.selected);
        self.editing = None;
        self.history.update(cx, |h, cx| h.remove(&ids, cx));
        cx.notify();
    }

    fn pin(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.last().cloned() {
            self.history.update(cx, |h, cx| h.toggle_pin(&id, cx));
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        match key.key.as_str() {
            "delete" => self.delete(cx),
            "enter" if self.selected.len() > 1 => self.merge(window, cx),
            "enter" => self.copy(key.modifiers.shift, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn click(&mut self, id: &str, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.editing.as_deref() != Some(id) {
            self.commit(cx);
            self.status.clear();
        }
        let modifiers = event.modifiers();
        let order: Vec<String> = self.visible(cx).into_iter().map(|e| e.id).collect();
        let at = |id: &str| order.iter().position(|i| i == id);
        let anchor = self.selected.first().and_then(|a| at(a));
        if modifiers.shift
            && let (Some(a), Some(b)) = (anchor, at(id))
        {
            self.selected = order[a.min(b)..=a.max(b)].to_vec();
            if a > b {
                self.selected.reverse();
            }
        } else if modifiers.control {
            match self.selected.iter().position(|s| s == id) {
                Some(i) => {
                    self.selected.remove(i);
                }
                None => self.selected.push(id.to_string()),
            }
        } else {
            self.selected = vec![id.to_string()];
        }
        if event.click_count() == 2 {
            self.copy(false, window, cx);
        }
        cx.notify();
    }

    fn copy(&mut self, plain: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.current(cx) else {
            return;
        };
        if plain && e.text.is_none() {
            self.status = "图片没有文字可复制".into();
        } else if self.history.update(cx, |h, _| h.copy(&e.id, plain, window)) {
            self.status = if plain {
                "已复制为纯文本".into()
            } else {
                "已复制到剪贴板".into()
            };
        } else {
            self.status = "复制失败".into();
        }
        cx.notify();
    }

    fn merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selected.clone();
        let count = self.history.update(cx, |h, _| h.copy_merged(&ids, window));
        self.status = if count > 0 {
            format!("已合并复制 {count} 条文字")
        } else {
            "选中的记录里没有文字".into()
        };
        cx.notify();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.editing {
            Some(_) => self.commit(cx),
            None => {
                let Some(e) = self.current(cx) else { return };
                let Some(text) = e.text else { return };
                self.editor
                    .update(cx, |editor, cx| editor.set_value(text, window, cx));
                self.editing = Some(e.id);
                self.status = "正在编辑，保存后富文本格式和文件列表会被替换为纯文本".into();
            }
        }
        cx.notify();
    }

    fn tags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.current(cx) else { return };
        let history = self.history.clone();
        dialogs::form(
            "标签（逗号或空格分隔，清空即删除）",
            &[("标签", e.tags.join(", "))],
            window,
            cx,
            move |values, _, cx| {
                history.update(cx, |h, cx| h.set_tags(&e.id, &values[0], cx));
                true
            },
        );
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = std::env::var_os("USERPROFILE").unwrap_or_default();
        let picked = cx.prompt_for_new_path(std::path::Path::new(&home), Some("clipboard.json"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.status = match this.history.read(cx).export(&path) {
                    Ok(n) => format!("已导出 {n} 条文字记录到 {}", path.display()),
                    Err(e) => format!("导出失败：{e}"),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.history.read(cx).settings.clone();
        let history = self.history.clone();
        let yes = |on: bool| String::from(if on { "是" } else { "否" });
        dialogs::typed_form(
            "剪贴板设置",
            &[
                ("记录剪贴板", yes(s.enabled), dialogs::Kind::Check),
                ("选中后自动粘贴", yes(s.auto_paste), dialogs::Kind::Check),
                ("最多保留条数", s.max_items.to_string(), dialogs::Kind::Text),
                (
                    "未置顶记录保留天数（0 为永久）",
                    s.expire_days.to_string(),
                    dialogs::Kind::Text,
                ),
                ("忽略这些程序", s.ignored_processes, dialogs::Kind::Lines),
            ],
            window,
            cx,
            move |values, _, cx| {
                let (Ok(max), Ok(days)) = (values[2].parse(), values[3].parse()) else {
                    return false;
                };
                history.update(cx, |h, cx| {
                    h.settings.enabled = values[0] == "是";
                    h.settings.auto_paste = values[1] == "是";
                    h.settings.max_items = max;
                    h.settings.expire_days = days;
                    h.settings.ignored_processes = values[4].clone();
                    let _ = h.save_settings(cx);
                });
                true
            },
        );
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gray = rgb(crate::style::MUTED);
        let entries = self.visible(cx);
        let history = self.history.read(cx);
        let total = history.entries.len();
        let pinned = history.entries.iter().filter(|e| e.pinned).count();
        let recording = history.settings.enabled;
        let tags = history.all_tags();
        let hotkey = history.settings.hotkey.clone();
        let (kept, unread) = (history.kept.clone(), history.unread());
        let unread = unread.then(|| history.trouble().unwrap_or_default());
        let bar = kept.bar(cx, |this: &mut Self, way, _, cx| {
            this.history
                .update(cx, |history, cx| history.recover(way, cx));
        });
        let current = self.current(cx);
        let has = current.is_some();
        let pin = current.as_ref().is_some_and(|e| e.pinned);
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label).small();
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                button("copy", "复制")
                    .primary()
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, window, cx| this.copy(false, window, cx))),
            )
            .child(
                button("plain", "纯文本复制")
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, window, cx| this.copy(true, window, cx))),
            )
            .child(
                button("merge", "合并复制")
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, window, cx| this.merge(window, cx))),
            )
            .child(
                button("pin", if pin { "取消置顶" } else { "置顶" })
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(id) = this.selected.last().cloned() {
                            this.history.update(cx, |h, cx| h.toggle_pin(&id, cx));
                        }
                    })),
            )
            .child(
                button(
                    "edit",
                    if self.editing.is_some() {
                        "保存"
                    } else {
                        "编辑"
                    },
                )
                .disabled(!has)
                .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
            )
            .child(
                button("tags", "标签")
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, window, cx| this.tags(window, cx))),
            )
            .child(
                button("delete", "删除")
                    .disabled(!has)
                    .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
            )
            .children(self.editing.is_some().then(|| {
                button("cancel-edit", "取消编辑").on_click(cx.listener(|this, _, _, cx| {
                    this.editing = None;
                    this.status.clear();
                    cx.notify();
                }))
            }))
            .child(
                button("export", "导出…")
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            )
            .child(
                button("clear", "清空未置顶").on_click(cx.listener(|this, _, window, cx| {
                    let history = this.history.clone();
                    dialogs::confirm(
                        "删除所有未置顶的剪贴板记录？".into(),
                        window,
                        cx,
                        move |_, cx| history.update(cx, |h, cx| h.clear(cx)),
                    );
                })),
            )
            .child(
                button("settings", "设置")
                    .on_click(cx.listener(|this, _, window, cx| this.settings(window, cx))),
            );
        let chips = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(tags.into_iter().map(|tag| {
                let query = format!("#{tag}");
                Button::new(SharedString::from(query.clone()))
                    .label(query.clone())
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let query = query.clone();
                        this.search
                            .update(cx, |s, cx| s.set_value(query, window, cx));
                        cx.notify();
                    }))
            }));
        let state = if recording {
            ""
        } else {
            "（记录已暂停）"
        };
        let footer = if self.status.is_empty() {
            format!(
                "共 {total} 条，置顶 {pinned} 条{state}。双击复制，Ctrl/Shift+单击多选后合并复制；任意位置按 {hotkey} 快速粘贴"
            )
        } else {
            self.status.clone()
        };
        let empty = entries.is_empty().then(|| {
            div().p_4().text_color(gray).child(if total == 0 {
                "还没有记录，复制点东西试试"
            } else {
                "没有匹配的记录"
            })
        });
        let view = cx.entity();
        let list = entries.iter().map(|e| {
            let (id, aimed) = (e.id.clone(), e.id.clone());
            let (view, has_text, pinned) = (view.clone(), e.text.is_some(), e.pinned);
            row(e, None, self.selected.contains(&e.id))
                .on_click(
                    cx.listener(move |this, event, window, cx| this.click(&id, event, window, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| this.aim(&aimed, cx)),
                )
                .context_menu(move |menu, _, _| {
                    let mut menu = item(menu, &view, "复制", |t, w, cx| t.copy(false, w, cx));
                    if has_text {
                        menu = item(menu, &view, "复制为纯文本", |t, w, cx| {
                            t.copy(true, w, cx)
                        });
                    }
                    menu = item(menu, &view, "合并复制选中项", |t, w, cx| {
                        t.merge(w, cx)
                    });
                    let label = if pinned { "取消置顶" } else { "置顶" };
                    menu = item(menu, &view, label, |t, _, cx| t.pin(cx));
                    if has_text {
                        menu = item(menu, &view, "编辑", |t, w, cx| {
                            if t.editing.is_none() {
                                t.edit(w, cx)
                            }
                        });
                    }
                    item(menu.separator(), &view, "删除", |t, _, cx| t.delete(cx))
                })
        });
        let detail = match (&self.editing, current) {
            (Some(_), _) => Textarea::new(&self.editor).h_full().into_any_element(),
            (None, Some(e)) => match &e.image {
                Some(name) => img(folder().join(name))
                    .max_w_full()
                    .max_h_full()
                    .into_any_element(),
                None => {
                    let text: String = e.text.unwrap_or_default().chars().take(5000).collect();
                    div()
                        .id("clip-detail")
                        .size_full()
                        .overflow_y_scroll()
                        .child(text)
                        .into_any_element()
                }
            },
            (None, None) => div().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .children(bar)
            .children(unread.map(|text| div().text_sm().text_color(rgb(0xb45309)).child(text)))
            .child(Input::new(&self.search))
            .child(toolbar)
            .child(chips)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .id("clip-list")
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(Self::key))
                            .w(relative(0.5))
                            .h_full()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(empty)
                            .children(list),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(detail)),
            )
            .child(div().text_xs().text_color(gray).child(footer))
    }
}

/// The list that opens at the mouse pointer on the hotkey.
pub struct Quick {
    history: Entity<History>,
    search: Entity<InputState>,
    /// Index into the visible rows.
    index: usize,
    marked: Vec<String>,
    /// The window to paste into.
    previous: isize,
    /// Closing on focus loss only counts once it has had the focus.
    was_active: bool,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

pub fn open_quick(history: Entity<History>, cx: &mut App) -> Task<Option<AnyWindowHandle>> {
    let previous = clipwin::foreground();
    let (x, y) = win::cursor();
    let size = size(px(400.), px(520.));
    let mut origin = point(px(x as f32), px(y as f32));
    let display = cx
        .displays()
        .into_iter()
        .find(|d| d.bounds().contains(&origin));
    if let Some(area) = display.or_else(|| cx.primary_display()) {
        let area = area.visible_bounds();
        origin.x = origin.x.min(area.right() - size.width).max(area.left());
        origin.y = origin.y.min(area.bottom() - size.height).max(area.top());
    }
    let options = WindowOptions {
        titlebar: None,
        kind: WindowKind::PopUp,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
        is_movable: true,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        win::make_tool_window(window);
        // Clicking an entry must not take the focus from the window being pasted into.
        win::make_no_activate(window);
        win::show(window);
        window.activate_window();
        cx.new(|cx| Quick::new(history, previous, window, cx))
    });
    cx.spawn(async move |_| opened.await.ok().map(|(window, _)| window))
}

impl Quick {
    fn new(
        history: Entity<History>,
        previous: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索剪贴板历史…"));
        search.update(cx, |s, cx| s.focus(window, cx));
        let this = cx.weak_entity();
        let id = window.window_handle().window_id();
        let subscriptions = vec![
            cx.subscribe(&search, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.index = 0;
                    cx.notify();
                }
            }),
            cx.observe(&history, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    this.was_active = true;
                } else if this.was_active {
                    // Stays open; the window clicked last becomes the paste target.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                        let _ = this.update(cx, |this: &mut Self, _| {
                            let now = clipwin::foreground();
                            if now != 0 {
                                this.previous = now;
                            }
                        });
                    })
                    .detach();
                }
            }),
            // Before the search box sees the key.
            cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle().window_id() != id {
                    return;
                }
                let used = this.update(cx, |this, cx| this.key(&event.keystroke, window, cx));
                if used.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }),
        ];
        Self {
            history,
            search,
            index: 0,
            marked: Vec::new(),
            previous,
            was_active: false,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    fn visible(&self, cx: &App) -> Vec<Entry> {
        let query = self.search.read(cx).value();
        let history = self.history.read(cx);
        // Pinned entries first, as they are the ones kept for reuse.
        let mut found: Vec<&Entry> = history
            .entries
            .iter()
            .filter(|e| matches(e, &query))
            .collect();
        found.sort_by_key(|e| !e.pinned);
        found.into_iter().cloned().collect()
    }

    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The confirmation of 清空 takes its own keys.
        if window.has_active_dialog(cx) {
            return false;
        }
        let entries = self.visible(cx);
        let current = entries.get(self.index).map(|e| e.id.clone());
        let empty = self.search.read(cx).value().is_empty();
        match key.key.as_str() {
            "escape" => window.remove_window(),
            "up" | "down" => {
                let step = if key.key == "up" { -1 } else { 1 };
                let last = entries.len().saturating_sub(1) as isize;
                self.index = (self.index as isize + step).clamp(0, last) as usize;
                self.scroll.scroll_to_item(self.index);
            }
            "enter" if self.marked.len() > 1 => self.merge_paste(window, cx),
            "enter" => {
                if let Some(id) = current {
                    self.choose(&id, key.modifiers.shift, window, cx);
                }
            }
            "delete" if empty => {
                if let Some(id) = current {
                    self.history.update(cx, |h, cx| h.remove(&[id], cx));
                }
            }
            "p" if key.modifiers.control => {
                if let Some(id) = current {
                    self.history.update(cx, |h, cx| h.toggle_pin(&id, cx));
                }
            }
            // Plain digits while nothing is typed, Ctrl+digit always.
            digit if (empty || key.modifiers.control) && !key.modifiers.alt => {
                let Some(n @ 1..=9) = digit.parse::<usize>().ok() else {
                    return false;
                };
                if let Some(e) = entries.get(n - 1) {
                    self.choose(&e.id, false, window, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn choose(&mut self, id: &str, plain: bool, window: &mut Window, cx: &mut Context<Self>) {
        let copied = self.history.update(cx, |h, _| h.copy(id, plain, window));
        if copied {
            self.paste(window, cx);
        }
    }

    /// The window stays open so several entries can be pasted in a row.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.history.read(cx).settings.auto_paste {
            return;
        }
        let own = win::handle(window).map_or(0, |h| h.0 as isize);
        let front = clipwin::foreground();
        let target = if front != own && front != 0 {
            front
        } else {
            self.previous
        };
        if target != 0 {
            clipwin::paste_into(target);
        }
    }

    fn merge_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.marked.clone();
        if self.history.update(cx, |h, _| h.copy_merged(&ids, window)) > 0 {
            self.paste(window, cx);
        }
    }
}

impl Render for Quick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let gray = rgb(crate::style::MUTED);
        let entries = self.visible(cx);
        self.index = self.index.min(entries.len().saturating_sub(1));
        let total = self.history.read(cx).entries.len();
        let empty = entries.is_empty().then(|| {
            div().p_4().text_color(gray).child(if total == 0 {
                "还没有记录，复制点东西试试"
            } else {
                "没有匹配的记录"
            })
        });
        let view = cx.entity();
        let settings = &self.history.read(cx).settings;
        let (recording, auto) = (settings.enabled, settings.auto_paste);
        let list = entries.iter().enumerate().map(|(i, e)| {
            let id = e.id.clone();
            let (view, aimed, pinned) = (view.clone(), e.id.clone(), e.pinned);
            let plain =
                e.text.is_some() && (e.html.is_some() || e.rtf.is_some() || e.files.is_some());
            let chosen = i == self.index || self.marked.contains(&e.id);
            row(e, Some(i + 1), chosen)
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.modifiers().control {
                        match this.marked.iter().position(|m| *m == id) {
                            Some(at) => {
                                this.marked.remove(at);
                            }
                            None => this.marked.push(id.clone()),
                        }
                        cx.notify();
                    } else {
                        this.choose(&id, event.modifiers().shift, window, cx);
                    }
                }))
                .context_menu(move |menu, _, _| {
                    let id = aimed.clone();
                    let mut menu = item(menu, &view, "粘贴", move |t, w, cx| {
                        t.choose(&id, false, w, cx)
                    });
                    let id = aimed.clone();
                    if plain {
                        menu = item(menu, &view, "粘贴为纯文本", move |t, w, cx| {
                            t.choose(&id, true, w, cx)
                        });
                    }
                    menu = item(menu, &view, "合并粘贴选中项", |t, w, cx| {
                        t.merge_paste(w, cx)
                    });
                    let id = aimed.clone();
                    menu = item(menu, &view, "仅复制", move |t, w, cx| {
                        t.history.update(cx, |h, _| h.copy(&id, false, w));
                    });
                    let id = aimed.clone();
                    let label = if pinned { "取消置顶" } else { "置顶" };
                    menu = item(menu, &view, label, move |t, _, cx| {
                        t.history.update(cx, |h, cx| h.toggle_pin(&id, cx));
                    });
                    let id = aimed.clone();
                    item(menu.separator(), &view, "删除", move |t, _, cx| {
                        let ids = [id.clone()];
                        t.history.update(cx, |h, cx| h.remove(&ids, cx));
                    })
                })
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(rgb(crate::style::CANVAS))
            .text_color(rgb(crate::style::TEXT))
            .border_1()
            .border_color(rgb(crate::style::BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(gray)
                            .window_control_area(WindowControlArea::Drag)
                            .child("剪贴板历史"),
                    )
                    .child(
                        Button::new("quick-close")
                            .label("✕")
                            .xsmall()
                            .ghost()
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .child(
                div()
                    // The window does not activate on clicks, so typing has to ask for it.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.activate_window())
                    .child(Input::new(&self.search)),
            )
            .child(
                div()
                    .id("quick-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .children(empty)
                    .children(list),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_xs()
                    .child(
                        Checkbox::new("record")
                            .label("记录")
                            .checked(recording)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                let on = *on;
                                this.history.update(cx, |h, cx| {
                                    h.settings.enabled = on;
                                    let _ = h.save_settings(cx);
                                });
                            })),
                    )
                    .child(
                        Checkbox::new("auto-paste")
                            .label("选中后自动粘贴")
                            .checked(auto)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                let on = *on;
                                this.history.update(cx, |h, cx| {
                                    h.settings.auto_paste = on;
                                    let _ = h.save_settings(cx);
                                });
                            })),
                    )
                    .child(div().flex_1())
                    .child(Button::new("quick-clear").label("清空").xsmall().on_click(
                        cx.listener(|this, _, window, cx| {
                            let history = this.history.clone();
                            dialogs::confirm(
                                "删除所有未置顶的剪贴板记录？".into(),
                                window,
                                cx,
                                move |_, cx| history.update(cx, |h, cx| h.clear(cx)),
                            );
                        }),
                    )),
            )
            .child(div().text_xs().text_color(gray).child(
                "Enter 粘贴 · Shift+Enter 纯文本 · 1-9 快速粘贴 · Ctrl+单击多选 · Delete 删除 · Ctrl+P 置顶",
            ))
    }
}
