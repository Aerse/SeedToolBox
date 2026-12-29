//! The 工具 page: a grouped, collapsible sidebar beside the selected tool.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::api::view::ApiView;
use crate::codecview::CodecView;
use crate::colorpage::ColorPage;
use crate::compressview::CompressView;
use crate::convertview::ConvertView;
use crate::diffview::DiffView;
use crate::diskusageview::DiskUsageView;
use crate::duplicatesview::DuplicatesView;
use crate::envvarsview::EnvVarsView;
use crate::formatview::FormatView;
use crate::generatorview::GeneratorView;
use crate::hashview::HashView;
use crate::historypage::HistoryPage;
use crate::hostsview::HostsView;
use crate::imageb64view::ImageBase64View;
use crate::imageconvview::ImageConvertView;
use crate::jwtview::JwtView;
use crate::keepawakeview::KeepAwakeView;
use crate::monitorview::MonitorView;
use crate::netview::NetView;
use crate::processview::ProcessView;
use crate::regexview::RegexView;
use crate::renameview::RenameView;
use crate::servicesview::ServicesView;
use crate::soundview::SoundView;
use crate::startupview::StartupView;
use crate::timeview::TimeView;
use crate::topmostview::TopmostView;

/// (group, id, name), in the order of `views`; the ids and names are the old version's.
/// (`open:<id>` module command, page name) for every toolbox page.
pub fn page_commands() -> &'static [(&'static str, &'static str)] {
    static PAGES: std::sync::LazyLock<Vec<(&str, &str)>> = std::sync::LazyLock::new(|| {
        TOOLS
            .iter()
            .map(|(_, id, name)| (&*format!("open:{id}").leak(), *name))
            .collect()
    });
    &PAGES
}

const TOOLS: [(&str, &str, &str); 31] = [
    ("开发调试", "diff", "文本对比"),
    ("格式与编码", "encode", "编码转换"),
    ("格式与编码", "base64", "Base64 编解码"),
    ("格式与编码", "time", "时间戳/进制"),
    ("开发调试", "regex", "正则测试"),
    ("开发调试", "jwt", "JWT 解码 / 校验"),
    ("开发调试", "hash", "哈希校验"),
    ("开发调试", "generator", "UUID/密码"),
    ("图片", "image", "图片格式转换"),
    ("图片", "imagebase64", "图片 Base64"),
    ("文件", "rename", "批量重命名"),
    ("文件", "duplicates", "重复文件"),
    ("文件", "diskusage", "空间占用"),
    ("文件", "compress", "文件压缩"),
    ("系统与网络", "network", "端口/网络"),
    ("系统与网络", "hosts", "Hosts 管理"),
    ("格式与编码", "format", "代码格式化"),
    ("格式与编码", "convert", "数据格式互转"),
    ("开发调试", "api", "API 请求"),
    ("系统工具", "keep-awake", "保持唤醒"),
    ("系统工具", "topmost", "窗口置顶"),
    ("系统工具", "env-vars", "环境变量"),
    ("系统工具", "startup", "启动项"),
    ("系统工具", "processes", "进程"),
    ("系统工具", "services", "本地服务"),
    ("系统工具", "sound", "声音与亮度"),
    ("系统工具", "monitor", "系统监控"),
    ("图片", "color", "颜色"),
    ("图片", "history", "截图历史"),
    ("开发调试", "claude", "Claude 工作台"),
    ("", "tools", "屏幕工具"),
];

/// The sidebar's groups and the order of the tools in each.
const GROUPS: [(&str, &[&str]); 5] = [
    (
        "文本与编码",
        &[
            "format",
            "convert",
            "encode",
            "time",
            "regex",
            "diff",
            "jwt",
            "hash",
            "generator",
        ],
    ),
    (
        "开发与网络",
        &["api", "claude", "network", "hosts", "env-vars", "services"],
    ),
    ("图片与屏幕", &["tools", "image", "color", "history"]),
    ("文件", &["rename", "duplicates", "diskusage", "compress"]),
    (
        "本机管理",
        &[
            "processes",
            "startup",
            "monitor",
            "sound",
            "keep-awake",
            "topmost",
        ],
    ),
];

/// Tools that share one sidebar entry, the first, and are switched by tabs.
const PAIRS: [[(&str, &str); 2]; 2] = [
    [("encode", "编码转换"), ("base64", "Base64")],
    [("image", "格式转换"), ("imagebase64", "Base64")],
];

const RECENT_FILE: &str = "recent-tools";
/// Two rows of the narrow menu.
const RECENT: usize = 6;

const HIDDEN_FILE: &str = "hidden-tools";
/// Left out of the menu until ticked in the settings. They still open from the
/// launcher's search and from hotkeys.
const HIDDEN_BY_DEFAULT: [&str; 11] = [
    "processes",
    "startup",
    "diskusage",
    "duplicates",
    "monitor",
    "keep-awake",
    "topmost",
    "jwt",
    "regex",
    "hash",
    "time",
];

static HIDDEN: std::sync::LazyLock<std::sync::Mutex<Vec<String>>> =
    std::sync::LazyLock::new(|| {
        // No file yet is not the same as nothing hidden.
        let saved: Option<Vec<String>> = crate::store::load_json(HIDDEN_FILE);
        std::sync::Mutex::new(
            saved.unwrap_or_else(|| HIDDEN_BY_DEFAULT.map(str::to_string).to_vec()),
        )
    });

fn hidden() -> std::sync::MutexGuard<'static, Vec<String>> {
    HIDDEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// (id, name, shown) of every sidebar entry, for the settings page.
pub fn entries() -> Vec<(&'static str, &'static str, bool)> {
    let hidden = hidden();
    GROUPS
        .iter()
        .flat_map(|(_, ids)| ids.iter())
        .filter_map(|id| index_of(id))
        .map(|index| {
            let (_, id, name) = TOOLS[index];
            (id, name, !hidden.iter().any(|other| other == id))
        })
        .collect()
}

pub fn set_shown(id: &str, shown: bool) {
    let mut hidden = hidden();
    hidden.retain(|other| other != id);
    if !shown {
        hidden.push(id.to_string());
    }
    if let Err(error) = crate::store::save_json(HIDDEN_FILE, &*hidden) {
        eprintln!("saving hidden tools: {error}");
    }
}

/// The groups without the hidden tools, and without the groups left empty.
fn visible_groups() -> Vec<(&'static str, Vec<&'static str>)> {
    let hidden = hidden();
    GROUPS
        .iter()
        .map(|&(group, ids)| {
            let ids = ids.iter().copied();
            let ids = ids.filter(|id| !hidden.iter().any(|other| other == id));
            (group, ids.collect::<Vec<_>>())
        })
        .filter(|(_, ids)| !ids.is_empty())
        .collect()
}

/// The sidebar entry that stands for `id`.
fn entry_of(id: &str) -> &str {
    PAIRS
        .iter()
        .find(|pair| pair[1].0 == id)
        .map_or(id, |pair| pair[0].0)
}

/// The old version's icon for each tool.
fn glyph(id: &str) -> &'static str {
    match id {
        "claude" => "\u{E99A}",
        "tools" => "\u{E7A8}",
        "format" => "\u{E943}",
        "convert" => "\u{E9D5}",
        "encode" => "\u{E8AB}",
        "base64" => "\u{E8C8}",
        "time" => "\u{E823}",
        "regex" => "\u{E721}",
        "diff" => "\u{E7C3}",
        "jwt" => "\u{E8EC}",
        "hash" => "\u{E73E}",
        "generator" => "\u{E8D7}",
        "api" => "\u{E774}",
        "image" => "\u{E8B9}",
        "imagebase64" => "\u{EB9F}",
        "rename" => "\u{E8AC}",
        "duplicates" => "\u{E7C4}",
        "diskusage" => "\u{EDA2}",
        "compress" => "\u{E7B8}",
        "network" => "\u{E701}",
        "hosts" => "\u{E968}",
        "keep-awake" => "\u{E7E8}",
        "topmost" => "\u{E718}",
        "env-vars" => "\u{E90F}",
        "startup" => "\u{E7B5}",
        "processes" => "\u{E9D9}",
        "services" => "\u{E912}",
        "sound" => "\u{E767}",
        "monitor" => "\u{E9D2}",
        "color" => "\u{E790}",
        "history" => "\u{E722}",
        _ => "",
    }
}

fn index_of(id: &str) -> Option<usize> {
    TOOLS.iter().position(|t| t.1 == id)
}

impl EventEmitter<crate::screenpage::Pick> for Toolbox {}
/// Every tool is created once, so its input survives switching.
pub struct Toolbox {
    current: usize,
    collapsed: bool,
    /// The tool menu of the narrow layout is open.
    menu: bool,
    /// Sidebar entries, most recently picked first.
    recent: Vec<String>,
    views: [AnyView; 31],
    services: Entity<ServicesView>,
    sound: Entity<SoundView>,
    color: Entity<ColorPage>,
    history: Entity<HistoryPage>,
    startup: Entity<StartupView>,
    processes: Entity<ProcessView>,
    env_vars: Entity<EnvVarsView>,
    topmost: Entity<TopmostView>,
    pages: crate::pagestate::Pages,
}

impl Toolbox {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let screen = cx.new(|_| crate::screenpage::ScreenPage);
        cx.subscribe(&screen, |_, _, event: &crate::screenpage::Pick, cx| {
            cx.emit(crate::screenpage::Pick(event.0));
        })
        .detach();
        let diff = cx.new(|cx| DiffView::new(window, cx));
        let encode = cx.new(|cx| CodecView::new(false, window, cx));
        let base64 = cx.new(|cx| CodecView::new(true, window, cx));
        let time = cx.new(|cx| TimeView::new(window, cx));
        let regex = cx.new(|cx| RegexView::new(window, cx));
        let jwt = cx.new(|cx| JwtView::new(window, cx));
        let hash = cx.new(|cx| HashView::new(window, cx));
        let generator = cx.new(|cx| GeneratorView::new(window, cx));
        let convert = cx.new(|cx| ImageConvertView::new(window, cx));
        let picture = cx.new(|cx| ImageBase64View::new(window, cx));
        let rename = cx.new(|cx| RenameView::new(window, cx));
        let duplicates = cx.new(|cx| DuplicatesView::new(window, cx));
        let usage = cx.new(|cx| DiskUsageView::new(window, cx));
        let compress = cx.new(|cx| CompressView::new(window, cx));
        let network = cx.new(|cx| NetView::new(window, cx));
        let hosts = cx.new(|cx| HostsView::new(window, cx));
        let format = cx.new(|cx| FormatView::new(window, cx));
        let data_convert = cx.new(|cx| ConvertView::new(window, cx));
        let api = cx.new(|cx| ApiView::new(window, cx));
        let awake = cx.new(|cx| KeepAwakeView::new(window, cx));
        let startup = cx.new(|_| StartupView::new());
        let env_vars = cx.new(|cx| EnvVarsView::new(window, cx));
        let topmost = cx.new(|cx| TopmostView::new(window, cx));
        let processes = cx.new(|cx| ProcessView::new(window, cx));
        let services = cx.new(|cx| ServicesView::new(window, cx));
        let sound = cx.new(|_| SoundView::default());
        let monitor = cx.new(MonitorView::new);
        let color = cx.new(|cx| ColorPage::new(window, cx));
        let history = cx.new(|cx| HistoryPage::new(window, cx));
        let mut pages = crate::pagestate::Pages::load();
        pages.attach("diff", &diff, window, cx);
        pages.attach("encode", &encode, window, cx);
        pages.attach("base64", &base64, window, cx);
        pages.attach("time", &time, window, cx);
        pages.attach("regex", &regex, window, cx);
        pages.attach("hash", &hash, window, cx);
        pages.attach("image", &convert, window, cx);
        pages.attach("rename", &rename, window, cx);
        pages.attach("duplicates", &duplicates, window, cx);
        pages.attach("diskusage", &usage, window, cx);
        pages.attach("compress", &compress, window, cx);
        pages.attach("format", &format, window, cx);
        pages.attach("convert", &data_convert, window, cx);
        pages.attach("keep-awake", &awake, window, cx);
        pages.attach("env", &env_vars, window, cx);
        pages.attach("topmost", &topmost, window, cx);
        pages.attach("processes", &processes, window, cx);
        pages.attach("color", &color, window, cx);
        // Typing is saved within two seconds, and on exit.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                if this.update(cx, |this, cx| this.pages.flush(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.pages.flush(cx);
            async {}
        })
        .detach();
        Self {
            pages,
            topmost: topmost.clone(),
            env_vars: env_vars.clone(),
            startup: startup.clone(),
            processes: processes.clone(),
            services: services.clone(),
            sound: sound.clone(),
            color: color.clone(),
            history: history.clone(),
            current: index_of("format").unwrap_or(0),
            collapsed: false,
            menu: false,
            recent: crate::store::load_json(RECENT_FILE),
            views: [
                diff.into(),
                encode.into(),
                base64.into(),
                time.into(),
                regex.into(),
                jwt.into(),
                hash.into(),
                generator.into(),
                convert.into(),
                picture.into(),
                rename.into(),
                duplicates.into(),
                usage.into(),
                compress.into(),
                network.into(),
                hosts.into(),
                format.into(),
                data_convert.into(),
                api.into(),
                awake.into(),
                topmost.into(),
                env_vars.into(),
                startup.into(),
                processes.into(),
                services.into(),
                sound.into(),
                monitor.into(),
                color.into(),
                history.into(),
                cx.new(|_| crate::claude::Page).into(),
                screen.into(),
            ],
        }
    }

    /// The selected tool's id and whether the sidebar is collapsed.
    pub fn state(&self) -> (&'static str, bool) {
        (TOOLS[self.current].1, self.collapsed)
    }

    pub fn restore(&mut self, page: Option<&str>, collapsed: bool, cx: &mut Context<Self>) {
        if let Some(index) = page.and_then(index_of) {
            self.current = index;
        }
        self.collapsed = collapsed;
        self.shown(cx);
    }

    /// Selects a tool by its id.
    pub fn show(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(index) = index_of(id) {
            self.select(index, cx);
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.current = index;
        self.menu = false;
        self.remember(TOOLS[index].1);
        self.shown(cx);
        cx.notify();
    }

    fn remember(&mut self, id: &str) {
        let id = entry_of(id);
        self.recent.retain(|other| other != id);
        self.recent.insert(0, id.to_string());
        // One more than is shown: the current tool is left out of the list.
        self.recent.truncate(RECENT + 1);
        if let Err(error) = crate::store::save_json(RECENT_FILE, &self.recent) {
            eprintln!("saving recent tools: {error}");
        }
    }

    /// The window list is only current if it is read when its page comes up.
    fn shown(&self, cx: &mut Context<Self>) {
        let shown = TOOLS[self.current].1 == "processes";
        self.processes
            .update(cx, |view, cx| view.set_shown(shown, cx));
        let shown = TOOLS[self.current].1 == "services";
        self.services
            .update(cx, |view, cx| view.set_shown(shown, cx));
        // Its own window: it opens whenever the page is shown.
        if TOOLS[self.current].1 == "claude" {
            cx.defer(crate::claude::open);
        }
        if TOOLS[self.current].1 == "sound" {
            self.sound.update(cx, |view, cx| view.refresh(cx));
        }
        if TOOLS[self.current].1 == "color" {
            self.color.update(cx, |view, cx| view.refresh(cx));
        }
        if TOOLS[self.current].1 == "history" {
            self.history.update(cx, |view, cx| view.refresh(cx));
        }
        if TOOLS[self.current].1 == "startup" {
            self.startup.update(cx, |view, cx| view.refresh(cx));
        }
        if TOOLS[self.current].1 == "env-vars" {
            self.env_vars.update(cx, |view, cx| view.refresh(cx));
        }
        if TOOLS[self.current].1 == "topmost" {
            self.topmost.update(cx, |view, cx| view.refresh(cx));
        }
    }
}

impl Toolbox {
    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("tool-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5();
        for (group, ids) in visible_groups() {
            if !self.collapsed && !group.is_empty() {
                list = list.child(
                    div()
                        .px_2()
                        .pt_2()
                        .text_xs()
                        .text_color(rgb(crate::style::MUTED))
                        .child(group),
                );
            }
            for index in ids.iter().filter_map(|id| index_of(id)) {
                let (_, id, name) = TOOLS[index];
                list = list.child(
                    div()
                        .id(id)
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_sm()
                        .cursor_pointer()
                        .when(id == entry_of(TOOLS[self.current].1), |d| {
                            d.bg(rgb(crate::style::ACCENT_SOFT))
                        })
                        .hover(|d| d.bg(rgb(crate::style::HOVER)))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().font_family("Segoe Fluent Icons").child(glyph(id)))
                        .when(!self.collapsed, |d| d.child(name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(index, cx);
                        })),
                );
            }
        }
        div()
            .w(px(if self.collapsed { 44. } else { 160. }))
            .flex_none()
            .flex()
            .flex_col()
            .p_1()
            .bg(rgb(0xffffff))
            .child(
                Button::new("fold")
                    .ghost()
                    .label(if self.collapsed { "»" } else { "« 收起" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collapsed = !this.collapsed;
                        cx.notify();
                    })),
            )
            .child(list)
    }
}

impl Toolbox {
    /// The narrow layout's title button, which opens the tool menu.
    fn menu_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let id = entry_of(TOOLS[self.current].1);
        let name = index_of(id).map_or("", |index| TOOLS[index].2);
        let arrow = if self.menu { "▴" } else { "▾" };
        div().flex_none().px_2().py_1().flex().child(
            Button::new("tool-menu")
                .ghost()
                .label(format!("☰  {name}  {arrow}"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu = !this.menu;
                    cx.notify();
                })),
        )
    }

    /// Every tool as a grid of buttons, in place of the page.
    fn menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = entry_of(TOOLS[self.current].1);
        let mut list = div()
            .id("tool-grid")
            .size_full()
            .overflow_y_scroll()
            .px_3()
            .pb_3()
            .flex()
            .flex_col()
            .gap_2();
        let groups = visible_groups();
        let recent: Vec<&str> = self
            .recent
            .iter()
            .map(String::as_str)
            .filter(|id| *id != current && groups.iter().any(|(_, ids)| ids.contains(id)))
            .take(RECENT)
            .collect();
        let recent = (!recent.is_empty()).then_some(("最近使用", recent));
        for (n, (group, ids)) in recent.into_iter().chain(groups).enumerate() {
            let items = ids.iter().filter_map(|id| index_of(id)).map(|index| {
                let (_, id, name) = TOOLS[index];
                div()
                    // A recent tool also appears in its group.
                    .id((id, n))
                    .min_w_0()
                    .px_2()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(crate::style::BORDER))
                    .text_sm()
                    .cursor_pointer()
                    .when(id == current, |d| d.bg(rgb(crate::style::ACCENT_SOFT)))
                    .hover(|d| d.bg(rgb(crate::style::HOVER)))
                    .child(div().font_family("Segoe Fluent Icons").child(glyph(id)))
                    .child(div().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(index, cx)))
            });
            list = list
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(crate::style::MUTED))
                        .child(group),
                )
                .child(
                    div()
                        .flex_none()
                        .grid()
                        .grid_cols(3)
                        .gap_2()
                        .children(items),
                );
        }
        list
    }

    /// The tab strip of a shared entry.
    fn tabs(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let current = TOOLS[self.current].1;
        let pair = PAIRS
            .iter()
            .find(|pair| pair.iter().any(|tab| tab.0 == current))?;
        Some(
            div()
                .flex_none()
                .px_3()
                .py_1()
                .flex()
                .gap_1()
                .children(pair.iter().map(|&(id, label)| {
                    Button::new(id)
                        .label(label)
                        .when(id == current, |b| b.primary())
                        .when(id != current, |b| b.ghost())
                        .on_click(cx.listener(move |this, _, _, cx| this.show(id, cx)))
                })),
        )
    }
}

impl Render for Toolbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = crate::style::narrow(window);
        let page = if narrow && self.menu {
            self.menu(cx).into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .children(self.tabs(cx))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.views[self.current].clone()),
                )
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .when(narrow, |d| d.flex_col().child(self.menu_button(cx)))
            .when(!narrow, |d| d.child(self.sidebar(cx)))
            .child(div().flex_1().min_w_0().min_h_0().child(page))
    }
}
