//! Restoring a backup in two steps: [`stage`] checks and unpacks it while the program runs,
//! [`apply`] puts it in place at the next start, before anything reads the data.
//!
//! `Backups/restore` holds `plan.json` (how far it got), `new` (what goes in) and `old` (what
//! was there). A replacement that does not finish is undone from `old`, never repeated.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::ZipArchive;

use crate::backup;
use crate::sync::files as sync_files;

/// Settings files a backup of this program has at least one of; each must be JSON.
const CORE: [&str; 16] = [
    "launcher",
    "notes",
    "reminders",
    "api",
    "terminal",
    "services",
    "clipboard",
    "screentools",
    "module-hotkeys",
    "system-monitor",
    "hidden-tools",
    "regex-favorites",
    "rename-presets",
    "pages",
    "claude-workbench",
    "sync",
];
/// Left as they are: the restore's own folder, and what this computer remembers about sync.
const NOT_RESTORED: [&str; 2] = ["Backups", "Sync"];
const SPARE: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
enum State {
    Pending,
    Applying,
    Done,
    /// Cancelled or undone.
    Abandoned,
}

#[derive(Serialize, Deserialize, Clone)]
struct Op {
    /// Below the data folder, with `/`.
    path: String,
    existed: bool,
    delete: bool,
}

#[derive(Serialize, Deserialize)]
struct Plan {
    state: State,
    #[serde(default)]
    ops: Vec<Op>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    Restored {
        sync_paused: bool,
    },
    /// Nothing was changed.
    Cancelled(String),
    /// Changed and put back.
    RolledBack(String),
    /// Could not be put back: nothing may be written until it has been.
    Broken(String),
}

/// Where a test can make [`apply`] fail.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Replace,
    Undo,
    Cleanup,
}

type Hook<'a> = dyn FnMut(Step, &str) -> io::Result<()> + 'a;

fn folder(data: &Path) -> PathBuf {
    data.join("Backups/restore")
}

fn read_plan(root: &Path) -> io::Result<Option<Plan>> {
    match fs::read(root.join("plan.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_plan(root: &Path, plan: &Plan) -> io::Result<()> {
    let temp = root.join("plan.tmp");
    fs::write(&temp, serde_json::to_vec_pretty(plan)?)?;
    fs::File::options().write(true).open(&temp)?.sync_all()?;
    fs::rename(temp, root.join("plan.json"))
}

/// Whether the data folder is about to change or was left half changed.
pub fn unfinished(data: &Path) -> bool {
    match read_plan(&folder(data)) {
        Ok(plan) => plan.is_some_and(|p| matches!(p.state, State::Pending | State::Applying)),
        Err(_) => true,
    }
}

fn free_space(path: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path = windows::core::HSTRING::from(path.as_os_str());
    let mut free = 0;
    // SAFETY: the path and the out parameter outlive the call.
    unsafe { GetDiskFreeSpaceExW(&path, Some(&mut free), None, None) }.ok()?;
    Some(free)
}

fn unpack(zip_path: &Path, to: &Path) -> anyhow::Result<()> {
    let mut zip = ZipArchive::new(fs::File::open(zip_path)?).context("备份文件打不开或已损坏")?;
    let mut size = 0u64;
    for index in 0..zip.len() {
        size = size.saturating_add(zip.by_index(index)?.size());
    }
    fs::create_dir_all(to)?;
    // The unpacked copy and the copy of what it replaces.
    if free_space(to).is_some_and(|free| free < size.saturating_mul(2).saturating_add(SPARE)) {
        bail!("磁盘空间不足，没有恢复");
    }
    for index in 0..zip.len() {
        let mut file = zip.by_index(index)?;
        let relative = file
            .enclosed_name()
            .context("备份里有越界路径，已拒绝恢复")?;
        let skipped = relative.components().next().is_some_and(|first| {
            let first = first.as_os_str();
            NOT_RESTORED.iter().any(|s| first.eq_ignore_ascii_case(s))
        });
        if skipped {
            continue;
        }
        let target = to.join(relative);
        if file.is_dir() {
            fs::create_dir_all(target)?;
            continue;
        }
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        // Reading to the end checks the entry against its checksum.
        let mut out = fs::File::create(target)?;
        io::copy(&mut file, &mut out).context("备份文件已损坏")?;
        out.sync_all()?;
    }
    Ok(())
}

fn check(new: &Path) -> anyhow::Result<()> {
    let mut found = false;
    for name in CORE {
        let path = new.join(format!("{name}.json"));
        if !path.is_file() {
            continue;
        }
        found = true;
        let text = crate::import::decode(&fs::read(&path)?);
        if serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).is_err() {
            bail!("备份里的 {name}.json 已损坏，没有恢复");
        }
    }
    if !found {
        bail!("这不是 SeedToolBox 的备份文件");
    }
    Ok(())
}

/// Checks and unpacks the backup and saves the current data aside. Nothing changes until
/// the next start.
pub fn stage(data: &Path, zip_path: &Path) -> anyhow::Result<()> {
    let _busy = backup::busy();
    let root = folder(data);
    let temp = data.join("Backups/restore.tmp");
    let _ = fs::remove_dir_all(&temp);
    let prepare = || -> anyhow::Result<()> {
        unpack(zip_path, &temp.join("new"))?;
        check(&temp.join("new"))?;
        let aside = data.join(format!("Backups/恢复前_{}.zip", backup::stamp()));
        backup::write(data, &aside, false).context("当前数据另存失败，没有恢复")?;
        write_plan(
            &temp,
            &Plan {
                state: State::Pending,
                ops: Vec::new(),
            },
        )?;
        if root.exists() {
            fs::remove_dir_all(&root).context("上一次恢复留下的文件删不掉")?;
        }
        fs::rename(&temp, &root)?;
        Ok(())
    };
    let result = prepare();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temp);
    }
    result
}

fn files(root: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            files(root, &path, out)?;
        } else if let Ok(relative) = path.strip_prefix(root) {
            out.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn put(new: &Path, path: &str, bytes: &[u8]) -> io::Result<()> {
    let target = new.join(path);
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(target, bytes)
}

/// Adds to `new` what keeps sync from undoing the restore, and returns the files to delete
/// and whether sync was on.
fn pause_sync(data: &Path) -> io::Result<(Vec<String>, bool)> {
    let new = folder(data).join("new");
    let read = |path: PathBuf| -> io::Result<Option<Value>> {
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = fs::read(path)?;
        let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        Ok(serde_json::from_slice(text).ok())
    };
    let enabled = |v: &Value| v.get("Enabled") == Some(&Value::Bool(true));
    let current = read(data.join("sync.json"))?;
    let restored = read(new.join("sync.json"))?;
    let paused = current.iter().chain(&restored).any(enabled);
    if let Some(mut value) = restored.or(current).filter(enabled) {
        value["Enabled"] = Value::Bool(false);
        put(&new, "sync.json", &serde_json::to_vec_pretty(&value)?)?;
    }
    // Restored lists may lack what was known: that is not a deletion to pass on.
    if data.join("Sync/state.json").is_file() {
        let mut state = sync_files::load_state(data)?;
        state.known_notes.clear();
        state.known_clips.clear();
        state.pending_over.clear();
        put(&new, "Sync/state.json", &serde_json::to_vec_pretty(&state)?)?;
    }
    // Downloads waiting for this start would replace what is being restored.
    let mut delete = Vec::new();
    if let Ok(dir) = fs::read_dir(data.join("Sync/pending")) {
        let stamp = backup::stamp();
        for entry in dir {
            let path = entry?.path();
            let (Some(name), Some(stem)) = (
                path.file_name().and_then(|n| n.to_str()),
                path.file_stem().and_then(|n| n.to_str()),
            ) else {
                continue;
            };
            put(
                &new,
                &format!("Sync/conflicts/{stem}-pending-{stamp}.json"),
                &fs::read(&path)?,
            )?;
            delete.push(format!("Sync/pending/{name}"));
        }
    }
    Ok((delete, paused))
}

/// Lists what will change and copies what is there now to `old`.
fn prepare(data: &Path) -> io::Result<(Vec<Op>, bool)> {
    let root = folder(data);
    let (delete, paused) = pause_sync(data)?;
    let mut written = Vec::new();
    files(&root.join("new"), &root.join("new"), &mut written)?;
    let writes = written.into_iter().map(|path| (path, false));
    let mut ops = Vec::new();
    for (path, delete) in writes.chain(delete.into_iter().map(|path| (path, true))) {
        let target = data.join(&path);
        let existed = target.is_file();
        if existed {
            let copy = root.join("old").join(&path);
            if let Some(dir) = copy.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::copy(&target, &copy)?;
            fs::File::options().write(true).open(&copy)?.sync_all()?;
        }
        ops.push(Op {
            path,
            existed,
            delete,
        });
    }
    Ok((ops, paused))
}

/// Copies beside the target first, so that a failure leaves the target whole.
fn replace(source: &Path, target: &Path) -> io::Result<()> {
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut temp = target.as_os_str().to_owned();
    temp.push(".restore.tmp");
    let temp = PathBuf::from(temp);
    // On disk before the name changes: the rollback copy goes once all are replaced.
    let result = fs::copy(source, &temp)
        .and_then(|_| fs::File::options().write(true).open(&temp)?.sync_all())
        .and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Puts back every file it can; the error is the first that could not be.
fn undo(data: &Path, ops: &[Op], hook: &mut Hook) -> io::Result<()> {
    let old = folder(data).join("old");
    let mut failed = None;
    for op in ops {
        let target = data.join(&op.path);
        let one = hook(Step::Undo, &op.path).and_then(|()| {
            if !op.existed {
                // Something that is not a file was never put there by the restore.
                return match target.is_dir() {
                    true => Ok(()),
                    false => remove(&target),
                };
            }
            let original = old.join(&op.path);
            // Untouched, possibly because it cannot be replaced at all.
            if fs::read(&target).ok() == Some(fs::read(&original)?) {
                return Ok(());
            }
            replace(&original, &target)
        });
        if let Err(e) = one {
            failed.get_or_insert(io::Error::other(format!("{}：{e}", op.path)));
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Removes the plan last, so that what is left still says how far it got.
fn clean(root: &Path, hook: &mut Hook) {
    if hook(Step::Cleanup, "").is_err() {
        return;
    }
    let _ = fs::remove_dir_all(root.join("new"));
    let _ = fs::remove_dir_all(root.join("old"));
    let _ = fs::remove_file(root.join("plan.json"));
    let _ = fs::remove_file(root.join("plan.tmp"));
    let _ = fs::remove_dir(root);
}

/// Records that the plan must not run again, then removes it.
fn close(root: &Path, plan: &mut Plan, state: State, hook: &mut Hook) -> io::Result<()> {
    plan.state = state;
    if let Err(e) = write_plan(root, plan) {
        remove(&root.join("plan.json")).map_err(|_| e)?;
    }
    clean(root, hook);
    Ok(())
}

fn broken(data: &Path, error: impl std::fmt::Display) -> Outcome {
    let root = folder(data);
    Outcome::Broken(format!(
        "恢复备份失败，并且没能还原原来的数据。为避免写坏数据，程序现在退出。\n\n\
         原因：{error}\n\n\
         关闭占用数据文件的程序后重新启动，会再次尝试还原。\
         也可以把 {} 里的文件手动复制回 Data，再删除 {}。",
        root.join("old").display(),
        root.display()
    ))
}

fn roll_back(data: &Path, plan: &mut Plan, why: String, hook: &mut Hook) -> Outcome {
    if let Err(e) = undo(data, &plan.ops, hook) {
        return broken(data, format!("{why}；还原 {e}"));
    }
    match close(&folder(data), plan, State::Abandoned, hook) {
        Ok(()) => Outcome::RolledBack(why),
        Err(e) => broken(data, e),
    }
}

/// Call before anything reads the data folder.
pub fn apply(data: &Path, workbench_running: bool) -> Outcome {
    apply_with(data, workbench_running, &mut |_, _| Ok(()))
}

fn apply_with(data: &Path, workbench_running: bool, hook: &mut Hook) -> Outcome {
    // Left by an earlier version, which could not tell how far it had got.
    let legacy = data.join("Backups/pending-restore");
    if legacy.is_dir() {
        let kept = data.join(format!(
            "Backups/pending-restore.unapplied-{}",
            backup::stamp()
        ));
        return Outcome::Cancelled(match fs::rename(&legacy, &kept) {
            Ok(()) => format!(
                "发现以前没有完成的恢复，没有自动应用。内容保存在 {}",
                kept.display()
            ),
            Err(e) => format!("发现以前没有完成的恢复，没有自动应用（移开失败：{e}）"),
        });
    }
    let root = folder(data);
    let mut plan = match read_plan(&root) {
        Ok(Some(plan)) => plan,
        Ok(None) => {
            if root.exists() {
                clean(&root, hook);
            }
            return Outcome::Nothing;
        }
        Err(e) => return broken(data, format!("恢复记录读不出：{e}")),
    };
    match plan.state {
        State::Done | State::Abandoned => {
            clean(&root, hook);
            Outcome::Nothing
        }
        State::Applying => roll_back(
            data,
            &mut plan,
            "上次恢复中途中断，已还原为恢复前的数据".into(),
            hook,
        ),
        State::Pending => {
            let cancel = |plan: &mut Plan, why: String, hook: &mut Hook| match close(
                &root,
                plan,
                State::Abandoned,
                hook,
            ) {
                Ok(()) => Outcome::Cancelled(why),
                Err(e) => broken(data, e),
            };
            if workbench_running {
                let why = "Claude 工作台正在运行，本次恢复已取消。请关闭后重新选择备份";
                return cancel(&mut plan, why.into(), hook);
            }
            let (ops, sync_paused) = match prepare(data) {
                Ok(done) => done,
                Err(e) => return cancel(&mut plan, format!("无法保存现有数据的副本：{e}"), hook),
            };
            plan.ops = ops;
            plan.state = State::Applying;
            if let Err(e) = write_plan(&root, &plan) {
                return cancel(&mut plan, format!("无法记录恢复进度：{e}"), hook);
            }
            for op in plan.ops.clone() {
                let target = data.join(&op.path);
                let one = hook(Step::Replace, &op.path).and_then(|()| match op.delete {
                    true => remove(&target),
                    false => replace(&root.join("new").join(&op.path), &target),
                });
                if let Err(e) = one {
                    let why = format!("{} 写入失败：{e}", op.path);
                    return roll_back(data, &mut plan, why, hook);
                }
            }
            plan.state = State::Done;
            if let Err(e) = write_plan(&root, &plan) {
                return roll_back(data, &mut plan, format!("无法记录恢复结果：{e}"), hook);
            }
            // The previous versions belong to the data that was replaced.
            for op in &plan.ops {
                let _ = fs::remove_file(data.join(format!("{}.bak", op.path)));
            }
            clean(&root, hook);
            Outcome::Restored { sync_paused }
        }
    }
}

#[cfg(test)]
#[path = "restore_test.rs"]
mod tests;
