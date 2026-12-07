//! Parallel directory walker: the only [`Scanner`] for now (an MFT reader could be added
//! later behind the same trait).
//!
//! * Directories are listed through `FindFirstFileExW`; file contents are never opened.
//! * Junctions, symlinks and mount points are recorded as leaves and never followed.
//! * Cloud-only files count as zero on-disk bytes and cloud placeholder folders aren't
//!   enumerated, so nothing is downloaded and OneDrive is not double counted.
//! * Memory is bounded: only files of at least `min_file_bytes` become nodes (at most
//!   `max_files_per_dir` per folder, the rest fold into the folder's lump) and the arena
//!   stops growing at `max_nodes`.
//! * Sizes are logical sizes from the directory listing. Hard-linked files (the WinSxS
//!   component store) are counted once per link.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_types::lock;
use core_types::{ExtensionStat, NodeKind};

use crate::fsenum::{self, Entry};
use crate::tree::{LargeEntry, NewChild, ScanStats, ScanTree, TreeBuilder};

const MAX_SKIPPED_PATHS: usize = 20;
const LARGEST_KEPT: usize = 100;
const EXTENSIONS_KEPT: usize = 15;
const MAX_EXT_LEN: usize = 12;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub threads: usize,
    pub min_file_bytes: u64,
    pub max_files_per_dir: usize,
    pub max_nodes: usize,
}

impl Default for ScanOptions {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        Self { threads: cores.clamp(2, 8), min_file_bytes: 1 << 20, max_files_per_dir: 64, max_nodes: 3_000_000 }
    }
}

/// Live counters the UI polls.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub skipped: AtomicU64,
    pub current: Mutex<String>,
}

#[derive(Default)]
pub struct ScanControl {
    pub progress: Progress,
    pub cancel: AtomicBool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScanError {
    Cancelled,
    Io(String),
}

pub trait Scanner: Send + Sync {
    /// Walks `root` and returns the tree. `display_root` (e.g. `C:\`) is what paths in the
    /// tree are reported relative to.
    fn scan(&self, root: &Path, display_root: &str, ctl: &ScanControl) -> Result<ScanTree, ScanError>;
}

pub struct WalkScanner {
    pub options: ScanOptions,
}

impl WalkScanner {
    pub fn new(options: ScanOptions) -> Self {
        Self { options }
    }
}

/// `C:\x` -> `\\?\C:\x`, `\\srv\share` -> `\\?\UNC\srv\share`; already-verbatim paths pass through.
fn verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with(r"\\?\") {
        path.to_path_buf()
    } else if let Some(rest) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{rest}"))
    } else {
        PathBuf::from(format!(r"\\?\{s}"))
    }
}

fn display(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
    }
}

struct Task {
    /// The folder's own node (retained) or its nearest retained ancestor (folded).
    node: u32,
    path: PathBuf,
    /// False once the arena cap is hit: the folder is still walked but folded into `node`.
    retained: bool,
}

#[derive(Default)]
struct Queue {
    stack: Vec<Task>,
    active: usize,
}

type LargeHeap = BinaryHeap<Reverse<(u64, u32, String, u64)>>;

/// Per-thread accumulators merged after the walk.
#[derive(Default)]
struct Local {
    ext: HashMap<String, (u64, u64)>,
    largest: LargeHeap,
    cloud_only: u64,
}

struct Shared<'a> {
    opts: &'a ScanOptions,
    ctl: &'a ScanControl,
    builder: Mutex<TreeBuilder>,
    skipped_paths: Mutex<Vec<String>>,
    queue: Mutex<Queue>,
    wake: Condvar,
    truncated: AtomicBool,
}

impl Shared<'_> {
    fn skip(&self, path: &Path) {
        self.ctl.progress.skipped.fetch_add(1, Ordering::Relaxed);
        let mut paths = lock(&self.skipped_paths);
        if paths.len() < MAX_SKIPPED_PATHS {
            paths.push(display(path));
        }
    }

    fn worker(&self, local: &mut Local) {
        loop {
            let task = {
                let mut q = lock(&self.queue);
                loop {
                    if self.ctl.cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(t) = q.stack.pop() {
                        q.active += 1;
                        break t;
                    }
                    if q.active == 0 {
                        self.wake.notify_all();
                        return;
                    }
                    q = self.wake.wait_timeout(q, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
                }
            };
            self.process(task, local);
            let mut q = lock(&self.queue);
            q.active -= 1;
            if q.stack.is_empty() && q.active == 0 {
                self.wake.notify_all();
            }
        }
    }

    fn process(&self, task: Task, local: &mut Local) {
        let entries = match fsenum::read_dir(&task.path) {
            Ok(e) => e,
            Err(_) => {
                self.skip(&task.path);
                if task.retained {
                    lock(&self.builder).set_kind(task.node, NodeKind::Unreadable);
                }
                return;
            }
        };
        let progress = &self.ctl.progress;
        progress.dirs.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut cur) = progress.current.try_lock() {
            *cur = display(&task.path);
        }

        let mut dirs: Vec<(String, NodeKind, OsString)> = Vec::new();
        let mut big: Vec<(String, u64)> = Vec::new();
        let (mut own_bytes, mut own_files) = (0u64, 0u64);
        for e in entries {
            let name = e.name.to_string_lossy().into_owned();
            if e.is_dir() {
                let kind = if e.is_reparse() && !e.is_cloud_tag() {
                    NodeKind::Link
                } else if e.is_cloud_only() {
                    NodeKind::CloudFolder
                } else {
                    NodeKind::Directory
                };
                dirs.push((name, kind, e.name));
                continue;
            }
            let folder = task.retained.then_some(task.node);
            let size = self.account_file(&e, &name, folder, local);
            if task.retained && size >= self.opts.min_file_bytes {
                big.push((name, size));
            } else {
                own_bytes += size;
                own_files += 1;
            }
        }

        big.sort_by_key(|f| Reverse(f.1));
        for (_, size) in big.drain(self.opts.max_files_per_dir.min(big.len())..) {
            own_bytes += size;
            own_files += 1;
        }

        // Folders past the arena cap are still walked (so totals stay complete) but are
        // folded into the nearest retained ancestor instead of getting nodes of their own.
        let mut next: Vec<Task> = Vec::new();
        let mut builder = lock(&self.builder);
        if task.retained {
            let slots = self.opts.max_nodes.saturating_sub(builder.len());
            let mut kept: Vec<(String, NodeKind, OsString)> = Vec::new();
            for dir in dirs {
                if kept.len() < slots {
                    kept.push(dir);
                } else {
                    self.truncated.store(true, Ordering::Relaxed);
                    if dir.1 == NodeKind::Directory {
                        next.push(Task { node: task.node, path: task.path.join(&dir.2), retained: false });
                    }
                }
            }
            // Files are the first detail to go: keep a tenth of the arena for structure.
            let file_cap = (self.opts.max_nodes - self.opts.max_nodes / 10)
                .saturating_sub(builder.len() + kept.len())
                .min(slots - kept.len());
            if big.len() > file_cap {
                self.truncated.store(true, Ordering::Relaxed);
                for (_, size) in big.drain(file_cap..) {
                    own_bytes += size;
                    own_files += 1;
                }
            }
            let mut kids: Vec<NewChild> = kept
                .iter()
                .map(|(name, kind, _)| NewChild { name: name.clone(), kind: *kind, size: 0 })
                .collect();
            kids.extend(big.into_iter().map(|(name, size)| NewChild { name, kind: NodeKind::File, size }));
            let first = builder.add_children(task.node, own_bytes, own_files, kids);
            drop(builder);
            for (i, (_, kind, os_name)) in kept.into_iter().enumerate() {
                if kind == NodeKind::Directory {
                    next.push(Task { node: first + i as u32, path: task.path.join(os_name), retained: true });
                }
            }
        } else {
            builder.add_to_lump(task.node, own_bytes, own_files);
            drop(builder);
            for (_, kind, os_name) in dirs {
                if kind == NodeKind::Directory {
                    next.push(Task { node: task.node, path: task.path.join(os_name), retained: false });
                }
            }
        }
        if !next.is_empty() {
            lock(&self.queue).stack.extend(next);
            self.wake.notify_all();
        }
    }

    /// Updates counters and per-thread statistics for one file; returns its on-disk size
    /// (zero for cloud-only files).
    fn account_file(&self, e: &Entry, name: &str, folder: Option<u32>, local: &mut Local) -> u64 {
        let size = if e.is_cloud_only() {
            local.cloud_only += e.size;
            0
        } else {
            e.size
        };
        let progress = &self.ctl.progress;
        progress.files.fetch_add(1, Ordering::Relaxed);
        progress.bytes.fetch_add(size, Ordering::Relaxed);

        let slot = local.ext.entry(extension_of(name)).or_default();
        slot.0 += size;
        slot.1 += 1;

        if let (true, Some(folder)) = (size > 0, folder) {
            let better = local.largest.len() < LARGEST_KEPT
                || local.largest.peek().is_some_and(|Reverse((smallest, ..))| size > *smallest);
            if better {
                local.largest.push(Reverse((size, folder, name.to_owned(), e.modified)));
                if local.largest.len() > LARGEST_KEPT {
                    local.largest.pop();
                }
            }
        }
        size
    }
}

fn extension_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.chars().count() <= MAX_EXT_LEN => {
            ext.to_lowercase()
        }
        _ => String::new(),
    }
}

impl Scanner for WalkScanner {
    fn scan(&self, root: &Path, display_root: &str, ctl: &ScanControl) -> Result<ScanTree, ScanError> {
        let root_path = verbatim(root);
        // Fail early (and distinguish "can't read the drive" from "empty drive").
        if let Err(e) = std::fs::metadata(&root_path) {
            return Err(ScanError::Io(format!("can't open {}: {e}", display(root))));
        }

        let shared = Shared {
            opts: &self.options,
            ctl,
            builder: Mutex::new(TreeBuilder::new(display_root)),
            skipped_paths: Mutex::new(Vec::new()),
            queue: Mutex::new(Queue { stack: vec![Task { node: 0, path: root_path, retained: true }], active: 0 }),
            wake: Condvar::new(),
            truncated: AtomicBool::new(false),
        };

        let locals: Vec<Local> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..self.options.threads.max(1))
                .map(|_| {
                    scope.spawn(|| {
                        let mut local = Local::default();
                        shared.worker(&mut local);
                        local
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        if ctl.cancel.load(Ordering::Relaxed) {
            return Err(ScanError::Cancelled);
        }

        let mut ext: HashMap<String, (u64, u64)> = HashMap::new();
        let mut largest: LargeHeap = BinaryHeap::new();
        let mut cloud_only = 0;
        for l in locals {
            cloud_only += l.cloud_only;
            for (k, (bytes, files)) in l.ext {
                let slot = ext.entry(k).or_default();
                slot.0 += bytes;
                slot.1 += files;
            }
            for item in l.largest {
                largest.push(item);
                if largest.len() > LARGEST_KEPT {
                    largest.pop();
                }
            }
        }
        let mut extensions: Vec<ExtensionStat> =
            ext.into_iter().map(|(ext, (bytes, files))| ExtensionStat { ext, bytes, files }).collect();
        extensions.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.ext.cmp(&b.ext)));
        extensions.truncate(EXTENSIONS_KEPT);

        let mut largest: Vec<LargeEntry> = largest
            .into_iter()
            .map(|Reverse((size, folder, name, modified))| LargeEntry { name, folder, size, modified })
            .collect();
        largest.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));

        let stats = ScanStats {
            display_root: display_root.to_owned(),
            finished_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            total_dirs: ctl.progress.dirs.load(Ordering::Relaxed),
            cloud_only_bytes: cloud_only,
            skipped_count: ctl.progress.skipped.load(Ordering::Relaxed),
            skipped_paths: std::mem::take(&mut *lock(&shared.skipped_paths)),
            largest,
            extensions,
            truncated: shared.truncated.load(Ordering::Relaxed),
            ..ScanStats::default()
        };
        let builder = shared.builder.into_inner().unwrap_or_else(|e| e.into_inner());
        Ok(builder.finish(stats))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("optimizer-walk-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Remove a possible junction first so remove_dir_all can't be pointed elsewhere.
            let _ = fs::remove_dir(self.0.join("link"));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7u8; bytes]).unwrap();
    }

    fn scan(root: &Path, opts: ScanOptions) -> ScanTree {
        let ctl = ScanControl::default();
        WalkScanner::new(opts).scan(root, &root.to_string_lossy(), &ctl).unwrap()
    }

    #[test]
    fn totals_match_the_fixture() {
        let f = Fixture::new("totals");
        write(&f.0.join("a").join("big.bin"), 2 << 20);
        write(&f.0.join("a").join("small.txt"), 1000);
        write(&f.0.join("a").join("deep").join("x.log"), 500);
        write(&f.0.join("b.iso"), 3 << 20);
        write(&f.0.join("İstanbul 🗂").join("naïve.TXT"), 10);
        fs::create_dir_all(f.0.join("empty")).unwrap();

        let t = scan(&f.0, ScanOptions { threads: 3, ..ScanOptions::default() });
        let expected = (2 << 20) + 1000 + 500 + (3 << 20) + 10;
        assert_eq!(t.total_bytes(), expected);
        assert_eq!(t.total_files(), 5);
        assert_eq!(t.stats.total_dirs, 5); // root, a, deep, İstanbul, empty
        assert_eq!(t.stats.skipped_count, 0);

        let root = t.children(0).unwrap();
        let big_iso = root.children.iter().find(|c| c.name == "b.iso").unwrap();
        assert_eq!((big_iso.kind, big_iso.size), (NodeKind::File, 3 << 20));
        // Small files are folded into their folder's lump, not listed.
        let a = root.children.iter().find(|c| c.name == "a").unwrap();
        let a_children = t.children(a.id).unwrap();
        assert!(a_children.children.iter().any(|c| c.name == "big.bin"));
        assert!(!a_children.children.iter().any(|c| c.name == "small.txt"));
        let lump = a_children.children.iter().find(|c| c.kind == NodeKind::FilesLump).unwrap();
        assert_eq!((lump.size, lump.files), (1000, 1));

        assert_eq!(t.stats.largest[0].size, 3 << 20);
        assert_eq!(t.large_file_path(0).unwrap(), format!("{}\\b.iso", f.0.display()));
        let txt = t.stats.extensions.iter().find(|e| e.ext == "txt").unwrap();
        assert_eq!((txt.bytes, txt.files), (1010, 2));
    }

    #[test]
    fn per_directory_file_cap_folds_into_the_lump() {
        let f = Fixture::new("cap");
        for i in 0..10 {
            write(&f.0.join(format!("f{i}.bin")), (1 << 20) + i);
        }
        let t = scan(&f.0, ScanOptions { threads: 2, max_files_per_dir: 4, ..ScanOptions::default() });
        let root = t.children(0).unwrap();
        assert_eq!(root.children.iter().filter(|c| c.kind == NodeKind::File).count(), 4);
        let lump = root.children.iter().find(|c| c.kind == NodeKind::FilesLump).unwrap();
        assert_eq!(lump.files, 6);
        assert_eq!(t.total_files(), 10);
        assert_eq!(t.total_bytes(), (0..10u64).map(|i| (1 << 20) + i).sum::<u64>());
    }

    #[test]
    fn node_cap_truncates_but_keeps_totals_complete() {
        let f = Fixture::new("nodecap");
        for i in 0..20 {
            write(&f.0.join(format!("d{i}")).join("e").join("a.bin"), 2 << 20);
        }
        let t = scan(&f.0, ScanOptions { threads: 2, max_nodes: 10, ..ScanOptions::default() });
        assert!(t.stats.truncated);
        assert!(t.node_count() <= 10);
        // Folders past the cap are folded into an ancestor, not dropped.
        assert_eq!(t.total_bytes(), 20 * (2 << 20));
        assert_eq!(t.total_files(), 20);
        assert_eq!(t.stats.total_dirs, 41);
    }

    #[test]
    fn junctions_are_not_followed() {
        let f = Fixture::new("junction");
        write(&f.0.join("real").join("data.bin"), 2 << 20);
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(f.0.join("link"))
            .arg(f.0.join("real"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !made {
            eprintln!("could not create a junction here; skipping");
            return;
        }
        let t = scan(&f.0, ScanOptions { threads: 2, ..ScanOptions::default() });
        assert_eq!(t.total_bytes(), 2 << 20, "target counted twice through the junction");
        let root = t.children(0).unwrap();
        let link = root.children.iter().find(|c| c.name == "link").unwrap();
        assert_eq!((link.kind, link.size, link.has_children), (NodeKind::Link, 0, false));
    }

    #[test]
    fn cancel_stops_the_walk() {
        let f = Fixture::new("cancel");
        write(&f.0.join("a").join("x.bin"), 10);
        let ctl = ScanControl::default();
        ctl.cancel.store(true, Ordering::Relaxed);
        let r = WalkScanner::new(ScanOptions::default()).scan(&f.0, "x", &ctl);
        assert_eq!(r.err(), Some(ScanError::Cancelled));
    }

    #[test]
    fn unreadable_root_is_an_error_not_an_empty_tree() {
        let r = WalkScanner::new(ScanOptions::default()).scan(Path::new("Z:\\no\\such\\dir"), "Z:\\", &ScanControl::default());
        assert!(matches!(r, Err(ScanError::Io(_))));
    }

    #[test]
    fn extension_rules() {
        assert_eq!(extension_of("a.TXT"), "txt");
        assert_eq!(extension_of("archive.tar.gz"), "gz");
        assert_eq!(extension_of(".gitignore"), "");
        assert_eq!(extension_of("noext"), "");
        assert_eq!(extension_of("trailing."), "");
        assert!(!extension_of("İ.İİİ").is_empty());
    }

    #[test]
    fn verbatim_forms() {
        assert_eq!(verbatim(Path::new("C:\\")), PathBuf::from(r"\\?\C:\"));
        assert_eq!(verbatim(Path::new(r"\\srv\share")), PathBuf::from(r"\\?\UNC\srv\share"));
        assert_eq!(verbatim(Path::new(r"\\?\C:\x")), PathBuf::from(r"\\?\C:\x"));
        assert_eq!(display(Path::new(r"\\?\C:\x")), r"C:\x");
        assert_eq!(display(Path::new(r"\\?\UNC\srv\share")), r"\\srv\share");
    }

    #[test]
    fn scans_a_real_system_directory_without_panicking() {
        let t = scan(Path::new("C:\\Windows\\System32\\drivers"), ScanOptions::default());
        assert!(t.total_files() > 50);
        assert!(t.total_bytes() > 1 << 20);
    }
}
