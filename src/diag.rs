//! What went wrong, for the user to look at and hand on. Only fixed words go in: no error
//! texts, paths, file contents or anything typed, so nothing in here is private.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write as _},
    panic::Location,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, TryLockError},
};

/// A log file is turned over at this size; [`OLD`] earlier ones are kept.
const LIMIT: u64 = 256 * 1024;
const OLD: usize = 2;

/// The settings files whose health is reported.
const FILES: [&str; 16] = [
    "launcher",
    "state",
    "workbench",
    "api",
    "notes",
    "reminders",
    "services",
    "ssh",
    "sync",
    "screenshot",
    "clipboard",
    "terminal",
    "monitor",
    "proxy",
    "pages",
    "recent-tools",
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cause {
    kind: &'static str,
    code: Option<i32>,
}

impl Cause {
    pub const DAMAGED: Cause = Cause::named("damaged");
    pub const MISSING: Cause = Cause::named("missing");
    pub const CHANGED: Cause = Cause::named("changed-outside");
    pub const OTHER: Cause = Cause::named("failed");

    const fn named(kind: &'static str) -> Self {
        Self { kind, code: None }
    }

    pub fn io(error: &io::Error) -> Self {
        use io::ErrorKind::*;
        let code = error.raw_os_error();
        let kind = match (code, error.kind()) {
            // Sharing and lock violations.
            (Some(32 | 33), _) => "in-use",
            (_, NotFound) => "not-found",
            (_, PermissionDenied) => "denied",
            (_, StorageFull) => "disk-full",
            (_, InvalidData) => "damaged",
            _ => "io",
        };
        Self { kind, code }
    }

    pub fn of(error: &anyhow::Error) -> Self {
        error
            .chain()
            .find_map(|e| e.downcast_ref::<io::Error>())
            .map_or(Self::OTHER, Self::io)
    }
}

/// The settings file `path` is, if it is one of ours.
pub fn file_name(path: &Path) -> &'static str {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    FILES.iter().find(|f| **f == stem).map_or("file", |f| f)
}

pub fn version() -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), env!("STB_COMMIT"))
}

struct Failing {
    cause: Cause,
    count: u64,
    last: String,
}

/// One process's log: the toolbox and the workbench each have their own.
struct Log {
    folder: PathBuf,
    name: &'static str,
    /// What is still failing, by module and operation.
    failing: BTreeMap<(&'static str, &'static str), Failing>,
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

impl Log {
    fn new(data: &Path, name: &'static str) -> Self {
        Self {
            folder: data.join("Logs"),
            name,
            failing: BTreeMap::new(),
        }
    }

    fn path(&self, age: usize) -> PathBuf {
        match age {
            0 => self.folder.join(format!("{}.log", self.name)),
            _ => self.folder.join(format!("{}.{age}.log", self.name)),
        }
    }

    /// A log that cannot be written is given up on quietly.
    fn write(&self, rest: &str) {
        let line = format!("{} v{} {rest}\n", now(), version());
        let path = self.path(0);
        if fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > LIMIT) {
            for age in (0..OLD).rev() {
                let _ = fs::rename(self.path(age), self.path(age + 1));
            }
        }
        let _ = fs::create_dir_all(&self.folder);
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// The same trouble again is only counted, and written at 10, 100, 1000 times.
    fn error(
        &mut self,
        module: &'static str,
        operation: &'static str,
        cause: Cause,
        at: &Location,
    ) {
        let entry = self.failing.entry((module, operation)).or_insert(Failing {
            cause,
            count: 0,
            last: String::new(),
        });
        let changed = entry.cause != cause;
        entry.cause = cause;
        entry.count += 1;
        entry.last = now();
        let count = entry.count;
        let tenfold = (1..10).any(|n| 10u64.pow(n) == count);
        if count != 1 && !changed && !tenfold {
            return;
        }
        let code = cause.code.map_or(String::new(), |c| format!(" code={c}"));
        // The file name only: the path of a dependency would name the user folder.
        let file = at.file().rsplit(['/', '\\']).next().unwrap_or("");
        let line = at.line();
        self.write(&format!(
            "error {module} {operation} {}{code} at={file}:{line} count={count}",
            cause.kind
        ));
    }

    fn ok(&mut self, module: &'static str, operation: &'static str) {
        if let Some(failing) = self.failing.remove(&(module, operation)) {
            let count = failing.count;
            self.write(&format!("recovered {module} {operation} count={count}"));
        }
    }

    fn failing(&self) -> Vec<String> {
        self.failing
            .iter()
            .map(|((module, operation), f)| {
                format!(
                    "{module} {operation} {}，{} 次，最后一次 {}",
                    f.cause.kind, f.count, f.last
                )
            })
            .collect()
    }
}

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();

/// Until this is called, as in tests, nothing is recorded.
pub fn init(data: &Path, name: &'static str) {
    let log = Log::new(data, name);
    log.write("info app start");
    let _ = LOG.set(Mutex::new(log));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Never the message: it can hold anything. A held lock is not waited for.
        if let (Some(log), Some(at)) = (LOG.get(), info.location()) {
            let mut log = match log.try_lock() {
                Ok(log) => log,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return previous(info),
            };
            log.error("app", "panic", Cause::OTHER, at);
        }
        previous(info);
    }));
}

fn with(act: impl FnOnce(&mut Log)) {
    if let Some(log) = LOG.get() {
        act(&mut log.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

#[track_caller]
pub fn error(module: &'static str, operation: &'static str, cause: Cause) {
    let at = Location::caller();
    with(|log| log.error(module, operation, cause, at));
}

pub fn ok(module: &'static str, operation: &'static str) {
    with(|log| log.ok(module, operation));
}

/// What this process is still failing at.
pub fn failing() -> Vec<String> {
    let mut found = Vec::new();
    with(|log| found = log.failing());
    found
}

fn health(path: &Path) -> Option<&'static str> {
    let backup = path.with_extension("json.bak").exists();
    Some(match fs::read(path) {
        Ok(bytes) => {
            let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            match serde_json::from_slice::<serde::de::IgnoredAny>(text) {
                Ok(_) => "正常",
                Err(_) if backup => "损坏（有备份）",
                Err(_) => "损坏",
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !backup {
                return None;
            }
            "不见了（有备份）"
        }
        Err(_) => "读不出",
    })
}

fn size_of(folder: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size_of(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// Everything that would be saved by 导出. Reads the disk, so call it off the UI thread.
pub fn report(data: &Path, last_backup: Option<&str>, failing: &[String]) -> String {
    let mb = |bytes: u64| format!("{:.1} MB", bytes as f64 / 1048576.);
    let mut out = format!(
        "SeedToolBox 诊断报告\n生成时间：{}\n版本：{}\n最近一次自动备份：{}\n",
        now(),
        version(),
        last_backup.unwrap_or("无")
    );
    let own = std::process::id();
    if let Some((memory, threads)) = crate::win::process_usage(own) {
        out += &format!("本进程：内存 {}，线程 {threads}\n", mb(memory));
    }
    out += &format!("数据目录大小：{}\n", mb(size_of(data)));
    out += "\n配置文件：\n";
    for name in FILES {
        if let Some(state) = health(&data.join(format!("{name}.json"))) {
            out += &format!("  {name}.json {state}\n");
        }
    }
    out += "\n本次运行中仍未恢复的问题：\n";
    if failing.is_empty() {
        out += "  无\n";
    }
    for line in failing {
        out += &format!("  {line}\n");
    }
    for name in ["app", "workbench"] {
        let text = fs::read_to_string(data.join("Logs").join(format!("{name}.log")));
        let Ok(text) = text else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        out += &format!("\n{name}.log（最后 100 行）：\n");
        for line in &lines[lines.len().saturating_sub(100)..] {
            out += &format!("  {line}\n");
        }
    }
    out
}

#[cfg(test)]
#[path = "diag_test.rs"]
mod tests;
