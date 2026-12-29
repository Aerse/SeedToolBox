//! Recently pressed keys, for the overlay in the video. A low-level keyboard
//! hook on its own thread; it only runs while a recording asks for it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::*;

const SHOW: Duration = Duration::from_millis(1500);
const MAX_TYPED: usize = 24;

struct State {
    text: String,
    typing: bool,
    time: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    text: String::new(),
    typing: false,
    time: None,
});

pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// The character of a key that runs together when typed without modifiers.
pub fn typed(vk: u32, shift: bool) -> Option<char> {
    match vk {
        0x41..=0x5A => {
            let c = vk as u8 as char;
            Some(if shift { c } else { c.to_ascii_lowercase() })
        }
        0x30..=0x39 if !shift => Some(vk as u8 as char),
        0x60..=0x69 => Some((b'0' + (vk - 0x60) as u8) as char),
        0x20 => Some('␣'),
        _ => None,
    }
}

pub fn name(vk: u32) -> String {
    let fixed = match vk {
        0x30..=0x39 | 0x41..=0x5A => return (vk as u8 as char).to_string(),
        0x60..=0x69 => return format!("Num {}", vk - 0x60),
        0x70..=0x87 => return format!("F{}", vk - 0x6F),
        0x0D => "Enter",
        0x08 => "Backspace",
        0x09 => "Tab",
        0x1B => "Esc",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2C => "PrintScreen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x14 => "CapsLock",
        0xBC => ",",
        0xBE => ".",
        0xBD => "-",
        0xBB => "=",
        0xBF => "/",
        0xBA => ";",
        0xDE => "'",
        0xDB => "[",
        0xDD => "]",
        0xDC => "\\",
        0xC0 => "`",
        _ => return format!("0x{vk:02X}"),
    };
    fixed.to_string()
}

/// Folds one key press into the text shown.
fn add(state: &mut State, vk: u32, [ctrl, alt, shift, win]: [bool; 4], now: Instant) {
    let plain = !ctrl && !alt && !win;
    match plain.then(|| typed(vk, shift)).flatten() {
        Some(c) => {
            let recent = state.typing && state.time.is_some_and(|t| now - t < SHOW);
            if !recent {
                state.text.clear();
            }
            state.text.push(c);
            let extra = state.text.chars().count().saturating_sub(MAX_TYPED);
            state.text = state.text.chars().skip(extra).collect();
            state.typing = true;
        }
        None => {
            let mut text = String::new();
            for (down, label) in [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift"), (win, "Win")] {
                if down {
                    text.push_str(label);
                    text.push_str(" + ");
                }
            }
            state.text = text + &name(vk);
            state.typing = false;
        }
    }
    state.time = Some(now);
}

/// The keys to show now, if anything was pressed recently.
pub fn current() -> Option<String> {
    let state = STATE.lock().unwrap();
    let fresh = state.time.is_some_and(|t| t.elapsed() < SHOW);
    (fresh && !state.text.is_empty()).then(|| state.text.clone())
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let message = wparam.0 as u32;
    if code >= 0 && (message == WM_KEYDOWN || message == WM_SYSKEYDOWN) {
        // SAFETY: for WH_KEYBOARD_LL, lparam points to a KBDLLHOOKSTRUCT.
        let vk = unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        if !is_modifier(vk) {
            let down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
            let modifiers = [down(0x11), down(0x12), down(0x10), down(0x5B) || down(0x5C)];
            if let Ok(mut state) = STATE.lock() {
                add(&mut state, vk, modifiers, Instant::now());
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The running hook; dropping it removes the hook.
pub struct Watcher {
    thread: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    pub fn start() -> Self {
        *STATE.lock().unwrap() = State {
            text: String::new(),
            typing: false,
            time: None,
        };
        let (ready, started) = std::sync::mpsc::channel();
        let join = std::thread::spawn(move || unsafe {
            let mut message = MSG::default();
            // Creates the message queue before the thread id is handed out.
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            let installed = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0);
            let _ = ready.send(GetCurrentThreadId());
            let Ok(installed) = installed else { return };
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
            let _ = UnhookWindowsHookEx(installed);
        });
        let thread = started.recv().unwrap_or(0);
        Self {
            thread,
            join: Some(join),
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_TYPED, State, add};
    use std::time::{Duration, Instant};

    #[test]
    fn typing_runs_together_and_combos_replace() {
        let mut s = State {
            text: String::new(),
            typing: false,
            time: None,
        };
        let now = Instant::now();
        let none = [false; 4];
        add(&mut s, 0x48, [false, false, true, false], now);
        add(&mut s, 0x49, none, now);
        assert_eq!(s.text, "Hi");
        add(&mut s, 0x43, [true, false, true, false], now);
        assert_eq!(s.text, "Ctrl + Shift + C");
        add(&mut s, 0x41, none, now);
        assert_eq!(s.text, "a");
        add(&mut s, 0x42, none, now + Duration::from_secs(2));
        assert_eq!(s.text, "b");
        for _ in 0..40 {
            add(&mut s, 0x20, none, now + Duration::from_secs(2));
        }
        assert_eq!(s.text.chars().count(), MAX_TYPED);
    }
}
