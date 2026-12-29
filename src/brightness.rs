//! Monitor brightness: a laptop panel through WMI, an external monitor through DDC/CI.
//! DDC/CI calls can take a second or more, so call these off the UI thread.

use std::os::windows::process::CommandExt;
use std::sync::Mutex;

use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitor, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
};
use windows::Win32::Foundation::{HANDLE, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::BOOL;

#[derive(Clone)]
enum Target {
    Panel,
    Ddc { handle: usize, min: u32, max: u32 },
}

#[derive(Clone)]
pub struct Display {
    pub name: String,
    pub brightness: u32,
    target: Target,
}

static DISPLAYS: Mutex<Vec<Display>> = Mutex::new(Vec::new());

fn lock() -> std::sync::MutexGuard<'static, Vec<Display>> {
    DISPLAYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lists the screens again.
pub fn refresh() -> Vec<Display> {
    let mut list = lock();
    for display in list.drain(..) {
        if let Target::Ddc { handle, .. } = display.target {
            // SAFETY: the handle came from GetPhysicalMonitorsFromHMONITOR and is dropped here.
            let _ = unsafe { DestroyPhysicalMonitor(HANDLE(handle as _)) };
        }
    }
    list.extend(panel());
    list.extend(ddc());
    list.clone()
}

/// The list made last time, or a fresh one.
fn displays() -> Vec<Display> {
    let cached = lock().clone();
    if cached.is_empty() { refresh() } else { cached }
}

fn powershell(script: &str) -> Option<String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new(crate::elevate::system32(
        "WindowsPowerShell\\v1.0\\powershell.exe",
    ))
    .args(["-NoProfile", "-NonInteractive", "-Command", script])
    .creation_flags(CREATE_NO_WINDOW)
    .output()
    .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn panel() -> Option<Display> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: a valid out structure. Flag 128 means no battery: a desktop has no built-in panel.
    if unsafe { GetSystemPowerStatus(&mut power) }.is_err() || power.BatteryFlag == 128 {
        return None;
    }
    let level = powershell(
        "(Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction Stop \
         | Select-Object -First 1).CurrentBrightness",
    )?;
    Some(Display {
        name: "内置屏幕".into(),
        brightness: level.parse().ok()?,
        target: Target::Panel,
    })
}

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the Vec passed to EnumDisplayMonitors below, alive during the call.
    unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(monitor) };
    true.into()
}

fn ddc() -> Vec<Display> {
    let mut monitors: Vec<HMONITOR> = Vec::new();
    let mut list = Vec::new();
    // SAFETY: the callback only pushes into `monitors`; buffers have the counts the system gave.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        );
        for (index, monitor) in monitors.into_iter().enumerate() {
            let mut count = 0;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count).is_err() || count == 0 {
                continue;
            }
            let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
            if GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical).is_err() {
                continue;
            }
            for p in physical {
                let handle = p.hPhysicalMonitor;
                let (mut min, mut current, mut max) = (0, 0, 0);
                if GetMonitorBrightness(handle, &mut min, &mut current, &mut max) == 0 || max <= min
                {
                    let _ = DestroyPhysicalMonitor(handle); // no DDC/CI
                    continue;
                }
                let raw = p.szPhysicalMonitorDescription;
                let end = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
                let text = String::from_utf16_lossy(&raw[..end]);
                let number = index + 1;
                list.push(Display {
                    name: if text.trim().is_empty() || text.contains("Generic") {
                        format!("显示器 {number}")
                    } else {
                        format!("显示器 {number}（{text}）")
                    },
                    brightness: percent(current, min, max),
                    target: Target::Ddc {
                        handle: handle.0 as usize,
                        min,
                        max,
                    },
                });
            }
        }
    }
    list
}

fn percent(raw: u32, min: u32, max: u32) -> u32 {
    (100. * raw.saturating_sub(min) as f64 / (max - min) as f64).round() as u32
}

fn raw(percent: u32, min: u32, max: u32) -> u32 {
    min + ((max - min) as f64 * percent.min(100) as f64 / 100.).round() as u32
}

/// Sets 0–100 on the screen of that name; false when the monitor didn't take it.
pub fn set(name: &str, level: u32) -> bool {
    let level = level.min(100);
    let mut list = lock();
    let Some(display) = list.iter_mut().find(|d| d.name == name) else {
        return false;
    };
    let done = match display.target {
        Target::Panel => powershell(&format!(
            "Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightnessMethods \
             -ErrorAction Stop | Invoke-CimMethod -MethodName WmiSetBrightness \
             -Arguments @{{Timeout=1;Brightness={level}}} | Out-Null"
        ))
        .is_some(),
        // SAFETY: a handle kept in the list, which is locked here.
        Target::Ddc { handle, min, max } => unsafe {
            SetMonitorBrightness(HANDLE(handle as _), raw(level, min, max)) != 0
        },
    };
    if done {
        display.brightness = level;
    }
    done
}

/// Moves every screen by `delta`; returns the new level of the first one, or None when none can be set.
pub fn change(delta: i32) -> Option<u32> {
    let step = |d: &Display| (d.brightness as i32 + delta).clamp(0, 100) as u32;
    let mut first = None;
    let mut done = Vec::new();
    let mut failed = false;
    for display in displays() {
        let level = step(&display);
        if set(&display.name, level) {
            first.get_or_insert(level);
            done.push(display.name);
        } else {
            failed = true;
        }
    }
    if failed {
        // A screen went away or came back: list them again and retry the rest.
        for display in refresh().iter().filter(|d| !done.contains(&d.name)) {
            let level = step(display);
            if set(&display.name, level) {
                first.get_or_insert(level);
            }
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::{percent, raw};

    #[test]
    fn scales_between_the_monitor_range() {
        assert_eq!(percent(60, 20, 100), 50);
        assert_eq!(raw(50, 20, 100), 60);
        assert_eq!(raw(150, 0, 80), 80);
        assert_eq!(percent(0, 20, 100), 0);
    }
}
