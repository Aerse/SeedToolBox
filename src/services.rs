//! Local dev services (Data\services.json): starting, stopping and their output.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::diag;
use crate::recovery::Recover;
use crate::store::{Kept, data_dir, write_json};

const NO_WINDOW: u32 = 0x0800_0000;
const MAX_LINES: usize = 3000;

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "PascalCase", default)]
pub struct Service {
    pub name: String,
    /// Run by cmd.exe, so npm, python, dotnet run and batch files all work.
    pub command: String,
    pub folder: String,
    pub port: u16,
    pub url: String,
    pub auto_start: bool,
    /// Ties an entry to its run while the program is open.
    #[serde(skip)]
    pub id: u64,
}

impl Service {
    /// What "打开网址" opens.
    pub fn address(&self) -> Option<String> {
        if !self.url.is_empty() {
            Some(self.url.clone())
        } else {
            (self.port > 0).then(|| format!("http://localhost:{}", self.port))
        }
    }
}

/// A service started from here.
pub struct Run {
    pid: u32,
    pub started: Instant,
    running: AtomicBool,
    lines: Mutex<VecDeque<String>>,
    /// Bumped on every change of `lines`.
    revision: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Run {
    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn lines(&self) -> Vec<String> {
        lock(&self.lines).iter().cloned().collect()
    }

    pub fn clear(&self) {
        lock(&self.lines).clear();
        self.revision.fetch_add(1, Ordering::Release);
    }

    fn add(&self, line: String) {
        let mut lines = lock(&self.lines);
        lines.push_back(line);
        if lines.len() > MAX_LINES {
            lines.pop_front();
        }
        self.revision.fetch_add(1, Ordering::Release);
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
struct List {
    kept: Kept,
    items: Vec<Service>,
}

impl List {
    fn open(path: PathBuf) -> Self {
        let (kept, mut items): (Kept, Vec<Service>) = Kept::open(path);
        for item in &mut items {
            item.id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        }
        List { kept, items }
    }

    /// The list changes only once it is on disk.
    fn replace(&mut self, items: Vec<Service>) -> Result<(), String> {
        write_json(&mut self.kept.file, &items).map_err(|e| format!("保存失败：{e}"))?;
        self.items = items;
        Ok(())
    }

    fn put(&mut self, mut service: Service) -> Result<u64, String> {
        if service.id == 0 {
            service.id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        }
        let id = service.id;
        let mut items = self.items.clone();
        match items.iter_mut().find(|s| s.id == id) {
            Some(old) => *old = service,
            None => items.push(service),
        }
        self.replace(items)?;
        Ok(id)
    }

    fn remove(&mut self, id: u64) -> Result<(), String> {
        let mut items = self.items.clone();
        items.retain(|s| s.id != id);
        self.replace(items)
    }

    fn recover(&mut self, way: Recover) -> Result<(), String> {
        let mut items: Vec<Service> = self.kept.recover(way, &self.items)?;
        // Keep the ids, so that what is running stays attached to its entry.
        let mut old = self.items.clone();
        for item in &mut items {
            let same = old.iter().position(|o| {
                (&o.name, &o.command, &o.folder) == (&item.name, &item.command, &item.folder)
            });
            item.id = match same {
                Some(at) => old.remove(at).id,
                None => NEXT_ID.fetch_add(1, Ordering::Relaxed),
            };
        }
        self.items = items;
        Ok(())
    }

    /// Nothing starts on the word of a list that could not be read.
    fn auto(&self) -> Vec<Service> {
        if self.kept.locked() {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|s| s.auto_start)
            .cloned()
            .collect()
    }
}

static ITEMS: LazyLock<Mutex<List>> =
    LazyLock::new(|| Mutex::new(List::open(data_dir().join("services.json"))));
static RUNS: LazyLock<Mutex<HashMap<u64, Arc<Run>>>> = LazyLock::new(Default::default);

pub fn items() -> Vec<Service> {
    lock(&ITEMS).items.clone()
}

/// How the list's file is doing.
pub fn kept() -> Kept {
    lock(&ITEMS).kept.clone()
}

pub fn recover(way: Recover) -> Result<(), String> {
    lock(&ITEMS).recover(way)
}

/// Adds `service` (id 0) or replaces the one with its id; returns the id.
pub fn put(service: Service) -> Result<u64, String> {
    lock(&ITEMS).put(service)
}

pub fn remove(id: u64) -> Result<(), String> {
    stop(id)?;
    lock(&ITEMS).remove(id)?;
    lock(&RUNS).remove(&id);
    Ok(())
}

pub fn run(id: u64) -> Option<Arc<Run>> {
    lock(&RUNS).get(&id).cloned()
}

pub fn is_running(id: u64) -> bool {
    run(id).is_some_and(|r| r.running())
}

/// Drops the colour and cursor sequences some tools print anyway.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// UTF-8 from dev tools, GBK from Windows' own commands.
fn decode(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => encoding_rs::GBK.decode(bytes).0,
    }
}

fn follow(pipe: impl Read + Send + 'static, run: Arc<Run>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        loop {
            line.clear();
            // A progress bar may never end its line, so one line is capped
            match (&mut reader).take(16384).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => run.add(strip_ansi(decode(&line).trim_end())),
            }
        }
    });
}

pub fn start(service: &Service) -> Result<(), String> {
    let mut runs = lock(&RUNS);
    if runs.get(&service.id).is_some_and(|r| r.running()) {
        return Ok(());
    }
    let folder = if service.folder.is_empty() {
        std::env::var("USERPROFILE").unwrap_or_default()
    } else {
        crate::win::expand(&service.folder)
    };
    if !std::path::Path::new(&folder).is_dir() {
        return Err(format!("文件夹不存在：{folder}"));
    }
    let mut child = Command::new("cmd.exe")
        .raw_arg(format!("/d /s /c \"{}\"", service.command))
        .current_dir(&folder)
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("FORCE_COLOR", "0")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(NO_WINDOW)
        .spawn()
        .map_err(|e| e.to_string())?;
    let run = Arc::new(Run {
        pid: child.id(),
        started: Instant::now(),
        running: AtomicBool::new(true),
        lines: Mutex::default(),
        revision: AtomicU64::new(0),
    });
    run.add(format!(
        "—— {} 在 {folder} 运行：{} ——",
        chrono::Local::now().format("%H:%M:%S"),
        service.command
    ));
    if let Some(out) = child.stdout.take() {
        follow(out, run.clone());
    }
    if let Some(err) = child.stderr.take() {
        follow(err, run.clone());
    }
    let waited = run.clone();
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        waited.running.store(false, Ordering::Release);
        waited.add(format!(
            "—— 已退出，代码 {} ——",
            code.map_or("?".into(), |c| c.to_string())
        ));
    });
    runs.insert(service.id, run);
    Ok(())
}

/// Ends the whole tree: cmd and whatever runs under it.
fn kill_tree(pid: u32) -> Result<(), String> {
    Command::new(crate::elevate::system32("taskkill.exe"))
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(drop)
        .map_err(|e| e.to_string())
}

pub fn stop(id: u64) -> Result<(), String> {
    let Some(run) = run(id).filter(|r| r.running()) else {
        return Ok(());
    };
    kill_tree(run.pid)?;
    let until = Instant::now() + Duration::from_secs(3);
    while run.running() {
        if Instant::now() > until {
            return Err("进程没有在 3 秒内退出".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

pub fn stop_all() {
    let runs: Vec<_> = lock(&RUNS).values().cloned().collect();
    for run in runs.iter().filter(|r| r.running()) {
        if kill_tree(run.pid).is_err() {
            diag::error("services", "stop", diag::Cause::OTHER);
        }
    }
}

pub fn start_auto() {
    let wanted = lock(&ITEMS).auto();
    for service in &wanted {
        match start(service) {
            Ok(_) => diag::ok("services", "auto-start"),
            Err(_) => diag::error("services", "auto-start", diag::Cause::OTHER),
        }
    }
}

/// Runs the local docker CLI and returns whether it succeeded and what it printed.
pub fn docker(args: &[&str]) -> Result<(bool, String), String> {
    let mut child = Command::new("docker")
        .args(args)
        .creation_flags(NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "没找到 docker 命令，装了 Docker Desktop 才能用".to_string())?;
    fn read(pipe: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<String> {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                _ = pipe.read_to_end(&mut bytes);
            }
            _ = send.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        receive
    }
    let (out, err) = (read(child.stdout.take()), read(child.stderr.take()));
    let until = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() > until => {
                _ = child.kill();
                _ = child.wait();
                return Err("docker 超过 60 秒没有响应".into());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let wait = Duration::from_secs(5);
    let out = out.recv_timeout(wait).unwrap_or_default();
    let err = err.recv_timeout(wait).unwrap_or_default();
    Ok((status.success(), out + &err))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_cannot_be_read_is_kept_and_starts_nothing() {
        use crate::safefile::testing;
        let dir = testing::folder("services");
        let path = dir.join("services.json");
        let saved = r#"[{"Name":"web","Command":"x","AutoStart":true}]"#;
        std::fs::write(&path, saved).unwrap();
        let held = testing::lock(&path);
        let mut list = List::open(path.clone());
        drop(held);
        assert!(list.auto().is_empty());
        assert!(list.put(Service::default()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);

        list.recover(Recover::Retry).unwrap();
        assert_eq!(list.auto().len(), 1);
        let id = list.put(Service::default()).unwrap();
        assert_ne!(id, list.items[0].id);

        // A change that cannot be written is not taken.
        let held = testing::pin(&path);
        assert!(list.remove(id).is_err());
        assert_eq!(list.items.len(), 2);
        drop(held);
        list.remove(id).unwrap();
        assert_eq!(List::open(path).items.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runs_captures_and_stops_a_tree() {
        assert_eq!(strip_ansi("\x1b[1;32mok\x1b[0m!"), "ok!");
        let mut service = Service {
            command: "echo hello && ping -n 30 127.0.0.1 >nul".into(),
            id: u64::MAX,
            ..Default::default()
        };
        start(&service).unwrap();
        let run = run(service.id).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !run.lines().iter().any(|l| l == "hello") {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(30));
        }
        stop(service.id).unwrap();
        assert!(!run.running());
        service.folder = r"C:\no-such-folder-stb".into();
        assert!(start(&service).unwrap_err().starts_with("文件夹不存在"));
    }
}
