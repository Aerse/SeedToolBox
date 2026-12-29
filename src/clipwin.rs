//! Raw clipboard access: watching for changes, reading every format we keep, writing them
//! back, and pasting into another window.

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, w};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const MAX_IMAGE_BYTES: u64 = 40 * 1024 * 1024;
/// Html and Rtf are kept per entry and the whole history is rewritten on every change.
const MAX_RICH_BYTES: usize = 256 * 1024;

pub enum Content {
    Files(Vec<String>),
    Text {
        text: String,
        html: Option<String>,
        rtf: Option<String>,
    },
    Image {
        png: Vec<u8>,
        width: u32,
        height: u32,
    },
}

enum Raw {
    Done(Content),
    Dib(Vec<u8>),
}

/// Calls `changed` on a new thread after every clipboard change. `ignored` returns the
/// process names whose copies are skipped, or None while recording is paused.
pub fn watch(
    ignored: impl Fn() -> Option<Vec<String>> + Send + 'static,
    changed: impl Fn(Content) -> bool + Send + 'static,
) {
    std::thread::spawn(move || {
        // SAFETY: a message-only window owned and pumped by this thread.
        let Ok(window) = (unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }) else {
            return;
        };
        // SAFETY: the window lives as long as the thread.
        if unsafe { AddClipboardFormatListener(window) }.is_err() {
            return;
        }
        let mut message = MSG::default();
        // SAFETY: plain message loop.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if message.message != WM_CLIPBOARDUPDATE {
                // SAFETY: a message just retrieved.
                unsafe { DispatchMessageW(&message) };
                continue;
            }
            // The owner often writes several formats in a row; read once it has finished.
            std::thread::sleep(Duration::from_millis(150));
            // SAFETY: drains the updates that arrived meanwhile.
            while unsafe {
                PeekMessageW(
                    &mut message,
                    None,
                    WM_CLIPBOARDUPDATE,
                    WM_CLIPBOARDUPDATE,
                    PM_REMOVE,
                )
            }
            .as_bool()
            {}
            let Some(ignored) = ignored() else { continue };
            if let Some(content) = read(window, &ignored)
                && !changed(content)
            {
                break;
            }
        }
    });
}

fn format(name: PCWSTR) -> u32 {
    // SAFETY: a constant, nul-terminated name.
    unsafe { RegisterClipboardFormatW(name) }
}

fn open(window: Option<HWND>) -> bool {
    for _ in 0..5 {
        // SAFETY: paired with CloseClipboard by the callers.
        if unsafe { OpenClipboard(window) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    false
}

/// The bytes of one format; the clipboard must be open.
fn bytes(id: u32) -> Option<Vec<u8>> {
    // SAFETY: the handle stays owned by the clipboard; it is locked while copied.
    unsafe {
        IsClipboardFormatAvailable(id).ok()?;
        let memory = HGLOBAL(GetClipboardData(id).ok()?.0);
        let size = GlobalSize(memory);
        let data = GlobalLock(memory);
        if data.is_null() {
            return None;
        }
        let copy = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(memory);
        Some(copy)
    }
}

fn available(id: u32) -> bool {
    // SAFETY: no preconditions.
    unsafe { IsClipboardFormatAvailable(id) }.is_ok()
}

fn until_nul(mut data: Vec<u8>) -> Option<String> {
    if let Some(end) = data.iter().position(|b| *b == 0) {
        data.truncate(end);
    }
    (!data.is_empty() && data.len() <= MAX_RICH_BYTES)
        .then(|| String::from_utf8_lossy(&data).into_owned())
}

fn files() -> Vec<String> {
    // SAFETY: the drop handle belongs to the open clipboard.
    unsafe {
        let Ok(handle) = GetClipboardData(CF_HDROP) else {
            return Vec::new();
        };
        let drop = HDROP(handle.0);
        (0..DragQueryFileW(drop, u32::MAX, None))
            .map(|i| {
                let mut name = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let len = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                String::from_utf16_lossy(&name[..len])
            })
            .collect()
    }
}

/// True when the program that put the data on the clipboard is on the ignore list.
fn owner_ignored(names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: the process handle is closed below; the buffer length is passed in `len`.
    unsafe {
        let Ok(owner) = GetClipboardOwner() else {
            return false;
        };
        let mut pid = 0;
        GetWindowThreadProcessId(owner, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        if found.is_err() {
            return false;
        }
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    let file = path.rsplit('\\').next().unwrap_or_default().to_lowercase();
    names.iter().any(|name| {
        let name = name.to_lowercase();
        file == name || file == format!("{name}.exe")
    })
}

fn read(window: HWND, ignored: &[String]) -> Option<Content> {
    if !open(Some(window)) {
        return None;
    }
    let raw = read_open(ignored);
    // SAFETY: opened above.
    let _ = unsafe { CloseClipboard() };
    // Encoding a large picture takes a while; the clipboard is already closed.
    match raw? {
        Raw::Done(content) => Some(content),
        Raw::Dib(dib) => encode(&dib),
    }
}

fn read_open(ignored: &[String]) -> Option<Raw> {
    // Password managers mark secrets with these formats so history tools skip them.
    let excluded = available(format(w!("ExcludeClipboardContentFromMonitorProcessing")))
        || available(format(w!("Clipboard Viewer Ignore")))
        || bytes(format(w!("CanIncludeInClipboardHistory")))
            .is_some_and(|b| b.len() >= 4 && b[..4] == [0; 4]);
    if excluded || owner_ignored(ignored) {
        return None;
    }
    if available(CF_HDROP) {
        let files = files();
        return (!files.is_empty()).then_some(Raw::Done(Content::Files(files)));
    }
    if available(CF_UNICODETEXT) {
        let wide: Vec<u16> = bytes(CF_UNICODETEXT)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|c| *c != 0)
            .collect();
        let text = String::from_utf16_lossy(&wide);
        if text.trim().is_empty() {
            return None;
        }
        return Some(Raw::Done(Content::Text {
            text,
            html: bytes(format(w!("HTML Format"))).and_then(until_nul),
            rtf: bytes(format(w!("Rich Text Format"))).and_then(until_nul),
        }));
    }
    bytes(CF_DIB).map(Raw::Dib)
}

/// A packed DIB is a BMP file without its 14-byte file header.
fn encode(dib: &[u8]) -> Option<Content> {
    let int = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    let header = int(0)?;
    let (width, height) = (
        (int(4)? as i32).unsigned_abs(),
        (int(8)? as i32).unsigned_abs(),
    );
    if u64::from(width) * u64::from(height) * 4 > MAX_IMAGE_BYTES {
        return None;
    }
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let colors = match int(32)? {
        0 if bits <= 8 => 1 << bits,
        used => used,
    };
    let masks = if header == 40 && int(16)? == 3 { 12 } else { 0 };
    let offset = 14 + header + masks + colors.checked_mul(4)?;
    let mut file = b"BM".to_vec();
    file.extend((14 + dib.len() as u32).to_le_bytes());
    file.extend([0; 4]);
    file.extend(offset.to_le_bytes());
    file.extend_from_slice(dib);
    // Clipboard DIBs often carry garbage in the alpha channel; drop it.
    let image = image::load_from_memory_with_format(&file, image::ImageFormat::Bmp)
        .ok()?
        .into_rgb8();
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Content::Image {
        png: png.into_inner(),
        width: image.width(),
        height: image.height(),
    })
}

/// What to put on the clipboard. Empty fields are left out.
#[derive(Default)]
pub struct Put<'a> {
    pub text: Option<&'a str>,
    pub html: Option<&'a str>,
    pub rtf: Option<&'a str>,
    pub files: &'a [String],
    /// PNG bytes.
    pub image: Option<Vec<u8>>,
}

fn wide_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// DROPFILES header followed by a double-nul-terminated list.
fn drop_list(files: &[String]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend(20u32.to_le_bytes());
    data.extend([0; 12]);
    data.extend(1u32.to_le_bytes()); // wide characters
    for file in files {
        data.extend(wide_bytes(file));
    }
    data.extend([0, 0]);
    data
}

/// Bottom-up 24-bit DIB.
fn dib(png: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(png).ok()?.into_rgb8();
    let (width, height) = image.dimensions();
    let stride = (width as usize * 3).div_ceil(4) * 4;
    let mut data = vec![0u8; 40 + stride * height as usize];
    data[0..4].copy_from_slice(&40u32.to_le_bytes());
    data[4..8].copy_from_slice(&width.to_le_bytes());
    data[8..12].copy_from_slice(&height.to_le_bytes());
    data[12..14].copy_from_slice(&1u16.to_le_bytes());
    data[14..16].copy_from_slice(&24u16.to_le_bytes());
    for (x, y, pixel) in image.enumerate_pixels() {
        let at = 40 + (height - 1 - y) as usize * stride + x as usize * 3;
        let [r, g, b] = pixel.0;
        data[at..at + 3].copy_from_slice(&[b, g, r]);
    }
    Some(data)
}

fn set(id: u32, data: &[u8]) -> bool {
    // SAFETY: the clipboard is open and emptied; it takes ownership of the memory on success.
    unsafe {
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else {
            return false;
        };
        let target = GlobalLock(memory);
        if !target.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), target.cast::<u8>(), data.len());
            let _ = GlobalUnlock(memory);
            if SetClipboardData(id, Some(HANDLE(memory.0))).is_ok() {
                return true;
            }
        }
        let _ = GlobalFree(Some(memory));
        false
    }
}

/// `owner` must be one of our windows: without one, SetClipboardData fails after emptying.
pub fn write(owner: HWND, put: Put) -> bool {
    let image = put.image.as_deref().and_then(dib);
    if !open(Some(owner)) {
        return false;
    }
    // SAFETY: opened above.
    let _ = unsafe { EmptyClipboard() };
    let mut ok = false;
    if !put.files.is_empty() {
        ok |= set(CF_HDROP, &drop_list(put.files));
    }
    if let Some(text) = put.text {
        ok |= set(CF_UNICODETEXT, &wide_bytes(text));
    }
    for (name, rich) in [
        (w!("HTML Format"), put.html),
        (w!("Rich Text Format"), put.rtf),
    ] {
        if let Some(rich) = rich {
            let mut data = rich.as_bytes().to_vec();
            data.push(0);
            set(format(name), &data);
        }
    }
    if let Some(image) = image {
        ok |= set(CF_DIB, &image);
    }
    // SAFETY: opened above.
    let _ = unsafe { CloseClipboard() };
    ok
}

pub fn foreground() -> isize {
    // SAFETY: no preconditions.
    unsafe { GetForegroundWindow() }.0 as isize
}

/// Activates `target` and sends it Ctrl+V.
pub fn paste_into(target: isize) {
    std::thread::spawn(move || {
        let target = HWND(target as *mut _);
        // SAFETY: stale handles make these calls fail harmlessly.
        unsafe {
            let _ = SetForegroundWindow(target);
        }
        std::thread::sleep(Duration::from_millis(80));
        if foreground() != target.0 as isize {
            return;
        }
        let key = |code: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: code,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                },
            },
        };
        // Release the modifiers still held from the hotkey or Shift+Enter first.
        let keys = [
            key(VK_SHIFT, true),
            key(VK_MENU, true),
            key(VK_CONTROL, false),
            key(VIRTUAL_KEY(b'V' as u16), false),
            key(VIRTUAL_KEY(b'V' as u16), true),
            key(VK_CONTROL, true),
        ];
        // SAFETY: the slice and element size match.
        unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
    });
}
