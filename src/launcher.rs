//! Launcher state and actions: search, prefixes, launching and editing groups.

use std::{collections::HashMap, path::Path, sync::Arc};

use futures::channel::oneshot;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::{apps, dialogs, search, store, win};

pub const DEFAULT_GROUP: &str = "常用工具";

#[derive(Clone)]
pub enum Entry {
    Remind(crate::reminderparse::Parsed),
    Item(usize, usize),
    /// An installed application or a found file: (name, path).
    App(String, String),
    File(String),
    Copy(String),
    Run(String),
    Web(String),
    /// An id of `modules::COMMANDS`.
    Command(&'static str),
    Hint,
}

pub struct Row {
    pub entry: Entry,
    pub title: String,
    pub subtitle: String,
}

fn row(entry: Entry, title: &str, subtitle: &str) -> Row {
    Row {
        entry,
        title: title.into(),
        subtitle: subtitle.into(),
    }
}

/// Where the tab being dragged would land.
#[derive(Clone, Copy, PartialEq)]
pub struct TabPreview {
    pub from: usize,
    pub to: usize,
    /// The tab it just traded places with. Tabs differ in width, so that one can
    /// still be under the pointer and must not trade back.
    pub passed: Option<usize>,
}

pub struct Launcher {
    pub data: store::Data,
    /// Set when launcher.json could not be read; nothing is saved then.
    broken: bool,
    pub search: Entity<InputState>,
    pub rows: Vec<Row>,
    pub highlight: usize,
    pub group: usize,
    pub message: Option<String>,
    /// The dragged tile (group, index) and the slot it would take. Nothing moves
    /// until the drop.
    pub tile_preview: Option<((usize, usize), usize)>,
    pub tab_preview: Option<TabPreview>,
    apps: Vec<apps::App>,
    icons: HashMap<String, Option<Arc<RenderImage>>>,
    file_task: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<&'static str> for Launcher {}

impl Launcher {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (mut data, message) = match store::load() {
            Ok(data) => (data, None),
            Err(error) => (store::Data::default(), Some(error)),
        };
        if data.groups.is_empty() {
            data.groups.push(store::Group {
                name: DEFAULT_GROUP.into(),
                ..Default::default()
            });
        }
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索启动项和应用（支持拼音），= 计算，> 命令")
        });
        let subscription =
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    this.message = None;
                    this.update_rows(cx);
                }
                InputEvent::PressEnter { secondary, .. } => {
                    this.activate(this.highlight, *secondary, window, cx)
                }
                _ => {}
            });
        Self::scan_apps(cx);
        Self {
            data,
            broken: message.is_some(),
            search,
            rows: Vec::new(),
            highlight: 0,
            group: 0,
            message,
            tile_preview: None,
            tab_preview: None,
            apps: Vec::new(),
            icons: HashMap::new(),
            file_task: None,
            _subscription: subscription,
        }
    }

    pub fn save(&mut self) {
        if !self.broken
            && let Err(error) = store::save(&self.data)
        {
            self.message = Some(format!("保存失败：{error}"));
        }
    }

    pub fn changed(&mut self, cx: &mut Context<Self>) {
        self.group = self.group.min(self.data.groups.len().saturating_sub(1));
        self.save();
        self.update_rows(cx);
    }

    pub fn icon(&mut self, path: &str) -> Option<Arc<RenderImage>> {
        self.icons
            .entry(path.to_string())
            .or_insert_with(|| image_file(path).or_else(|| win::icon(path)))
            .clone()
    }

    /// The custom icon when it loads, otherwise the target's own.
    pub fn item_icon(&mut self, g: usize, i: usize) -> Option<Arc<RenderImage>> {
        let item = &self.data.groups[g].items[i];
        let (custom, path) = (item.icon_path.clone(), item.path.clone());
        let found = if custom.is_empty() {
            None
        } else {
            self.icon(&custom)
        };
        found.or_else(|| self.icon(&path))
    }

    pub fn searching(&self, cx: &App) -> bool {
        !self.search.read(cx).value().trim().is_empty()
    }

    pub fn update_rows(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).value().trim_start().to_string();
        self.file_task = None;
        self.rows = match text.strip_prefix("f ") {
            Some(query) => self.file_rows(query.trim(), cx),
            None => self.find(&text),
        };
        self.highlight = 0;
        cx.notify();
    }

    fn file_rows(&mut self, query: &str, cx: &mut Context<Self>) -> Vec<Row> {
        if query.is_empty() {
            return vec![row(Entry::Hint, "查找文件", "输入文件名")];
        }
        let query = query.to_string();
        self.file_task = Some(cx.spawn(async move |this, cx| {
            // Dropped by the next keystroke, so only a pause starts a search.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            let (engine, found) = cx
                .background_executor()
                .spawn(async move { apps::find_files(&query) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.rows = found
                    .into_iter()
                    .map(|path| {
                        let name = Path::new(&path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.clone());
                        let subtitle = format!("{engine}　{path}");
                        row(Entry::File(path), &name, &subtitle)
                    })
                    .collect();
                if this.rows.is_empty() {
                    this.rows.push(row(Entry::Hint, "没有找到文件", engine));
                }
                this.highlight = 0;
                cx.notify();
            });
        }));
        vec![row(Entry::Hint, "查找文件", "正在查找…")]
    }

    fn find(&self, text: &str) -> Vec<Row> {
        if let Some(expression) = text.strip_prefix('=') {
            let expression = expression.trim();
            if expression.is_empty() {
                let hint = "输入算式，如 =2^10+sqrt(9)*(1-3)";
                return vec![row(Entry::Hint, "计算器", hint)];
            }
            return vec![match search::calculate(expression) {
                Ok(v) => {
                    let subtitle = format!("{expression}　回车复制结果");
                    row(Entry::Copy(v.clone()), &format!("= {v}"), &subtitle)
                }
                Err(e) => row(Entry::Hint, "= …", &e),
            }];
        }
        if let Some(command) = text.strip_prefix('>') {
            let command = command.trim();
            let hint = "输入命令，回车在新的命令行窗口中运行";
            if command.is_empty() {
                return vec![row(Entry::Hint, "运行命令", hint)];
            }
            return vec![row(Entry::Run(command.into()), command, hint)];
        }
        if let Some((prefix, query)) = text.split_once(' ')
            && prefix.eq_ignore_ascii_case("t")
        {
            return tool_rows(query);
        }
        if let Some((prefix, rest)) = text.split_once(' ')
            && !rest.trim().is_empty()
            && let Some(engine) = self
                .data
                .search_engines
                .iter()
                .find(|e| e.prefix.eq_ignore_ascii_case(prefix))
        {
            let url = engine.url.replace("{0}", &encode(rest.trim()));
            let title = format!("在{}中搜索「{}」", engine.name, rest.trim());
            return vec![row(Entry::Web(url.clone()), &title, &url)];
        }
        let query = search::normalize(text);
        if query.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (g, group) in self.data.groups.iter().enumerate() {
            for (i, item) in group.items.iter().enumerate() {
                if let Some(score) = search::score(&item.name, &item.path, &query) {
                    found.push((score, g, i, item));
                }
            }
        }
        found.sort_by(|a, b| {
            (a.0.cmp(&b.0))
                .then(b.3.run_count.cmp(&a.3.run_count))
                .then(b.3.last_run.cmp(&a.3.last_run))
                .then_with(|| a.3.name.to_lowercase().cmp(&b.3.name.to_lowercase()))
        });
        let mut rows: Vec<Row> = found
            .into_iter()
            .map(|(_, g, i, item)| row(Entry::Item(g, i), &item.name, &item.path))
            .collect();
        let mut system: Vec<(u8, &apps::App)> = self
            .apps
            .iter()
            .filter(|app| {
                !self.data.groups.iter().any(|g| {
                    g.items.iter().any(|i| {
                        i.path.eq_ignore_ascii_case(&app.path)
                            || i.name.eq_ignore_ascii_case(&app.name)
                    })
                })
            })
            .filter_map(|app| search::score(&app.name, &app.path, &query).map(|s| (s, app)))
            .collect();
        system.sort_by_key(|(score, app)| (*score, app.name.chars().count()));
        rows.extend(system.into_iter().take(8).map(|(_, app)| {
            let entry = Entry::App(app.name.clone(), app.path.clone());
            row(entry, &app.name, &app.path)
        }));
        rows.extend(
            crate::modules::COMMANDS
                .iter()
                .chain(crate::screen::COMMANDS.iter())
                .filter(|(_, name)| search::score(name, "", &query).is_some())
                .map(|(id, name)| row(Entry::Command(id), name, "命令")),
        );
        let now = chrono::Local::now().naive_local();
        if let Some(parsed) = crate::reminderparse::parse(text, now) {
            let due = crate::reminderparse::due_text(parsed.due, parsed.repeat, now);
            let title = format!("提醒：{}", parsed.text);
            let subtitle = format!("{due}　回车添加");
            rows.push(row(Entry::Remind(parsed), &title, &subtitle));
        }
        rows
    }
}

/// `t 名称`: screen tools, toolbox pages and module commands, best match first.
fn tool_rows(query: &str) -> Vec<Row> {
    let query = search::normalize(query);
    let mut found: Vec<_> = crate::screen::COMMANDS
        .iter()
        .chain(crate::toolbox::page_commands())
        .chain(crate::modules::COMMANDS.iter())
        .filter_map(|(id, name)| {
            let score = if query.is_empty() {
                Some(0)
            } else {
                search::score(name, "", &query)
            };
            score.map(|score| (score, *id, *name))
        })
        .collect();
    found.sort_by_key(|(score, ..)| *score);
    if found.is_empty() {
        return vec![row(Entry::Hint, "工具箱", "没有找到匹配的工具")];
    }
    found
        .into_iter()
        .map(|(_, id, name)| row(Entry::Command(id), name, "工具箱"))
        .collect()
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub(crate) fn is_url(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Host of a URL, folder name, or file name without its extension.
fn default_name(path: &str) -> String {
    if is_url(path) {
        let rest = path.split_once("://").map_or(path, |(_, r)| r);
        return rest.split(['/', '?', '#']).next().unwrap_or(rest).into();
    }
    let p = Path::new(path);
    let name = if p.is_dir() {
        p.file_name()
    } else {
        p.file_stem()
    };
    name.map_or_else(|| path.into(), |n| n.to_string_lossy().into_owned())
}

impl Launcher {
    /// Clears the search box and hides the window.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(window, cx);
        win::hide(window);
    }

    /// Start menu and desktop shortcuts, read in the background.
    fn scan_apps(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async { apps::scan() }).await;
            let _ = this.update(cx, |this, cx| {
                this.apps = found;
                this.update_rows(cx);
            });
        })
        .detach();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Picks up programs installed since the last time the window was open.
        Self::scan_apps(cx);
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.update_rows(cx);
    }

    /// The window hides afterwards only when the launch came from a search.
    /// Waits for the launch; `item` is the target of a launcher item, to count the run.
    fn finish(
        &mut self,
        name: String,
        item: Option<String>,
        result: oneshot::Receiver<Result<bool, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = result.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if result == Ok(true)
                    && let Some(path) = item
                    && let Some(item) = this
                        .data
                        .groups
                        .iter_mut()
                        .flat_map(|g| &mut g.items)
                        .find(|i| i.path == path && i.name == name)
                {
                    item.run_count += 1;
                    item.last_run = Some(win::now());
                    this.save();
                }
                match result {
                    Ok(true) if this.searching(cx) => this.dismiss(window, cx),
                    Ok(_) => {}
                    Err(error) => {
                        let message = format!("启动失败：{name}　{error}");
                        // Nobody sees the status line of a hidden window.
                        if !win::is_visible(window) {
                            win::error_box(&message);
                        }
                        this.message = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn launch(
        &mut self,
        g: usize,
        i: usize,
        admin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.data.groups.get_mut(g).and_then(|g| g.items.get_mut(i)) else {
            return;
        };
        let (name, path) = (item.name.clone(), item.path.clone());
        let result = win::start(
            &item.path,
            &item.arguments,
            &item.working_directory,
            admin || item.run_as_admin,
        );
        self.finish(name, Some(path), result, window, cx);
    }

    pub fn start(&mut self, path: &str, admin: bool, window: &mut Window, cx: &mut Context<Self>) {
        let result = win::start(path, "", "", admin);
        self.finish(path.to_owned(), None, result, window, cx);
    }

    /// `secondary` is Ctrl+Enter: show a found file in its folder.
    pub fn activate(
        &mut self,
        index: usize,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.rows.get(index).map(|r| r.entry.clone()) {
            Some(Entry::Item(g, i)) => self.launch(g, i, false, window, cx),
            Some(Entry::App(_, path)) => self.start(&path, false, window, cx),
            Some(Entry::File(path)) if secondary => self.open_location(&path, cx),
            Some(Entry::File(path)) => self.start(&path, false, window, cx),
            Some(Entry::Web(url)) => self.start(&url, false, window, cx),
            Some(Entry::Remind(parsed)) => {
                let now = chrono::Local::now().naive_local();
                let due = crate::reminderparse::due_text(parsed.due, parsed.repeat, now);
                let message = format!("已添加提醒：{}，{due}", parsed.text);
                let added = crate::reminders::add(parsed, cx);
                self.search
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.update_rows(cx);
                self.message = Some(match added {
                    Ok(()) => message,
                    Err(e) => format!("提醒没有添加成功：{e}"),
                });
                cx.notify();
            }
            Some(Entry::Copy(text)) => {
                self.message = Some(format!("已复制 {text}"));
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.notify();
            }
            Some(Entry::Run(command)) => {
                let home = win::expand("%USERPROFILE%");
                let result = win::start("cmd.exe", &format!("/k {command}"), &home, false);
                self.finish(command, None, result, window, cx);
            }
            Some(Entry::Command(id)) => {
                self.clear(window, cx);
                cx.emit(id);
            }
            Some(Entry::Hint) | None => {}
        }
    }

    pub fn open_location(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = win::expand(path);
        let result = if is_url(&path) {
            win::start(&path, "", "", false)
        } else if Path::new(&path).exists() {
            win::reveal(Path::new(&path))
        } else {
            self.message = Some(format!("找不到路径：{path}"));
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(Err(error)) = result.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.message = Some(error);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds to the current group, skipping paths it already has.
    pub fn add_paths(&mut self, paths: Vec<(String, String)>, cx: &mut Context<Self>) {
        let Some(group) = self.data.groups.get_mut(self.group) else {
            return;
        };
        for (name, path) in paths {
            if group
                .items
                .iter()
                .any(|i| i.path.eq_ignore_ascii_case(&path))
            {
                continue;
            }
            let name = if name.is_empty() {
                default_name(&path)
            } else {
                name
            };
            group.items.push(store::Item {
                name,
                path,
                ..Default::default()
            });
        }
        self.changed(cx);
    }

    pub fn add_dropped(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let paths = paths
            .paths()
            .iter()
            .map(|p| (String::new(), p.display().to_string()))
            .collect();
        self.add_paths(paths, cx);
    }

    pub fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const FILTERS: &[(&str, &str)] = &[
            ("程序和快捷方式", "*.exe;*.lnk;*.bat;*.cmd"),
            ("所有文件", "*.*"),
        ];
        let chosen = win::pick_paths(window, false, true, Default::default(), FILTERS);
        cx.spawn(async move |this, cx| {
            let Ok(paths) = chosen.await else {
                return;
            };
            let paths = paths
                .into_iter()
                .map(|p| (String::new(), p.display().to_string()))
                .collect();
            let _ = this.update(cx, |this, cx| this.add_paths(paths, cx));
        })
        .detach();
    }

    pub fn add_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let fields = [("网址", String::new()), ("名称（可留空）", String::new())];
        dialogs::form("添加网址", &fields, window, cx, move |v, _, cx| {
            view.update(cx, |this, cx| {
                if !is_url(&v[0]) {
                    this.message = Some("请输入以 http:// 或 https:// 开头的网址".into());
                    cx.notify();
                    return false;
                }
                this.add_paths(vec![(v[1].clone(), v[0].clone())], cx);
                true
            })
        });
    }
}
/// An icon given as a picture file; None for anything the shell should draw.
fn image_file(path: &str) -> Option<Arc<RenderImage>> {
    let path = std::path::PathBuf::from(win::expand(path));
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !["ico", "png", "jpg", "jpeg", "bmp", "gif"].contains(&extension.as_str()) {
        return None;
    }
    let mut image = image::open(&path).ok()?.thumbnail(64, 64).into_rgba8();
    // GPUI takes BGRA.
    image.pixels_mut().for_each(|p| p.0.swap(0, 2));
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

#[cfg(test)]
#[path = "launcher_test.rs"]
mod tests;
