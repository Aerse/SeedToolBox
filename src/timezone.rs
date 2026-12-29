//! Windows system time zones, including their daylight saving history.

use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, GetDynamicTimeZoneInformation,
    SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTimeEx,
};
use windows::core::{HSTRING, w};

#[derive(Clone)]
pub struct Zone {
    pub name: String,
    info: DYNAMIC_TIME_ZONE_INFORMATION,
}

fn key(info: &DYNAMIC_TIME_ZONE_INFORMATION) -> String {
    let end = info.TimeZoneKeyName.iter().position(|c| *c == 0);
    String::from_utf16_lossy(&info.TimeZoneKeyName[..end.unwrap_or(info.TimeZoneKeyName.len())])
}

/// "(UTC+08:00) 北京…" as Windows shows it, or the key name.
fn display(key: &str) -> String {
    let path = HSTRING::from(format!(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Time Zones\{key}"
    ));
    let mut buffer = [0u16; 256];
    let mut size = 512u32;
    // SAFETY: the buffer and its byte size describe the same array.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &path,
            w!("Display"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result.is_err() || size < 2 {
        return key.to_string();
    }
    String::from_utf16_lossy(&buffer[..size as usize / 2 - 1])
}

/// All zones ordered by offset, and the index of the current one.
pub fn zones() -> (Vec<Zone>, usize) {
    let mut zones = Vec::new();
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `info` is a valid out pointer; a non-zero result ends the list.
    for index in 0.. {
        if unsafe { EnumDynamicTimeZoneInformation(index, &mut info) } != 0 {
            break;
        }
        zones.push(Zone {
            name: display(&key(&info)),
            info,
        });
    }
    // Bias is minutes west of UTC.
    zones.sort_by_key(|z| (-z.info.Bias, z.name.clone()));
    let mut current = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `current` is a valid out pointer.
    unsafe { GetDynamicTimeZoneInformation(&mut current) };
    let selected = zones.iter().position(|z| key(&z.info) == key(&current));
    (zones, selected.unwrap_or(0))
}

fn to_system(t: NaiveDateTime) -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: t.year() as u16,
        wMonth: t.month() as u16,
        wDayOfWeek: 0,
        wDay: t.day() as u16,
        wHour: t.hour() as u16,
        wMinute: t.minute() as u16,
        wSecond: t.second() as u16,
        wMilliseconds: 0,
    }
}

fn from_system(t: SYSTEMTIME) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(t.wYear.into(), t.wMonth.into(), t.wDay.into())?.and_hms_opt(
        t.wHour.into(),
        t.wMinute.into(),
        t.wSecond.into(),
    )
}

impl Zone {
    /// Seconds east of UTC at a UTC instant; outside Windows' 1601+ range the base offset.
    pub fn offset_at_utc(&self, utc: NaiveDateTime) -> i32 {
        let mut local = SYSTEMTIME::default();
        // SAFETY: all pointers refer to live values.
        let ok = unsafe {
            SystemTimeToTzSpecificLocalTimeEx(Some(&self.info), &to_system(utc), &mut local)
        };
        match (ok, from_system(local)) {
            (Ok(()), Some(local)) => {
                (local - utc.with_nanosecond(0).unwrap_or(utc)).num_seconds() as i32
            }
            _ => -self.info.Bias * 60,
        }
    }

    /// Seconds east of UTC for a wall clock time in this zone.
    pub fn offset_at_local(&self, local: NaiveDateTime) -> i32 {
        let mut utc = SYSTEMTIME::default();
        // SAFETY: all pointers refer to live values.
        let ok = unsafe {
            TzSpecificLocalTimeToSystemTimeEx(Some(&self.info), &to_system(local), &mut utc)
        };
        match (ok, from_system(utc)) {
            (Ok(()), Some(utc)) => {
                (local.with_nanosecond(0).unwrap_or(local) - utc).num_seconds() as i32
            }
            _ => -self.info.Bias * 60,
        }
    }
}
