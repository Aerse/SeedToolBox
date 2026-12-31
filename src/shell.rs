//! Main window: navigation, settings, and reactions to the tray and hotkey.

use futures::{StreamExt, channel::mpsc};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Sizable, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::cliphistory::History;
use crate::launcher::Launcher;
use crate::notes::{Notes, NotesPage};
use crate::style;
use crate::tabs::Terminals;
use crate::tray::{Command, Tray};
use crate::win;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Launcher,
    Terminal,
    Notes,
    Clipboard,
    Tools,
    Settings,
}

pub struct Shell {
    page: Page,
    pub launcher: Entity<Launcher>,
    /// Started on first use.
    terminal: Option<Entity<Terminals>>,
    pub notes: Entity<Notes>,
    notes_page: Option<Entity<NotesPage>>,
    reminders: Entity<crate::reminders::Reminders>,
    pub clipboard: Entity<History>,
    pub sync: Entity<crate::sync::service::Syncer>,
    pub screens: Entity<crate::screensettings::ScreenSettings>,
    clipboard_page: Option<Entity<crate::clipview::Page>>,
    quick: Option<AnyWindowHandle>,
    /// The notes area shows either the scratch note or the reminders.
    show_reminders: bool,
    /// The developer tools, started on first use.
    tools: Option<Entity<crate::toolbox::Toolbox>>,
    pub status: String,
    pub tray: Tray,
    /// Shown in the title bar.
    logo: std::sync::Arc<RenderImage>,
    pub capturing: Option<usize>,
    pub capture: FocusHandle,
    /// ((hotkey, path), registered id) for items that have one.
    item_hotkeys: (Vec<(String, String)>, Vec<Option<u32>>),
    /// The settings page lists every hotkey, not only the common ones.
    pub more_hotkeys: bool,
    /// Backups and restore checks in progress.
    pub backing_up: u32,
    /// The folded settings section that is open.
    pub unfolded: Option<&'static str>,
    bounds_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let launcher = cx.new(|cx| Launcher::new(window, cx));
        let (sender, mut receiver) = mpsc::unbounded();
        let quit = sender.clone();
        let (mut tray, error) = Tray::new(sender);
        let current = launcher.read(cx).data.hotkey.clone();
        let status = match (error, tray.set_hotkey(&current)) {
            (Some(e), _) => e,
            (None, Err(e)) => e,
            _ => String::new(),
        };
        cx.spawn_in(window, async move |this, cx| {
            while let Some(command) = receiver.next().await {
                let handled = this.update_in(cx, |this, window, cx| this.run(command, window, cx));
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
        if let Some(mut urls) = crate::win::handle(window).and_then(crate::droptext::install) {
            let launcher = launcher.clone();
            cx.spawn(async move |_, cx| {
                while let Some(url) = urls.next().await {
                    launcher.update(cx, |this, cx| {
                        this.add_paths(vec![(String::new(), url)], cx)
                    });
                }
            })
            .detach();
        }
        // Closing only hides; "退出" in the tray menu quits.
        let weak = launcher.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak.update(cx, |launcher, cx| launcher.clear(window, cx));
            win::hide(window);
            false
        });
        let monitor = crate::monitorbar::shared(cx);
        let subscriptions = vec![
            cx.subscribe_in(
                &monitor,
                window,
                |this, _, _: &crate::monitorbar::OpenSettings, window, cx| {
                    this.module("open:monitor", window, cx)
                },
            ),
            cx.observe(&launcher, |this, _, cx| this.sync_item_hotkeys(cx)),
            cx.subscribe_in(
                &launcher,
                window,
                |this, _, id: &&'static str, window, cx| this.module(id, window, cx),
            ),
            cx.observe_window_bounds(window, |this, window, cx| this.bounds_changed(window, cx)),
        ];
        win::set_resizable(window, !launcher.read(cx).data.size_locked());
        let notes = cx.new(Notes::new);
        let clipboard = cx.new(History::new);
        let sync =
            cx.new(|cx| crate::sync::service::Syncer::new(notes.clone(), clipboard.clone(), cx));
        cx.observe(&sync, |_, _, cx| cx.notify()).detach();
        let mut shell = Self {
            sync,
            screens: cx.new(|cx| crate::screensettings::ScreenSettings::new(window, cx)),
            page: Page::Launcher,
            launcher,
            terminal: None,
            notes: notes.clone(),
            notes_page: None,
            clipboard: clipboard.clone(),
            clipboard_page: None,
            quick: None,
            reminders: crate::reminders::init(window, cx),
            show_reminders: false,
            tools: None,
            status,
            tray,
            logo: logo(),
            capturing: None,
            capture: cx.focus_handle(),
            item_hotkeys: Default::default(),
            unfolded: None,
            more_hotkeys: false,
            backing_up: 0,
            bounds_task: None,
            _subscriptions: subscriptions,
        };
        shell.sync_item_hotkeys(cx);
        // One notice for everything that failed, visible even when started hidden.
        let mut failed = Vec::new();
        if !shell.status.is_empty() {
            failed.push(current);
        }
        let recorded = crate::modules::hotkeys();
        for (id, _) in crate::modules::HOTKEYS {
            let text = recorded.get(id).map_or("", String::as_str);
            if !shell.tray.set_module_hotkey(id, text) {
                failed.push(text.to_string());
            }
        }
        let mut screen = crate::screen::settings();
        for (id, _) in &crate::screen::COMMANDS[..crate::screen::HOTKEYS] {
            let text = screen.hotkey_mut(id).cloned().unwrap_or_default();
            if !shell.tray.set_module_hotkey(id, &text) {
                failed.push(text);
            }
        }
        failed.extend(shell.tray.set_note_hotkeys(&notes.read(cx).hotkeys()));
        let hotkey = clipboard.read(cx).settings.hotkey.clone();
        if !shell.tray.set_clipboard_hotkey(&hotkey) {
            failed.push(hotkey);
        }
        shell.tray.relabel();
        if !failed.is_empty() {
            let message = format!("快捷键无法注册：{}", failed.join("、"));
            let notice = message.clone();
            cx.defer(move |cx| crate::toast::show(notice, cx));
            shell
                .launcher
                .update(cx, |launcher, _| launcher.message = Some(message));
        }
        // Said at once: the program may have started hidden, and reminders and services
        // would otherwise just not happen.
        let unread: Vec<String> = [
            notes.read(cx).trouble(),
            clipboard.read(cx).trouble(),
            shell.reminders.read(cx).trouble(),
            crate::services::kept().explain(),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !unread.is_empty() {
            win::error_box(&format!(
                "以下数据现在用不了，对应内容暂时不会保存：\n\n{}\n\n打开对应页面可以重试或从备份恢复。",
                unread.join("\n")
            ));
        }
        shell.tray.set_paused(!clipboard.read(cx).settings.enabled);
        cx.observe(&clipboard, |this, clipboard, cx| {
            this.tray.set_paused(!clipboard.read(cx).settings.enabled);
        })
        .detach();
        // Sticky windows cannot open while this one is still being built.
        cx.defer(move |cx| notes.update(cx, |notes, cx| notes.restore(cx)));
        shell.open(Page::Launcher, window, cx);
        // Last: the install script takes this as a successful start.
        crate::update::listen(quit);
        shell
    }

    fn open(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        match page {
            Page::Notes => {
                let notes = self.notes.clone();
                self.notes_page
                    .get_or_insert_with(|| cx.new(|cx| NotesPage::new(notes, window, cx)));
            }
            Page::Clipboard => {
                let history = self.clipboard.clone();
                self.clipboard_page.get_or_insert_with(|| {
                    cx.new(|cx| crate::clipview::Page::new(history, window, cx))
                });
            }
            Page::Launcher => {
                let search = self.launcher.read(cx).search.clone();
                search.update(cx, |input, cx| input.focus(window, cx));
            }
            Page::Terminal => {
                let terminal = self
                    .terminal
                    .get_or_insert_with(|| cx.new(|cx| Terminals::new(window, cx)));
                terminal
                    .clone()
                    .update(cx, |page, cx| page.focus(window, cx));
            }
            Page::Tools if self.tools.is_none() => {
                let tools = cx.new(|cx| crate::toolbox::Toolbox::new(window, cx));
                let (page, collapsed) = self.launcher.read(cx).data.toolbox_state();
                tools.update(cx, |tools, cx| {
                    tools.restore(page.as_deref(), collapsed, window, cx)
                });
                cx.observe(&tools, |this, tools, cx| {
                    let (page, collapsed) = tools.read(cx).state();
                    this.launcher.update(cx, |launcher, _| {
                        launcher.data.set_window("LastPage", page.into());
                        launcher.data.set_window("NavCollapsed", collapsed.into());
                        launcher.save();
                    });
                })
                .detach();
                cx.subscribe_in(
                    &tools,
                    window,
                    |this, _, event: &crate::screenpage::Pick, window, cx| {
                        this.screen(event.0, window, cx)
                    },
                )
                .detach();
                self.tools = Some(tools);
            }
            _ => {}
        }
        cx.notify();
    }

    /// What quitting now would cut off or lose.
    fn busy(&self, cx: &mut Context<Self>) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        if crate::record::session::active(cx) {
            reasons.push("正在录屏");
        }
        if crate::record::editor::open_count() > 0 {
            reasons.push("有还没保存的录屏");
        }
        if crate::pin::any(cx) {
            reasons.push("有钉在屏幕上的截图");
        }
        if crate::transfers::active() > 0 {
            reasons.push("有文件正在传输");
        }
        if self.backing_up > 0 {
            reasons.push("正在备份或检查备份");
        }
        if let Some(terminal) = &self.terminal {
            reasons.extend(terminal.read(cx).busy(cx));
        }
        if let Some(tools) = &self.tools {
            reasons.extend(tools.read(cx).busy(cx));
        }
        // Those started automatically come back by themselves.
        if crate::services::items()
            .iter()
            .any(|s| !s.auto_start && crate::services::run(s.id).is_some_and(|r| r.running()))
        {
            reasons.push("有手动启动的服务在运行");
        }
        if self.sync.read(cx).running {
            reasons.push("正在同步");
        }
        if self.notes.read(cx).failing()
            || self.reminders.read(cx).failing()
            || self.clipboard.read(cx).kept.failed.is_some()
            || crate::services::kept().failed.is_some()
        {
            reasons.push("有改动还没保存成功");
        }
        reasons
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Exit => cx.quit(),
            Command::QuitForUpdate => match self.busy(cx) {
                reasons if reasons.is_empty() => cx.quit(),
                reasons => crate::update::refuse(&reasons),
            },
            Command::Module(id) => self.module(id, window, cx),
            Command::Run(file) => drop(win::start(file, "", "", false)),
            Command::Hotkey(id) if !self.tray.is_main(id) => match self.tray.note_command(id) {
                Some(command) => self.run(command, window, cx),
                None => self.launch_hotkey(id, window, cx),
            },
            Command::NewNote => self.notes.update(cx, |notes, cx| notes.create(cx)),
            Command::ClipboardQuick => self.quick_paste(cx),
            Command::ClipboardPause => self.clipboard.update(cx, |history, cx| {
                history.settings.enabled = !history.settings.enabled;
                let _ = history.save_settings(cx);
            }),
            Command::NotesPage | Command::Reminders => {
                self.show_reminders = matches!(command, Command::Reminders);
                win::show(window);
                self.open(Page::Notes, window, cx);
            }
            Command::Hotkey(_) if win::is_active(window) => self.hide(window, cx),
            Command::Toggle if win::is_visible(window) => self.hide(window, cx),
            Command::Hotkey(_) | Command::Toggle | Command::Show => {
                win::show(window);
                self.open(Page::Launcher, window, cx);
                window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
            }
            Command::Toolbox => {
                win::show(window);
                self.open(Page::Tools, window, cx);
            }
            Command::Terminal => {
                win::show(window);
                self.open(Page::Terminal, window, cx);
            }
            Command::Settings => {
                win::show(window);
                self.open(Page::Settings, window, cx);
            }
        }
    }

    fn module(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if crate::screen::COMMANDS.iter().any(|c| c.0 == id) {
            self.screen(id, window, cx);
            return;
        }
        let message = match id {
            "claude" => {
                cx.defer(crate::claude::open);
                return;
            }
            "keep-awake" => crate::keepawake::shared(cx).update(cx, |awake, cx| {
                awake.toggle(cx);
                awake.describe()
            }),
            "topmost" => crate::topmost::toggle_foreground(),
            "monitor" => {
                crate::monitorbar::shared(cx).update(cx, |monitor, cx| monitor.toggle(cx));
                return;
            }
            "monitor-through" => {
                crate::monitorbar::shared(cx)
                    .update(cx, |monitor, cx| monitor.toggle_click_through(cx));
                return;
            }
            "next-output" | "mic-mute" | "brightness-up" | "brightness-down" => {
                crate::soundview::run(id, cx);
                return;
            }
            _ => {
                if let Some(page) = id.strip_prefix("open:") {
                    win::show(window);
                    self.open(Page::Tools, window, cx);
                    if let Some(tools) = &self.tools {
                        tools.update(cx, |tools, cx| tools.show(page, window, cx));
                    }
                }
                return;
            }
        };
        self.launcher.update(cx, |launcher, cx| {
            launcher.message = Some(message);
            cx.notify();
        });
    }

    fn screen(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "pin-through" {
            crate::pin::toggle_click_through(cx);
            return;
        }
        let hide = id != "qrgen"
            && crate::screen::settings().hide_windows_on_capture
            && win::is_visible(window);
        if hide {
            self.hide(window, cx);
        }
        cx.spawn(async move |_, cx| {
            if hide {
                // Let the window leave the screen before it is captured.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
            }
            cx.update(|cx| crate::capture::run(id, cx));
        })
        .detach();
    }

    /// Opens the quick-paste list, replacing one that is still open.
    fn quick_paste(&mut self, cx: &mut Context<Self>) {
        let old = self.quick.take();
        let history = self.clipboard.clone();
        cx.spawn(async move |this, cx| {
            let opened = cx.update(|cx| {
                // Pressing the hotkey again closes it.
                if let Some(old) = old
                    && old
                        .update(cx, |_, window, _| window.remove_window())
                        .is_ok()
                {
                    return None;
                }
                Some(crate::clipview::open_quick(history, cx))
            });
            let Some(opened) = opened else { return };
            let window = opened.await;
            let _ = this.update(cx, |this, _| this.quick = window);
        })
        .detach();
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.launcher
            .update(cx, |launcher, cx| launcher.clear(window, cx));
        win::hide(window);
    }

    /// Remembers position and size, half a second after the last change.
    fn bounds_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let WindowBounds::Windowed(bounds) = window.window_bounds() else {
            return;
        };
        self.bounds_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.launcher.update(cx, |launcher, _| {
                    let data = &mut launcher.data;
                    data.set_window("Left", f64::from(f32::from(bounds.origin.x)).into());
                    data.set_window("Top", f64::from(f32::from(bounds.origin.y)).into());
                    data.set_window("Width", f64::from(f32::from(bounds.size.width)).into());
                    data.set_window("Height", f64::from(f32::from(bounds.size.height)).into());
                    launcher.save();
                });
            });
        }));
    }
}

fn logo() -> std::sync::Arc<RenderImage> {
    let mut image = image::load_from_memory(include_bytes!("../assets/app.ico"))
        .map(|i| i.thumbnail(32, 32).into_rgba8())
        .unwrap_or_else(|_| image::RgbaImage::new(1, 1));
    // GPUI takes BGRA.
    image.pixels_mut().for_each(|p| p.0.swap(0, 2));
    std::sync::Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

impl Shell {
    fn nav(
        &self,
        glyph: &'static str,
        label: &'static str,
        page: Page,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        nav_item(glyph, label, self.page == page)
            .on_click(cx.listener(move |this, _, window, cx| this.open(page, window, cx)))
    }
    pub fn apply_hotkey(&mut self, text: String, cx: &mut Context<Self>) {
        let data = &self.launcher.read(cx).data;
        let owner = data
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .find(|i| !text.is_empty() && i.hotkey().eq_ignore_ascii_case(&text))
            .map(|i| i.name.clone());
        self.status = if let Some(owner) = owner {
            format!("{text} 已用于「{owner}」，未更改")
        } else {
            match self.tray.set_hotkey(&text) {
                Ok(()) => {
                    self.launcher.update(cx, |launcher, _| {
                        launcher.data.hotkey = text;
                        launcher.save();
                    });
                    "快捷键已更新".into()
                }
                Err(error) => error,
            }
        };
        self.tray.relabel();
        cx.notify();
    }

    /// Re-registers the per-item hotkeys when any of them changed.
    fn sync_item_hotkeys(&mut self, cx: &mut Context<Self>) {
        let data = &self.launcher.read(cx).data;
        let wanted: Vec<(String, String)> = data
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .filter(|i| !i.hotkey().is_empty())
            .map(|i| (i.hotkey().to_string(), i.path.clone()))
            .collect();
        if wanted == self.item_hotkeys.0 {
            return;
        }
        let texts: Vec<String> = wanted.iter().map(|w| w.0.clone()).collect();
        let (ids, failed) = self.tray.set_item_hotkeys(&texts);
        self.item_hotkeys = (wanted, ids);
        if !failed.is_empty() {
            let message = format!(
                "快捷键无法注册（已被占用或写法不对）：{}",
                failed.join("、")
            );
            self.launcher.update(cx, |launcher, cx| {
                launcher.message = Some(message);
                cx.notify();
            });
        }
    }

    fn launch_hotkey(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let (wanted, ids) = &self.item_hotkeys;
        let Some((text, path)) = ids
            .iter()
            .position(|i| *i == Some(id))
            .map(|p| wanted[p].clone())
        else {
            return;
        };
        self.launcher.update(cx, |launcher, cx| {
            let found = launcher
                .data
                .groups
                .iter()
                .enumerate()
                .find_map(|(g, group)| {
                    group
                        .items
                        .iter()
                        .position(|i| i.hotkey() == text && i.path == path)
                        .map(|i| (g, i))
                });
            if let Some((g, i)) = found {
                launcher.launch(g, i, false, window, cx);
            }
        });
    }
}

impl Shell {
    fn notes(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tab = |label: &'static str, reminders: bool, cx: &mut Context<Self>| {
            let button = Button::new(label).label(label).small();
            let button = if self.show_reminders == reminders {
                button.primary()
            } else {
                button.ghost()
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.show_reminders = reminders;
                cx.notify();
            }))
        };
        let tabs = div()
            .flex()
            .gap_1()
            .px_3()
            .pt_2()
            .child(tab("便签", false, cx))
            .child(tab("提醒", true, cx));
        let body = if self.show_reminders {
            self.reminders.clone().into_any_element()
        } else {
            match &self.notes_page {
                Some(page) => page.clone().into_any_element(),
                None => div().into_any_element(),
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(tabs)
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

/// The buttons under the launcher: (glyph, tile colour, label).
const QUICK: [(&str, u32, &str); 8] = [
    ("\u{E7A8}", 0x0078D4, "截图"),
    ("\u{E7C8}", 0xD13438, "录屏"),
    ("\u{E8D2}", 0x00A67E, "识字"),
    ("\u{EF3C}", 0xE3008C, "取色"),
    ("\u{E77F}", 0x0078D4, "剪贴板"),
    ("\u{E70B}", 0xE74856, "便签"),
    ("\u{E823}", 0x00A67E, "提醒"),
    ("\u{E8FD}", 0xF7630C, "全部工具"),
];

impl Shell {
    fn quick_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = crate::screen::settings();
        let clipboard = self.clipboard.read(cx).settings.hotkey.clone();
        let [note, _] = self.notes.read(cx).hotkeys();
        div()
            .flex_none()
            .grid()
            .grid_cols(4)
            .gap_1()
            .mx_3()
            .mb_3()
            .p_2()
            .rounded_xl()
            .border_1()
            .border_color(rgb(style::BORDER))
            .bg(rgb(style::CARD))
            .children(QUICK.iter().map(|&(glyph, color, label)| {
                let hotkey = match label {
                    "截图" => screen.screenshot_hotkey.clone(),
                    "录屏" => screen.record_hotkey.clone(),
                    "识字" => screen.ocr_hotkey.clone(),
                    "取色" => screen.color_picker_hotkey.clone(),
                    "剪贴板" => clipboard.clone(),
                    "便签" => note.clone(),
                    _ => String::new(),
                };
                div()
                    .id(label)
                    .min_w_0()
                    .py_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(style::HOVER)))
                    .when(!hotkey.is_empty(), |d| {
                        d.tooltip(move |window, cx| Tooltip::new(hotkey.clone()).build(window, cx))
                    })
                    .child(
                        div()
                            .size_8()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_lg()
                            .bg(rgba((color << 8) | 0x1a))
                            .font_family(style::ICON_FONT)
                            .text_color(rgb(color))
                            .child(glyph),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .text_size(px(11.))
                            .truncate()
                            .child(label),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.quick_button(label, window, cx)
                        }),
                    )
            }))
    }

    fn quick_button(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        match label {
            "截图" => self.screen("screenshot", window, cx),
            "录屏" => self.screen("record", window, cx),
            "识字" => self.screen("ocr", window, cx),
            "取色" => self.screen("color-picker", window, cx),
            "剪贴板" => self.quick_paste(cx),
            "便签" => self.notes.update(cx, |notes, cx| notes.create(cx)),
            "提醒" => self.run(Command::Reminders, window, cx),
            // 全部工具 keeps the tool that was last open.
            _ => self.open(Page::Tools, window, cx),
        }
    }
}

/// A button in the left navigation.
fn nav_item(glyph: &'static str, label: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(label)
        .py_2()
        .rounded_lg()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .text_color(rgb(if active { style::ACCENT } else { style::MUTED }))
        .when(active, |d| d.bg(rgb(style::ACCENT_SOFT)))
        .when(!active, |d| d.hover(|d| d.bg(rgb(style::HOVER))))
        .child(
            div()
                .font_family(style::ICON_FONT)
                .text_size(px(18.))
                .child(glyph),
        )
        .child(div().text_size(px(11.)).child(label))
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.page {
            Page::Launcher => div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().child(self.launcher.clone()))
                .child(self.quick_bar(cx))
                .into_any_element(),
            Page::Terminal => match &self.terminal {
                Some(terminal) => terminal.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Page::Notes => self.notes(cx),
            Page::Clipboard => match &self.clipboard_page {
                Some(page) => page.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Page::Tools => match &self.tools {
                Some(tools) => tools.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Page::Settings => self.settings(cx),
        };
        let title = TitleBar::new().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(img(ImageSource::Render(self.logo.clone())).size(px(18.)))
                .child(div().text_sm().child(win::TITLE)),
        );
        let nav = div()
            .w(px(68.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .pb_3()
            .child(self.nav("\u{E71D}", "启动器", Page::Launcher, cx))
            .child(self.nav("\u{E756}", "终端", Page::Terminal, cx))
            .child(self.nav("\u{E70B}", "笔记", Page::Notes, cx))
            .child(self.nav("\u{E77F}", "剪贴板", Page::Clipboard, cx))
            .child(self.nav("\u{E90F}", "工具", Page::Tools, cx))
            .child(
                // Its own window, so it is never the current page.
                nav_item("\u{E99A}", "工作台", false)
                    .on_click(cx.listener(|_, _, _, cx| cx.defer(crate::claude::open))),
            )
            .when(crate::orca::installed(), |d| {
                d.child(
                    nav_item("\u{E716}", "Orca", false)
                        .on_click(cx.listener(|_, _, _, _| crate::orca::open())),
                )
            })
            .child(div().flex_1())
            .child(self.nav("\u{E713}", "设置", Page::Settings, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(style::CANVAS))
            .text_color(rgb(style::TEXT))
            .child(title)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(nav)
                    .child(div().flex_1().min_w_0().h_full().child(content)),
            )
    }
}
