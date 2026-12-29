//! Finds identical files: grouped by size, then by a hash of the first 64 KB, then by full SHA256.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
    SHFileOperationW,
};
use windows::core::PCWSTR;

const HEAD: u64 = 64 * 1024;

#[derive(Clone, Debug)]
pub struct Found {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

#[derive(Default)]
pub struct Filter {
    /// Lowercase extensions without the dot; empty means all.
    pub include: HashSet<String>,
    pub exclude: HashSet<String>,
    pub by_name: bool,
    pub min_size: u64,
}

pub fn extensions(text: &str) -> HashSet<String> {
    text.split([';', ',', ' '])
        .map(|e| {
            e.trim()
                .trim_start_matches('*')
                .trim_start_matches('.')
                .to_lowercase()
        })
        .filter(|e| !e.is_empty())
        .collect()
}

/// Lists files under `folder`, skipping unreadable folders and not following junctions.
fn walk(
    folder: &Path,
    filter: &Filter,
    cancel: &AtomicBool,
    seen: &mut HashSet<String>,
    files: &mut Vec<Found>,
    progress: &dyn Fn(String),
) {
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let path = entry.path();
            if meta.is_dir() || meta.file_type().is_symlink() {
                // 0x400 = FILE_ATTRIBUTE_REPARSE_POINT
                if meta.is_dir() && meta.file_attributes() & 0x400 == 0 {
                    stack.push(path);
                }
                continue;
            }
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if meta.len() < filter.min_size
                || (!filter.include.is_empty() && !filter.include.contains(&ext))
                || filter.exclude.contains(&ext)
            {
                continue;
            }
            // Overlapping roots would otherwise report a file as its own duplicate
            if seen.insert(path.to_string_lossy().to_lowercase()) {
                files.push(Found {
                    size: meta.len(),
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    path,
                });
                if files.len().is_multiple_of(2000) {
                    progress(format!("扫描中… 已找到 {} 个文件", files.len()));
                }
            }
        }
    }
}

fn hash(path: &Path, limit: u64, cancel: &AtomicBool) -> Option<[u8; 32]> {
    let mut file = File::open(path).ok()?.take(limit);
    let mut sha = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        match file.read(&mut buffer) {
            Ok(0) => return Some(sha.finalize().into()),
            Ok(n) => sha.update(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Hashes `files` on several threads; unreadable files are dropped.
fn hash_all(
    files: Vec<Found>,
    limit: u64,
    label: &str,
    cancel: &AtomicBool,
    progress: &(dyn Fn(String) + Sync),
) -> Vec<(Found, [u8; 32])> {
    let next = AtomicUsize::new(0);
    let out = Mutex::new(Vec::with_capacity(files.len()));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(index) else { break };
                    if let Some(digest) = hash(&file.path, limit, cancel) {
                        out.lock().unwrap().push((index, digest));
                    }
                    if index % 100 == 99 {
                        progress(format!("{label} {} / {}", index + 1, files.len()));
                    }
                }
            });
        }
    });
    let mut out = out.into_inner().unwrap();
    out.sort_unstable_by_key(|(index, _)| *index);
    out.into_iter()
        .map(|(index, digest)| (files[index].clone(), digest))
        .collect()
}

/// Volume serial and file index; hard links share them.
fn file_id(path: &Path) -> Option<(u32, u64)> {
    let file = File::open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for the whole call and `info` is a valid out pointer.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some((info.dwVolumeSerialNumber, index))
}

/// Keeps one path per file on disk: deleting a second hard link would free nothing.
fn distinct(group: Vec<Found>) -> Vec<Found> {
    let mut ids = HashSet::new();
    group
        .into_iter()
        .filter(|f| file_id(&f.path).is_none_or(|id| ids.insert(id)))
        .collect()
}

fn group_by<K: std::hash::Hash + Eq>(
    items: impl IntoIterator<Item = (K, Found)>,
) -> Vec<Vec<Found>> {
    let mut order = Vec::new();
    let mut index = HashMap::new();
    for (key, file) in items {
        let at = *index.entry(key).or_insert_with(|| {
            order.push(Vec::new());
            order.len() - 1
        });
        order[at].push(file);
    }
    order.retain(|g: &Vec<Found>| g.len() > 1);
    order
}

/// Groups of duplicates, or `None` when cancelled.
pub fn find(
    folders: &[PathBuf],
    filter: &Filter,
    cancel: &AtomicBool,
    progress: &(dyn Fn(String) + Sync),
) -> Option<Vec<Vec<Found>>> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for folder in folders {
        walk(folder, filter, cancel, &mut seen, &mut files, progress);
    }
    let name = |f: &Found| {
        f.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    };
    let mut groups: Vec<Vec<Found>> = if filter.by_name {
        group_by(files.into_iter().map(|f| (name(&f), f)))
    } else {
        let candidates = group_by(files.into_iter().map(|f| (f.size, f))).concat();
        let heads = hash_all(candidates, HEAD, "比较内容…", cancel, progress);
        let heads = group_by(heads.into_iter().map(|(f, h)| ((f.size, h), f)));
        // A head hash of a small file already covers the whole file.
        let (mut done, large): (Vec<_>, Vec<_>) =
            heads.into_iter().partition(|g| g[0].size <= HEAD);
        let fulls = hash_all(large.concat(), u64::MAX, "计算完整哈希…", cancel, progress);
        done.extend(group_by(fulls.into_iter().map(|(f, h)| ((f.size, h), f))));
        done
    };
    groups = groups
        .into_iter()
        .map(distinct)
        .filter(|g| g.len() > 1)
        .collect();
    if filter.by_name {
        groups.sort_by_cached_key(|g| (std::cmp::Reverse(g.len()), name(&g[0])));
    } else {
        groups.sort_by_key(|g| std::cmp::Reverse(g[0].size * (g.len() as u64 - 1)));
    }
    (!cancel.load(Ordering::Relaxed)).then_some(groups)
}

/// Moves a file to the recycle bin; Windows asks first if it could only delete it for good.
pub fn recycle(path: &Path) -> bool {
    // pFrom is a list, ended by an extra NUL
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_WANTNUKEWARNING;
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    // SAFETY: `operation` and the string it points to outlive the call.
    let code = unsafe { SHFileOperationW(&mut operation) };
    code == 0 && !operation.fAnyOperationsAborted.as_bool()
}

#[cfg(test)]
mod tests {
    #[test]
    fn groups_by_content_and_name() {
        let root = std::env::temp_dir().join(format!("stb-dup-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let mut big = vec![7u8; 70_000];
        std::fs::write(root.join("a.bin"), &big).unwrap();
        std::fs::write(root.join("sub/b.bin"), &big).unwrap();
        // same size and head, different tail
        big[69_999] = 8;
        std::fs::write(root.join("c.bin"), &big).unwrap();
        std::fs::write(root.join("x.txt"), "one").unwrap();
        std::fs::write(root.join("sub/x.txt"), "two!").unwrap();
        std::fs::hard_link(root.join("x.txt"), root.join("link.txt")).unwrap();
        let cancel = Default::default();
        let folders = [root.clone(), root.join("sub")];
        let mut filter = super::Filter {
            min_size: 1,
            ..Default::default()
        };
        let groups = super::find(&folders, &filter, &cancel, &|_| {}).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
        assert!(groups[0].iter().all(|f| !f.path.ends_with("c.bin")));
        filter.by_name = true;
        filter.include = super::extensions("*.TXT");
        let groups = super::find(&folders, &filter, &cancel, &|_| {}).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}
