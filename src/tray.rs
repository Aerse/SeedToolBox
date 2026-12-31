//! Tray icon and the global hotkey. Both report through one channel to the UI thread.

use futures::channel::mpsc;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy)]
pub enum Command {
    Toggle,
    Show,
    Settings,
    NewNote,
    NotesPage,
    Reminders,
    Toolbox,
    Terminal,
    ClipboardQuick,
    ClipboardPause,
    Exit,
    /// `scripts/install.ps1` wants to replace the program.
    QuitForUpdate,
    /// A command of `modules`.
    Module(&'static str),
    Hotkey(u32),
    /// A Windows tool from the 系统工具 submenu.
    Run(&'static str),
}

pub struct Tray {
    _icon: Option<TrayIcon>,
    show: MenuItem,
    keyed: Vec<Keyed>,
    manager: Option<GlobalHotKeyManager>,
    registered: Option<HotKey>,
    items: Vec<HotKey>,
    /// "新建便签" and "快速笔记".
    notes: [Option<HotKey>; 2],
    clipboard: Option<HotKey>,
    pause: CheckMenuItem,
    modules: Vec<(&'static str, HotKey)>,
}

pub(crate) fn parse(text: &str) -> Result<HotKey, String> {
    text.replace("Win", "Super")
        .parse()
        .map_err(|_| format!("无法识别快捷键「{text}」"))
}

const SYSTEM_TOOLS: [(&str, &str); 6] = [
    ("taskmgr.exe", "任务管理器"),
    ("control.exe", "控制面板"),
    ("devmgmt.msc", "设备管理器"),
    ("services.msc", "服务"),
    ("regedit.exe", "注册表编辑器"),
    ("cmd.exe", "命令提示符"),
];

/// A menu entry that shows the hotkey of its function: (id, entry, text without the key).
type Keyed = (&'static str, MenuItem, &'static str);

/// The id `crate::hotkeys` uses for the menu entry `id`.
fn hotkey_id(id: &str) -> &str {
    match id {
        "new-note" => "note",
        "notes" => "notepage",
        _ => id,
    }
}

fn item(keyed: &mut Vec<Keyed>, id: &'static str, text: &'static str) -> MenuItem {
    let item = MenuItem::with_id(id, text, true, None);
    keyed.push((id, item.clone(), text));
    item
}

fn icon(
    show: &MenuItem,
    pause: &CheckMenuItem,
    keyed: &mut Vec<Keyed>,
) -> anyhow::Result<TrayIcon> {
    let image = image::load_from_memory(include_bytes!("../assets/app.ico"))?.into_rgba8();
    let (width, height) = image.dimensions();
    let menu = Menu::new();
    menu.append(show)?;
    let shots = Submenu::new("截图工具", true);
    for (id, text) in crate::screen::COMMANDS {
        shots.append(&item(keyed, id, text))?;
    }
    menu.append(&item(keyed, "screenshot", "截图"))?;
    for (id, text) in [
        ("ocr", "识别文字"),
        ("record", "录屏"),
        ("pin-through", "恢复贴图点击 / 贴图穿透"),
    ] {
        menu.append(&item(keyed, id, text))?;
    }
    menu.append(&shots)?;
    menu.append(&item(keyed, "clipboard", "剪贴板历史"))?;
    menu.append(pause)?;
    for (id, text) in [
        ("new-note", "新建便签"),
        ("notes", "快速笔记"),
        ("toolbox", "工具箱"),
        ("reminders", "提醒"),
        ("terminal", "终端 / SSH"),
        ("claude", "Claude 工作台"),
        ("keep-awake", "保持唤醒（开/关）"),
    ] {
        menu.append(&item(keyed, id, text))?;
    }
    let tools = Submenu::new("系统工具", true);
    for (file, text) in SYSTEM_TOOLS {
        tools.append(&MenuItem::with_id(file, text, true, None))?;
    }
    for (id, text) in [
        ("monitor", "系统监控悬浮条（开/关）"),
        ("monitor-through", "系统监控鼠标穿透（开/关）"),
    ] {
        tools.append(&item(keyed, id, text))?;
    }
    menu.append(&tools)?;
    for (id, text) in [("settings", "设置…"), ("exit", "退出")] {
        menu.append(&MenuItem::with_id(id, text, true, None))?;
    }
    Ok(TrayIconBuilder::new()
        .with_tooltip(crate::win::TITLE)
        .with_icon(Icon::from_rgba(image.into_raw(), width, height)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?)
}

impl Tray {
    /// Must run on the UI thread: both libraries create hidden windows there.
    pub fn new(sender: mpsc::UnboundedSender<Command>) -> (Self, Option<String>) {
        let tx = sender.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = tx.unbounded_send(Command::Toggle);
            }
        }));
        let tx = sender.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let command = match event.id.0.as_str() {
                "show" => Command::Show,
                "settings" => Command::Settings,
                "new-note" => Command::NewNote,
                "notes" => Command::NotesPage,
                "reminders" => Command::Reminders,
                "toolbox" => Command::Toolbox,
                "terminal" => Command::Terminal,
                "clipboard" => Command::ClipboardQuick,
                "pause-clipboard" => Command::ClipboardPause,
                "keep-awake" => Command::Module("keep-awake"),
                "claude" => Command::Module("claude"),
                "monitor" => Command::Module("monitor"),
                "monitor-through" => Command::Module("monitor-through"),
                "exit" => Command::Exit,
                other => {
                    let tool = SYSTEM_TOOLS.iter().find(|(file, _)| *file == other);
                    let shot = crate::screen::COMMANDS.iter().find(|(id, _)| *id == other);
                    match (tool, shot) {
                        (Some((file, _)), _) => Command::Run(file),
                        (_, Some((id, _))) => Command::Module(id),
                        _ => return,
                    }
                }
            };
            let _ = tx.unbounded_send(command);
        })));
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = sender.unbounded_send(Command::Hotkey(event.id));
            }
        }));
        let show = MenuItem::with_id("show", "显示主窗口", true, None);
        let pause = CheckMenuItem::with_id("pause-clipboard", "暂停记录剪贴板", true, false, None);
        let mut keyed = Vec::new();
        let (icon, error) = match icon(&show, &pause, &mut keyed) {
            Ok(icon) => (Some(icon), None),
            Err(e) => (None, Some(format!("无法创建托盘图标：{e}"))),
        };
        let tray = Self {
            _icon: icon,
            show,
            keyed,
            manager: GlobalHotKeyManager::new().ok(),
            registered: None,
            items: Vec::new(),
            notes: [None; 2],
            clipboard: None,
            pause,
            modules: Vec::new(),
        };
        (tray, error)
    }

    pub fn is_main(&self, id: u32) -> bool {
        self.registered.is_some_and(|h| h.id() == id)
    }

    /// Replaces all per-item hotkeys. Returns (ids in input order, texts that failed).
    pub fn set_item_hotkeys(&mut self, texts: &[String]) -> (Vec<Option<u32>>, Vec<String>) {
        let Some(manager) = self.manager.as_ref() else {
            return (vec![None; texts.len()], texts.to_vec());
        };
        for old in self.items.drain(..) {
            let _ = manager.unregister(old);
        }
        let (mut ids, mut failed) = (Vec::new(), Vec::new());
        for text in texts {
            match parse(text.trim()) {
                Ok(key) if manager.register(key).is_ok() => {
                    self.items.push(key);
                    ids.push(Some(key.id()));
                }
                _ => {
                    failed.push(text.clone());
                    ids.push(None);
                }
            }
        }
        (ids, failed)
    }

    /// Registers the two note hotkeys (empty means none). Returns the texts that failed.
    pub fn set_note_hotkeys(&mut self, texts: &[String; 2]) -> Vec<String> {
        let mut failed = Vec::new();
        for (slot, text) in self.notes.iter_mut().zip(texts) {
            let Some(manager) = self.manager.as_ref() else {
                break;
            };
            if let Some(old) = slot.take() {
                let _ = manager.unregister(old);
            }
            if text.trim().is_empty() {
                continue;
            }
            match parse(text.trim()) {
                Ok(key) if manager.register(key).is_ok() => *slot = Some(key),
                _ => failed.push(text.clone()),
            }
        }
        failed
    }

    /// Empty means none. False when it could not be registered.
    pub fn set_clipboard_hotkey(&mut self, text: &str) -> bool {
        let Some(manager) = self.manager.as_ref() else {
            return false;
        };
        if let Some(old) = self.clipboard.take() {
            let _ = manager.unregister(old);
        }
        if text.trim().is_empty() {
            return true;
        }
        self.clipboard = parse(text.trim())
            .ok()
            .filter(|key| manager.register(*key).is_ok());
        self.clipboard.is_some()
    }

    /// Empty means none. False when it could not be registered.
    pub fn set_module_hotkey(&mut self, id: &'static str, text: &str) -> bool {
        let Some(manager) = self.manager.as_ref() else {
            return false;
        };
        if let Some(at) = self.modules.iter().position(|m| m.0 == id) {
            let _ = manager.unregister(self.modules.remove(at).1);
        }
        if text.trim().is_empty() {
            return true;
        }
        match parse(text.trim()) {
            Ok(key) if manager.register(key).is_ok() => {
                self.modules.push((id, key));
                true
            }
            _ => false,
        }
    }

    /// Puts the saved hotkeys beside the menu entries. Call after any of them changes.
    pub fn relabel(&self) {
        let keys = crate::hotkeys::all();
        for (id, item, text) in &self.keyed {
            let key = keys.iter().find(|k| k.0 == hotkey_id(id));
            match key.filter(|k| !k.2.is_empty()) {
                Some(k) => item.set_text(format!("{text}\t{}", k.2)),
                None => item.set_text(text),
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.set_checked(paused);
    }

    /// What a note or clipboard hotkey stands for.
    pub fn note_command(&self, id: u32) -> Option<Command> {
        let is = |slot: Option<HotKey>| slot.is_some_and(|h| h.id() == id);
        if is(self.clipboard) {
            Some(Command::ClipboardQuick)
        } else if is(self.notes[0]) {
            Some(Command::NewNote)
        } else if is(self.notes[1]) {
            Some(Command::NotesPage)
        } else {
            self.modules
                .iter()
                .find(|m| m.1.id() == id)
                .map(|m| Command::Module(m.0))
        }
    }

    /// Empty text removes the hotkey. On failure the previous one stays.
    pub fn set_hotkey(&mut self, text: &str) -> Result<(), String> {
        let manager = self.manager.as_ref().ok_or("无法注册全局快捷键")?;
        let hotkey = if text.trim().is_empty() {
            None
        } else {
            Some(parse(text.trim())?)
        };
        if hotkey == self.registered {
            return Ok(());
        }
        if let Some(new) = hotkey {
            manager
                .register(new)
                .map_err(|_| format!("快捷键 {text} 已被其他程序占用"))?;
        }
        if let Some(old) = self.registered.take() {
            let _ = manager.unregister(old);
        }
        self.registered = hotkey;
        self.show.set_text(if hotkey.is_some() {
            format!("显示主窗口 ({})", text.trim())
        } else {
            "显示主窗口".into()
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_old_hotkey_names() {
        for text in [
            "Ctrl+Q",
            "Alt+Shift+A",
            "F2",
            "Ctrl+1",
            "Ctrl+`",
            "Win+Space",
        ] {
            assert!(super::parse(text).is_ok(), "{text}");
        }
    }
}
