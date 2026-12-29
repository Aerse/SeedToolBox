//! Running processes: listing and ending them.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::BOOL;

use crate::netports::Process;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, data: *mut c_void, size: u32, needed: *mut u32) -> i32;
}

const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

const CRITICAL: [&str; 11] = [
    "csrss",
    "wininit",
    "winlogon",
    "smss",
    "services",
    "lsass",
    "svchost",
    "dwm",
    "fontdrvhost",
    "Registry",
    "Memory Compression",
];

#[derive(Clone, Debug)]
pub struct Row {
    pub pid: u32,
    pub name: String,
    pub memory: u64,
    pub title: String,
    pub path: String,
    pub started: u64,
}

impl Row {
    pub fn matches(&self, filter: &str) -> bool {
        let filter = filter.trim().to_lowercase();
        filter.is_empty()
            || filter.parse() == Ok(self.pid)
            || [&self.name, &self.title, &self.path]
                .iter()
                .any(|text| text.to_lowercase().contains(&filter))
    }
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or_default()))
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    data.get(at..at + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap_or_default()))
}

/// The kernel's process table. Unlike opening each process it also reports
/// the memory of protected ones. Offsets are those of 64-bit Windows.
fn table() -> Vec<Row> {
    let mut size = 1 << 19;
    for _ in 0..8 {
        // u64 elements keep the buffer aligned for the kernel
        let mut buffer = vec![0u64; size / 8];
        let mut needed = 0u32;
        // SAFETY: the size passed is the buffer's size in bytes
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buffer.as_mut_ptr().cast(),
                size as u32,
                &mut needed,
            )
        };
        if status == LENGTH_MISMATCH {
            size = (needed as usize).max(size) + (1 << 16);
            continue;
        }
        if status < 0 {
            break;
        }
        // SAFETY: viewing the initialised u64 buffer as bytes
        let data = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
        return parse(data);
    }
    Vec::new()
}

fn parse(data: &[u8]) -> Vec<Row> {
    let base = data.as_ptr() as usize;
    let mut rows = Vec::new();
    let mut at = 0;
    loop {
        let length = u32_at(data, at + 56) as usize & 0xFFFF;
        // The name pointer points back into the same buffer
        let start = (u64_at(data, at + 64) as usize).wrapping_sub(base);
        let name = data
            .get(start..start.saturating_add(length))
            .map(|bytes| {
                let wide: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&pair| u16::from_le_bytes(pair))
                    .collect();
                String::from_utf16_lossy(&wide)
            })
            .unwrap_or_default();
        let pid = u64_at(data, at + 80) as u32;
        if pid != 0 {
            let cut = name.len().saturating_sub(4);
            let name = match name.get(cut..) {
                Some(end) if end.eq_ignore_ascii_case(".exe") => name[..cut].to_string(),
                _ => name,
            };
            rows.push(Row {
                pid,
                name,
                memory: u64_at(data, at + 144),
                title: String::new(),
                path: String::new(),
                started: u64_at(data, at + 32),
            });
        }
        match u32_at(data, at) {
            0 => return rows,
            next => at += next as usize,
        }
    }
}

unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `found` is the map passed to EnumWindows below, alive for the call
    let titles = unsafe { &mut *(found.0 as *mut HashMap<u32, String>) };
    // SAFETY: the handle was just given to us by the enumeration
    let main = unsafe {
        IsWindowVisible(window).as_bool()
            && GetWindow(window, GW_OWNER).map_or(true, |owner| owner.is_invalid())
    };
    if main {
        let mut pid = 0;
        // SAFETY: valid out pointer
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        let title = crate::topmost::title(window);
        if !title.is_empty() {
            titles.entry(pid).or_insert(title);
        }
    }
    true.into()
}

/// All processes, ordered by name then PID.
pub fn list() -> Vec<Row> {
    let mut titles: HashMap<u32, String> = HashMap::new();
    let found = LPARAM(&mut titles as *mut _ as isize);
    // SAFETY: the callback only uses the map during this call
    drop(unsafe { EnumWindows(Some(collect), found) });
    let mut rows = table();
    for row in &mut rows {
        row.title = titles.remove(&row.pid).unwrap_or_default();
        if let Ok(process) = Process::open(row.pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            row.path = process.path();
        }
    }
    rows.sort_by_cached_key(|r| (r.name.to_lowercase(), r.pid));
    rows
}

/// Why `row` must not be ended, if it must not.
pub fn protected(row: &Row) -> Option<&'static str> {
    if row.pid <= 4 || CRITICAL.iter().any(|c| c.eq_ignore_ascii_case(&row.name)) {
        Some("这是系统进程，不能结束")
    } else if row.pid == std::process::id() {
        Some("这是 SeedToolBox 自己")
    } else {
        None
    }
}

/// Ends the process the user picked, unless its PID now belongs to another one.
pub fn kill(row: &Row) -> Result<(), String> {
    if let Some(why) = protected(row) {
        return Err(why.into());
    }
    let Row { pid, name, .. } = row;
    let gone = || format!("{name}（PID {pid}）已经退出，列表已刷新");
    let failed = |e: windows::core::Error| {
        // E_ACCESSDENIED
        if e.code().0 as u32 == 0x8007_0005 {
            "结束失败：拒绝访问，请以管理员身份运行".to_string()
        } else if e.code().0 as u32 == 0x8007_0057 {
            gone()
        } else {
            format!("结束失败：{}", e.message())
        }
    };
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
    let process = Process::open(*pid, access).map_err(failed)?;
    // The open handle keeps the PID from being reused between this check and the kill
    if process.started() != row.started {
        return Err(gone());
    }
    // SAFETY: the handle was opened with terminate and synchronize access
    unsafe {
        TerminateProcess(process.0, 1).map_err(failed)?;
        if WaitForSingleObject(process.0, 3000) != WAIT_OBJECT_0 {
            return Err(format!("{name}（PID {pid}）尚未退出"));
        }
    }
    Ok(())
}

pub fn csv(rows: &[&Row]) -> String {
    use crate::startup::csv_field;
    let mut text = String::from("\u{feff}名称,PID,内存,窗口标题,路径\r\n");
    for r in rows {
        let fields = [
            csv_field(&r.name),
            r.pid.to_string(),
            crate::hashview::size_text(r.memory),
            csv_field(&r.title),
            csv_field(&r.path),
        ];
        text.push_str(&fields.join(","));
        text.push_str("\r\n");
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_this_process_and_guards_it() {
        let rows = super::list();
        let me = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
        assert!(me.memory > 0 && me.started > 0);
        assert!(me.path.to_lowercase().ends_with(".exe"));
        assert!(me.matches(&me.pid.to_string()) && me.matches(&me.name));
        assert_eq!(super::protected(me), Some("这是 SeedToolBox 自己"));
    }

    #[test]
    fn ends_only_the_process_that_was_listed() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let rows = super::list();
        let mut row = rows.iter().find(|r| r.pid == child.id()).unwrap().clone();
        row.started += 1;
        assert!(super::kill(&row).unwrap_err().contains("已经退出"));
        assert!(child.try_wait().unwrap().is_none());
        row.started -= 1;
        super::kill(&row).unwrap();
        assert!(!child.wait().unwrap().success());
    }
}
