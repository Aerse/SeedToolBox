//! One terminal: alacritty_terminal parses ConPTY or SSH output, GPUI draws the cell grid.

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::{borrow::Cow, ops::Range};

use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode, cell::Flags, viewport_to_point};
use alacritty_terminal::tty::{self, EventedReadWrite};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::*;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::prompts;
use crate::term_settings::TermSettings;
use crate::theme::{self, Theme};
use crate::{dialogs, hosts, links, shells, snippets, ssh, zmodem};

#[path = "find.rs"]
mod find;
#[path = "term_keys.rs"]
mod keys;

#[path = "pane_menu.rs"]
mod pane_menu;
pub use pane_menu::PaneAction;

/// Font size steps added by Ctrl +/-, shared by all terminals.
static ZOOM: AtomicI32 = AtomicI32::new(0);

const FONT: &str = "Consolas";
const LINE_HEIGHT: f32 = 18.;

/// The file a session is being recorded to, shared with the thread reading the PTY.
type Log = Arc<Mutex<Option<File>>>;
type Cwd = Arc<Mutex<crate::osc7::Scanner>>;

fn track(cwd: &Cwd, bytes: &[u8]) {
    if let Ok(mut cwd) = cwd.lock() {
        cwd.feed(bytes);
    }
}

fn record(log: &Log, bytes: &[u8]) {
    // A full disk must not stop the terminal.
    if let Ok(mut file) = log.lock()
        && let Some(file) = file.as_mut()
    {
        let _ = file.write_all(bytes);
    }
}

/// The PTY, copying everything read from it to the log.
struct Tee {
    pty: tty::Pty,
    log: Log,
    cwd: Cwd,
}

impl Read for Tee {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.pty.reader().read(buffer)?;
        record(&self.log, &buffer[..count]);
        track(&self.cwd, &buffer[..count]);
        Ok(count)
    }
}

impl tty::EventedReadWrite for Tee {
    type Reader = Self;
    type Writer = <tty::Pty as tty::EventedReadWrite>::Writer;

    unsafe fn register(
        &mut self,
        poll: &Arc<polling::Poller>,
        interest: polling::Event,
        mode: polling::PollMode,
    ) -> io::Result<()> {
        // The PTY lives as long as this wrapper, as the caller promises for it.
        unsafe { self.pty.register(poll, interest, mode) }
    }
    fn reregister(
        &mut self,
        poll: &Arc<polling::Poller>,
        interest: polling::Event,
        mode: polling::PollMode,
    ) -> io::Result<()> {
        self.pty.reregister(poll, interest, mode)
    }
    fn deregister(&mut self, poll: &Arc<polling::Poller>) -> io::Result<()> {
        self.pty.deregister(poll)
    }
    fn reader(&mut self) -> &mut Self::Reader {
        self
    }
    fn writer(&mut self) -> &mut Self::Writer {
        self.pty.writer()
    }
}

impl tty::EventedPty for Tee {
    fn next_child_event(&mut self) -> Option<tty::ChildEvent> {
        self.pty.next_child_event()
    }
}

impl OnResize for Tee {
    fn on_resize(&mut self, size: WindowSize) {
        self.pty.on_resize(size);
    }
}

fn config(settings: &TermSettings) -> Config {
    let shape = match settings.cursor_style.as_str() {
        "bar" => CursorShape::Beam,
        "underline" => CursorShape::Underline,
        _ => CursorShape::Block,
    };
    Config {
        scrolling_history: settings.scrollback,
        default_cursor_style: CursorStyle {
            shape,
            blinking: settings.cursor_blink,
        },
        ..Default::default()
    }
}

#[derive(Clone)]
struct Proxy(mpsc::UnboundedSender<Event>);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        // Fails only after the view is gone.
        let _ = self.0.unbounded_send(event);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

fn window_size(size: Size) -> WindowSize {
    WindowSize {
        num_lines: size.lines as u16,
        num_cols: size.cols as u16,
        cell_width: 8,
        cell_height: LINE_HEIGHT as u16,
    }
}

/// What a terminal is connected to.
enum Link {
    None,
    Local(EventLoopSender),
    Remote(UnboundedSender<ssh::Input>),
}

/// A program a terminal runs in place of the default shell.
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub folder: std::path::PathBuf,
    /// Shift+Enter breaks the line, as Claude Code reads Alt+Enter.
    pub shift_enter_newline: bool,
}

pub struct TerminalView {
    custom: Option<Launch>,
    /// The id of the local shell process.
    pub pid: std::cell::Cell<Option<u32>>,
    /// The local process has ended.
    pub exited: bool,
    /// Created but its program not started yet.
    pub pending: bool,
    /// Counts batches of output, for owners that mark new output.
    pub output: u64,
    pub focus_handle: FocusHandle,
    term: Arc<FairMutex<Term<Proxy>>>,
    link: Link,
    proxy: Proxy,
    parser: Processor,
    /// The hosts to connect through, for reconnecting. None is a local shell.
    remote: Option<(Vec<hosts::Host>, std::collections::BTreeMap<String, String>)>,
    /// The connection shared with other terminals of the same session.
    shared: ssh::Shared,
    /// A newly trusted host key, for the owner to save: (address, key).
    pub trusted: Vec<(String, String)>,
    options: TermSettings,
    theme: &'static Theme,
    log: Log,
    cwd: Cwd,
    /// Where a local shell starts instead of the home folder.
    folder: Option<std::path::PathBuf>,
    /// The installed font picked from the settings.
    font: Option<SharedString>,
    /// False while a blinking cursor is in its dark half.
    blink_on: bool,
    /// Whether the last paint had the keyboard; only then does the cursor blink.
    focused: bool,
    /// What the program was last told about the focus.
    told_focus: bool,
    focus_watch: Vec<Subscription>,
    retries: u32,
    connected: bool,
    just_connected: bool,
    /// Top-left of the grid and the size of one cell, from the last paint.
    grid: (gpui_kit::Point<Pixels>, Pixels, Pixels),
    selecting: bool,
    /// The link under the mouse: its address and the grid cells it covers.
    hover: Option<(String, Vec<GridPoint>)>,
    /// The cell of the last mouse report, and wheel movement not yet a whole line.
    reported: (usize, usize),
    scrolled: f32,
    reader: Option<Task<()>>,
    size: Size,
    /// Text the input method is still composing.
    preedit: String,
    find: Option<find::Find>,
    /// Panes in this tab and whether typing goes to all of them; kept by the owner.
    pub split: (usize, bool),
    /// The open right-click menu and where it was opened.
    menu: Option<(gpui_kit::Point<Pixels>, Entity<PopupMenu>, Subscription)>,
    cursor_bounds: Bounds<Pixels>,
    status: Option<String>,
    /// Ids of the forwarding rules running in this session.
    pub tunnels: std::collections::HashSet<String>,
    /// The `rz` / `sz` transfer in progress.
    zmodem: Option<zmodem::Transfer>,
    /// `sz` says "OO" last, maybe after we have finished.
    over_and_out: bool,
    typed: snippets::Line,
    /// Commands entered, for the owner to add to the history.
    pub commands: Vec<String>,
    /// Completions of the typed line as (command, source), and the picked one.
    suggestions: Vec<(String, &'static str)>,
    picked: usize,
    /// The line whose suggestions were dismissed with Esc.
    dismissed: Option<String>,
}

impl EventEmitter<PaneAction> for TerminalView {}

impl TerminalView {
    fn empty(
        options: TermSettings,
        cx: &mut Context<Self>,
    ) -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (tx, rx) = mpsc::unbounded();
        let proxy = Proxy(tx);
        let size = Size {
            cols: 80,
            lines: 24,
        };
        let term = Term::new(config(&options), &size, proxy.clone());
        let term = Arc::new(FairMutex::new(term));
        Self::blink(cx);
        let view = Self {
            focus_handle: cx.focus_handle(),
            term,
            link: Link::None,
            custom: None,
            pid: Default::default(),
            exited: false,
            pending: false,
            output: 0,
            proxy,
            parser: Processor::new(),
            remote: None,
            shared: Default::default(),
            trusted: Vec::new(),
            theme: theme::get(&options.theme),
            log: Default::default(),
            cwd: Default::default(),
            folder: None,
            font: None,
            blink_on: true,
            focused: false,
            told_focus: false,
            focus_watch: Vec::new(),
            options,
            retries: 0,
            connected: false,
            just_connected: false,
            grid: (Default::default(), px(8.), px(LINE_HEIGHT)),
            selecting: false,
            hover: None,
            reported: (0, 0),
            scrolled: 0.,
            reader: None,
            size,
            preedit: String::new(),
            find: None,
            menu: None,
            split: (1, false),
            cursor_bounds: Bounds::default(),
            status: None,
            tunnels: Default::default(),
            zmodem: None,
            over_and_out: false,
            typed: snippets::Line(Some(String::new())),
            commands: Vec::new(),
            suggestions: Vec::new(),
            picked: 0,
            dismissed: None,
        };
        (view, rx)
    }

    /// Redraws a blinking cursor until the view is gone.
    fn blink(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let pause = std::time::Duration::from_millis(530);
                cx.background_executor().timer(pause).await;
                let alive = this.update(cx, |this, cx| {
                    let on = !this.blink_on || !this.options.cursor_blink || !this.focused;
                    if on != this.blink_on {
                        this.blink_on = on;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Takes on changed settings.
    pub fn apply(&mut self, options: TermSettings, cx: &mut Context<Self>) {
        self.term.lock().set_options(config(&options));
        self.theme = theme::get(&options.theme);
        self.font = None;
        // A terminal keeps the shell it was opened with.
        let shell = std::mem::take(&mut self.options.default_shell);
        self.options = options;
        self.options.default_shell = shell;
        cx.notify();
    }

    /// The id of the local shell this terminal was opened with.
    pub fn shell(&self) -> &str {
        &self.options.default_shell
    }

    /// Columns and lines of the grid.
    pub fn grid_size(&self) -> (usize, usize) {
        (self.size.cols, self.size.lines)
    }

    /// Where the session stands, for the status bar.
    pub fn state(&self) -> &'static str {
        if self.exited {
            "已退出"
        } else if self.connected {
            "已连接"
        } else if matches!(self.link, Link::Remote(_)) {
            "连接中…"
        } else {
            "未连接"
        }
    }

    pub fn logging(&self) -> bool {
        self.log.lock().is_ok_and(|file| file.is_some())
    }

    fn is_ssh(&self) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|(chain, _)| chain.last().is_some_and(hosts::Host::is_ssh))
    }

    pub fn toggle_log(&mut self, cx: &mut Context<Self>) {
        if self.logging() {
            return self.stop_log(cx);
        }
        let host = self.remote.as_ref().and_then(|(chain, _)| chain.last());
        let title = host.map_or_else(|| "本地".into(), |h| h.title().to_string());
        self.start_log(&title, cx);
    }

    /// Drops the current session and starts it again.
    pub fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.status = None;
        self.tunnels.clear();
        if self.remote.is_some() {
            self.retries = 0;
            self.reader = None;
            self.connect(window, cx);
        } else {
            if let Link::Local(pty) = &self.link {
                // Fails only after the shell has already gone.
                let _ = pty.send(Msg::Shutdown);
            }
            self.link = Link::None;
            self.parser.advance(&mut *self.term.lock(), b"\x1bc");
            match self.spawn_shell() {
                Ok(sender) => self.link = Link::Local(sender),
                Err(error) => self.status = Some(format!("无法启动终端：{error}")),
            }
        }
        cx.notify();
    }

    /// Records everything received from now on to a new file named after `title`.
    pub fn start_log(&mut self, title: &str, cx: &mut Context<Self>) {
        let folder = match self.options.log_folder.as_str() {
            "" => crate::store::data_dir().join("TerminalLogs"),
            folder => folder.into(),
        };
        let name: String = title
            .chars()
            .map(|c| {
                if r#"<>:"/\|?*"#.contains(c) || c < ' ' {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let time = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = folder.join(format!("{name}_{time}.log"));
        let file = std::fs::create_dir_all(&folder)
            .and_then(|()| File::options().create(true).append(true).open(&path));
        match file {
            Ok(file) => {
                if let Ok(mut log) = self.log.lock() {
                    *log = Some(file);
                }
            }
            Err(error) => self.status = Some(format!("无法记录日志：{error}")),
        }
        cx.notify();
    }

    pub fn stop_log(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut log) = self.log.lock() {
            *log = None;
        }
        cx.notify();
    }

    /// Terminal events: replies the emulator wants written back, and the child exiting.
    fn listen(mut rx: mpsc::UnboundedReceiver<Event>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                // Drain what has queued up so heavy output repaints once per batch.
                let mut events = vec![first];
                while let Ok(event) = rx.try_recv() {
                    events.push(event);
                }
                let updated = this.update(cx, |this, cx| {
                    for event in events {
                        match event {
                            Event::PtyWrite(text) => this.write(text.into_bytes()),
                            Event::ChildExit(_) => {
                                this.exited = true;
                                this.status = Some("进程已退出，按 Enter 重新启动".into());
                            }
                            Event::Wakeup => this.output += 1,
                            Event::Bell if this.options.bell_sound => crate::win::beep(),
                            // Copy only: the emulator refuses requests to read it.
                            Event::ClipboardStore(_, text) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            }
                            Event::ColorRequest(index, reply) => {
                                let text = reply(this.queried_color(index));
                                this.write(text.into_bytes());
                            }
                            _ => {}
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// What a program asking for a colour is told: 256 is the text, 257 the background.
    fn queried_color(&self, index: usize) -> Rgb {
        let value = match index {
            0..=255 => {
                let c = color(Color::Indexed(index as u8), self.theme.fg, self.theme);
                let byte = |v: f32| (v * 255.).round() as u32;
                byte(c.r) << 16 | byte(c.g) << 8 | byte(c.b)
            }
            257 => self.theme.bg,
            258 => self.theme.cursor,
            _ => self.theme.fg,
        };
        let [_, r, g, b] = value.to_be_bytes();
        Rgb { r, g, b }
    }

    /// Tells a program that asked when the keyboard arrives or leaves.
    fn report_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.is_window_active() && self.focus_handle.is_focused(window);
        if focused != self.told_focus {
            self.told_focus = focused;
            if self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT) {
                self.write(if focused {
                    &b"\x1b[I"[..]
                } else {
                    &b"\x1b[O"[..]
                });
            }
            cx.notify();
        }
    }

    pub fn local(options: TermSettings, cx: &mut Context<Self>) -> Self {
        Self::local_at(options, None, cx)
    }

    /// A local shell starting in `folder`, when that is a folder here.
    pub fn local_at(options: TermSettings, folder: Option<String>, cx: &mut Context<Self>) -> Self {
        let (mut view, rx) = Self::empty(options, cx);
        view.folder = folder
            .map(Into::into)
            .filter(|f: &std::path::PathBuf| f.is_dir());
        match view.spawn_shell() {
            Ok(sender) => view.link = Link::Local(sender),
            Err(error) => view.status = Some(format!("无法启动终端：{error}")),
        }
        Self::listen(rx, cx);
        view
    }

    pub fn remote(
        chain: Vec<hosts::Host>,
        known: std::collections::BTreeMap<String, String>,
        shared: ssh::Shared,
        options: TermSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (mut view, rx) = Self::empty(options, cx);
        view.remote = Some((chain, known));
        view.shared = shared;
        Self::listen(rx, cx);
        view.connect(window, cx);
        view
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((chain, known)) = self.remote.clone() else {
            return;
        };
        let (tx, mut rx) = mpsc::unbounded();
        let size = (self.size.cols as u16, self.size.lines as u16);
        self.connected = false;
        self.link = Link::Remote(match chain.last() {
            Some(host) if host.protocol == "telnet" || host.protocol == "serial" => {
                links::open(host.clone(), size, tx)
            }
            _ => ssh::open(
                ssh::Target {
                    chain,
                    known,
                    routes: Default::default(),
                },
                self.shared.clone(),
                size,
                tx,
            ),
        });
        self.reader = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut notes = vec![first];
                while notes.len() < 64 {
                    let Ok(note) = rx.try_recv() else { break };
                    notes.push(note);
                }
                let updated = this.update_in(cx, |this, window, cx| {
                    for note in notes {
                        this.note(note, window, cx);
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    fn note(&mut self, note: ssh::Note, window: &mut Window, cx: &mut Context<Self>) {
        match note {
            ssh::Note::Status(text) => {
                if text.is_empty() {
                    self.connected = true;
                    self.just_connected = true;
                    self.retries = 0;
                }
                self.status = (!text.is_empty()).then_some(text);
            }
            ssh::Note::Output(bytes) => self.output(bytes, window, cx),
            ssh::Note::Ask {
                title,
                secret,
                reply,
            } => prompts::ask(title, secret, reply, window, cx),
            ssh::Note::TrustKey {
                address,
                key,
                known,
                reply,
            } => {
                let view = cx.entity().downgrade();
                let question = (address, key, known);
                prompts::trust_key(question, reply, window, cx, move |entry, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if let Some((_, known)) = &mut this.remote {
                            known.insert(entry.0.clone(), entry.1.clone());
                        }
                        this.trusted.push(entry);
                        cx.notify();
                    });
                });
            }
            ssh::Note::Confirm { text, reply } => prompts::confirm(text, reply, window, cx),
            ssh::Note::Tunnel {
                spec,
                running,
                error,
            } => {
                if running {
                    self.tunnels.insert(spec.id.clone());
                } else {
                    self.tunnels.remove(&spec.id);
                }
                if let Some(error) = error {
                    let text = format!(
                        "\x1b[33m端口转发 {} 启动失败：{error}\x1b[0m\r\n",
                        spec.describe()
                    );
                    self.parser.advance(&mut *self.term.lock(), text.as_bytes());
                }
            }
            ssh::Note::Closed(message) => {
                if let Some(mut transfer) = self.zmodem.take() {
                    // Removes a half received file; there is nobody left to tell.
                    transfer.abort();
                }
                self.tunnels.clear();
                let dropped = self.connected;
                self.connected = false;
                self.link = Link::None;
                let again = self
                    .remote
                    .as_ref()
                    .is_some_and(|(chain, _)| chain.last().is_some_and(|h| h.auto_reconnect));
                // Only an established session that broke is retried by itself.
                if again
                    && self.retries < 5
                    && (dropped && message != "连接已关闭" || self.retries > 0)
                {
                    self.retries += 1;
                    // 2, 5, 8 ... seconds, as the old version waits.
                    let seconds = u64::from(self.retries) * 3 - 1;
                    self.status = Some(format!("{message}，{seconds} 秒后重连"));
                    let delay = std::time::Duration::from_secs(seconds);
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            if matches!(this.link, Link::None) && this.retries > 0 {
                                this.connect(window, cx);
                            }
                        });
                    })
                    .detach();
                } else {
                    self.status = Some(format!("{message}（按回车重新连接）"));
                }
            }
        }
    }

    fn show(&mut self, bytes: &[u8]) {
        record(&self.log, bytes);
        track(&self.cwd, bytes);
        self.parser.advance(&mut *self.term.lock(), bytes);
    }

    /// Output of a remote session, which may be or start a file transfer.
    fn output(&mut self, mut bytes: Vec<u8>, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.over_and_out) && bytes.starts_with(b"OO") {
            bytes.drain(..2);
        }
        if self.zmodem.is_none() {
            let Some((at, transfer)) = zmodem::detect(&bytes)
                .and_then(|(at, direction)| Some((at, zmodem::Transfer::new(direction)?)))
            else {
                return self.show(&bytes);
            };
            self.show(&bytes[..at]);
            bytes.drain(..at);
            self.zmodem = Some(transfer);
            // Queued ahead of the first reply, so what follows arrives unconverted.
            self.tunnel(ssh::Input::Binary(true));
        }
        if let Some(transfer) = &mut self.zmodem {
            transfer.width = self.size.cols;
            let steps = transfer.feed(&bytes);
            self.transfer(steps, window, cx);
        }
    }

    fn transfer(&mut self, steps: Vec<zmodem::Step>, window: &mut Window, cx: &mut Context<Self>) {
        for step in steps {
            match step {
                zmodem::Step::Wire(bytes) => self.write(bytes),
                zmodem::Step::Text(text) => self.show(text.as_bytes()),
                zmodem::Step::NeedFolder => self.pick(false, window, cx),
                zmodem::Step::NeedFiles => self.pick(true, window, cx),
                zmodem::Step::Done(rest) => {
                    self.over_and_out = rest.is_empty()
                        && self
                            .zmodem
                            .as_ref()
                            .is_some_and(|t| t.awaits_over_and_out());
                    self.zmodem = None;
                    self.tunnel(ssh::Input::Binary(false));
                    self.show(&rest);
                }
            }
        }
        cx.notify();
    }

    /// Asks for the files to send, or for the folder to save into.
    fn pick(&mut self, upload: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: upload,
            directories: !upload,
            multiple: upload,
            prompt: Some(
                if upload {
                    "选择要上传的文件（rz）"
                } else {
                    "保存 sz 发来的文件"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                _ => Vec::new(),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(transfer) = &mut this.zmodem else {
                    return;
                };
                let steps = if upload {
                    transfer.files(paths)
                } else {
                    transfer.folder(paths.into_iter().next())
                };
                this.transfer(steps, window, cx);
            });
        })
        .detach();
    }

    /// A terminal running `launch`.
    pub fn command(options: TermSettings, launch: Launch, cx: &mut Context<Self>) -> Self {
        let (mut view, rx) = Self::empty(options, cx);
        view.custom = Some(launch);
        view.start_local();
        Self::listen(rx, cx);
        view
    }

    /// A terminal that runs `launch` once `start` is called.
    pub fn deferred(options: TermSettings, launch: Launch, cx: &mut Context<Self>) -> Self {
        let (mut view, rx) = Self::empty(options, cx);
        view.custom = Some(launch);
        view.pending = true;
        Self::listen(rx, cx);
        view
    }

    /// Starts a deferred terminal; does nothing to one already started.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.pending {
            self.start_local();
            cx.notify();
        }
    }

    /// Ends what is running and starts `launch` on a cleared screen.
    pub fn relaunch(&mut self, launch: Launch, cx: &mut Context<Self>) {
        self.shutdown();
        self.custom = Some(launch);
        self.parser.advance(&mut *self.term.lock(), b"\x1bc");
        self.start_local();
        cx.notify();
    }

    /// Ends the local process.
    pub fn shutdown(&mut self) {
        if let Link::Local(pty) = &self.link {
            // Fails only after the shell has already gone.
            let _ = pty.send(Msg::Shutdown);
        }
        self.link = Link::None;
    }

    fn start_local(&mut self) {
        self.pending = false;
        self.status = None;
        self.exited = false;
        // None until the new process is there, so a failed start can be told apart.
        self.pid.set(None);
        if let Some(launch) = &self.custom
            && !launch.folder.is_dir()
        {
            let text = format!(
                "\x1b[31m文件夹不存在：{}\x1b[0m\r\n",
                launch.folder.display()
            );
            self.parser.advance(&mut *self.term.lock(), text.as_bytes());
            self.exited = true;
            return;
        }
        match self.spawn_shell() {
            Ok(sender) => self.link = Link::Local(sender),
            Err(error) => self.status = Some(format!("无法启动终端：{error}")),
        }
    }

    fn spawn_shell(&self) -> anyhow::Result<EventLoopSender> {
        let (program, args, folder) = match &self.custom {
            Some(c) => (c.program.clone(), c.args.clone(), Some(c.folder.clone())),
            None => {
                let shell = shells::get(&self.options.default_shell);
                let home = std::env::var_os("USERPROFILE").map(Into::into);
                let home = self.folder.clone().or(home);
                (shell.program.clone(), shell.args.clone(), home)
            }
        };
        let options = tty::Options {
            shell: Some(tty::Shell::new(program, args)),
            working_directory: folder,
            // We open OSC 8 links; without the hint programs print the address
            // in full, and Claude Code's tables outgrow the window.
            env: [("FORCE_HYPERLINK".to_string(), "1".to_string())].into(),
            ..Default::default()
        };
        let pty = tty::new(&options, window_size(self.size), 0)?;
        self.pid.set(pty.child_watcher().pid().map(|p| p.get()));
        let log = self.log.clone();
        let cwd = self.cwd.clone();
        let tee = Tee { pty, log, cwd };
        let event_loop = EventLoop::new(self.term.clone(), self.proxy.clone(), tee, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();
        Ok(sender)
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        // Sending fails only after the session has ended.
        match &self.link {
            Link::None => {}
            Link::Local(pty) => {
                let _ = pty.send(Msg::Input(bytes.into()));
            }
            Link::Remote(input) => {
                let _ = input.send(ssh::Input::Data(bytes.into().into_owned()));
            }
        }
    }

    /// The directory the shell last reported.
    pub fn directory(&self) -> Option<String> {
        self.cwd.lock().ok()?.directory.clone()
    }

    /// Asks a remote bash or zsh to report its directory, if it does not yet.
    pub fn report_directory(&self) {
        if matches!(self.link, Link::Remote(_)) && self.connected && self.directory().is_none() {
            self.write(crate::osc7::SHELL_INTEGRATION.as_bytes());
        }
    }

    /// True once after each successful connection.
    pub fn take_connected(&mut self) -> bool {
        std::mem::take(&mut self.just_connected)
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn tunnel(&mut self, message: ssh::Input) {
        if let Link::Remote(input) = &self.link {
            // Fails only after the session has ended.
            let _ = input.send(message);
        }
    }

    pub fn send_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.split.1 {
            cx.emit(PaneAction::Typed(bytes.clone()));
        }
        self.mirror(bytes, cx);
    }

    /// Input typed in another pane of a broadcasting tab.
    pub fn mirror(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.exited {
            if bytes == b"\r" {
                if self.custom.is_some() {
                    cx.emit(PaneAction::Relaunch);
                } else {
                    self.shutdown();
                    self.parser.advance(&mut *self.term.lock(), b"\x1bc");
                    self.start_local();
                    cx.notify();
                }
            }
            return;
        }
        // Ctrl+C gives up on a connection, or on the wait to try it again.
        if bytes == b"\x03"
            && self.remote.is_some()
            && !self.connected
            && self.retries_or_connecting()
        {
            // Dropping the sender ends the connection attempt.
            self.link = Link::None;
            self.reader = None;
            self.retries = 0;
            self.status = Some("已取消连接（按回车重新连接）".into());
            cx.notify();
            return;
        }
        if let Some(transfer) = &mut self.zmodem {
            // Typing would corrupt the stream; Ctrl+C and Esc stop it.
            if bytes == b"\x03" || bytes == b"\x1b" {
                for step in transfer.abort() {
                    match step {
                        zmodem::Step::Wire(wire) => self.write(wire),
                        zmodem::Step::Text(text) => self.show(text.as_bytes()),
                        _ => {}
                    }
                }
                self.zmodem = None;
                self.tunnel(ssh::Input::Binary(false));
                cx.notify();
            }
            return;
        }
        self.track(&bytes);
        self.term.lock().scroll_display(Scroll::Bottom);
        self.write(bytes);
        cx.notify();
    }

    fn retries_or_connecting(&self) -> bool {
        matches!(self.link, Link::Remote(_)) || self.retries > 0
    }

    fn track(&mut self, bytes: &[u8]) {
        // A bare Enter only counts when the line is on screen: passwords are not echoed.
        let hidden = bytes == b"\r"
            && self
                .line()
                .is_some_and(|line| !self.cursor_text().contains(line.trim()));
        let full_screen = self.term.lock().mode().contains(TermMode::ALT_SCREEN);
        let done = self
            .typed
            .track(&String::from_utf8_lossy(bytes), full_screen);
        if !hidden {
            self.commands.extend(done);
        }
    }

    /// The text of the cursor's line, joined with the rows it wrapped from.
    fn cursor_text(&self) -> String {
        let term = self.term.lock();
        let grid = term.grid();
        let last = Column(self.size.cols - 1);
        let cursor = grid.cursor.point.line;
        let mut first = cursor;
        while first.0 > 0
            && grid[alacritty_terminal::index::Line(first.0 - 1)][last]
                .flags
                .contains(Flags::WRAPLINE)
        {
            first.0 -= 1;
        }
        let mut text = String::new();
        for line in first.0..=cursor.0 {
            for col in 0..self.size.cols {
                let cell = &grid[alacritty_terminal::index::Line(line)][Column(col)];
                if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    text.push(cell.c);
                }
            }
        }
        text
    }

    /// The line being typed, when it is still known.
    pub fn line(&self) -> Option<String> {
        self.typed.0.clone()
    }

    pub fn suggest(&mut self, list: Vec<(String, &'static str)>, cx: &mut Context<Self>) {
        let list = if self.dismissed.is_some() && self.dismissed == self.line() {
            Vec::new()
        } else {
            list
        };
        if list != self.suggestions {
            self.suggestions = list;
            self.picked = 0;
            cx.notify();
        }
    }

    /// Types the rest of the picked suggestion.
    fn accept(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some((command, _)), Some(line)) = (self.suggestions.get(index), self.line()) else {
            return;
        };
        if let Some(rest) = command.strip_prefix(&line).map(str::to_string) {
            self.suggestions.clear();
            self.send_input(rest.into_bytes(), cx);
        }
    }

    pub fn selection(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .filter(|t| !t.is_empty())
    }

    fn popup(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.suggestions.is_empty() {
            return None;
        }
        let (origin, _, line) = self.grid;
        let height = px(20.) * (self.suggestions.len() + 1) as f32;
        let below = self.cursor_bounds.origin.y - origin.y + line + px(4.);
        let top = if below + height > line * self.size.lines as f32 {
            (below - line - height).max(px(0.))
        } else {
            below
        };
        let width = px(260.).min(self.grid.1 * self.size.cols as f32);
        let left = (self.cursor_bounds.origin.x - origin.x)
            .min(self.grid.1 * self.size.cols as f32 - width)
            .max(px(0.));
        let rows = self
            .suggestions
            .iter()
            .enumerate()
            .map(|(index, (command, source))| {
                div()
                    .id(("suggestion", index))
                    .h(px(20.))
                    .px_2()
                    .flex()
                    .gap_2()
                    .cursor_pointer()
                    .when(index == self.picked, |d| d.bg(rgb(0x264f78)))
                    .child(div().flex_1().min_w_0().truncate().child(command.clone()))
                    .child(div().text_color(rgb(0x8a8a8a)).child(*source))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.accept(index, cx);
                        }),
                    )
            });
        Some(
            div()
                .absolute()
                .left(left + px(4.))
                .top(top)
                .w(width)
                .bg(rgb(0x252526))
                .border_1()
                .border_color(rgb(0x555555))
                .text_xs()
                .children(rows)
                .child(
                    div()
                        .h(px(20.))
                        .px_2()
                        .text_color(rgb(crate::style::MUTED))
                        .child("→/Tab 采用 · Alt+↑↓ 选择 · Esc 关闭"),
                ),
        )
    }

    fn resize(&mut self, size: Size) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        match &self.link {
            Link::None => {}
            Link::Local(pty) => {
                let _ = pty.send(Msg::Resize(window_size(size)));
            }
            Link::Remote(input) => {
                let _ = input.send(ssh::Input::Resize(size.cols as u16, size.lines as u16));
            }
        }
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let lines = text.trim_end().lines().count();
        if !self.options.confirm_multiline_paste || lines < 2 {
            self.paste_text(&text, cx);
            return;
        }
        let view = cx.entity().downgrade();
        let question = format!("粘贴 {lines} 行内容到终端？");
        dialogs::confirm(question, window, cx, move |_, cx| {
            let _ = view.update(cx, |this, cx| this.paste_text(&text, cx));
        });
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let bytes = if bracketed {
            format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r")
        };
        self.send_input(bytes.into_bytes(), cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self
            .term
            .lock()
            .selection_to_string()
            .filter(|t| !t.is_empty())
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// The grid cell under a window position, and which half of it.
    fn cell_at(&self, position: gpui_kit::Point<Pixels>) -> (GridPoint, Side) {
        let (origin, cell, line) = self.grid;
        let x = ((position.x - origin.x) / cell).max(0.);
        let y = ((position.y - origin.y) / line).max(0.) as usize;
        let col = (x as usize).min(self.size.cols - 1);
        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        let offset = self.term.lock().grid().display_offset();
        let point = GridPoint::new(y.min(self.size.lines - 1), Column(col));
        (viewport_to_point(offset, point), side)
    }

    /// The OSC 8 link or plain web address at a cell.
    fn link_at(&self, at: GridPoint) -> Option<(String, Vec<GridPoint>)> {
        use alacritty_terminal::index::Line;
        let term = self.term.lock();
        let grid = term.grid();
        let last = Column(self.size.cols - 1);
        let wraps = |line: i32| grid[Line(line)][last].flags.contains(Flags::WRAPLINE);
        let (mut first, mut end) = (at.line.0, at.line.0);
        while first > grid.topmost_line().0 && wraps(first - 1) && at.line.0 - first < 50 {
            first -= 1;
        }
        while end < grid.bottommost_line().0 && wraps(end) && end - at.line.0 < 50 {
            end += 1;
        }
        let points: Vec<GridPoint> = (first..=end)
            .flat_map(|l| (0..self.size.cols).map(move |c| GridPoint::new(Line(l), Column(c))))
            .collect();
        let index = (at.line.0 - first) as usize * self.size.cols + at.column.0;
        if let Some(link) = grid[at].hyperlink() {
            let cells = points
                .into_iter()
                .filter(|&p| grid[p].hyperlink().as_ref() == Some(&link))
                .collect();
            let uri = link.uri().to_string();
            return crate::weblink::safe(&uri).then_some((uri, cells));
        }
        let chars: Vec<char> = points.iter().map(|&p| grid[p].c).collect();
        let range = crate::weblink::find(&chars, index)?;
        let uri: String = chars[range.clone()].iter().collect();
        crate::weblink::safe(&uri).then(|| (uri, points[range].to_vec()))
    }

    /// Tells the program about the mouse when it asked; Shift keeps the mouse for selecting.
    fn report(
        &mut self,
        button: u8,
        action: keys::Action,
        position: gpui_kit::Point<Pixels>,
        mods: gpui_kit::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let mode = *self.term.lock().mode();
        if mods.shift || !mode.intersects(TermMode::MOUSE_MODE) {
            return false;
        }
        let (origin, cell, line) = self.grid;
        let column = (((position.x - origin.x) / cell).max(0.) as usize).min(self.size.cols - 1);
        let row = (((position.y - origin.y) / line).max(0.) as usize).min(self.size.lines - 1);
        // One motion report per cell is enough.
        if action == keys::Action::Move && self.reported == (column, row) {
            return true;
        }
        self.reported = (column, row);
        if let Some(bytes) = keys::mouse(button, action, (column, row), mods, mode) {
            self.write(bytes);
            cx.notify();
        }
        true
    }

    /// The wheel: reported to programs that want the mouse, arrow keys on the alternate
    /// screen (less, man), otherwise the history scrolls.
    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line = self.grid.2;
        self.scrolled += event.delta.pixel_delta(line).y / line;
        let lines = self.scrolled as i32;
        if lines == 0 {
            return;
        }
        self.scrolled -= lines as f32;
        let mode = *self.term.lock().mode();
        let count = lines.unsigned_abs() as usize;
        if !event.modifiers.shift && mode.intersects(TermMode::MOUSE_MODE) {
            let button = if lines > 0 { 64 } else { 65 };
            for _ in 0..count {
                self.report(
                    button,
                    keys::Action::Press,
                    event.position,
                    event.modifiers,
                    cx,
                );
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let name = if lines > 0 { "up" } else { "down" };
            if let Some(bytes) = keys::key(name, None, Default::default(), mode) {
                self.write(bytes.repeat(count));
            }
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if self.report(0, keys::Action::Press, event.position, event.modifiers, cx) {
            return;
        }
        let (point, side) = self.cell_at(event.position);
        let kind = match event.click_count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        self.term.lock().selection = Some(Selection::new(kind, point, side));
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.selecting {
            let hover = self.link_at(self.cell_at(event.position).0);
            if hover != self.hover {
                self.hover = hover;
                cx.notify();
            }
            let held = event.pressed_button.and_then(keys::button).unwrap_or(3);
            self.report(
                held,
                keys::Action::Move,
                event.position,
                event.modifiers,
                cx,
            );
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (point, side) = self.cell_at(event.position);
        if let Some(selection) = &mut self.term.lock().selection {
            selection.update(point, side);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, position: gpui_kit::Point<Pixels>, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.selecting) {
            return;
        }
        // A click, not a drag: it selected nothing.
        let clicked = (self.term.lock().selection.as_ref()).is_some_and(|s| s.is_empty());
        if clicked && let Some((uri, _)) = self.link_at(self.cell_at(position).0) {
            let opened = crate::win::start(&uri, "", "", false);
            cx.background_executor()
                .spawn(async move {
                    let _ = opened.await;
                })
                .detach();
        } else if self.options.copy_on_select {
            self.copy(cx);
        }
    }

    /// Keys that do not arrive as text. Printable characters come through the input handler.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let count = self.suggestions.len();
        if count > 0 {
            let handled = match key {
                "tab" | "right" if !mods.control && !mods.alt && !mods.shift => {
                    self.accept(self.picked, cx);
                    true
                }
                "down" if mods.alt => {
                    self.picked = (self.picked + 1) % count;
                    true
                }
                "up" if mods.alt => {
                    self.picked = (self.picked + count - 1) % count;
                    true
                }
                "escape" => {
                    self.dismissed = self.line();
                    self.suggestions.clear();
                    true
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if mods.control && !mods.alt {
            let zoom = ZOOM.load(Ordering::Relaxed);
            let zoomed = match key {
                "=" | "+" => Some((zoom + 1).min(24)),
                "-" => Some((zoom - 1).max(-8)),
                "0" => Some(0),
                _ => None,
            };
            if let Some(zoom) = zoomed {
                ZOOM.store(zoom, Ordering::Relaxed);
                cx.stop_propagation();
                cx.refresh_windows();
                return;
            }
        }
        if mods.control && mods.shift && key == "f" {
            self.show_find(window, cx);
            cx.stop_propagation();
            return;
        }
        // Never an interrupt, even with nothing selected.
        if mods.control && mods.shift && key == "c" {
            self.copy(cx);
            cx.stop_propagation();
            return;
        }
        if mods.control && key == "v" || mods.shift && key == "insert" {
            self.paste(window, cx);
            cx.stop_propagation();
            return;
        }
        // Ctrl+C copies when something is selected, and interrupts otherwise.
        if mods.control && (key == "c" || key == "insert") && self.copy(cx) {
            self.term.lock().selection = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if matches!(self.link, Link::None) && self.remote.is_some() && key == "enter" {
            self.retries = 0;
            self.connect(window, cx);
            cx.stop_propagation();
            return;
        }
        let newline = self.custom.as_ref().is_some_and(|c| c.shift_enter_newline);
        if newline && key == "enter" && mods.shift && !mods.control && !mods.alt {
            self.send_input(b"\x1b\r".to_vec(), cx);
            cx.stop_propagation();
            return;
        }
        let mode = *self.term.lock().mode();
        let typed = event.keystroke.key_char.as_deref();
        let Some(bytes) = keys::key(key, typed, mods, mode) else {
            return;
        };
        self.send_input(bytes, cx);
        cx.stop_propagation();
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        // Dropping an SSH sender disconnects by itself.
        if let Link::Local(pty) = &self.link {
            let _ = pty.send(Msg::Shutdown);
        }
    }
}

fn color(c: Color, default: u32, theme: &Theme) -> Rgba {
    rgb(match c {
        Color::Spec(c) => u32::from_be_bytes([0, c.r, c.g, c.b]),
        Color::Indexed(i) if i < 16 => theme.ansi[i as usize],
        Color::Indexed(i) if i < 232 => {
            let i = i as u32 - 16;
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)
        }
        Color::Indexed(i) => (8 + (i as u32 - 232) * 10) * 0x010101,
        Color::Named(NamedColor::Background) => theme.bg,
        Color::Named(n) if (n as usize) < 16 => theme.ansi[n as usize],
        Color::Named(_) => default,
    })
}

/// A stretch of cells sharing one style, drawn with one shaping call.
struct Segment {
    line: usize,
    col: usize,
    cells: usize,
    text: String,
    fg: Rgba,
    bg: Option<Rgba>,
    /// Bold, italic and line flags of its cells.
    style: Flags,
}

impl TerminalView {
    fn segments(&mut self) -> (Vec<Segment>, Option<(usize, usize, CursorShape)>) {
        let theme = self.theme;
        let (matches, current) = self.matches();
        let term = self.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let mut segments: Vec<Segment> = Vec::new();
        for item in content.display_iter {
            let cell = item.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let (line, col) = ((item.point.line.0 + offset) as usize, item.point.column.0);
            let (mut fg, mut bg) = (
                color(cell.fg, theme.fg, theme),
                color(cell.bg, theme.bg, theme),
            );
            let selected = content.selection.is_some_and(|s| s.contains(item.point));
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            // Faint text, such as a suggestion not yet typed, sits halfway to its background.
            if cell.flags.contains(Flags::DIM) {
                let mix = |a: f32, b: f32| a * 0.55 + b * 0.45;
                (fg.r, fg.g, fg.b) = (mix(fg.r, bg.r), mix(fg.g, bg.g), mix(fg.b, bg.b));
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            let style = cell.flags
                & (Flags::BOLD | Flags::ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            let mut bg = (bg != rgb(theme.bg)).then_some(bg);
            if selected {
                bg = Some(rgb(theme.selection));
            }
            if current.as_ref().is_some_and(|m| m.contains(&item.point)) {
                bg = Some(rgb(0xaa6600));
            } else if matches.iter().any(|m| m.contains(&item.point)) {
                bg = Some(rgb(0x665500));
            }
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let width = if wide { 2 } else { 1 };
            // Only ASCII is merged: fallback fonts do not keep to the cell width.
            if let Some(last) = segments.last_mut()
                && cell.c.is_ascii()
                && last.text.is_ascii()
                && (last.line, last.col + last.cells) == (line, col)
                && (last.fg, last.bg, last.style) == (fg, bg, style)
            {
                last.text.push(cell.c);
                last.cells += 1;
                continue;
            }
            segments.push(Segment {
                line,
                col,
                cells: width,
                text: cell.c.to_string(),
                fg,
                bg,
                style,
            });
        }
        let cursor = content.cursor;
        let cursor = (cursor.shape != CursorShape::Hidden).then(|| {
            (
                (cursor.point.line.0 + offset) as usize,
                cursor.point.column.0,
                cursor.shape,
            )
        });
        (segments, cursor)
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let text = window.text_system().clone();
        let family = self.font.get_or_insert_with(|| {
            let installed = text.all_font_names();
            self.options
                .font_family
                .split(',')
                .map(str::trim)
                .find(|name| installed.iter().any(|i| i.eq_ignore_ascii_case(name)))
                .unwrap_or(FONT)
                .to_string()
                .into()
        });
        let font = font(family.clone());
        let font_id = text.resolve_font(&font);
        let zoom = ZOOM.load(Ordering::Relaxed) as f32;
        let size = px((self.options.font_size + zoom).max(6.));
        let cell = text.ch_advance(font_id, size).unwrap_or(px(8.));
        // The usual monospace fonts are about 1.17 em tall.
        let line_height = (size * 1.17 * self.options.line_height).round();
        self.grid = (bounds.origin, cell, line_height);
        self.resize(Size {
            cols: ((bounds.size.width / cell) as usize).max(2),
            lines: ((bounds.size.height / line_height) as usize).max(1),
        });
        let at = |line: usize, col: usize| {
            bounds.origin + point(cell * col as f32, line_height * line as f32)
        };
        let draw =
            |string: &str, fg: Rgba, style: Flags, origin, window: &mut Window, cx: &mut App| {
                let mut font = font.clone();
                if style.contains(Flags::BOLD) {
                    font.weight = FontWeight::BOLD;
                }
                if style.contains(Flags::ITALIC) {
                    font.style = FontStyle::Italic;
                }
                let run = TextRun {
                    len: string.len(),
                    font,
                    color: fg.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = text.shape_line(string.to_string().into(), size, &[run], None);
                // A glyph that cannot be drawn leaves its cell blank.
                let _ = shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);
            };
        let (segments, cursor) = self.segments();
        for s in &segments {
            if let Some(bg) = s.bg {
                let area = gpui_kit::size(cell * s.cells as f32, line_height);
                window.paint_quad(fill(Bounds::new(at(s.line, s.col), area), bg));
            }
            if !s.text.trim().is_empty() {
                draw(&s.text, s.fg, s.style, at(s.line, s.col), window, cx);
            }
            let under = s.style.intersects(Flags::ALL_UNDERLINES);
            let struck = s.style.contains(Flags::STRIKEOUT);
            for (on, y) in [(under, line_height - px(2.)), (struck, line_height / 2.)] {
                if on {
                    let area = gpui_kit::size(cell * s.cells as f32, px(1.));
                    let corner = at(s.line, s.col) + point(px(0.), y);
                    window.paint_quad(fill(Bounds::new(corner, area), s.fg));
                }
            }
        }
        if let Some((_, cells)) = &self.hover {
            let offset = self.term.lock().grid().display_offset() as i32;
            for p in cells {
                let line = p.line.0 + offset;
                if line >= 0 && (line as usize) < self.size.lines {
                    let corner =
                        at(line as usize, p.column.0) + point(px(0.), line_height - px(1.));
                    let area = gpui_kit::size(cell, px(1.));
                    window.paint_quad(fill(Bounds::new(corner, area), rgb(self.theme.cursor)));
                }
            }
        }
        if let Some((line, col, shape)) = cursor {
            self.cursor_bounds = Bounds::new(at(line, col), gpui_kit::size(cell, line_height));
            let wide = segments
                .iter()
                .any(|s| (s.line, s.col, s.cells) == (line, col, 2) && !s.text.is_ascii());
            if wide {
                self.cursor_bounds.size.width = cell * 2.;
            }
            let mut area = self.cursor_bounds;
            match shape {
                CursorShape::Beam => area.size.width = px(2.),
                CursorShape::Underline => {
                    area.origin.y += line_height - px(2.);
                    area.size.height = px(2.);
                }
                _ => {}
            }
            let mut tint = rgb(self.theme.cursor);
            // A full block stays see-through so the character under it can be read.
            if matches!(shape, CursorShape::Block | CursorShape::HollowBlock) {
                tint.a = 0.5;
            }
            self.focused = window.is_window_active() && self.focus_handle.is_focused(window);
            if !self.focused {
                // A steady outline marks where typing would go.
                window.paint_quad(outline(
                    self.cursor_bounds,
                    rgb(self.theme.cursor),
                    BorderStyle::Solid,
                ));
            } else if self.blink_on {
                window.paint_quad(fill(area, tint));
            }
            if !self.preedit.is_empty() {
                let width = cell * self.preedit.chars().count() as f32 * 2.;
                let area = gpui_kit::size(width, line_height);
                window.paint_quad(fill(Bounds::new(at(line, col), area), rgb(0x3a3d41)));
                let origin = at(line, col);
                draw(
                    &self.preedit,
                    rgb(self.theme.fg),
                    Flags::empty(),
                    origin,
                    window,
                    cx,
                );
            }
        }
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.preedit.is_empty()).then(|| 0..self.preedit.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit.clear();
        self.blink_on = true;
        self.send_input(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = new_text.to_string();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.cursor_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Keeps Tab for the shell; the library binds it to moving the focus.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NoAction {}, Some("Terminal")),
        KeyBinding::new("shift-tab", NoAction {}, Some("Terminal")),
    ]);
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_watch.is_empty() {
            let handle = self.focus_handle.clone();
            self.focus_watch = vec![
                cx.on_focus(&handle, window, Self::report_focus),
                cx.on_blur(&handle, window, Self::report_focus),
                cx.observe_window_activation(window, Self::report_focus),
            ];
        }
        let view = cx.entity();
        let focus = self.focus_handle.clone();
        let grid = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .relative()
            .p_1()
            .bg(rgb(self.theme.bg))
            .text_color(rgb(self.theme.fg))
            .track_focus(&self.focus_handle)
            // Dropped files are typed as their paths, like a console window does.
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                let text = dropped_text(files.paths());
                this.paste_text(&text, cx);
                window.focus(&this.focus_handle, cx);
            }))
            .key_context("Terminal")
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let (at, mods) = (event.position, event.modifiers);
                    if !this.report(2, keys::Action::Press, at, mods, cx) {
                        this.right_click(at, window, cx)
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.report(1, keys::Action::Press, event.position, event.modifiers, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.report(
                        2,
                        keys::Action::Release,
                        event.position,
                        event.modifiers,
                        cx,
                    );
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.report(
                        1,
                        keys::Action::Release,
                        event.position,
                        event.modifiers,
                        cx,
                    );
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| this.mouse_down(event, cx)),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.mouse_move(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    if !this.selecting {
                        let (at, mods) = (event.position, event.modifiers);
                        this.report(0, keys::Action::Release, at, mods, cx);
                    }
                    this.mouse_up(event.position, cx)
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| this.wheel(event, cx)))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let input = ElementInputHandler::new(bounds, view.clone());
                        window.handle_input(&focus, input, cx);
                        view.update(cx, |this, cx| this.paint(bounds, window, cx));
                    },
                )
                .size_full(),
            )
            .children(self.popup(cx))
            .children(self.menu_overlay())
            .children(self.logging().then(|| {
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .px_2()
                    .text_xs()
                    .text_color(rgb(0xe06c75))
                    .child("● 记录日志中")
            }))
            .children(self.status.clone().map(|status| {
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .px_2()
                    .bg(rgb(0x37373d))
                    .text_sm()
                    .child(status)
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.find_bar(cx))
            .child(grid)
    }
}
/// Paths with spaces are quoted, and a space follows the last one.
fn dropped_text(paths: &[std::path::PathBuf]) -> String {
    paths
        .iter()
        .map(|p| {
            let p = p.to_string_lossy();
            if p.contains(' ') {
                format!("\"{p}\" ")
            } else {
                format!("{p} ")
            }
        })
        .collect()
}

#[cfg(test)]
mod drop_tests {
    use super::dropped_text;

    #[test]
    fn quotes_only_paths_with_spaces() {
        let paths = ["C:\\a.txt".into(), "C:\\my dir\\b".into()];
        assert_eq!(dropped_text(&paths), "C:\\a.txt \"C:\\my dir\\b\" ");
    }
}
