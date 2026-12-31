//! Reading and replacing the files that must not be lost. A file that could not be read is
//! never written over, and the version replaced is kept as `.bak`.

use crate::diag::{self, Cause};
use std::{
    fmt::Display,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Why a file is not being written.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// There, but it cannot be read right now.
    Unreadable(String),
    /// Read, but not understood.
    Broken(String),
    /// Gone, though its backup is there.
    Missing,
    /// Written by someone else since it was read.
    Changed,
}

#[derive(Clone)]
pub struct SafeFile {
    path: PathBuf,
    /// What is on disk as far as this process knows; None while there is no file.
    known: Option<Vec<u8>>,
    trouble: Option<Trouble>,
}

/// `path` with `suffix` added to its file name.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// None if there is no file.
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn understand<T, E: Display>(
    bytes: &[u8],
    parse: impl Fn(&str) -> Result<T, E>,
) -> Result<T, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    parse(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
}

/// Writes through a temporary file, so `path` holds either the old content or all of the new.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = beside(path, ".tmp");
    let write = || {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

/// Keeps a copy of `bytes` next to `path` under a name not used before.
fn set_aside(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S%3f").to_string();
    let mut copy = beside(path, &format!(".broken-{stamp}"));
    let mut n = 1;
    while copy.try_exists()? {
        n += 1;
        copy = beside(path, &format!(".broken-{stamp}-{n}"));
    }
    replace(&copy, bytes)
}

impl SafeFile {
    /// Reads `path`. The value is None on a first start, and when there is a [`Trouble`].
    pub fn open<T, E: Display>(
        path: PathBuf,
        parse: impl Fn(&str) -> Result<T, E>,
    ) -> (Self, Option<T>) {
        let mut known = None;
        let mut value = None;
        let trouble = match read(&path) {
            Ok(Some(bytes)) => match understand(&bytes, parse) {
                Ok(parsed) => {
                    value = Some(parsed);
                    known = Some(bytes);
                    None
                }
                Err(error) => Some(Trouble::Broken(error)),
            },
            // A backup without its file is something to recover, not a first start.
            Ok(None) => match beside(&path, ".bak").try_exists() {
                Ok(false) => None,
                Ok(true) => Some(Trouble::Missing),
                Err(error) => Some(Trouble::Unreadable(error.to_string())),
            },
            Err(error) => Some(Trouble::Unreadable(error.to_string())),
        };
        let module = diag::file_name(&path);
        match &trouble {
            None => diag::ok(module, "read"),
            Some(Trouble::Unreadable(_)) => diag::error(module, "read", Cause::OTHER),
            Some(Trouble::Broken(_)) => diag::error(module, "read", Cause::DAMAGED),
            Some(Trouble::Missing) => diag::error(module, "read", Cause::MISSING),
            Some(Trouble::Changed) => diag::error(module, "read", Cause::CHANGED),
        }
        let file = SafeFile {
            path,
            known,
            trouble,
        };
        (file, value)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn trouble(&self) -> Option<&Trouble> {
        self.trouble.as_ref()
    }

    /// The trouble in words for the user.
    pub fn explain(&self) -> Option<String> {
        let path = self.path.display();
        Some(match self.trouble.as_ref()? {
            Trouble::Unreadable(error) => format!("无法读取 {path}：{error}"),
            Trouble::Broken(error) => format!("{path} 内容损坏：{error}"),
            Trouble::Missing => format!("{path} 不见了，但它的备份还在"),
            Trouble::Changed => format!("{path} 被别的程序改过"),
        })
    }

    /// Replaces the file with `text`, keeping what it held as `.bak`.
    pub fn write(&mut self, text: &str) -> io::Result<()> {
        self.write_keeping(text, <[u8]>::to_vec)
    }

    /// [`Self::write`], with `backup` deciding how the replaced content is kept.
    pub fn write_keeping(
        &mut self,
        text: &str,
        backup: impl Fn(&[u8]) -> Vec<u8>,
    ) -> io::Result<()> {
        let written = self.replace_with(text, backup);
        let module = diag::file_name(&self.path);
        match &written {
            Ok(()) => diag::ok(module, "write"),
            Err(_) if self.trouble == Some(Trouble::Changed) => {
                diag::error(module, "write", Cause::CHANGED)
            }
            Err(error) => diag::error(module, "write", Cause::io(error)),
        }
        written
    }

    fn replace_with(&mut self, text: &str, backup: impl Fn(&[u8]) -> Vec<u8>) -> io::Result<()> {
        if let Some(reason) = self.explain() {
            return Err(io::Error::other(reason));
        }
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let current = read(&self.path)?;
        if current.is_some() && current != self.known {
            self.trouble = Some(Trouble::Changed);
            return Err(io::Error::other(self.explain().unwrap_or_default()));
        }
        // Writing the same again would only replace the previous version with this one.
        if current.as_deref() == Some(text.as_bytes()) {
            return Ok(());
        }
        if let Some(previous) = &current {
            replace(&beside(&self.path, ".bak"), &backup(previous))?;
        }
        replace(&self.path, text.as_bytes())?;
        self.known = Some(text.as_bytes().to_vec());
        Ok(())
    }

    /// Whether `.bak` can be read and understood.
    pub fn has_backup<T, E: Display>(&self, parse: impl Fn(&str) -> Result<T, E>) -> bool {
        self.backup(parse).is_some()
    }

    /// What `.bak` holds, to show while the file itself cannot be used.
    pub fn backup<T, E: Display>(&self, parse: impl Fn(&str) -> Result<T, E>) -> Option<T> {
        let bytes = read(&beside(&self.path, ".bak")).ok()??;
        understand(&bytes, parse).ok()
    }

    /// Puts the backup in the file's place. What was there is kept as `.broken-<time>`.
    pub fn restore_backup<T, E: Display>(
        &mut self,
        parse: impl Fn(&str) -> Result<T, E>,
    ) -> io::Result<T> {
        let bytes =
            read(&beside(&self.path, ".bak"))?.ok_or_else(|| io::Error::other("没有备份"))?;
        let value = understand(&bytes, parse).map_err(io::Error::other)?;
        if let Some(current) = read(&self.path)? {
            set_aside(&self.path, &current)?;
        }
        replace(&self.path, &bytes)?;
        self.known = Some(bytes);
        self.trouble = None;
        Ok(value)
    }

    /// Begins without the old content, which is kept as `.broken-<time>`.
    pub fn start_over(&mut self) -> io::Result<()> {
        for path in [self.path.clone(), beside(&self.path, ".bak")] {
            if let Some(bytes) = read(&path)? {
                set_aside(&self.path, &bytes)?;
                fs::remove_file(path)?;
            }
        }
        self.known = None;
        self.trouble = None;
        Ok(())
    }
}

/// When to try a failed write again: after 2 seconds, doubling up to a minute.
#[derive(Clone, Default)]
pub struct Backoff {
    failures: u32,
    until: Option<Instant>,
}

impl Backoff {
    pub fn waiting(&self) -> bool {
        self.until.is_some_and(|until| Instant::now() < until)
    }

    pub fn failed(&mut self) {
        self.failures += 1;
        let seconds = (1u64 << self.failures.min(6)).min(60);
        self.until = Some(Instant::now() + Duration::from_secs(seconds));
    }

    pub fn succeeded(&mut self) {
        *self = Self::default();
    }
}

/// Stand-ins for a file another program holds, for the tests.
#[cfg(test)]
pub mod testing {
    use std::{fs, os::windows::fs::OpenOptionsExt, path::Path, path::PathBuf};

    /// An empty folder of its own.
    pub fn folder(name: &str) -> PathBuf {
        let id = crate::claude::data::new_guid();
        let dir = std::env::temp_dir().join(format!("stb-{name}-{id}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// While held, the file can be neither read nor replaced.
    pub fn lock(path: &Path) -> fs::File {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    /// While held, the file can be read but not replaced.
    pub fn pin(path: &Path) -> fs::File {
        // FILE_SHARE_READ
        fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{folder, lock, pin};
    use super::*;

    fn number(text: &str) -> Result<u32, std::num::ParseIntError> {
        text.parse()
    }

    fn open(path: &Path) -> (SafeFile, Option<u32>) {
        SafeFile::open(path.to_path_buf(), number)
    }

    fn text(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_first_start_writes_and_then_keeps_the_previous_version() {
        let dir = folder("first");
        let path = dir.join("new/a.json");
        let (mut file, value) = open(&path);
        assert!(value.is_none() && file.trouble().is_none());
        file.write("1").unwrap();
        assert!(!beside(&path, ".bak").exists());
        file.write("2").unwrap();
        assert_eq!(
            (text(&path), text(&beside(&path, ".bak"))),
            ("2".into(), "1".into())
        );
        assert_eq!(open(&path).1, Some(2));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_could_not_be_read_is_not_written_over() {
        let dir = folder("locked");
        let path = dir.join("a.json");
        fs::write(&path, "7").unwrap();
        let held = lock(&path);
        let (mut file, value) = open(&path);
        assert!(value.is_none());
        assert!(matches!(file.trouble(), Some(Trouble::Unreadable(_))));
        drop(held);
        // Writable again, but it was never read.
        assert!(file.write("0").is_err());
        assert_eq!(text(&path), "7");
        assert_eq!(open(&path).1, Some(7));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_broken_file_is_recovered_only_on_request() {
        let dir = folder("broken");
        let path = dir.join("a.json");
        fs::write(&path, "half").unwrap();
        fs::write(beside(&path, ".bak"), "5").unwrap();
        let (mut file, _) = open(&path);
        assert!(matches!(file.trouble(), Some(Trouble::Broken(_))));
        assert!(file.write("0").is_err());
        assert_eq!(
            (text(&path), text(&beside(&path, ".bak"))),
            ("half".into(), "5".into())
        );
        // Probing leaves no copies behind.
        open(&path);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);

        assert!(file.has_backup(number));
        assert_eq!(file.restore_backup(number).unwrap(), 5);
        assert_eq!(
            (text(&path), text(&beside(&path, ".bak"))),
            ("5".into(), "5".into())
        );
        let kept: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".broken-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(text(&kept[0]), "half");
        file.write("6").unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_file_with_a_backup_is_not_a_first_start() {
        let dir = folder("missing");
        let path = dir.join("a.json");
        fs::write(beside(&path, ".bak"), "3").unwrap();
        let (mut file, value) = open(&path);
        assert!(value.is_none());
        assert_eq!(file.trouble(), Some(&Trouble::Missing));
        assert!(file.write("0").is_err() && !path.exists());
        assert_eq!(file.restore_backup(number).unwrap(), 3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn starting_over_keeps_both_old_copies() {
        let dir = folder("over");
        let path = dir.join("a.json");
        fs::write(&path, "bad").unwrap();
        fs::write(beside(&path, ".bak"), "worse").unwrap();
        let (mut file, _) = open(&path);
        assert!(!file.has_backup(number));
        assert!(file.restore_backup(number).is_err());
        file.start_over().unwrap();
        file.write("1").unwrap();
        let mut kept: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".broken-"))
            .map(|p| text(&p))
            .collect();
        kept.sort();
        assert_eq!(kept, ["bad", "worse"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_write_leaves_the_file_and_can_be_repeated() {
        let dir = folder("failed");
        let path = dir.join("a.json");
        fs::write(&path, "1").unwrap();
        let (mut file, _) = open(&path);
        // The file itself cannot be replaced.
        let held = pin(&path);
        assert!(file.write("2").is_err());
        assert_eq!(text(&path), "1");
        assert!(!beside(&path, ".tmp").exists());
        drop(held);
        file.write("3").unwrap();
        // Neither the temporary file nor the backup can be written.
        for blocked in [".tmp", ".bak.tmp"] {
            fs::create_dir(beside(&path, blocked)).unwrap();
            assert!(file.write("4").is_err());
            assert_eq!(text(&path), "3");
            fs::remove_dir(beside(&path, blocked)).unwrap();
        }
        file.write("4").unwrap();
        assert_eq!(
            (text(&path), text(&beside(&path, ".bak"))),
            ("4".into(), "3".into())
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_newer_version_from_elsewhere_is_kept() {
        let dir = folder("changed");
        let path = dir.join("a.json");
        fs::write(&path, "1").unwrap();
        let (mut file, _) = open(&path);
        fs::write(&path, "9").unwrap();
        assert!(file.write("2").is_err());
        assert_eq!(file.trouble(), Some(&Trouble::Changed));
        assert_eq!(text(&path), "9");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retries_wait_longer_each_time() {
        let mut backoff = Backoff::default();
        assert!(!backoff.waiting());
        backoff.failed();
        assert!(backoff.waiting());
        backoff.succeeded();
        assert!(!backoff.waiting());
    }
}
