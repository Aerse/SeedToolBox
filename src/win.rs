//! Win32 calls: starting programs, icons, autostart, window visibility.

use std::sync::Arc;

use futures::channel::oneshot;
use gpui_kit::{RenderImage, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, HWND, POINT, RECT,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

pub const TITLE: &str = "SeedToolBox";
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Differs from the C# version's value so the two do not overwrite each other.
const RUN_VALUE: PCWSTR = w!("SeedToolBoxRs");

pub fn expand(text: &str) -> String {
    let source = HSTRING::from(text);
    let mut buffer = vec![0u16; 4096];
    // SAFETY: the buffer length is passed with the slice.
    let len = unsafe { ExpandEnvironmentStringsW(&source, Some(&mut buffer)) } as usize;
    if len == 0 || len > buffer.len() {
        return text.to_string();
    }
    String::from_utf16_lossy(&buffer[..len - 1])
}

/// ShellExecute on its own thread: it pumps window messages, which re-enters gpui and aborts
/// the process when called from a UI event. Ok(false) means the user declined the UAC prompt.
pub fn start(
    path: &str,
    arguments: &str,
    directory: &str,
    admin: bool,
) -> oneshot::Receiver<Result<bool, String>> {
    let (path, arguments, directory) =
        (path.to_owned(), arguments.to_owned(), directory.to_owned());
    let (done, result) = oneshot::channel();
    std::thread::spawn(move || {
        // SAFETY: a fresh thread; shell extensions expect a single-threaded apartment.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _ = done.send(execute(&path, &arguments, &directory, admin));
        if com.is_ok() {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    });
    result
}

fn execute(path: &str, arguments: &str, directory: &str, admin: bool) -> Result<bool, String> {
    let path = expand(path);
    let mut directory = expand(directory);
    if directory.trim().is_empty() {
        let file = std::path::Path::new(&path);
        if file.is_file() {
            directory = file.parent().unwrap_or(file).display().to_string();
        }
    }
    let (file, args) = (HSTRING::from(&path), HSTRING::from(expand(arguments)));
    let dir = HSTRING::from(&directory);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: the thread exits right after the call.
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: if admin { w!("runas") } else { PCWSTR::null() },
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: if directory.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(dir.as_ptr())
        },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(true),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        Err(e) => Err(e.message()),
    }
}

/// The 48px shell icon of a file, folder or URL.
pub fn icon(path: &str) -> Option<Arc<RenderImage>> {
    let mut query = expand(path).replace('/', "\\");
    let mut flags = SHGFI_SYSICONINDEX;
    let mut attributes = FILE_FLAGS_AND_ATTRIBUTES(0);
    let url = path.starts_with("http://") || path.starts_with("https://");
    if url || !std::path::Path::new(&query).exists() {
        // URLs use the browser icon; missing targets the icon of their file type.
        let extension = std::path::Path::new(&query).extension();
        query = match extension.filter(|_| !url) {
            Some(e) => format!(".{}", e.to_string_lossy()),
            None if url => ".html".into(),
            None => ".exe".into(),
        };
        flags |= SHGFI_USEFILEATTRIBUTES;
        attributes = FILE_ATTRIBUTE_NORMAL;
    }
    let mut info = SHFILEINFOW::default();
    let size = size_of::<SHFILEINFOW>() as u32;
    // SAFETY: info is a valid out-structure of the given size; the icon is destroyed below.
    unsafe {
        let query = HSTRING::from(query);
        if SHGetFileInfoW(&query, attributes, Some(&mut info), size, flags) == 0 {
            return None;
        }
        let list: IImageList = SHGetImageList(SHIL_EXTRALARGE as i32).ok()?;
        let icon = list.GetIcon(info.iIcon, ILD_TRANSPARENT.0).ok()?;
        let image = pixels(icon);
        let _ = DestroyIcon(icon);
        image
    }
}

/// # Safety
/// `icon` must be a valid icon handle.
unsafe fn pixels(icon: HICON) -> Option<Arc<RenderImage>> {
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info).ok()? };
    let mut bitmap = BITMAP::default();
    unsafe {
        GetObjectW(
            info.hbmColor.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bitmap).cast()),
        );
    }
    let (width, height) = (bitmap.bmWidth, bitmap.bmHeight);
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0u8; (width.max(0) * height.max(0) * 4) as usize];
    // SAFETY: data holds width * height 32-bit pixels, matching the header.
    let lines = unsafe {
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(
            dc,
            info.hbmColor,
            0,
            height as u32,
            Some(data.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        lines
    };
    if lines == 0 {
        return None;
    }
    // Old icons have no alpha channel at all.
    if data.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        data.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
    }
    // GPUI takes BGRA, which is what GDI returns.
    let image = image::RgbaImage::from_raw(width as u32, height as u32, data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

pub fn autostart_enabled() -> bool {
    // SAFETY: only queries whether the value exists.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}

/// A message box on its own thread, so the UI keeps running.
pub fn error_box(message: &str) {
    let text = HSTRING::from(message);
    std::thread::spawn(move || {
        // SAFETY: both strings outlive the call.
        unsafe { MessageBoxW(None, &text, w!("SeedToolBox"), MB_ICONERROR | MB_TOPMOST) };
    });
}

/// [`error_box`] that waits for the answer, for when the program is closing.
pub fn alert(message: &str) {
    let text = HSTRING::from(message);
    // On its own thread: a message loop here would run the app's tasks while it is shutting down.
    let shown = std::thread::spawn(move || {
        // SAFETY: both strings outlive the call.
        unsafe { MessageBoxW(None, &text, w!("SeedToolBox"), MB_ICONERROR | MB_TOPMOST) };
    });
    let _ = shown.join();
}

/// Points an existing autostart entry at this exe, in case the folder was moved.
pub fn refresh_autostart() {
    if autostart_enabled()
        && let Err(error) = set_autostart(true)
    {
        eprintln!("开机启动路径更新失败：{error}");
    }
}

/// The system's text for a Win32 error code. `windows::core::Error::message` can instead
/// return text an earlier COM call left on this thread.
pub fn error_text(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let command = HSTRING::from(format!("\"{}\" --background", exe.display()));
    // SAFETY: the byte count covers the string and its terminator.
    let result = unsafe {
        if enabled {
            let bytes = (command.len() as u32 + 1) * 2;
            let data = Some(command.as_ptr().cast());
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, REG_SZ.0, data, bytes)
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE)
        }
    };
    match result.0 {
        0 => Ok(()),
        code => Err(error_text(code)),
    }
}

/// Local time as .NET reads it back.
pub fn now() -> String {
    // SAFETY: no arguments.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// False when another process holds `mutex`; its window titled `title` is brought
/// to the front.
pub fn single_instance(mutex: &str, title: &str) -> bool {
    // SAFETY: the mutex handle is deliberately kept until the process exits.
    unsafe {
        let mutex = CreateMutexW(None, false, &HSTRING::from(mutex));
        if mutex.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            show_titled(title);
            return false;
        }
    }
    true
}

/// Whether any of `parents` has started a process that is still there.
pub fn any_has_child(parents: &[u32]) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    if parents.is_empty() {
        return false;
    }
    // SAFETY: the snapshot is closed below; the entry has its size set.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more && !found {
            found = parents.contains(&entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
        found
    }
}

/// The memory in use and the number of threads of process `id`.
pub fn process_usage(id: u32) -> Option<(u64, u32)> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let memory = crate::processes::list()
        .into_iter()
        .find(|row| row.pid == id)?
        .memory;
    // SAFETY: the snapshot is closed below; the entry has its size set.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut threads = None;
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more && threads.is_none() {
            threads = (entry.th32ProcessID == id).then_some(entry.cntThreads);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
        Some((memory, threads?))
    }
}

fn find_titled(title: &str) -> Option<HWND> {
    // SAFETY: both strings outlive the call.
    unsafe { FindWindowW(w!("Zed::Window"), &HSTRING::from(title)).ok() }
}

pub fn has_window(title: &str) -> bool {
    find_titled(title).is_some()
}

/// Brings a window of this app, in any process, to the front.
pub fn show_titled(title: &str) -> bool {
    find_titled(title).map(show_handle).is_some()
}

pub fn handle(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// The system open dialog with what gpui's cannot set: a starting folder and file types.
/// `filters` are (name, "*.a;*.b"); none with `folder`. Nothing picked sends an empty list.
pub fn pick_paths(
    window: &Window,
    folder: bool,
    multiple: bool,
    start: std::path::PathBuf,
    filters: &'static [(&'static str, &'static str)],
) -> oneshot::Receiver<Vec<std::path::PathBuf>> {
    let owner = handle(window).map(|h| h.0 as isize);
    let (done, result) = oneshot::channel();
    // Its own thread, for the same reason as `start`: the dialog pumps messages.
    std::thread::spawn(move || {
        // SAFETY: a fresh thread; the shell dialogs need a single-threaded apartment.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let owner = owner.map(|h| HWND(h as *mut _));
        let picked = show_open(owner, folder, multiple, &start, filters);
        let _ = done.send(picked.unwrap_or_default());
        if com.is_ok() {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    });
    result
}

fn show_open(
    owner: Option<HWND>,
    folder: bool,
    multiple: bool,
    start: &std::path::Path,
    filters: &[(&str, &str)],
) -> windows::core::Result<Vec<std::path::PathBuf>> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    let names: Vec<(HSTRING, HSTRING)> = filters
        .iter()
        .map(|(name, spec)| (HSTRING::from(*name), HSTRING::from(*spec)))
        .collect();
    let specs: Vec<COMDLG_FILTERSPEC> = names
        .iter()
        .map(|(name, spec)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        })
        .collect();
    // SAFETY: COM is initialised on this thread; the filter strings outlive the dialog,
    // and each returned path is freed after it is copied.
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
        if folder {
            options |= FOS_PICKFOLDERS;
        }
        if multiple {
            options |= FOS_ALLOWMULTISELECT;
        }
        dialog.SetOptions(options)?;
        if !specs.is_empty() {
            dialog.SetFileTypes(&specs)?;
        }
        if start.is_dir() {
            let start = HSTRING::from(start.as_os_str());
            let item: IShellItem = SHCreateItemFromParsingName(&start, None)?;
            dialog.SetFolder(&item)?;
        }
        dialog.Show(owner)?;
        let items = dialog.GetResults()?;
        let mut paths = Vec::new();
        for index in 0..items.GetCount()? {
            let name = items.GetItemAt(index)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            paths.extend(name.to_string().ok().map(std::path::PathBuf::from));
            CoTaskMemFree(Some(name.0 as *const _));
        }
        Ok(paths)
    }
}

/// Where Xshell keeps its sessions under Documents, or Documents itself.
pub fn xshell_sessions() -> std::path::PathBuf {
    // SAFETY: the returned string is copied and then freed.
    let documents = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None)
            .ok()
            .and_then(|text| {
                let path = text.to_string().ok();
                windows::Win32::System::Com::CoTaskMemFree(Some(text.0 as *const _));
                path
            })
    };
    let documents = std::path::PathBuf::from(documents.unwrap_or_default());
    let root = documents.join("NetSarang Computer");
    let newest = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|v| v.path().join(r"Xshell\Sessions"))
        .filter(|p| p.is_dir())
        .max();
    newest.unwrap_or(if root.is_dir() { root } else { documents })
}

fn show_handle(window: HWND) {
    // SAFETY: a stale handle only makes these calls fail.
    unsafe {
        let command = if IsIconic(window).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(window, command);
        let _ = SetForegroundWindow(window);
    }
}

/// The display to open a window with these bounds on. Without it the platform
/// checks them against the primary one and moves the window there.
pub fn display_of(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    cx: &gpui_kit::App,
) -> Option<gpui_kit::DisplayId> {
    let center = bounds.center();
    cx.displays()
        .iter()
        .find(|d| d.bounds().contains(&center))
        .map(|d| d.id())
}

pub fn show(window: &Window) {
    if let Some(h) = handle(window) {
        show_handle(h);
    }
}

pub fn hide(window: &Window) {
    if let Some(h) = handle(window) {
        // SAFETY: the handle belongs to this live window.
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

/// Visible, not minimized and in the foreground.
pub fn is_active(window: &Window) -> bool {
    handle(window).is_some_and(|h| {
        // SAFETY: the handle belongs to this live window.
        unsafe {
            IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetForegroundWindow() == h
        }
    })
}

pub fn is_visible(window: &Window) -> bool {
    handle(window).is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() })
}

pub fn set_resizable(window: &Window, resizable: bool) {
    let Some(h) = handle(window) else {
        return;
    };
    unsafe {
        let mut style = GetWindowLongPtrW(h, GWL_STYLE);
        let frame = (WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0) as isize;
        if resizable {
            style |= frame;
        } else {
            style &= !frame;
        }
        SetWindowLongPtrW(h, GWL_STYLE, style);
    }
}

/// Starts a new copy (which waits for this one to exit) and quits.
pub fn restart(cx: &mut gpui_kit::App) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--restarted").spawn();
    }
    cx.quit();
}

/// The mouse position in logical pixels of the primary screen's scale.
pub fn cursor() -> (f64, f64) {
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut at = Default::default();
    // SAFETY: the pointer is a local that outlives the call.
    unsafe {
        let _ = GetCursorPos(&mut at);
        let scale = f64::from(GetDpiForSystem()) / 96.;
        (f64::from(at.x) / scale, f64::from(at.y) / scale)
    }
}

/// Keeps a window out of the taskbar and Alt+Tab.
pub fn make_no_activate(window: &Window) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE,
    };
    if let Some(h) = handle(window) {
        // SAFETY: the handle belongs to this live window.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        }
    }
}

pub fn make_tool_window(window: &Window) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    if let Some(h) = handle(window) {
        // SAFETY: the handle belongs to this live window.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let style = (style | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
            SetWindowLongPtrW(h, GWL_EXSTYLE, style as isize);
        }
    }
}

/// Lets clicks fall through to whatever is under the window.
pub fn set_click_through(window: &Window, through: bool) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW,
        WS_EX_LAYERED, WS_EX_TRANSPARENT,
    };
    if let Some(h) = handle(window) {
        // SAFETY: the handle belongs to this live window.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let flags = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
            let wanted = if through {
                style | flags
            } else {
                style & !flags
            };
            if wanted != style {
                SetWindowLongPtrW(h, GWL_EXSTYLE, wanted as isize);
                if through {
                    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                }
            }
        }
    }
}

/// The window rectangle's top left corner, in logical pixels.
pub fn position(window: &Window) -> Option<(f64, f64)> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut rect = Default::default();
    // SAFETY: the handle belongs to this live window and the rectangle is a local.
    unsafe { GetWindowRect(handle(window)?, &mut rect) }.ok()?;
    let scale = f64::from(window.scale_factor());
    Some((f64::from(rect.left) / scale, f64::from(rect.top) / scale))
}

/// The counterpart of `position`. It moves from another thread so that gpui is not re-entered.
pub fn move_to(window: &Window, (left, top): (f64, f64)) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    let Some(h) = handle(window) else { return };
    let scale = f64::from(window.scale_factor());
    let (x, y) = ((left * scale).round() as i32, (top * scale).round() as i32);
    let h = h.0 as isize;
    std::thread::spawn(move || {
        let flags = SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER;
        // SAFETY: a stale handle only makes the call fail.
        let _ = unsafe { SetWindowPos(HWND(h as *mut _), None, x, y, 0, 0, flags) };
    });
}

pub fn set_topmost(window: &Window, topmost: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };
    if let Some(h) = handle(window) {
        let after = if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // SAFETY: the handle belongs to this live window.
        unsafe {
            let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
            let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, flags);
        }
    }
}

/// Plays a .wav file without waiting for it.
pub fn play_sound(path: &str) {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: the string is NUL-terminated and copied by the call.
    unsafe {
        let _ = PlaySoundW(
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            SND_ASYNC | SND_FILENAME | SND_NODEFAULT,
        );
    }
}

/// The system's default notification sound.
pub fn beep() {
    // Silence is fine when there is no sound device.
    unsafe {
        let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(Default::default());
    }
}

/// Places a window over `area` (physical screen pixels), above everything else. It moves from
/// another thread so that gpui is not re-entered.
pub fn cover(window: &Window, area: crate::screen::Area) {
    place(window, area, None);
}

/// Like [`cover`], but only a border `line` pixels wide is left of the window.
pub fn cover_border(window: &Window, area: crate::screen::Area, line: i32) {
    place(window, area, Some(line));
}

fn place(window: &Window, area: crate::screen::Area, border: Option<i32>) {
    let Some(h) = handle(window) else { return };
    let h = h.0 as isize;
    std::thread::spawn(move || {
        let crate::screen::Area { x, y, w, h: height } = area;
        let window = HWND(h as *mut _);
        // The area is for the content: grow the window by its invisible frame.
        let (mut outer, mut client, mut origin) =
            (RECT::default(), RECT::default(), POINT::default());
        // SAFETY: out parameters are live locals; a stale handle only makes the calls fail.
        let (left, top, right, bottom) = unsafe {
            if GetWindowRect(window, &mut outer).is_ok()
                && GetClientRect(window, &mut client).is_ok()
                && ClientToScreen(window, &mut origin).as_bool()
            {
                (
                    origin.x - outer.left,
                    origin.y - outer.top,
                    outer.right - origin.x - client.right,
                    outer.bottom - origin.y - client.bottom,
                )
            } else {
                (0, 0, 0, 0)
            }
        };
        // SAFETY: a stale handle only makes the call fail.
        let _ = unsafe {
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                x - left,
                y - top,
                w + left + right,
                height + top + bottom,
                SWP_NOACTIVATE,
            )
        };
        if let Some(line) = border {
            // SAFETY: the window takes ownership of `ring`; the hole is deleted here.
            unsafe {
                let ring = CreateRectRgn(left, top, left + w, top + height);
                let hole = CreateRectRgn(
                    left + line,
                    top + line,
                    left + w - line,
                    top + height - line,
                );
                CombineRgn(Some(ring), Some(ring), Some(hole), RGN_DIFF);
                let _ = DeleteObject(hole.into());
                if SetWindowRgn(window, Some(ring), true) == 0 {
                    let _ = DeleteObject(ring.into());
                }
            }
        }
    });
}

/// Keeps a window out of screen captures (Windows 10 2004 and later).
pub fn exclude_from_capture(window: &Window) {
    if let Some(h) = handle(window) {
        // SAFETY: the handle belongs to this live window.
        let _ = unsafe { SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) };
    }
}

/// The user's 图片 folder, which may have been moved off the profile.
pub fn pictures_dir() -> Option<std::path::PathBuf> {
    // SAFETY: the returned string is copied and then freed as the API requires.
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok().map(Into::into);
        windows::Win32::System::Com::CoTaskMemFree(Some(text.0 as *const _));
        path
    }
}

/// Whole-window opacity, 255 opaque.
pub fn set_alpha(window: &Window, alpha: u8) {
    use windows::Win32::Foundation::COLORREF;
    if let Some(h) = handle(window) {
        // SAFETY: the handle belongs to this live window.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(h, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), alpha, LWA_ALPHA);
        }
    }
}

/// One line of `popup_menu`: a command, or a submenu when `children` is not empty.
pub struct MenuEntry {
    pub label: String,
    pub id: usize,
    pub children: Vec<MenuEntry>,
}

/// A native context menu at the mouse, on its own thread because it runs a message loop.
/// Resolves to the chosen id, or 0.
pub fn popup_menu(entries: Vec<MenuEntry>) -> oneshot::Receiver<usize> {
    popup_menu_clear_of(entries, None)
}

/// `popup_menu` placed above or below `window`, for a topmost window too small to
/// hold the menu: it would otherwise cover part of it.
pub fn popup_menu_clear_of(
    entries: Vec<MenuEntry>,
    window: Option<&Window>,
) -> oneshot::Receiver<usize> {
    let mut rect = RECT::default();
    let clear = window.and_then(handle).and_then(|h| {
        // SAFETY: the handle is of a live window and the out parameter a local.
        unsafe { GetWindowRect(h, &mut rect) }.ok().map(|()| rect)
    });
    let (send, receive) = oneshot::channel();
    std::thread::spawn(move || {
        // SAFETY: the menu and its owner window are created, used and destroyed on this thread.
        let chosen = unsafe { track_menu(&entries, clear) };
        let _ = send.send(chosen.unwrap_or(0));
    });
    receive
}

unsafe fn build_menu(entries: &[MenuEntry]) -> windows::core::Result<HMENU> {
    unsafe {
        let menu = CreatePopupMenu()?;
        for entry in entries {
            let label = HSTRING::from(entry.label.as_str());
            if entry.children.is_empty() {
                AppendMenuW(menu, MF_STRING, entry.id, &label)?;
            } else {
                let sub = build_menu(&entry.children)?;
                AppendMenuW(menu, MF_POPUP, sub.0 as usize, &label)?;
            }
        }
        Ok(menu)
    }
}

unsafe fn track_menu(entries: &[MenuEntry], clear: Option<RECT>) -> windows::core::Result<usize> {
    unsafe {
        let owner = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )?;
        let menu = build_menu(entries)?;
        let mut at = Default::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(owner);
        let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
        let avoid = clear.map(|exclude| TPMPARAMS {
            cbSize: size_of::<TPMPARAMS>() as u32,
            rcExclude: exclude,
        });
        let chosen = TrackPopupMenuEx(
            menu,
            (flags | TPM_VERTICAL).0,
            at.x,
            at.y,
            owner,
            avoid.as_ref().map(std::ptr::from_ref),
        );
        let _ = DestroyMenu(menu);
        let _ = DestroyWindow(owner);
        Ok(chosen.0 as usize)
    }
}

/// Explorer with the file selected, or the folder it would have been in.
/// Asks the shell directly: running `explorer.exe /select,` can be refused by
/// security software.
pub fn reveal(path: &std::path::Path) -> oneshot::Receiver<Result<bool, String>> {
    if !path.exists() {
        let folder = path
            .parent()
            .map_or_else(crate::transfers::last_folder, std::path::Path::to_path_buf);
        return start(&folder.display().to_string(), "", "", false);
    }
    let name = HSTRING::from(path.display().to_string().replace('/', "\\"));
    let (done, result) = oneshot::channel();
    std::thread::spawn(move || {
        // SAFETY: a fresh thread; the shell expects a single-threaded apartment.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _ = done.send(select(&name).map(|()| true).map_err(|e| e.message()));
        if com.is_ok() {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    });
    result
}

fn select(name: &HSTRING) -> windows::core::Result<()> {
    let mut item = std::ptr::null_mut();
    // SAFETY: `name` outlives the call; the returned list is freed below.
    unsafe {
        SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut item, 0, None)?;
        let shown = SHOpenFolderAndSelectItems(item, None, 0);
        ILFree(Some(item));
        shown
    }
}
