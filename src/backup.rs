//! Backup and restore of the Data folder, compatible with the C# version's zips.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{store, win};

const KEEP: usize = 7;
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

fn pending() -> PathBuf {
    backups().join("pending-restore")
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

fn write(data: &Path, zip_path: &Path, daily: bool) -> anyhow::Result<()> {
    let mut found = Vec::new();
    files(data, data, daily, &mut found)?;
    if let Some(dir) = zip_path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = zip_path.with_extension("tmp");
    let mut zip = ZipWriter::new(fs::File::create(&temp)?);
    for path in found {
        let name = path
            .strip_prefix(data)?
            .to_string_lossy()
            .replace('\\', "/");
        zip.start_file(name, SimpleFileOptions::default())?;
        io::copy(&mut fs::File::open(&path)?, &mut zip)?;
    }
    zip.finish()?;
    fs::rename(temp, zip_path)?;
    Ok(())
}

pub fn create(zip_path: &Path) -> anyhow::Result<()> {
    write(&store::data_dir(), zip_path, false)
}

/// One `自动备份_yyyyMMdd.zip` per day, keeping the latest seven.
pub fn daily() -> anyhow::Result<()> {
    let data = store::data_dir();
    let today = backups().join(format!("自动备份_{}.zip", &stamp()[..8]));
    if !data.join("launcher.json").exists() || today.exists() {
        return Ok(());
    }
    write(&data, &today, true)?;
    let mut old: Vec<PathBuf> = fs::read_dir(backups())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("自动备份_") && name.ends_with(".zip")
        })
        .collect();
    old.sort();
    for path in old.iter().rev().skip(KEEP) {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn unpack(zip_path: &Path, to: &Path) -> anyhow::Result<()> {
    let mut zip = ZipArchive::new(fs::File::open(zip_path)?)?;
    let names: Vec<String> = zip
        .file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .collect();
    if !names.iter().any(|n| n.to_lowercase().ends_with(".json")) {
        bail!("这不是 SeedToolBox 的备份文件");
    }
    for index in 0..zip.len() {
        let mut file = zip.by_index(index)?;
        let relative = file
            .enclosed_name()
            .context("备份里有越界路径，已拒绝恢复")?;
        let target = to.join(relative);
        if file.is_dir() {
            fs::create_dir_all(target)?;
            continue;
        }
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        io::copy(&mut file, &mut fs::File::create(target)?)?;
    }
    Ok(())
}

/// Saves the current data aside and unpacks the backup; it is applied at the next start.
pub fn stage_restore(zip_path: &Path) -> anyhow::Result<()> {
    create(&backups().join(format!("恢复前_{}.zip", stamp())))?;
    let temp = backups().join("pending-restore.tmp");
    let _ = fs::remove_dir_all(&temp);
    if let Err(error) = unpack(zip_path, &temp) {
        let _ = fs::remove_dir_all(&temp);
        return Err(error);
    }
    let _ = fs::remove_dir_all(pending());
    fs::rename(temp, pending())?;
    Ok(())
}

fn copy_over(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_over(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
            let mut bak = target.into_os_string();
            bak.push(".bak");
            let _ = fs::remove_file(bak);
        }
    }
    Ok(())
}

/// Call before anything reads the data folder.
pub fn apply_pending() {
    if pending().is_dir() && copy_over(&pending(), &store::data_dir()).is_ok() {
        let _ = fs::remove_dir_all(pending());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn zip_round_trip_skips_backups() {
        let root = std::env::temp_dir().join(format!("seedtoolbox-test-{}", std::process::id()));
        let (data, out) = (root.join("data"), root.join("out"));
        std::fs::create_dir_all(data.join("Backups")).unwrap();
        std::fs::write(data.join("launcher.json"), "{}").unwrap();
        std::fs::write(data.join("Backups/old.zip"), "x").unwrap();
        super::write(&data, &root.join("b.zip"), false).unwrap();
        super::unpack(&root.join("b.zip"), &out).unwrap();
        assert!(out.join("launcher.json").exists());
        assert!(!out.join("Backups").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
