//! 空间占用: one walk builds a tree of sizes, so drilling in and deleting need no rescan.

use std::collections::{BinaryHeap, HashMap};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use windows::Win32::Storage::FileSystem::{GetCompressedFileSizeW, GetDiskFreeSpaceW};
use windows::core::PCWSTR;

pub const TOP: usize = 100;
const REPARSE: u32 = 0x400;
/// Sparse, compressed, offline and cloud placeholder files take less disk than their length.
const SMALLER_ON_DISK: u32 = 0x200 | 0x800 | 0x1000 | 0x0040_0000;

#[derive(Default)]
pub struct Node {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    pub on_disk: u64,
    pub files: u64,
    /// Largest first.
    pub children: Vec<Node>,
}

impl Node {
    fn total(&mut self) {
        self.size = self.children.iter().map(|c| c.size).sum();
        self.on_disk = self.children.iter().map(|c| c.on_disk).sum();
        self.files = self.children.iter().map(|c| c.files).sum();
        self.children.sort_by_key(|c| std::cmp::Reverse(c.size));
    }

    /// The node reached by following `names` down from here.
    pub fn get(&self, names: &[String]) -> Option<&Node> {
        names.iter().try_fold(self, |node, name| {
            node.children.iter().find(|c| &c.name == name)
        })
    }

    pub fn remove(&mut self, names: &[String]) -> bool {
        let Some((first, rest)) = names.split_first() else {
            return false;
        };
        let Some(at) = self.children.iter().position(|c| &c.name == first) else {
            return false;
        };
        if rest.is_empty() {
            self.children.remove(at);
        } else if !self.children[at].remove(rest) {
            return false;
        }
        self.total();
        true
    }
}

pub fn cluster_size(folder: &Path) -> u64 {
    let Some(root) = folder.ancestors().last() else {
        return 4096;
    };
    let mut wide: Vec<u16> = root.as_os_str().encode_wide().collect();
    if wide.last() != Some(&(b'\\' as u16)) {
        wide.push(b'\\' as u16);
    }
    wide.push(0);
    let (mut sectors, mut bytes) = (0u32, 0u32);
    // SAFETY: `wide` is NUL terminated and the out pointers are valid.
    let result = unsafe {
        GetDiskFreeSpaceW(
            PCWSTR(wide.as_ptr()),
            Some(&mut sectors),
            Some(&mut bytes),
            None,
            None,
        )
    };
    match result {
        Ok(()) => u64::from(sectors) * u64::from(bytes),
        Err(_) => 4096,
    }
}

fn compressed_size(path: &Path, fallback: u64) -> u64 {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0u32;
    // SAFETY: `wide` is NUL terminated and `high` is a valid out pointer.
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(wide.as_ptr()), Some(&mut high)) };
    if low == u32::MAX && std::io::Error::last_os_error().raw_os_error() != Some(0) {
        return fallback;
    }
    (u64::from(high) << 32) | u64::from(low)
}

#[derive(Clone)]
pub struct BigFile {
    pub path: PathBuf,
    pub size: u64,
    pub on_disk: u64,
    pub modified: Option<SystemTime>,
}

/// (size, path, size on disk, modified)
type TopFile = (u64, PathBuf, u64, Option<SystemTime>);

/// A folder's file nodes, and the names and paths of its subfolders.
type Listing = (Vec<Node>, Vec<(String, PathBuf)>);

/// (files, size, size on disk) per extension, lowercase with the dot.
pub type Extensions = HashMap<String, (u64, u64, u64)>;

#[derive(Default)]
struct Stats {
    extensions: Extensions,
    /// Min-heap on (size, path), so the smallest of the top files is dropped first.
    top: BinaryHeap<std::cmp::Reverse<TopFile>>,
}

impl Stats {
    fn keep(&mut self, size: u64, path: PathBuf, on_disk: u64, modified: Option<SystemTime>) {
        self.top
            .push(std::cmp::Reverse((size, path, on_disk, modified)));
        if self.top.len() > TOP {
            self.top.pop();
        }
    }

    fn merge(&mut self, other: Stats) {
        for (ext, (count, size, disk)) in other.extensions {
            let entry = self.extensions.entry(ext).or_default();
            entry.0 += count;
            entry.1 += size;
            entry.2 += disk;
        }
        for std::cmp::Reverse((size, path, disk, modified)) in other.top {
            self.keep(size, path, disk, modified);
        }
    }

    fn record(&mut self, path: PathBuf, size: u64, on_disk: u64, modified: Option<SystemTime>) {
        let ext = match path.extension() {
            Some(e) => format!(".{}", e.to_string_lossy().to_lowercase()),
            None => "（无扩展名）".to_string(),
        };
        let entry = self.extensions.entry(ext).or_default();
        entry.0 += 1;
        entry.1 += size;
        entry.2 += on_disk;
        if self.top.len() < TOP || self.top.peek().is_some_and(|s| size > s.0.0) {
            self.keep(size, path, on_disk, modified);
        }
    }
}

pub struct Scan {
    pub root: Node,
    pub extensions: Extensions,
    /// Largest first.
    pub largest: Vec<BigFile>,
}

/// Reads one folder: its files as finished nodes, and the subfolders still to walk.
fn read(dir: &Path, cluster: u64, stats: &mut Stats) -> std::io::Result<Listing> {
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(dir)?.flatten() {
        // On Windows the metadata comes with the listing, so no extra system call
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let attributes = meta.file_attributes();
        if meta.is_dir() || (meta.file_type().is_symlink() && attributes & 0x10 != 0) {
            if attributes & REPARSE == 0 {
                folders.push((name, entry.path()));
            }
            continue;
        }
        let path = entry.path();
        let size = meta.len();
        let mut on_disk = size;
        if attributes & SMALLER_ON_DISK != 0 {
            on_disk = compressed_size(&path, size);
        }
        if cluster > 0 {
            on_disk = on_disk.div_ceil(cluster) * cluster;
        }
        let modified = meta.modified().ok();
        stats.record(path, size, on_disk, modified);
        files.push(Node {
            name,
            folder: false,
            size,
            on_disk,
            files: 1,
            children: Vec::new(),
        });
    }
    Ok((files, folders))
}

fn walk(name: String, dir: &Path, cluster: u64, stats: &mut Stats, cancel: &AtomicBool) -> Node {
    let mut node = Node {
        name,
        folder: true,
        ..Default::default()
    };
    if cancel.load(Ordering::Relaxed) {
        return node;
    }
    if let Ok((files, folders)) = read(dir, cluster, stats) {
        node.children = files;
        for (name, path) in folders {
            node.children
                .push(walk(name, &path, cluster, stats, cancel));
        }
    }
    node.total();
    node
}

/// `Ok(None)` when cancelled.
pub fn scan(
    folder: &Path,
    cluster: u64,
    cancel: &AtomicBool,
    progress: &(dyn Fn(String) + Sync),
) -> Result<Option<Scan>, String> {
    let mut stats = Stats::default();
    let (mut children, folders) =
        read(folder, cluster, &mut stats).map_err(|e| format!("无法读取此文件夹：{e}"))?;
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 16));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut own = Stats::default();
                let mut nodes = Vec::new();
                while let Some((name, path)) = folders.get(next.fetch_add(1, Ordering::Relaxed)) {
                    nodes.push(walk(name.clone(), path, cluster, &mut own, cancel));
                    let done = done.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(format!("分析中… {done} / {} 个文件夹", folders.len()));
                }
                results.lock().unwrap().push((nodes, own));
            });
        }
    });
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    for (nodes, own) in results.into_inner().unwrap() {
        children.extend(nodes);
        stats.merge(own);
    }
    let mut root = Node {
        folder: true,
        children,
        ..Default::default()
    };
    root.total();
    let largest = stats
        .top
        .into_sorted_vec()
        .into_iter()
        .map(
            |std::cmp::Reverse((size, path, on_disk, modified))| BigFile {
                path,
                size,
                on_disk,
                modified,
            },
        )
        .collect();
    Ok(Some(Scan {
        root,
        extensions: stats.extensions,
        largest,
    }))
}

/// Squarified treemap: `sizes` sorted largest first, result is (x, y, width, height) inside `w`×`h`.
pub fn squarify(sizes: &[u64], w: f32, h: f32) -> Vec<(f32, f32, f32, f32)> {
    let total: f64 = sizes.iter().map(|s| *s as f64).sum();
    let mut out = Vec::with_capacity(sizes.len());
    if total <= 0. || w <= 0. || h <= 0. {
        return out;
    }
    let areas: Vec<f64> = sizes
        .iter()
        .map(|s| *s as f64 / total * f64::from(w) * f64::from(h))
        .collect();
    let (mut x, mut y, mut w, mut h) = (0f64, 0f64, f64::from(w), f64::from(h));
    let mut start = 0;
    while start < areas.len() {
        let side = w.min(h).max(1e-6);
        let worst = |smallest: f64, sum: f64| {
            let (s2, sum2) = (side * side, sum * sum);
            (s2 * areas[start] / sum2).max(sum2 / (s2 * smallest.max(1e-9)))
        };
        let (mut end, mut sum) = (start + 1, areas[start]);
        let mut best = worst(areas[start], sum);
        while end < areas.len() {
            let next = worst(areas[end], sum + areas[end]);
            if next > best {
                break;
            }
            best = next;
            sum += areas[end];
            end += 1;
        }
        let wide = w >= h;
        let thick = sum / side;
        let mut offset = 0.;
        for area in &areas[start..end] {
            let length = if thick > 0. { area / thick } else { 0. };
            let (rx, ry, rw, rh) = if wide {
                (x, y + offset, thick, length)
            } else {
                (x + offset, y, length, thick)
            };
            out.push((rx as f32, ry as f32, rw as f32, rh as f32));
            offset += length;
        }
        if wide {
            x += thick;
            w = (w - thick).max(0.);
        } else {
            y += thick;
            h = (h - thick).max(0.);
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn scans_removes_and_lays_out() {
        let root = std::env::temp_dir().join(format!("stb-usage-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/big.BIN"), vec![0u8; 5000]).unwrap();
        std::fs::write(root.join("a/small.txt"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("top.txt"), vec![0u8; 100]).unwrap();
        let cancel = Default::default();
        let mut scan = super::scan(&root, 4096, &cancel, &|_| {}).unwrap().unwrap();
        assert_eq!((scan.root.size, scan.root.files), (5110, 3));
        assert_eq!(scan.root.on_disk, 8192 + 4096 + 4096);
        assert_eq!(scan.root.children[0].name, "a");
        assert_eq!(scan.extensions[".txt"].0, 2);
        assert_eq!(scan.largest[0].size, 5000);
        let names = ["a".to_string(), "b".to_string()];
        assert_eq!(scan.root.get(&names).unwrap().size, 5000);
        assert!(scan.root.remove(&names));
        assert_eq!((scan.root.size, scan.root.files), (110, 2));
        std::fs::remove_dir_all(root).unwrap();

        let rects = super::squarify(&[6, 6, 4, 3, 2, 2, 1], 600., 400.);
        assert_eq!(rects.len(), 7);
        let area: f32 = rects.iter().map(|r| r.2 * r.3).sum();
        assert!((area - 240_000.).abs() < 1.);
        assert!(
            rects
                .iter()
                .all(|r| r.0 + r.2 <= 600.5 && r.1 + r.3 <= 400.5)
        );
    }
}
