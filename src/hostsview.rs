//! The Hosts tool.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

use futures::channel::oneshot;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::hostsfile::{self, Charset, Entry};

const HEADERS: [&str; 5] = ["启用", "IP", "域名", "备注", "提示"];
/// The 域名 column takes what is left
const WIDTHS: [Option<f32>; 5] = [Some(36.), Some(108.), None, Some(92.), Some(40.)];

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Ip,
    Hosts,
    Comment,
}

struct Editing {
    index: usize,
    field: Field,
    input: Entity<InputState>,
    _events: Subscription,
}

struct Restore {
    files: Vec<(PathBuf, String)>,
    chosen: usize,
    preview: Entity<TextareaState>,
}

pub struct HostsView {
    path: PathBuf,
    lines: Vec<String>,
    /// The lines as they are on disk
    saved: Vec<String>,
    newline: &'static str,
    charset: Charset,
    entries: Vec<Entry>,
    problems: Vec<String>,
    warnings: Vec<String>,
    shown: Vec<usize>,
    sort: Option<(usize, bool)>,
    selected: HashSet<usize>,
    anchor: usize,
    editing: Option<Editing>,
    raw_mode: bool,
    raw: Entity<TextareaState>,
    ip: Entity<InputState>,
    host: Entity<InputState>,
    comment: Entity<InputState>,
    filter: Entity<InputState>,
    profiles: Vec<String>,
    profile: String,
    restore: Option<Restore>,
    saving: bool,
    scroll: UniformListScrollHandle,
    status: String,
    error: bool,
}

fn profile_dir() -> PathBuf {
    crate::store::data_dir().join("hosts-profiles")
}

fn backup_dir() -> PathBuf {
    crate::store::data_dir().join("hosts-backup")
}

fn read(path: &std::path::Path) -> std::io::Result<(String, Charset)> {
    Ok(hostsfile::decode(&std::fs::read(path)?))
}

fn cell(column: usize) -> Div {
    let base = div().overflow_hidden().whitespace_nowrap().text_ellipsis();
    match WIDTHS[column] {
        Some(width) => base.w(px(width)).flex_none(),
        None => base.flex_1().min_w_0(),
    }
}

impl HostsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |value: &str, hint: &'static str| {
            let value = value.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .default_value(value)
            })
        };
        let ip = field("127.0.0.1", "IP");
        let host = field("", "域名");
        let comment = field("", "备注");
        let filter = field("", "IP/域名/备注");
        cx.subscribe(&filter, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.arrange(cx);
                cx.notify();
            }
        })
        .detach();
        let mut view = Self {
            path: hostsfile::system_path(),
            lines: Vec::new(),
            saved: Vec::new(),
            newline: "\r\n",
            charset: Charset::default(),
            entries: Vec::new(),
            problems: Vec::new(),
            warnings: Vec::new(),
            shown: Vec::new(),
            sort: None,
            selected: HashSet::new(),
            anchor: 0,
            editing: None,
            raw_mode: false,
            raw: cx.new(|cx| TextareaState::new(window, cx)),
            ip,
            host,
            comment,
            filter,
            profiles: hostsfile::profiles(&profile_dir()),
            profile: String::new(),
            restore: None,
            saving: false,
            scroll: UniformListScrollHandle::default(),
            status: String::new(),
            error: false,
        };
        view.profile = view.profiles.first().cloned().unwrap_or_default();
        view.load(window, cx);
        view
    }

    fn report(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn current_lines(&self, cx: &App) -> Vec<String> {
        if self.raw_mode {
            hostsfile::split(&self.raw.read(cx).value())
        } else {
            self.lines.clone()
        }
    }

    pub fn dirty(&self, cx: &App) -> bool {
        self.current_lines(cx) != self.saved
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = match read(&self.path) {
            Ok(read) => Ok(read),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
            Err(e) => Err(e),
        };
        match read {
            Ok((text, charset)) => {
                self.newline = if text.contains("\r\n") || !text.contains('\n') {
                    "\r\n"
                } else {
                    "\n"
                };
                self.charset = charset;
                self.set_lines(hostsfile::split(&text), window, cx);
                self.saved = self.lines.clone();
                let enabled = self.entries.iter().filter(|e| e.enabled).count();
                let text = format!(
                    "已载入 {} 条记录，其中启用 {enabled} 条",
                    self.entries.len()
                );
                self.report(text, false, cx);
            }
            Err(e) => self.report(format!("读取失败：{e}"), true, cx),
        }
    }

    /// Replaces the editor content without touching the file.
    fn set_lines(&mut self, lines: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.lines = lines;
        if self.raw_mode {
            self.fill_raw(window, cx);
        }
        self.reparse(cx);
    }

    fn fill_raw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.lines.join("\n");
        self.raw
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    fn reparse(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.selected.clear();
        self.entries = hostsfile::parse(&self.lines);
        self.check(cx);
        self.arrange(cx);
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        (self.problems, self.warnings) = hostsfile::conflicts(&self.entries);
        cx.notify();
    }

    /// Filters and sorts the rows.
    fn arrange(&mut self, cx: &App) {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        self.shown = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                query.is_empty()
                    || [&e.ip, &e.hosts, &e.comment]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&query))
            })
            .collect();
        if let Some((column, descending)) = self.sort {
            let entries = &self.entries;
            self.shown.sort_by(|&a, &b| {
                let (a, b) = (&entries[a], &entries[b]);
                let order = match column {
                    0 => a.enabled.cmp(&b.enabled),
                    1 => crate::rename::natural(&a.ip, &b.ip),
                    2 => crate::rename::natural(&a.hosts, &b.hosts),
                    _ => crate::rename::natural(&a.comment, &b.comment),
                };
                if descending { order.reverse() } else { order }
            });
        }
    }

    /// Writes an edited entry back into its line.
    fn changed(&mut self, index: usize, cx: &mut Context<Self>) {
        let entry = &self.entries[index];
        self.lines[entry.line] = entry.format();
        let bad = (!hostsfile::is_address(&entry.ip)).then(|| entry.ip.clone());
        self.check(cx);
        match bad {
            Some(ip) => self.report(
                format!("IP 地址格式不正确：{ip}，保存后这一行不再被识别为记录"),
                true,
                cx,
            ),
            None => self.report("有未保存的修改", false, cx),
        }
    }

    fn edit(&mut self, index: usize, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(cx);
        let entry = &self.entries[index];
        let value = match field {
            Field::Ip => &entry.ip,
            Field::Hosts => &entry.hosts,
            Field::Comment => &entry.comment,
        }
        .clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.commit(cx);
            }
        });
        self.editing = Some(Editing {
            index,
            field,
            input,
            _events: events,
        });
        cx.notify();
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        let value = editing.input.read(cx).value().trim().to_string();
        let entry = &mut self.entries[editing.index];
        let (slot, value) = match editing.field {
            Field::Ip => (&mut entry.ip, value),
            Field::Hosts => (&mut entry.hosts, hostsfile::clean_hosts(&value)),
            Field::Comment => (&mut entry.comment, value),
        };
        cx.notify();
        // An entry without an address or a name would vanish from the list
        if *slot == value || (value.is_empty() && editing.field != Field::Comment) {
            return;
        }
        *slot = value;
        self.changed(editing.index, cx);
    }

    fn set_mode(&mut self, raw: bool, window: &mut Window, cx: &mut Context<Self>) {
        if raw == self.raw_mode {
            return;
        }
        self.commit(cx);
        if raw {
            self.raw_mode = true;
            self.fill_raw(window, cx);
        } else {
            self.lines = self.current_lines(cx);
            self.raw_mode = false;
            self.reparse(cx);
        }
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(cx);
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let (ip, host, comment) = (text(&self.ip), text(&self.host), text(&self.comment));
        if !hostsfile::is_address(&ip) {
            return self.report("IP 地址格式不正确", true, cx);
        }
        if host.is_empty() || host.contains('#') {
            return self.report("请输入域名", true, cx);
        }
        let entry = Entry {
            enabled: true,
            ip,
            hosts: hostsfile::clean_hosts(&host),
            comment,
            line: 0,
        };
        hostsfile::append(&mut self.lines, &entry);
        self.reparse(cx);
        if let Some(row) = self.shown.iter().position(|&i| i + 1 == self.entries.len()) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Bottom);
        }
        for input in [&self.host, &self.comment] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.report(format!("已添加 {}，保存后生效", entry.hosts), false, cx);
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        self.commit(cx);
        if self.selected.is_empty() {
            return self.report("请先选择要删除的记录", true, cx);
        }
        let count = self.selected.len();
        let gone: HashSet<usize> = self
            .selected
            .iter()
            .map(|&i| self.entries[i].line)
            .collect();
        let mut line = 0;
        self.lines.retain(|_| {
            line += 1;
            !gone.contains(&(line - 1))
        });
        self.reparse(cx);
        self.report(format!("已删除 {count} 条，保存后生效"), false, cx);
    }

    /// Runs `then` at once, or after the user agrees to lose the edits.
    fn discarding(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.dirty(cx) {
            return then(self, window, cx);
        }
        let view = cx.entity();
        crate::dialogs::confirm(
            "放弃未保存的修改？".into(),
            window,
            cx,
            move |window, cx| {
                view.update(cx, |this, cx| then(this, window, cx));
            },
        );
    }

    fn save(&mut self, done: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.commit(cx);
        let text = self.current_lines(cx).join(self.newline);
        let bytes = hostsfile::encode(&text, self.charset);
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        if let Err(e) = hostsfile::backup(&self.path, &backup_dir(), &stamp) {
            return self.report(format!("保存失败：{e}"), true, cx);
        }
        self.saving = true;
        self.report("正在保存…", false, cx);
        let (send, receive) = oneshot::channel();
        let path = self.path.clone();
        std::thread::spawn(move || {
            let _ = send.send(hostsfile::write(&path, &bytes));
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = receive.await.unwrap_or(Err("保存失败".into()));
            _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.load(window, cx);
                        let text = done.unwrap_or_else(|| {
                            format!(
                                "已保存并刷新 DNS 缓存（{}），原文件已备份到 Data\\hosts-backup",
                                chrono::Local::now().format("%H:%M:%S")
                            )
                        });
                        this.report(text, false, cx);
                    }
                    Err(error) => this.report(error, true, cx),
                }
            });
        })
        .detach();
    }

    fn profile_path(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        if self.profile.is_empty() {
            self.report("还没有方案，先把当前内容存为方案", true, cx);
            return None;
        }
        let path = profile_dir().join(format!("{}.txt", self.profile));
        if !path.exists() {
            self.refresh_profiles(None);
            self.report("方案文件不存在", true, cx);
            return None;
        }
        Some(path)
    }

    fn refresh_profiles(&mut self, select: Option<String>) {
        self.profiles = hostsfile::profiles(&profile_dir());
        let select = select.unwrap_or_else(|| self.profile.clone());
        self.profile = if self.profiles.contains(&select) {
            select
        } else {
            self.profiles.first().cloned().unwrap_or_default()
        };
    }

    /// Puts a profile or backup into the editor; returns whether it could be read.
    fn take(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match read(path) {
            Ok((text, _)) => {
                self.set_lines(hostsfile::split(&text), window, cx);
                true
            }
            Err(e) => {
                self.report(format!("读取失败：{e}"), true, cx);
                false
            }
        }
    }

    fn load_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.profile_path(cx) else {
            return;
        };
        self.discarding(window, cx, move |this, window, cx| {
            if this.take(&path, window, cx) {
                let text = format!("已载入方案「{}」，保存后生效", this.profile);
                this.report(text, false, cx);
            }
        });
    }

    fn apply_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.profile_path(cx) else {
            return;
        };
        let name = self.profile.clone();
        let lost = if self.dirty(cx) {
            "\n未保存的修改会丢失。"
        } else {
            ""
        };
        let question = format!("用方案「{name}」替换当前 hosts 文件？{lost}\n原文件会先备份。");
        let view = cx.entity();
        crate::dialogs::confirm(question, window, cx, move |window, cx| {
            view.update(cx, |this, cx| {
                if this.take(&path, window, cx) {
                    let done = format!("已切换到方案「{name}」并刷新 DNS 缓存");
                    this.save(Some(done), window, cx);
                }
            });
        });
    }

    fn write_profile(&mut self, name: &str, cx: &mut Context<Self>) {
        let text = self.current_lines(cx).join(self.newline);
        let dir = profile_dir();
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join(format!("{name}.txt")), text));
        match written {
            Ok(()) => {
                self.refresh_profiles(Some(name.into()));
                self.report(format!("已存为方案「{name}」"), false, cx);
            }
            Err(e) => self.report(format!("保存方案失败：{e}"), true, cx),
        }
    }

    fn save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(cx);
        let view = cx.entity();
        let fields = [("方案名称", self.profile.clone())];
        crate::dialogs::form(
            "存为方案",
            &fields,
            window,
            cx,
            move |values, window, cx| {
                let name = values[0].clone();
                if name.is_empty() {
                    return false;
                }
                let view = view.clone();
                // After this dialog has closed, so a second one is not closed with it
                window.defer(cx, move |window, cx| {
                    view.update(cx, |this, cx| {
                        if !hostsfile::valid_name(&name) {
                            return this.report("方案名称不能包含 \\ / : * ? \" < > |", true, cx);
                        }
                        if !profile_dir().join(format!("{name}.txt")).exists() {
                            return this.write_profile(&name, cx);
                        }
                        let view = cx.entity();
                        let question = format!("覆盖方案「{name}」？");
                        crate::dialogs::confirm(question, window, cx, move |_, cx| {
                            view.update(cx, |this, cx| this.write_profile(&name, cx));
                        });
                    });
                });
                true
            },
        );
    }

    fn delete_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.profile_path(cx) else {
            return;
        };
        let name = self.profile.clone();
        let view = cx.entity();
        let question = format!("删除方案「{name}」？");
        crate::dialogs::confirm(question, window, cx, move |_, cx| {
            view.update(cx, |this, cx| match std::fs::remove_file(&path) {
                Ok(()) => {
                    this.refresh_profiles(None);
                    this.report(format!("已删除方案「{name}」"), false, cx);
                }
                Err(e) => this.report(format!("删除失败：{e}"), true, cx),
            });
        });
    }

    fn open_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files: Vec<(PathBuf, String)> = hostsfile::backups(&backup_dir())
            .into_iter()
            .map(|path| {
                let meta = std::fs::metadata(&path).ok();
                let time = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .map(|t| {
                        chrono::DateTime::<chrono::Local>::from(t)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                let size = crate::hashview::size_text(meta.map_or(0, |m| m.len()));
                (path, format!("{time}  {size}"))
            })
            .collect();
        if files.is_empty() {
            return self.report("还没有备份，保存 hosts 时会自动备份", true, cx);
        }
        let preview = cx.new(|cx| TextareaState::new(window, cx));
        self.restore = Some(Restore {
            files,
            chosen: 0,
            preview,
        });
        self.preview(0, window, cx);
    }

    fn preview(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(restore) = &mut self.restore else {
            return;
        };
        restore.chosen = index;
        let text = read(&restore.files[index].0)
            .map_or_else(|e| format!("读取失败：{e}"), |(text, _)| text);
        restore
            .preview
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    fn use_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(restore) = &self.restore else {
            return;
        };
        let (path, label) = restore.files[restore.chosen].clone();
        self.discarding(window, cx, move |this, window, cx| {
            this.restore = None;
            if this.take(&path, window, cx) {
                let text = format!("已载入备份（{label}），点「保存」写回 hosts");
                this.report(text, false, cx);
            }
        });
    }

    fn click(&mut self, index: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        let modifiers = event.modifiers();
        let position = |i| self.shown.iter().position(|&s| s == i);
        if modifiers.shift
            && let (Some(a), Some(b)) = (position(self.anchor), position(index))
        {
            self.selected = self.shown[a.min(b)..=a.max(b)].iter().copied().collect();
        } else {
            if !modifiers.control {
                self.selected.clear();
                self.selected.insert(index);
            } else if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
            self.anchor = index;
        }
        cx.notify();
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let index = self.shown[row];
        let entry = &self.entries[index];
        let warning = self.warnings[index].clone();
        let text = |column: usize, field: Field, value: &str| {
            let slot = cell(column).id(("hosts-cell", index * 8 + column)).h_full();
            match &self.editing {
                Some(e) if e.index == index && e.field == field => slot.child(Input::new(&e.input)),
                _ => slot.child(value.to_string()).on_click(cx.listener(
                    move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            this.edit(index, field, window, cx);
                        }
                    },
                )),
            }
        };
        let cells = [
            text(1, Field::Ip, &entry.ip),
            text(2, Field::Hosts, &entry.hosts),
            text(3, Field::Comment, &entry.comment),
        ];
        div()
            .id(("hosts-row", index))
            .w_full()
            .h(px(28.))
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .text_xs()
            .when(self.selected.contains(&index), |d| {
                d.bg(hsla(0.6, 0.6, 0.5, 0.35))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.click(index, event, cx);
            }))
            .child(
                cell(0).child(
                    Checkbox::new(("hosts-on", index))
                        .checked(entry.enabled)
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            this.commit(cx);
                            this.entries[index].enabled = *on;
                            this.changed(index, cx);
                        })),
                ),
            )
            .children(cells)
            .child(
                cell(4)
                    .id(("hosts-warning", index))
                    .when(!warning.is_empty(), |d| {
                        d.text_color(hsla(0., 0.8, 0.6, 1.)).child("⚠").tooltip(
                            move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(warning.clone())
                                    .build(window, cx)
                            },
                        )
                    }),
            )
    }

    fn list(&self, cx: &mut Context<Self>) -> Div {
        let wrap = || div().flex().flex_wrap().items_center().gap_2();
        let field =
            |input: &Entity<InputState>, width: f32| div().w(px(width)).child(Input::new(input));
        let add = wrap()
            .child(field(&self.ip, 110.))
            .child(field(&self.host, 150.))
            .child(field(&self.comment, 90.))
            .child(
                Button::new("hosts-add")
                    .label("添加")
                    .on_click(cx.listener(|this, _, w, cx| this.add(w, cx))),
            )
            .child(
                Button::new("hosts-remove")
                    .label("删除选中")
                    .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
            );
        let header = div().w_full().flex().gap_1().px_1().text_xs().children(
            HEADERS.iter().enumerate().map(|(i, name)| {
                let arrow = match self.sort {
                    Some((c, false)) if c == i => " ↑",
                    Some((c, true)) if c == i => " ↓",
                    _ => "",
                };
                cell(i)
                    .id(("hosts-header", i))
                    .child(format!("{name}{arrow}"))
                    .when(i < 4, |d| {
                        d.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sort = Some((i, this.sort == Some((i, false))));
                                this.arrange(cx);
                                cx.notify();
                            }))
                    })
            }),
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(add)
            .child(header)
            .child(
                uniform_list(
                    "hosts-list",
                    self.shown.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|i| this.row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
    }

    fn restore_panel(&self, restore: &Restore, cx: &mut Context<Self>) -> Div {
        let files = restore.files.iter().enumerate().map(|(i, (_, label))| {
            div()
                .id(("hosts-backup", i))
                .px_1()
                .text_xs()
                .when(i == restore.chosen, |d| d.bg(hsla(0.6, 0.6, 0.5, 0.35)))
                .child(label.clone())
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.preview(i, window, cx);
                    if event.click_count() == 2 {
                        this.use_backup(window, cx);
                    }
                }))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child("从备份恢复 hosts"))
            .child(
                div()
                    .id("hosts-backups")
                    .max_h(px(64.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .children(files),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(&restore.preview).h_full()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("hosts-restore-cancel")
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.restore = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("hosts-restore-use")
                            .primary()
                            .label("载入此备份")
                            .on_click(cx.listener(|this, _, w, cx| this.use_backup(w, cx))),
                    ),
            )
    }
}

impl Render for HostsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = || div().flex().flex_wrap().items_center().gap_2();
        let mode = |id: &'static str, label: &'static str, raw: bool| {
            Button::new(id)
                .label(label)
                .when(self.raw_mode == raw, |b| b.primary())
                .on_click(cx.listener(move |this, _, w, cx| this.set_mode(raw, w, cx)))
        };
        let toolbar = wrap()
            .child(mode("hosts-mode-list", "列表", false))
            .child(mode("hosts-mode-text", "文本", true))
            .child(
                Button::new("hosts-save")
                    .label("保存")
                    .on_click(cx.listener(|this, _, w, cx| this.save(None, w, cx))),
            )
            .child(
                Button::new("hosts-reload")
                    .label("重新载入")
                    .on_click(cx.listener(|this, _, w, cx| this.discarding(w, cx, Self::load))),
            )
            .child(
                Button::new("hosts-folder")
                    .label("打开所在文件夹")
                    .on_click(cx.listener(|this, _, _, _| {
                        drop(crate::win::reveal(&this.path));
                    })),
            )
            .child(
                Button::new("hosts-restore")
                    .label("从备份恢复…")
                    .on_click(cx.listener(|this, _, w, cx| this.open_restore(w, cx))),
            )
            .child(div().w(px(130.)).child(Input::new(&self.filter)));
        let view = cx.entity();
        let names = self.profiles.clone();
        let current = if self.profile.is_empty() {
            "（无方案）".to_string()
        } else {
            self.profile.clone()
        };
        let chooser = Button::new("hosts-profile")
            .label(format!("{current} ▾"))
            .dropdown_menu(move |mut menu, _, _| {
                for name in &names {
                    let (view, chosen) = (view.clone(), name.clone());
                    menu = menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.profile = chosen.clone();
                            cx.notify();
                        });
                    }));
                }
                menu
            });
        let profiles = wrap()
            .child(div().text_xs().child("方案"))
            .child(chooser)
            .child(
                Button::new("hosts-apply")
                    .label("切换到此方案")
                    .on_click(cx.listener(|this, _, w, cx| this.apply_profile(w, cx))),
            )
            .child(
                Button::new("hosts-edit-profile")
                    .label("载入编辑")
                    .on_click(cx.listener(|this, _, w, cx| this.load_profile(w, cx))),
            )
            .child(
                Button::new("hosts-save-profile")
                    .label("当前内容存为方案…")
                    .on_click(cx.listener(|this, _, w, cx| this.save_profile(w, cx))),
            )
            .child(
                Button::new("hosts-delete-profile")
                    .label("删除方案")
                    .on_click(cx.listener(|this, _, w, cx| this.delete_profile(w, cx))),
            );
        let body = if let Some(restore) = &self.restore {
            self.restore_panel(restore, cx)
        } else if self.raw_mode {
            div()
                .flex_1()
                .min_h_0()
                .font_family("Consolas")
                .child(Textarea::new(&self.raw).h_full())
        } else {
            self.list(cx)
        };
        let problems = (!self.problems.is_empty()).then(|| {
            let mut shown: Vec<String> = self
                .problems
                .iter()
                .take(8)
                .map(|p| format!("⚠ {p}"))
                .collect();
            if self.problems.len() > 8 {
                shown.push(format!("…另有 {} 处", self.problems.len() - 8));
            }
            div()
                .text_xs()
                .text_color(hsla(0., 0.8, 0.6, 1.))
                .children(shown.into_iter().map(|p| div().child(p)))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .child(div().text_xs().child(format!(
                "{}（保存时需要管理员权限，会自动刷新 DNS 缓存）",
                self.path.display()
            )))
            .child(toolbar)
            .child(profiles)
            .child(body)
            .children(problems)
            .child(
                div()
                    .text_xs()
                    .when(self.error, |d| d.text_color(hsla(0., 0.8, 0.6, 1.)))
                    .child(self.status.clone()),
            )
    }
}
