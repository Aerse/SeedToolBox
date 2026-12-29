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
const GROUPS: [(&str, &[&str]); 7] = [
    ("", &["tools"]),
    (
        "格式与编码",
        &["format", "convert", "encode", "base64", "time"],
    ),
    (
        "开发调试",
        &["regex", "diff", "jwt", "hash", "generator", "api", "claude"],
    ),
    ("图片", &["image", "imagebase64", "color", "history"]),
    ("文件", &["rename", "duplicates", "diskusage", "compress"]),
    ("系统与网络", &["network", "hosts"]),
    (
        "系统工具",
        &[
            "keep-awake",
            "topmost",
            "env-vars",
            "startup",
            "processes",
            "services",
            "sound",
            "monitor",
        ],
    ),
];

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
        self.shown(cx);
        cx.notify();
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
        for (group, ids) in GROUPS {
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
                        .when(index == self.current, |d| {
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

impl Render for Toolbox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().child(self.sidebar(cx)).child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.views[self.current].clone()),
        )
    }
}
