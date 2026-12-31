//! Terminal page: the host list on the left, one tab per session.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::dialogs::{self, Kind};
use crate::filepanel::FilePanel;
use crate::hosts::{self, Book, Host};
use crate::ssh;
use crate::term_settings::TermSettings;
use crate::terminal::TerminalView;
use crate::tunnel;

#[path = "chrome.rs"]
mod chrome;

#[path = "sidebar.rs"]
mod sidebar;

#[path = "split.rs"]
mod split;

#[path = "sessions.rs"]
mod sessions;

#[path = "tunnels_ui.rs"]
mod tunnels_ui;

#[path = "snippets_ui.rs"]
mod snippets_ui;

#[path = "server_ui.rs"]
mod server_ui;
#[path = "transfers_ui.rs"]
mod transfers_ui;

struct Tab {
    /// Tells tabs apart after others have moved.
    serial: u64,
    title: String,
    renamed: Option<String>,
    /// The session: adjacent tabs with the same value share a top-bar chip.
    group: u64,
    session_name: Option<String>,
    /// Which terminal of its session this is.
    number: u32,
    /// When it last had the keys, to come back to it.
    used: std::cell::Cell<u64>,
    /// Empty for FTP hosts, which only have files.
    panes: Vec<split::Pane>,
    focused: usize,
    /// Two panes are stacked instead of side by side.
    vertical: bool,
    /// Typing goes to every pane.
    broadcast: bool,
    /// Jump chain of an SSH tab, for opening its files.
    chain: Vec<Host>,
    /// The SSH connection its panes and duplicates share.
    shared: ssh::Shared,
    files: Option<(Entity<FilePanel>, Subscription)>,
    show_files: bool,
}

impl Tab {
    fn new(title: String, panes: Vec<split::Pane>, chain: Vec<Host>) -> Self {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            serial,
            group: serial,
            session_name: None,
            number: 0,
            used: Default::default(),
            title,
            renamed: None,
            panes,
            focused: 0,
            vertical: false,
            broadcast: false,
            chain,
            shared: Default::default(),
            files: None,
            show_files: false,
        }
    }
}

pub struct Terminals {
    book: Book,
    tabs: Vec<Tab>,
    active: usize,
    error: Option<String>,
    side: Option<snippets_ui::Side>,
    show_transfers: bool,
    hide_hosts: bool,
    _transfers: Task<()>,
    server: Option<server_ui::Server>,
    search: Entity<InputState>,
    _search: Subscription,
    /// The clicked host, which the keys of the list act on.
    selected_host: Option<String>,
    tree_focus: FocusHandle,
    /// Folders of the host list that are closed.
    collapsed: std::collections::HashSet<String>,
    /// The group for the host dialog being opened.
    pending_group: Option<String>,
}

fn item(
    menu: PopupMenu,
    page: &Entity<Terminals>,
    label: &'static str,
    action: impl Fn(&mut Terminals, &mut Window, &mut Context<Terminals>) + 'static,
) -> PopupMenu {
    let page = page.clone();
    menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
        page.update(cx, |this, cx| action(this, window, cx));
    }))
}

fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:032x}")
}

impl Terminals {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索主机"));
        let watch = cx.subscribe_in(&search, window, |this, search, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let query = search.read(cx).value().trim().to_lowercase();
                if let Some(id) = this.first_match(&query) {
                    this.connect(&id, window, cx);
                }
            }
            cx.notify();
        });
        let book = Book::load();
        let mut page = Self {
            search,
            _search: watch,
            selected_host: None,
            tree_focus: cx.focus_handle(),
            collapsed: Default::default(),
            pending_group: None,
            error: book.broken.clone(),
            book,
            tabs: Vec::new(),
            active: 0,
            side: None,
            show_transfers: false,
            hide_hosts: false,
            _transfers: transfers_ui::watch(cx),
            server: None,
        };
        page.open_local(window, cx);
        page
    }

    /// What quitting would cut off.
    pub fn busy(&self, cx: &App) -> Option<&'static str> {
        let views = || {
            self.tabs
                .iter()
                .flat_map(|t| &t.panes)
                .map(|p| p.view.read(cx))
        };
        if views().any(|v| v.connected()) {
            return Some("终端里有连接着的服务器");
        }
        if self
            .tabs
            .iter()
            .any(|t| t.view().is_none() && t.files.is_some())
        {
            return Some("开着远程文件标签");
        }
        let shells: Vec<u32> = views().filter_map(|v| v.pid.get()).collect();
        crate::win::any_has_child(&shells).then_some("终端里有正在运行的程序")
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(tab) = self.tabs.get(self.active) {
            static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            tab.used
                .set(CLOCK.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
            // The files sit beside the terminal, which keeps the keys until they are clicked.
            let handle = match (&tab.files, tab.view()) {
                (_, Some(view)) => view.read(cx).focus_handle.clone(),
                (Some((panel, _)), None) => panel.read(cx).focus_handle.clone(),
                _ => return,
            };
            window.focus(&handle, cx);
        }
    }

    /// The terminals of a tab with its files in a column on the right.
    fn tab_body(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        let files = tab.files.as_ref().map(|(panel, _)| panel.clone());
        let Some(files) = files.filter(|_| tab.show_files) else {
            return self.pane_grid(tab);
        };
        if tab.panes.is_empty() {
            // FTP has nothing but the files.
            return files.into_any_element();
        }
        let saved = self.book.extra.get("PanelWidth").and_then(|v| v.as_f64());
        let width = px(saved.unwrap_or(420.).max(260.) as f32);
        let page = cx.entity().downgrade();
        h_resizable("files-side")
            .child(resizable_panel().child(self.pane_grid(tab)))
            .child(
                resizable_panel()
                    .size(width)
                    .size_range(px(220.)..px(1600.))
                    .child(files),
            )
            .on_resize(move |state, _, cx| {
                let Some(width) = state.read(cx).sizes().last().map(|w| w.as_f32()) else {
                    return;
                };
                let _ = page.update(cx, |page, _| {
                    let width = f64::from(width.round()).into();
                    page.book.extra.insert("PanelWidth".into(), width);
                    page.error = page.book.save().err().map(|e| format!("保存失败：{e}"));
                });
            })
            .into_any_element()
    }

    fn options(&self) -> TermSettings {
        TermSettings::load(&self.book)
    }

    fn edit_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        let fields = self.options().fields();
        dialogs::typed_form("终端设置", &fields, window, cx, move |v, _, cx| {
            let settings = TermSettings::parse(&v);
            let saved = page.update(cx, |this, cx| {
                settings.store(&mut this.book);
                this.save(cx);
                for pane in this.tabs.iter().flat_map(|t| &t.panes) {
                    pane.view
                        .update(cx, |view, cx| view.apply(settings.clone(), cx));
                }
            });
            saved.is_ok()
        });
    }

    fn add(
        &mut self,
        title: String,
        view: Entity<TerminalView>,
        chain: Vec<Host>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane(view, &title, window, cx);
        self.tabs.push(Tab::new(title, vec![pane], chain));
        self.active = self.tabs.len() - 1;
        self.focus(window, cx);
        cx.notify();
    }

    /// A terminal to the last host of `chain`, or a local shell for an empty one.
    fn terminal(
        &mut self,
        chain: Vec<Host>,
        shared: ssh::Shared,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        let (known, options) = (self.book.known_hosts.clone(), self.options());
        if chain.is_empty() {
            cx.new(|cx| TerminalView::local(options, cx))
        } else {
            cx.new(|cx| TerminalView::remote(chain, known, shared, options, window, cx))
        }
    }

    /// Saves what a terminal learned and offers completions for its line.
    fn watch_view(
        &mut self,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = (self.tabs.iter())
            .find(|t| t.view() == Some(&view))
            .and_then(|t| t.files.as_ref())
            .map(|(panel, _)| panel.clone());
        if let Some(panel) = panel
            && let Some(directory) = view.read(cx).directory()
        {
            panel.update(cx, |panel, cx| panel.follow(directory, window, cx));
        }
        let (trusted, commands, line, connected) = view.update(cx, |view, _| {
            (
                std::mem::take(&mut view.trusted),
                std::mem::take(&mut view.commands),
                view.line(),
                view.take_connected(),
            )
        });
        let key = self
            .tabs
            .iter()
            .find(|t| t.panes.iter().any(|p| p.view == view))
            .and_then(|t| t.chain.last())
            .map_or_else(|| "local".into(), |h| h.id.clone());
        // A newly connected SSH session shows its files.
        if connected
            && let Some(index) = (self.tabs.iter()).position(|t| {
                t.view() == Some(&view)
                    && self.group_of(t.group).all(|(_, t)| t.files.is_none())
                    && t.chain.last().is_some_and(Host::is_ssh)
            })
        {
            self.show_files(index, window, cx);
            cx.notify();
        }
        let mut changed = !trusted.is_empty() || !commands.is_empty();
        if connected && let Some(host) = self.book.hosts.iter_mut().find(|h| h.id == key) {
            let now = chrono::Local::now().to_rfc3339();
            host.extra.insert("LastConnected".into(), now.into());
            changed = true;
        }
        if changed {
            self.book.known_hosts.extend(trusted);
            for command in &commands {
                crate::snippets::add_history(&mut self.book, &key, command);
            }
            self.save(cx);
        }
        let enabled = self.options().suggestions;
        let found = match line {
            Some(line) if enabled => crate::snippets::suggest(&self.book, &key, &line),
            _ => Vec::new(),
        };
        view.update(cx, |view, cx| view.suggest(found, cx));
    }

    fn open_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.terminal(Vec::new(), Default::default(), window, cx);
        self.add("本地".into(), view, Vec::new(), window, cx);
    }

    /// A tab running the local shell with this id.
    fn open_shell(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut options = self.options();
        options.default_shell = id.to_string();
        let view = cx.new(|cx| TerminalView::local(options, cx));
        let title = crate::shells::get(id).name.to_string();
        self.add(title, view, Vec::new(), window, cx);
    }

    fn connect(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.book.host(id).cloned() else {
            return;
        };
        if host.is_ftp() {
            return self.open_ftp(host, window, cx);
        }
        if !matches!(host.protocol.as_str(), "" | "ssh" | "telnet" | "serial") {
            self.error = Some(format!("暂不支持 {} 协议", host.protocol));
            cx.notify();
            return;
        }
        // Walk back over jump hosts; the limit also stops loops.
        let mut chain = vec![host.clone()];
        while chain.len() <= 5
            && let Some(jump) = self.book.host(&chain[0].jump_host_id)
        {
            chain.insert(0, jump.clone());
        }
        let title = host.title().to_string();
        let shared = ssh::Shared::default();
        let view = self.terminal(chain.clone(), shared.clone(), window, cx);
        self.add(title, view, chain, window, cx);
        self.tabs[self.active].shared = shared;
    }

    /// Types a `cd` into the panel's terminal and shows it.
    fn cd(
        &mut self,
        panel: &Entity<FilePanel>,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owns = |t: &Tab| t.files.as_ref().is_some_and(|(p, _)| p == panel);
        let Some(tab) = self.tabs.iter_mut().find(|t| owns(t)) else {
            return;
        };
        let Some(view) = tab.view().cloned() else {
            return;
        };
        let command = format!("cd '{}'\r", path.replace('\'', "'\\''"));
        view.update(cx, |view, cx| view.send_input(command.into_bytes(), cx));
        self.focus(window, cx);
        cx.notify();
    }

    /// Switches the current SSH tab between its terminal and its files.
    fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.chain.is_empty() {
            return;
        }
        if tab.show_files {
            tab.show_files = false;
        } else {
            self.show_files(self.active, window, cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// Opens the file panel of an SSH tab beside its terminals.
    fn show_files(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        tab.show_files = true;
        if tab.files.is_none() {
            let (chain, shared) = (tab.chain.clone(), tab.shared.clone());
            let files = self.file_panel(chain, Some(shared), window, cx);
            self.tabs[index].files = Some(files);
        }
        let tab = &self.tabs[index];
        if let Some((panel, _)) = &tab.files
            && let Some(directory) = tab.view().and_then(|v| v.read(cx).directory())
        {
            panel
                .clone()
                .update(cx, |panel, cx| panel.follow(directory, window, cx));
        }
    }

    fn open_ftp(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let title = host.title().to_string();
        let files = self.file_panel(vec![host.clone()], None, window, cx);
        let mut tab = Tab::new(title, Vec::new(), vec![host]);
        tab.files = Some(files);
        tab.show_files = true;
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.focus(window, cx);
        cx.notify();
    }

    /// The file browser for the last host of `chain`, keeping the book up to date with it.
    fn file_panel(
        &mut self,
        chain: Vec<Host>,
        shared: Option<ssh::Shared>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<FilePanel>, Subscription) {
        let known = self.book.known_hosts.clone();
        let id = chain.last().map(|h| h.id.clone()).unwrap_or_default();
        let favorites = self
            .book
            .host(&id)
            .and_then(|h| h.extra.get("Favorites"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let panel = cx.new(|cx| FilePanel::new(chain, known, favorites, shared, window, cx));
        let watch = cx.observe_in(&panel, window, move |this, panel, window, cx| {
            let (favorites, cd, reports) = panel.update(cx, |panel, _| {
                let changed = std::mem::take(&mut panel.favorites_changed);
                (
                    changed.then(|| panel.favorites.clone()),
                    panel.cd.take(),
                    std::mem::take(&mut panel.wants_reports),
                )
            });
            if reports
                && let Some(tab) =
                    (this.tabs.iter()).find(|t| t.files.as_ref().is_some_and(|(p, _)| *p == panel))
                && let Some(view) = tab.view()
            {
                view.read(cx).report_directory();
            }
            if let Some(favorites) = favorites
                && let Some(host) = this.book.hosts.iter_mut().find(|h| h.id == id)
            {
                host.extra.insert("Favorites".into(), favorites.into());
                this.save(cx);
            }
            if let Some(path) = cd {
                this.cd(&panel, &path, window, cx);
            }
            let trusted = panel.update(cx, |panel, _| std::mem::take(&mut panel.trusted));
            if !trusted.is_empty() {
                this.book.known_hosts.extend(trusted);
                this.save(cx);
            }
        });
        (panel, watch)
    }

    /// Whether closing this tab would drop a live connection.
    fn live(tab: &Tab, cx: &App) -> bool {
        tab.panes.iter().any(|p| p.view.read(cx).connected())
    }

    /// Closes a tab, asking first when that disconnects a server.
    fn close(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Its siblings keep the connection, so only the last terminal asks.
        let last = |t: &Tab| self.group_of(t.group).count() == 1 && Self::live(t, cx);
        if !self.tabs.get(index).is_some_and(last) {
            return self.remove_tab(index, window, cx);
        }
        let page = cx.entity();
        let text = "关闭这个标签会断开连接，确定吗？".to_string();
        crate::dialogs::confirm(text, window, cx, move |window, cx| {
            page.update(cx, |this, cx| this.remove_tab(index, window, cx));
        });
    }

    fn remove_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let removed = self.tabs.remove(index);
        let was_front = self.active == index;
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        let group = removed.group;
        let sibling = (self.group_of(group))
            .max_by_key(|(_, t)| t.used.get())
            .map(|(i, _)| i);
        if let Some(sibling) = sibling {
            if removed.files.is_some() {
                self.tabs[sibling].files = removed.files;
                self.tabs[sibling].show_files = removed.show_files;
            }
            if was_front {
                return self.select(sibling, window, cx);
            }
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.error = self.book.save().err().map(|e| format!("保存失败：{e}"));
        cx.notify();
    }

    /// Adds a host, or edits the one with `id`.
    fn edit(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let host = id
            .as_deref()
            .and_then(|id| self.book.host(id))
            .cloned()
            .unwrap_or_default();
        let mut host: Host = host;
        if let Some(group) = self.pending_group.take() {
            host.group = group;
        }
        let jump = self
            .book
            .host(&host.jump_host_id)
            .map(|h| h.title().to_string())
            .unwrap_or_default();
        let secret = |stored: &str| {
            if stored.is_empty() {
                ""
            } else {
                "（已保存，留空不改）"
            }
        };
        let fields = [
            ("名称".to_string(), host.name.clone(), Kind::Text),
            (
                "分组（a/b 表示层级）".into(),
                host.group.clone(),
                Kind::Text,
            ),
            ("主机".into(), host.host.clone(), Kind::Text),
            ("端口".into(), host.port.to_string(), Kind::Text),
            ("用户".into(), host.user.clone(), Kind::Text),
            (
                "认证".into(),
                host.auth.clone(),
                Kind::Choice(&["password", "key", "interactive"]),
            ),
            (
                format!("密码{}", secret(&host.password)),
                String::new(),
                Kind::Secret,
            ),
            ("私钥文件".into(), host.key_path.clone(), Kind::File),
            (
                format!("私钥口令{}", secret(&host.key_passphrase)),
                String::new(),
                Kind::Secret,
            ),
            ("跳板机（填主机名称）".into(), jump, Kind::Text),
            (
                "代理".into(),
                host.proxy.clone(),
                Kind::Choice(&["none", "socks5", "socks4", "http"]),
            ),
            ("代理地址".into(), host.proxy_host.clone(), Kind::Text),
            ("代理端口".into(), host.proxy_port.to_string(), Kind::Text),
            ("代理用户".into(), host.proxy_user.clone(), Kind::Text),
            (
                format!("代理密码{}", secret(&host.proxy_password)),
                String::new(),
                Kind::Secret,
            ),
            ("编码".into(), host.encoding.clone(), Kind::Text),
            (
                "登录后执行".into(),
                host.startup_command.clone(),
                Kind::Text,
            ),
            (
                "断线后自动重连".into(),
                if host.auto_reconnect { "是" } else { "否" }.into(),
                Kind::Check,
            ),
            (
                "协议".into(),
                host.protocol.clone(),
                Kind::Choice(&["ssh", "telnet", "serial", "ftp", "ftps"]),
            ),
            (
                "串口（如 COM3）".into(),
                host.serial_port.clone(),
                Kind::Text,
            ),
            ("波特率".into(), host.baud_rate.to_string(), Kind::Text),
            (
                "数据位".into(),
                host.data_bits.to_string(),
                Kind::Choice(&["5", "6", "7", "8"]),
            ),
            (
                "校验".into(),
                host.parity.clone(),
                Kind::Choice(&["none", "odd", "even", "mark", "space"]),
            ),
            (
                "停止位".into(),
                host.stop_bits.clone(),
                Kind::Choice(&["1", "1.5", "2"]),
            ),
            (
                "流控".into(),
                host.flow_control.clone(),
                Kind::Choice(&["none", "rtscts", "xonxoff"]),
            ),
            (
                "标签颜色".into(),
                host.color_name().into(),
                Kind::Choice(hosts::COLOR_NAMES),
            ),
            (
                "保活间隔（秒，0 表示关闭）".into(),
                host.keep_alive_seconds.to_string(),
                Kind::Text,
            ),
            (
                "备注".into(),
                host.extra
                    .get("Notes")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .into(),
                Kind::Lines,
            ),
            ("清除已保存的密码和口令".into(), "否".into(), Kind::Check),
            (
                "端口转发（每行：L/R/D 监听地址:端口 目标:端口 [自动] [#名称]）".into(),
                tunnel::to_lines(&tunnel::specs(&host)),
                Kind::Lines,
            ),
        ];
        let page = cx.entity().downgrade();
        let title = if id.is_some() {
            "编辑主机"
        } else {
            "新建主机"
        };
        dialogs::typed_form(title, &fields, window, cx, move |v, _, cx| {
            let (address, user, typed_port) = hosts::split_address(&v[2]);
            let port_text = typed_port.as_deref().unwrap_or(&v[3]);
            let (Ok(port), Ok(proxy_port)) = (port_text.parse(), v[12].parse()) else {
                crate::toast::show("端口需要是 0-65535 的数字", cx);
                return false;
            };
            let protocol = v[18].trim().to_lowercase();
            let serial = protocol == "serial";
            let (Ok(baud_rate), Ok(data_bits)) = (v[20].parse(), v[21].parse()) else {
                crate::toast::show("波特率和数据位需要是数字", cx);
                return false;
            };
            if !serial && address.is_empty() || serial && v[19].trim().is_empty() {
                crate::toast::show(
                    if serial {
                        "请填写串口"
                    } else {
                        "请填写主机"
                    },
                    cx,
                );
                return false;
            }
            let unknown = !v[9].is_empty()
                && page.upgrade().is_some_and(|page| {
                    let hosts = &page.read(cx).book.hosts;
                    !hosts.iter().any(|h| h.title() == v[9] && h.id != host.id)
                });
            if unknown {
                crate::toast::show(format!("没有叫 {} 的跳板机", v[9]), cx);
                return false;
            }
            let old = tunnel::specs(&host);
            let mut rules = match tunnel::parse_lines(&v[29], &old) {
                Ok(rules) => rules,
                Err(line) => {
                    crate::toast::show(format!("端口转发规则不对：{line}"), cx);
                    return false;
                }
            };
            let mut host = host.clone();
            let saved = page.update(cx, |this, cx| {
                if host.id.is_empty() {
                    host.id = new_id();
                }
                let keep = |new: &str, old: &str| {
                    if new.is_empty() {
                        if v[28] == "是" {
                            String::new()
                        } else {
                            old.to_string()
                        }
                    } else {
                        hosts::protect(new)
                    }
                };
                host.name = v[0].clone();
                host.group = v[1].clone();
                host.host = address.clone();
                host.port = port;
                host.user = user.clone().unwrap_or_else(|| v[4].clone());
                host.auth = v[5].clone();
                host.password = keep(&v[6], &host.password);
                host.key_path = v[7].clone();
                host.key_passphrase = keep(&v[8], &host.key_passphrase);
                host.jump_host_id = this
                    .book
                    .hosts
                    .iter()
                    .find(|h| !v[9].is_empty() && h.title() == v[9] && h.id != host.id)
                    .map(|h| h.id.clone())
                    .unwrap_or_default();
                host.proxy = v[10].clone();
                host.proxy_host = v[11].clone();
                host.proxy_port = proxy_port;
                host.proxy_user = v[13].clone();
                host.proxy_password = keep(&v[14], &host.proxy_password);
                host.encoding = v[15].clone();
                host.startup_command = v[16].clone();
                host.auto_reconnect = v[17] == "是";
                // The usual port follows the protocol unless one was typed.
                if protocol == "telnet" && host.port == 22 {
                    host.port = 23;
                }
                if matches!(protocol.as_str(), "ftp" | "ftps") && host.port == 22 {
                    host.port = 21;
                }
                host.protocol = protocol.clone();
                host.serial_port = v[19].trim().to_string();
                host.baud_rate = baud_rate;
                host.data_bits = data_bits;
                host.parity = v[22].clone();
                host.stop_bits = v[23].clone();
                host.flow_control = v[24].clone();
                host.set_color(&v[25]);
                host.keep_alive_seconds = v[26].parse().unwrap_or(30);
                host.extra.insert("Notes".into(), v[27].clone().into());
                for rule in rules.iter_mut().filter(|r| r.id.is_empty()) {
                    rule.id = new_id();
                }
                // A running rule that was changed or removed is stopped.
                for gone in old.iter().filter(|o| !rules.contains(o)) {
                    this.send_tunnel(&host.id, ssh::Input::StopTunnel(gone.id.clone()), cx);
                }
                if let Ok(value) = serde_json::to_value(&rules) {
                    host.extra.insert("Tunnels".into(), value);
                }
                if serial && host.name.is_empty() {
                    host.name = host.serial_port.clone();
                }
                match this.book.hosts.iter_mut().find(|h| h.id == host.id) {
                    Some(old) => *old = host,
                    None => this.book.hosts.push(host),
                }
                this.save(cx);
            });
            saved.is_ok()
        });
    }

    fn duplicate(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(mut host) = self.book.host(id).cloned() {
            host.id = new_id();
            host.name = format!("{} 副本", host.title());
            self.book.hosts.push(host);
            self.save(cx);
        }
    }

    fn remove(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.book.host(&id).map(|h| h.title().to_string()) else {
            return;
        };
        let page = cx.entity().downgrade();
        dialogs::confirm(
            format!("删除主机「{name}」？"),
            window,
            cx,
            move |_, cx| {
                let _ = page.update(cx, |this, cx| {
                    this.book.hosts.retain(|h| h.id != id);
                    this.save(cx);
                });
            },
        );
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = self.session_chips(cx);
        div()
            .id("tabs")
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_1()
            .p_1()
            .bg(rgb(crate::style::CANVAS))
            .child(
                div()
                    .id("hosts-toggle")
                    .px_2()
                    .py_1()
                    .text_sm()
                    .cursor_pointer()
                    .child(if self.hide_hosts { "»" } else { "«" })
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.hide_hosts = !this.hide_hosts;
                        this.focus(w, cx);
                        cx.notify();
                    })),
            )
            .children(tabs)
            .children(
                self.tabs
                    .get(self.active)
                    .filter(|t| t.chain.last().is_some_and(Host::is_ssh))
                    .map(|t| {
                        div()
                            .id("files-toggle")
                            .px_2()
                            .py_1()
                            .text_sm()
                            .cursor_pointer()
                            .text_color(rgb(crate::style::ACCENT))
                            .child(if t.show_files { "✓ 文件" } else { "文件" })
                            .on_click(cx.listener(|this, _, w, cx| this.toggle_files(w, cx)))
                    }),
            )
            .children(
                self.tabs
                    .get(self.active)
                    .and_then(|t| t.chain.last().filter(|h| h.is_ssh()))
                    .map(|h| {
                        let id = h.id.clone();
                        div()
                            .id("tunnels-button")
                            .px_2()
                            .py_1()
                            .text_sm()
                            .cursor_pointer()
                            .text_color(rgb(crate::style::ACCENT))
                            .child("转发")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.show_tunnels(id.clone(), w, cx)
                            }))
                    }),
            )
            .children(
                self.tabs
                    .get(self.active)
                    .filter(|t| t.chain.last().is_some_and(Host::is_ssh))
                    .map(|_| self.server_buttons(cx)),
            )
            .child(
                div()
                    .id("snippets-button")
                    .px_2()
                    .py_1()
                    .text_sm()
                    .cursor_pointer()
                    .text_color(rgb(crate::style::ACCENT))
                    .child("片段")
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_snippets(w, cx))),
            )
            .child(self.transfers_button(cx))
            .child(self.tools_button(cx))
            .child(
                div()
                    .id("settings-button")
                    .px_2()
                    .py_1()
                    .text_sm()
                    .cursor_pointer()
                    .text_color(rgb(crate::style::ACCENT))
                    .child("设置")
                    .on_click(cx.listener(|this, _, w, cx| this.edit_settings(w, cx))),
            )
            .child(self.sessions_button(cx))
            .child(self.new_tab_button(cx))
    }
}

impl Render for Terminals {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = match self.tabs.get(self.active) {
            Some(t) => self.tab_body(t, cx),
            None => self.welcome(cx),
        };
        let hosts = (!self.hide_hosts).then(|| self.sidebar(cx));
        let root = div().size_full().flex().children(hosts).child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(self.tab_bar(cx))
                .children(self.terminal_strip(cx))
                .child(div().flex_1().min_h_0().child(view))
                .children(self.error.clone())
                .child(self.status_bar(cx)),
        );
        root.children(self.side_panel(cx))
            .children(self.server_panel(cx))
            .children(self.transfers_panel())
    }
}
