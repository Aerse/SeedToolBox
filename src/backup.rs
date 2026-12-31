//! Backup and restore of the Data folder, compatible with the C# version's zips.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context as _, bail};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeDelta};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::diag::{self, Cause};
use crate::{store, win};

const KEEP: usize = 7;
const CHECK: Duration = Duration::from_secs(5 * 60);
const SKIP: [&str; 3] = ["Logs", "Backups", "Clipboard"];
/// Large or disposable folders the daily backup leaves out as well.
const SKIP_DAILY: [&str; 7] = [
    "hosts-backup",
    "captures",
    "AiBackup",
    "PiAgent",
    "WebView2",
    "TerminalLogs",
    "env-backup",
];

fn backups() -> PathBuf {
    store::data_dir().join("Backups")
}

/// Backups and restores take turns.
pub fn busy() -> MutexGuard<'static, ()> {
    static BUSY: Mutex<()> = Mutex::new(());
    BUSY.lock().unwrap_or_else(|e| e.into_inner())
}

/// `yyyyMMdd_HHmmss`.
pub fn stamp() -> String {
    let digits: String = win::now().chars().filter(char::is_ascii_digit).collect();
    format!("{}_{}", &digits[..8], &digits[8..14])
}

fn files(root: &Path, dir: &Path, daily: bool, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let skipped = |list: &[&str]| list.iter().any(|s| name.eq_ignore_ascii_case(s));
        if (dir == root && skipped(&SKIP)) || (daily && skipped(&SKIP_DAILY)) {
            continue;
        }
        if path.is_dir() {
            files(root, &path, daily, out)?;
        } else if !name.ends_with(".tmp") && !name.ends_with(".bak") {
            out.push(path);
        }
    }
    Ok(())
}

pub fn write(data: &Path, zip_path: &Path, daily: bool) -> anyhow::Result<()> {
    let mut found = Vec::new();
    files(data, data, daily, &mut found)?;
    if let Some(dir) = zip_path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = zip_path.with_extension("tmp");
    let pack = || -> anyhow::Result<()> {
        let mut zip = ZipWriter::new(fs::File::create(&temp)?);
        for path in found {
            let name = path
                .strip_prefix(data)?
                .to_string_lossy()
                .replace('\\', "/");
            let large = fs::metadata(&path)?.len() >= u32::MAX as u64;
            zip.start_file(name, SimpleFileOptions::default().large_file(large))?;
            io::copy(&mut fs::File::open(&path)?, &mut zip)?;
        }
        zip.finish()?.sync_all()?;
        if !usable(&temp) {
            bail!("写出的备份打不开");
        }
        fs::rename(&temp, zip_path)?;
        Ok(())
    };
    let result = pack();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn create(zip_path: &Path) -> anyhow::Result<()> {
    let _busy = busy();
    write(&store::data_dir(), zip_path, false)
}

/// Where 立即备份 writes.
pub fn manual_path() -> PathBuf {
    backups().join(format!("手动备份_{}.zip", stamp()))
}

/// A zip that opens and holds something.
fn usable(path: &Path) -> bool {
    fs::File::open(path)
        .ok()
        .and_then(|file| ZipArchive::new(file).ok())
        .is_some_and(|zip| !zip.is_empty())
}

/// Only these are ever deleted by rotation: `自动备份_yyyyMMdd.zip`.
fn automatic(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("自动备份_"))
        .and_then(|n| n.strip_suffix(".zip"))
        .is_some_and(|date| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()))
}

fn automatic_backups(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && automatic(p))
        .collect();
    found.sort();
    Ok(found)
}

/// Makes the backup of `date` unless a usable one is there, keeping the latest seven.
fn daily(data: &Path, date: NaiveDate) -> anyhow::Result<()> {
    let _busy = busy();
    let has_data = fs::read_dir(data).is_ok_and(|dir| {
        dir.flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "json"))
    });
    let dir = data.join("Backups");
    let today = dir.join(format!("自动备份_{}.zip", date.format("%Y%m%d")));
    if !has_data || usable(&today) {
        return Ok(());
    }
    write(data, &today, true)?;
    // The new one stays even if the clock was set back since the others were made.
    let mut old = automatic_backups(&dir)?;
    old.retain(|p| *p != today);
    for path in old.iter().rev().skip(KEEP - 1) {
        fs::remove_file(path).context("旧备份删不掉")?;
    }
    Ok(())
}

/// What the settings page shows about the daily backup.
#[derive(Clone, Default)]
pub struct Status {
    /// When the newest usable automatic backup was made.
    pub last: Option<String>,
    pub error: Option<String>,
    pub retry: Option<String>,
}

static STATUS: LazyLock<Mutex<Status>> = LazyLock::new(Default::default);

pub fn status() -> Status {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn last(data: &Path) -> Option<String> {
    let found = automatic_backups(&data.join("Backups")).ok()?;
    let newest = found.iter().rev().find(|p| usable(p))?;
    let made: DateTime<Local> = fs::metadata(newest).ok()?.modified().ok()?.into();
    Some(made.format("%Y-%m-%d %H:%M").to_string())
}

/// 5, 10, 20, 40, then every 60 minutes.
fn delay(failures: u32) -> TimeDelta {
    TimeDelta::minutes((5i64 << (failures.clamp(1, 5) - 1)).min(60))
}

/// When to try again after a failure.
#[derive(Default)]
struct Schedule {
    failed: Option<(NaiveDateTime, u32)>,
}

impl Schedule {
    fn check(&mut self, data: &Path, now: NaiveDateTime, status: &mut Status) {
        // A clock set back must not put the retry off.
        if let Some((at, failures)) = self.failed
            && now >= at
            && now < at + delay(failures)
        {
            return;
        }
        match daily(data, now.date()) {
            Ok(()) => {
                self.failed = None;
                diag::ok("backup", "daily");
                status.error = None;
                status.retry = None;
            }
            Err(error) => {
                let failures = self.failed.map_or(1, |(_, n)| n.saturating_add(1));
                self.failed = Some((now, failures));
                diag::error("backup", "daily", Cause::of(&error));
                status.error = Some(format!("{error:#}"));
                status.retry = Some((now + delay(failures)).format("%H:%M").to_string());
            }
        }
        status.last = last(data);
    }
}

/// Looks for a day without a backup, at the start and then every few minutes, which also
/// covers passing midnight and waking from sleep.
pub fn run_daily() {
    std::thread::spawn(|| {
        let mut schedule = Schedule::default();
        loop {
            let mut now = status();
            schedule.check(&store::data_dir(), Local::now().naive_local(), &mut now);
            *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = now;
            std::thread::sleep(CHECK);
        }
    });
}

#[cfg(test)]
#[path = "backup_test.rs"]
mod tests;
