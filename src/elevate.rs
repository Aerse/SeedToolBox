//! Running commands as administrator through the UAC prompt, and building .reg files for them.

use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;

use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    IsUserAnAdmin, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

pub fn is_admin() -> bool {
    // SAFETY: no arguments, no side effects.
    unsafe { IsUserAnAdmin().as_bool() }
}

/// A program of System32, by full path so the search order cannot pick another.
pub fn system32(name: &str) -> String {
    // Asked of Windows, not read from %SystemRoot%, which any program of this user can change.
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is passed with its length.
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    let folder = match buffer.get(..length) {
        Some(found) if length > 0 => String::from_utf16_lossy(found),
        _ => "C:\\Windows\\System32".into(),
    };
    format!("{folder}\\{name}")
}

/// Runs `file` elevated and waits for it. Blocks, so call it off the UI thread.
pub fn run(file: &str, arguments: &str) -> Result<(), String> {
    let (file, arguments) = (HSTRING::from(file), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: if is_admin() {
            PCWSTR::null()
        } else {
            w!("runas")
        },
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: every string outlives the call; the handle is ours until closed.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteExW(&mut info).map_err(|e| {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                "已取消：需要管理员权限".to_string()
            } else {
                e.message()
            }
        })?;
        let finished = WaitForSingleObject(info.hProcess, 30_000) == WAIT_OBJECT_0;
        let mut code = 0;
        let read = finished && GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        match (finished, read, code) {
            (false, ..) => Err("操作超时".into()),
            (_, true, 0) => Ok(()),
            _ => Err(format!("操作失败（错误码 {code}）")),
        }
    }
}

/// UTF-16 with BOM, what reg.exe and a double click both accept.
pub fn reg_bytes(text: &str) -> Vec<u8> {
    std::iter::once(0xFEFF)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// Imports a .reg file elevated, into the 64-bit view.
pub fn import_reg(text: &str) -> Result<(), String> {
    let path =
        std::env::temp_dir().join(format!("SeedToolBox-{}.reg", crate::api::model::new_id()));
    let fail = |e: std::io::Error| e.to_string();
    let bytes = reg_bytes(text);
    let result = (|| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(fail)?;
        // Held open with read sharing only until reg.exe is done, so nothing can swap the file
        // before the elevated import; checked after opening, in case it changed while closed.
        let mut held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .map_err(fail)?;
        let mut read = Vec::new();
        held.read_to_end(&mut read).map_err(fail)?;
        if read != bytes {
            return Err("临时文件被改动，已取消".into());
        }
        run(
            &system32("reg.exe"),
            &format!("import \"{}\" /reg:64", path.display()),
        )
    })();
    let _ = std::fs::remove_file(&path);
    result
}
