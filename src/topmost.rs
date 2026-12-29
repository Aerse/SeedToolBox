//! Reads and changes the topmost flag of other programs' windows.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

#[derive(Clone)]
pub struct WindowEntry {
    pub handle: isize,
    pub title: String,
    pub process: String,
    pub pid: u32,
    pub topmost: bool,
}

fn hwnd(handle: isize) -> HWND {
    HWND(handle as *mut _)
}

fn style(window: HWND, index: WINDOW_LONG_PTR_INDEX) -> u32 {
    // SAFETY: reading a style of any handle is harmless; a dead one gives 0.
    unsafe { GetWindowLongPtrW(window, index) as u32 }
}

fn is_topmost(window: HWND) -> bool {
    style(window, GWL_EXSTYLE) & WS_EX_TOPMOST.0 != 0
}

pub(crate) fn title(window: HWND) -> String {
    let mut text = [0u16; 512];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetWindowTextW(window, &mut text) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

fn class(window: HWND) -> String {
    let mut text = [0u16; 256];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetClassNameW(window, &mut text) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

/// The program's file name without ".exe", or "?" when it cannot be read.
fn process_name(pid: u32) -> String {
    let mut text = [0u16; 1024];
    let mut len = text.len() as u32;
    // SAFETY: the process handle is closed below; the buffer's length is passed with it.
    let ok = unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "?".into();
        };
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(text.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        ok
    };
    if ok.is_err() {
        return "?".into();
    }
    let path = String::from_utf16_lossy(&text[..len as usize]);
    std::path::Path::new(&path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "?".into())
}

/// False when Windows refused, typically for windows of elevated programs.
pub fn set(handle: isize, topmost: bool) -> bool {
    let window = hwnd(handle);
    let after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    // SAFETY: a dead handle only makes the call fail.
    let done = unsafe { SetWindowPos(window, Some(after), 0, 0, 0, 0, flags) };
    done.is_ok() && is_topmost(window) == topmost
}

/// Toggles the foreground window and returns a message for the user.
pub fn toggle_foreground() -> String {
    // SAFETY: plain queries about whatever window is in front.
    let mut window = unsafe { GetForegroundWindow() };
    if window.is_invalid() || SHELL_CLASSES.contains(&class(window).as_str()) {
        return "没有可置顶的前台窗口".into();
    }
    // SAFETY: as above.
    let root = unsafe { GetAncestor(window, GA_ROOTOWNER) };
    // SAFETY: as above.
    if !root.is_invalid() && unsafe { IsWindowVisible(root) }.as_bool() {
        window = root;
    }
    let target = !is_topmost(window);
    let name = title(window);
    if !set(window.0 as isize, target) {
        return format!("无法修改「{name}」，它可能以管理员身份运行");
    }
    if target {
        format!("已置顶「{name}」")
    } else {
        format!("已取消置顶「{name}」")
    }
}

unsafe extern "system" fn add(window: HWND, out: LPARAM) -> BOOL {
    // SAFETY: `list` passes a pointer to its vector, alive for the whole enumeration.
    let found = unsafe { &mut *(out.0 as *mut Vec<WindowEntry>) };
    let mut cloaked = 0u32;
    // SAFETY: the output is a u32 of the size passed.
    let visible = unsafe {
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        IsWindowVisible(window).as_bool() && cloaked == 0
    };
    let ex = style(window, GWL_EXSTYLE);
    let tool = ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_TOPMOST.0 == 0;
    let child = style(window, GWL_STYLE) & WS_CHILD.0 != 0;
    if !visible || tool || child || SHELL_CLASSES.contains(&class(window).as_str()) {
        return true.into();
    }
    let title = title(window);
    if title.is_empty() {
        return true.into();
    }
    let mut pid = 0;
    // SAFETY: writes the process id.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    let mut process = process_name(pid);
    if pid == std::process::id() {
        process += "（本程序）";
    }
    found.push(WindowEntry {
        handle: window.0 as isize,
        title,
        process,
        pid,
        topmost: ex & WS_EX_TOPMOST.0 != 0,
    });
    true.into()
}

/// The visible top-level windows.
pub fn list() -> Vec<WindowEntry> {
    let mut found: Vec<WindowEntry> = Vec::new();
    // SAFETY: `add` only runs during this call.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut found as isize)) };
    found
}
