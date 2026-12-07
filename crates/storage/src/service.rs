//! Owns running and finished scans. The UI refers to scans and tree nodes by id only; every
//! path is resolved here from the scan's own tree.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Instant;

use core_types::lock;
use core_types::{
    AppError, DefragState, DefragStatus, DriveInfo, DriveKind, DriveMedia, NodeChildren, NodeKind, RecycleOutcome, RevealTarget, ScanProgress, ScanState,
    ScanSummary,
};
use store::SharedStore;

use crate::cleanup::catalog::Env;
use crate::defrag::{DEFRAG_OPS, DefragRunner, defrag_exe_runner};
use crate::drives;
use crate::recycle_item::{self, Policy, Recycler, ShellRecycler};
use crate::reveal;
use crate::tree::ScanTree;
use crate::walker::{ScanControl, ScanError, ScanOptions, Scanner, WalkScanner};

/// Scans kept in memory, counting the one just started (so two finished ones once it ends).
const KEEP_SCANS: usize = 2;

/// What the caller knows about the process; the service never asks the OS itself.
#[derive(Debug, Clone, Copy)]
pub struct RecycleContext {
    /// Running as a different administrator than the signed-in user.
    pub other_account: bool,
}

type EnvFn = dyn Fn() -> Result<Env, String> + Send + Sync;
type DriveKindFn = dyn Fn(&str) -> Option<DriveKind> + Send + Sync;

/// Everything `recycle` needs besides the scan itself.
pub(crate) struct RecycleDeps {
    pub store: SharedStore,
    pub recycler: Arc<dyn Recycler>,
    pub env: Box<EnvFn>,
    pub drive_kind: Box<DriveKindFn>,
    pub app_data: Vec<PathBuf>,
}

/// Case-folded form of a path used to remember what was recycled.
fn key(path: &str) -> String {
    path.strip_prefix(r"\\?\").unwrap_or(path).replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn is_removed(removed: &[String], path: &str) -> bool {
    let k = key(path);
    removed.iter().any(|r| k == *r || k.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('\\')))
}

fn join(folder: &str, name: &str) -> String {
    if folder.ends_with('\\') { format!("{folder}{name}") } else { format!("{folder}\\{name}") }
}

enum JobState {
    Running,
    Done(Arc<ScanTree>, u64),
    Cancelled(u64),
    Failed(String, u64),
}

struct Job {
    id: u32,
    drive_id: String,
    ctl: ScanControl,
    started: Instant,
    state: Mutex<JobState>,
    /// Keys (see [`key`]) of items moved to the Recycle Bin from this scan's view.
    removed: Mutex<Vec<String>>,
}

/// The latest defragmentation: drive, state, last percent, error.
struct DefragJob {
    drive_id: String,
    state: Mutex<(DefragState, Option<u8>, Option<String>)>,
}

pub struct StorageService {
    jobs: Mutex<Vec<Arc<Job>>>,
    defrag: Mutex<Option<Arc<DefragJob>>>,
    next_id: AtomicU32,
    scanner: Arc<dyn Scanner>,
    recycle: Option<RecycleDeps>,
    /// Held for the whole of a recycle: one at a time.
    recycling: Mutex<()>,
}

impl Default for StorageService {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageService {
    pub fn new() -> Self {
        Self::with_scanner(Arc::new(WalkScanner::new(ScanOptions::default())))
    }

    pub fn with_scanner(scanner: Arc<dyn Scanner>) -> Self {
        Self {
            jobs: Mutex::new(Vec::new()),
            defrag: Mutex::new(None),
            next_id: AtomicU32::new(1),
            scanner,
            recycle: None,
            recycling: Mutex::new(()),
        }
    }

    /// Enables "move to the Recycle Bin", journaled through `store`. `app_data` are the app's own
    /// data directories, which are never moved.
    pub fn with_recycle(self, store: SharedStore, app_data: Vec<PathBuf>) -> Self {
        self.with_recycle_deps(RecycleDeps {
            store,
            recycler: Arc::new(ShellRecycler),
            env: Box::new(Env::from_system),
            drive_kind: Box::new(|drive| {
                drives::list_drives().into_iter().find(|d| d.id.eq_ignore_ascii_case(drive)).map(|d| d.kind)
            }),
            app_data,
        })
    }

    pub(crate) fn with_recycle_deps(mut self, deps: RecycleDeps) -> Self {
        self.recycle = Some(deps);
        self
    }

    pub fn drives(&self) -> Vec<DriveInfo> {
        drives::list_drives()
    }

    /// Starts Windows' media-aware optimization (`defrag /O`) of a hard disk drive in the
    /// background. Only drive ids are accepted; the id used is the canonical one from the listing.
    pub fn start_defrag(&self, drive_id: &str, elevated: bool) -> Result<(), AppError> {
        if !elevated {
            return Err(AppError::NotElevated("Defragmenting needs administrator".to_owned()));
        }
        let drive = drives::list_drives()
            .into_iter()
            .find(|d| d.id.eq_ignore_ascii_case(drive_id))
            .ok_or_else(|| AppError::NotFound("Drive not found".to_owned()))?;
        if drive.kind != DriveKind::Fixed || drive.media != DriveMedia::Hdd {
            return Err(AppError::Refused("Only hard disk drives can be defragmented".to_owned()));
        }
        if !drive.fs.eq_ignore_ascii_case("NTFS") {
            return Err(AppError::Refused("Only NTFS drives can be defragmented".to_owned()));
        }
        self.start_defrag_job(drive.id.clone(), defrag_exe_runner(drive.id, DEFRAG_OPS))
    }

    pub(crate) fn start_defrag_job(&self, drive_id: String, runner: DefragRunner) -> Result<(), AppError> {
        let mut slot = lock(&self.defrag);
        if let Some(current) = slot.as_ref()
            && lock(&current.state).0 == DefragState::Running
        {
            return Err(AppError::Refused("A defragmentation is already running".to_owned()));
        }
        let job = Arc::new(DefragJob { drive_id, state: Mutex::new((DefragState::Running, None, None)) });
        let worker = Arc::clone(&job);
        let previous = slot.replace(Arc::clone(&job));
        let spawned = std::thread::Builder::new().name("storage-defrag".to_owned()).spawn(move || {
            let progress = |n: u8| lock(&worker.state).1 = Some(n);
            let result = catch_unwind(AssertUnwindSafe(|| runner(&progress)));
            let mut state = lock(&worker.state);
            match result {
                Ok(Ok(())) => state.0 = DefragState::Done,
                Ok(Err(m)) => {
                    state.0 = DefragState::Failed;
                    state.2 = Some(m);
                }
                Err(_) => {
                    state.0 = DefragState::Failed;
                    state.2 = Some("Defragmentation stopped unexpectedly".to_owned());
                }
            }
        });
        if let Err(e) = spawned {
            *slot = None;
            drop(previous);
            return Err(AppError::Internal(format!("couldn't start the defragmentation thread: {e}")));
        }
        Ok(())
    }

    /// The latest defragmentation job, if one was started.
    pub fn defrag_status(&self) -> Option<DefragStatus> {
        let job = lock(&self.defrag).clone()?;
        let (state, percent, error) = lock(&job.state).clone();
        Some(DefragStatus { drive_id: job.drive_id.clone(), state, percent, error })
    }

    /// Starts scanning a drive from a fresh drive listing. Only drive ids are accepted.
    pub fn start(&self, drive_id: &str) -> Result<u32, AppError> {
        let drive = drives::list_drives()
            .into_iter()
            .find(|d| d.id.eq_ignore_ascii_case(drive_id))
            .ok_or_else(|| AppError::NotFound(format!("no drive {drive_id}")))?;
        if !drive.scannable {
            return Err(AppError::Refused(
                drive.not_scannable_reason.unwrap_or_else(|| format!("{} can't be scanned", drive.id)),
            ));
        }
        let display_root = format!("{}\\", drive.id);
        self.start_job(drive.id, drive.used, PathBuf::from(&display_root), display_root)
    }

    pub(crate) fn start_job(
        &self,
        drive_id: String,
        drive_used: u64,
        root: PathBuf,
        display_root: String,
    ) -> Result<u32, AppError> {
        let mut jobs = lock(&self.jobs);
        if jobs.iter().any(|j| matches!(*lock(&j.state), JobState::Running)) {
            return Err(AppError::Refused("A scan is already running".to_owned()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let job = Arc::new(Job {
            id,
            drive_id: drive_id.clone(),
            ctl: ScanControl::default(),
            started: Instant::now(),
            state: Mutex::new(JobState::Running),
            removed: Mutex::new(Vec::new()),
        });

        let worker_job = Arc::clone(&job);
        let scanner = Arc::clone(&self.scanner);
        std::thread::Builder::new()
            .name("storage-scan".to_owned())
            .spawn(move || {
                let result =
                    catch_unwind(AssertUnwindSafe(|| scanner.scan(&root, &display_root, &worker_job.ctl)));
                let elapsed = worker_job.started.elapsed().as_millis() as u64;
                let state = match result {
                    Ok(Ok(mut tree)) => {
                        tree.stats.scan_id = worker_job.id;
                        tree.stats.drive_id = worker_job.drive_id.clone();
                        tree.stats.drive_used = drive_used;
                        JobState::Done(Arc::new(tree), elapsed)
                    }
                    Ok(Err(ScanError::Cancelled)) => JobState::Cancelled(elapsed),
                    Ok(Err(ScanError::Io(message))) => JobState::Failed(message, elapsed),
                    Err(_) => JobState::Failed("the scan stopped unexpectedly".to_owned(), elapsed),
                };
                *lock(&worker_job.state) = state;
            })
            .map_err(|e| AppError::Internal(format!("couldn't start the scan thread: {e}")))?;

        jobs.push(job);
        while jobs.len() > KEEP_SCANS {
            jobs.remove(0);
        }
        Ok(id)
    }

    fn job(&self, scan_id: u32) -> Result<Arc<Job>, AppError> {
        lock(&self.jobs)
            .iter()
            .find(|j| j.id == scan_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("That scan is no longer available; scan the drive again".to_owned()))
    }

    fn tree(&self, scan_id: u32) -> Result<Arc<ScanTree>, AppError> {
        let job = self.job(scan_id)?;
        let state = lock(&job.state);
        match &*state {
            JobState::Done(tree, _) => Ok(Arc::clone(tree)),
            JobState::Running => Err(AppError::Refused("The scan is still running".to_owned())),
            _ => Err(AppError::Refused("The scan did not complete".to_owned())),
        }
    }

    pub fn status(&self, scan_id: u32) -> Result<ScanProgress, AppError> {
        let job = self.job(scan_id)?;
        let p = &job.ctl.progress;
        let (state, elapsed_ms, error) = match &*lock(&job.state) {
            JobState::Running => (ScanState::Running, job.started.elapsed().as_millis() as u64, None),
            JobState::Done(_, ms) => (ScanState::Done, *ms, None),
            JobState::Cancelled(ms) => (ScanState::Cancelled, *ms, None),
            JobState::Failed(m, ms) => (ScanState::Failed, *ms, Some(m.clone())),
        };
        Ok(ScanProgress {
            scan_id,
            drive_id: job.drive_id.clone(),
            state,
            files: p.files.load(Ordering::Relaxed),
            dirs: p.dirs.load(Ordering::Relaxed),
            bytes: p.bytes.load(Ordering::Relaxed),
            current_dir: lock(&p.current).clone(),
            skipped: p.skipped.load(Ordering::Relaxed),
            elapsed_ms,
            error,
        })
    }

    pub fn cancel(&self, scan_id: u32) -> Result<(), AppError> {
        let job = self.job(scan_id)?;
        job.ctl.cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn children(&self, scan_id: u32, node_id: u32) -> Result<NodeChildren, AppError> {
        let tree = self.tree(scan_id)?;
        let mut c =
            tree.children(node_id).ok_or_else(|| AppError::NotFound("No such folder in this scan".to_owned()))?;
        let job = self.job(scan_id)?;
        let removed = lock(&job.removed);
        if !removed.is_empty() {
            for b in &mut c.breadcrumb {
                b.removed = tree.path_of(b.id).is_some_and(|p| is_removed(&removed, &p));
            }
            c.node.removed = c.breadcrumb.last().is_some_and(|b| b.removed);
            for row in &mut c.children {
                // The lump shares its folder's id and path: it is removed only with the folder.
                row.removed = if row.kind == NodeKind::FilesLump {
                    is_removed(&removed, &c.path)
                } else {
                    is_removed(&removed, &join(&c.path, &row.name))
                };
            }
        }
        Ok(c)
    }

    pub fn summary(&self, scan_id: u32) -> Result<ScanSummary, AppError> {
        let mut s = self.tree(scan_id)?.summary();
        let job = self.job(scan_id)?;
        let removed = lock(&job.removed);
        if !removed.is_empty() {
            for f in &mut s.largest_files {
                f.removed = is_removed(&removed, &join(&f.folder, &f.name));
            }
        }
        Ok(s)
    }

    /// Moves an item of a finished scan to the Recycle Bin. The path comes from the scan tree,
    /// never from the caller. Either the item is in the Recycle Bin when this returns `Ok`, or an
    /// error says why it is not (and, where the shell was involved, that nothing was deleted).
    pub fn recycle(&self, scan_id: u32, target: &RevealTarget, ctx: RecycleContext) -> Result<RecycleOutcome, AppError> {
        let deps = self
            .recycle
            .as_ref()
            .ok_or_else(|| AppError::Refused("Moving items to the Recycle Bin isn't available".to_owned()))?;
        let job = self.job(scan_id)?;
        let tree = self.tree(scan_id)?;
        let (path, bytes) = match target {
            RevealTarget::Node { id } => tree.path_of(*id).zip(tree.node_size(*id)),
            RevealTarget::LargeFile { index } => {
                tree.large_file_path(*index as usize).zip(tree.large_file_size(*index as usize))
            }
        }
        .ok_or_else(|| AppError::NotFound("No such item in this scan".to_owned()))?;

        let _one_at_a_time = match self.recycling.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err(AppError::Refused("Another item is being moved to the Recycle Bin; try again in a moment".to_owned()));
            }
        };
        if is_removed(&lock(&job.removed), &path) {
            return Err(AppError::Refused("already moved to the Recycle Bin".to_owned()));
        }

        let env = (deps.env)().map_err(|e| AppError::Refused(format!("Folders could not be located: {e}")))?;
        let policy = deps.app_data.iter().fold(Policy::from_env(&env), |p, dir| p.with_app_data(dir));
        let drive = path.get(..2).unwrap_or_default();
        let kind = (deps.drive_kind)(drive)
            .ok_or_else(|| AppError::Refused(format!("{drive} is not available")))?;
        policy.check(&path, kind, ctx.other_account).map_err(|r| AppError::Refused(r.to_string()))?;

        // Hold every ancestor of the item open from here until the shell has finished.
        let pinned = recycle_item::pin(&path)?;

        let row = lock(&deps.store)
            .journal_begin(core_types::unix_now(), "cleanup.recycle_item", &path, &format!("{path}; {bytes} bytes"))
            .map_err(|e| AppError::Internal(format!("could not record the move, so nothing was moved: {e}")))?;
        let result = catch_unwind(AssertUnwindSafe(|| deps.recycler.recycle(Path::new(&path))))
            .unwrap_or_else(|_| Err(AppError::Internal("the Recycle Bin step stopped unexpectedly".to_owned())));
        drop(pinned);

        match result {
            Ok(()) => {
                let _ = lock(&deps.store).journal_finish(row, core_types::unix_now(), true, &format!("moved to the Recycle Bin ({bytes} bytes)"));
                lock(&job.removed).push(key(&path));
                Ok(RecycleOutcome { path, bytes, recycled: true })
            }
            Err(e) => {
                let _ = lock(&deps.store).journal_finish(row, core_types::unix_now(), false, &e.to_string());
                Err(e)
            }
        }
    }

    /// Opens Explorer with the item selected. The path comes from the scan tree, never from
    /// the caller, and must still exist.
    pub fn reveal(&self, scan_id: u32, target: &RevealTarget) -> Result<(), AppError> {
        let tree = self.tree(scan_id)?;
        let path = match target {
            RevealTarget::Node { id } => tree.path_of(*id),
            RevealTarget::LargeFile { index } => tree.large_file_path(*index as usize),
        }
        .ok_or_else(|| AppError::NotFound("No such item in this scan".to_owned()))?;
        reveal::reveal(&path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait_done(svc: &StorageService, id: u32) -> ScanProgress {
        for _ in 0..400 {
            let p = svc.status(id).unwrap();
            if p.state != ScanState::Running {
                return p;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("scan did not finish");
    }

    /// Blocks until cancelled, so tests can observe the running state.
    struct Blocking;

    impl Scanner for Blocking {
        fn scan(&self, _: &std::path::Path, _: &str, ctl: &ScanControl) -> Result<ScanTree, ScanError> {
            while !ctl.cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(ScanError::Cancelled)
        }
    }

    struct Panics;

    impl Scanner for Panics {
        fn scan(&self, _: &std::path::Path, _: &str, _: &ScanControl) -> Result<ScanTree, ScanError> {
            panic!("boom");
        }
    }

    fn temp_fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("optimizer-svc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("f.bin"), vec![1u8; 2 << 20]).unwrap();
        dir
    }

    #[test]
    fn scan_lifecycle_and_queries() {
        let dir = temp_fixture("life");
        let svc = StorageService::new();
        let id = svc.start_job("T:".into(), 123, dir.clone(), dir.to_string_lossy().into_owned()).unwrap();
        let p = wait_done(&svc, id);
        assert_eq!(p.state, ScanState::Done);
        assert_eq!(p.bytes, 2 << 20);

        let root = svc.children(id, 0).unwrap();
        assert_eq!(root.node.size, 2 << 20);
        let sub = root.children.iter().find(|c| c.name == "sub").unwrap();
        let inside = svc.children(id, sub.id).unwrap();
        assert_eq!(inside.children[0].name, "f.bin");
        assert_eq!(inside.breadcrumb.len(), 2);

        let s = svc.summary(id).unwrap();
        assert_eq!((s.scan_id, s.drive_id.as_str(), s.drive_used), (id, "T:", 123));
        assert_eq!(s.largest_files[0].name, "f.bin");

        assert!(matches!(svc.children(id, 9999), Err(AppError::NotFound(_))));
        assert!(matches!(svc.children(id + 100, 0), Err(AppError::NotFound(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_one_scan_at_a_time_and_cancel_works() {
        let svc = StorageService::with_scanner(Arc::new(Blocking));
        let id = svc.start_job("T:".into(), 0, PathBuf::from("T:\\"), "T:\\".into()).unwrap();
        assert_eq!(svc.status(id).unwrap().state, ScanState::Running);
        assert!(matches!(svc.start_job("U:".into(), 0, PathBuf::from("U:\\"), "U:\\".into()), Err(AppError::Refused(_))));
        assert!(matches!(svc.children(id, 0), Err(AppError::Refused(_))));
        svc.cancel(id).unwrap();
        assert_eq!(wait_done(&svc, id).state, ScanState::Cancelled);
        assert!(matches!(svc.summary(id), Err(AppError::Refused(_))));
    }

    #[test]
    fn a_panicking_scanner_fails_the_scan() {
        let svc = StorageService::with_scanner(Arc::new(Panics));
        let id = svc.start_job("T:".into(), 0, PathBuf::from("T:\\"), "T:\\".into()).unwrap();
        let p = wait_done(&svc, id);
        assert_eq!(p.state, ScanState::Failed);
        assert!(p.error.is_some());
    }

    #[test]
    fn old_scans_are_evicted() {
        let dir = temp_fixture("evict");
        let svc = StorageService::new();
        let mut ids = Vec::new();
        for _ in 0..3 {
            let id = svc.start_job("T:".into(), 0, dir.clone(), "T:\\".into()).unwrap();
            wait_done(&svc, id);
            ids.push(id);
        }
        assert!(matches!(svc.status(ids[0]), Err(AppError::NotFound(_))));
        assert!(svc.status(ids[1]).is_ok() && svc.status(ids[2]).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ----- recycle -----------------------------------------------------------------------

    type Behaviour = Box<dyn Fn(&Path) -> Result<(), AppError> + Send + Sync>;

    struct Fake(Behaviour);

    impl Recycler for Fake {
        fn recycle(&self, path: &Path) -> Result<(), AppError> {
            (self.0)(path)
        }
    }

    /// A scanned folder `<tmp>\root\{sub\f.bin, other.bin}` and a service wired to a fake bin.
    struct RecycleFx {
        dir: PathBuf,
        svc: StorageService,
        store: SharedStore,
        scan: u32,
    }

    impl RecycleFx {
        fn new(tag: &str, behaviour: impl Fn(&Path, &SharedStore) -> Result<(), AppError> + Send + Sync + 'static) -> Self {
            let raw = std::env::temp_dir().join(format!("optimizer-svc-rec-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&raw);
            std::fs::create_dir_all(raw.join("root").join("sub")).unwrap();
            let real = std::fs::canonicalize(&raw).unwrap();
            let dir = PathBuf::from(real.to_string_lossy().strip_prefix(r"\\?\").unwrap().to_owned()).join("root");
            std::fs::write(dir.join("sub").join("f.bin"), vec![1u8; 1 << 20]).unwrap();
            std::fs::write(dir.join("other.bin"), vec![2u8; 2 << 20]).unwrap();

            let store: SharedStore = Arc::new(Mutex::new(store::Store::open_in_memory().unwrap()));
            let for_fake = Arc::clone(&store);
            let deps = RecycleDeps {
                store: Arc::clone(&store),
                recycler: Arc::new(Fake(Box::new(move |p| behaviour(p, &for_fake)))),
                env: Box::new(|| {
                    let p = |s: &str| PathBuf::from(s);
                    Ok(Env {
                        profile: p(r"Z:\Users\Me"),
                        local_app_data: p(r"Z:\Users\Me\AppData\Local"),
                        program_data: p(r"Z:\ProgramData"),
                        system_root: p(r"Z:\Windows"),
                        system32: p(r"Z:\Windows\System32"),
                        program_files: vec![p(r"Z:\Program Files")],
                        user_data: vec![],
                        redirected: false,
                    })
                }),
                drive_kind: Box::new(|_| Some(DriveKind::Fixed)),
                app_data: vec![PathBuf::from(r"Z:\Users\Me\AppData\Local\app")],
            };
            let svc = StorageService::new().with_recycle_deps(deps);
            let scan = svc.start_job("T:".into(), 0, dir.clone(), dir.to_string_lossy().into_owned()).unwrap();
            assert_eq!(wait_done(&svc, scan).state, ScanState::Done);
            Self { dir, svc, store, scan }
        }

        fn node(&self, name: &str) -> u32 {
            self.svc.children(self.scan, 0).unwrap().children.iter().find(|c| c.name == name).unwrap().id
        }

        fn journal(&self) -> Vec<(String, String)> {
            self.store
                .lock()
                .unwrap()
                .journal_recent("cleanup.", 20)
                .unwrap()
                .into_iter()
                .map(|r| (r.kind, r.status))
                .collect()
        }
    }

    impl Drop for RecycleFx {
        fn drop(&mut self) {
            if let Some(parent) = self.dir.parent() {
                let _ = std::fs::remove_dir_all(parent);
            }
        }
    }

    const CTX: RecycleContext = RecycleContext { other_account: false };

    fn remove(p: &Path) -> Result<(), AppError> {
        if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }.map_err(|e| AppError::Os(e.to_string()))
    }

    #[test]
    fn a_recycled_node_is_marked_removed_and_cannot_be_recycled_twice() {
        let fx = RecycleFx::new("mark", |p, _| remove(p));
        let sub = fx.node("sub");
        let out = fx.svc.recycle(fx.scan, &RevealTarget::Node { id: sub }, CTX).unwrap();
        assert!(out.recycled && out.bytes == 1 << 20 && out.path.ends_with("sub"), "{out:?}");
        assert!(!fx.dir.join("sub").exists());

        let root = fx.svc.children(fx.scan, 0).unwrap();
        assert!(root.children.iter().find(|c| c.name == "sub").unwrap().removed);
        assert!(!root.children.iter().find(|c| c.name == "other.bin").unwrap().removed);
        assert!(!root.node.removed);
        // Totals are not recomputed.
        assert_eq!(root.node.size, 3 << 20);

        // The folder itself, and anything inside it, now reads as removed.
        let inside = fx.svc.children(fx.scan, sub).unwrap();
        assert!(inside.node.removed && inside.breadcrumb.last().unwrap().removed);
        assert!(inside.children.iter().all(|c| c.removed));

        let again = fx.svc.recycle(fx.scan, &RevealTarget::Node { id: sub }, CTX);
        assert!(matches!(&again, Err(AppError::Refused(m)) if m.contains("already moved")), "{again:?}");
    }

    #[test]
    fn a_recycled_large_file_is_marked_in_the_summary() {
        let fx = RecycleFx::new("large", |p, _| remove(p));
        let before = fx.svc.summary(fx.scan).unwrap();
        let index = before.largest_files.iter().position(|f| f.name == "other.bin").unwrap();
        assert!(before.largest_files.iter().all(|f| !f.removed));

        fx.svc.recycle(fx.scan, &RevealTarget::LargeFile { index: index as u32 }, CTX).unwrap();
        let after = fx.svc.summary(fx.scan).unwrap();
        assert!(after.largest_files[index].removed);
        assert_eq!(after.largest_files.iter().filter(|f| f.removed).count(), 1);
        assert_eq!(after.total_bytes, before.total_bytes, "totals are not recomputed");
        // The same file reached through the tree is the same item.
        let other = fx.node("other.bin");
        assert!(matches!(fx.svc.recycle(fx.scan, &RevealTarget::Node { id: other }, CTX), Err(AppError::Refused(_))));
        assert!(fx.svc.children(fx.scan, 0).unwrap().children.iter().find(|c| c.name == "other.bin").unwrap().removed);
    }

    #[test]
    fn the_journal_has_a_pending_row_before_the_call_and_a_finished_one_after() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in = Arc::clone(&seen);
        let fx = RecycleFx::new("journal", move |p, store| {
            let rows = store.lock().unwrap().journal_recent("cleanup.recycle_item", 5).unwrap();
            seen_in.lock().unwrap().extend(rows.iter().map(|r| (r.status.clone(), r.detail.clone())));
            remove(p)
        });
        let id = fx.node("other.bin");
        fx.svc.recycle(fx.scan, &RevealTarget::Node { id }, CTX).unwrap();

        let during = seen.lock().unwrap().clone();
        assert_eq!(during.len(), 1, "{during:?}");
        assert_eq!(during[0].0, "pending");
        assert!(during[0].1.contains("other.bin") && during[0].1.contains("2097152"), "{during:?}");
        assert_eq!(fx.journal(), vec![("cleanup.recycle_item".to_owned(), "ok".to_owned())]);
    }

    #[test]
    fn a_failed_recycle_is_journaled_and_leaves_the_row_unmarked() {
        let fx = RecycleFx::new("fail", |_, _| Err(AppError::Refused("in use".to_owned())));
        let id = fx.node("other.bin");
        let r = fx.svc.recycle(fx.scan, &RevealTarget::Node { id }, CTX);
        assert!(matches!(&r, Err(AppError::Refused(m)) if m == "in use"), "{r:?}");
        assert_eq!(fx.journal(), vec![("cleanup.recycle_item".to_owned(), "failed".to_owned())]);
        assert!(!fx.svc.children(fx.scan, 0).unwrap().children.iter().any(|c| c.removed));
        assert!(fx.dir.join("other.bin").exists());
    }

    #[test]
    fn a_policy_refusal_never_reaches_the_recycler_or_the_journal() {
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let c = Arc::clone(&calls);
        let fx = RecycleFx::new("policy", move |_, _| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        let id = fx.node("other.bin");
        let r = fx.svc.recycle(fx.scan, &RevealTarget::Node { id }, RecycleContext { other_account: true });
        assert!(matches!(&r, Err(AppError::Refused(m)) if m.contains("different administrator")), "{r:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(fx.journal().is_empty());
    }

    #[test]
    fn a_busy_service_refuses() {
        let fx = RecycleFx::new("busy", |p, _| remove(p));
        let id = fx.node("other.bin");
        let guard = fx.svc.recycling.lock().unwrap();
        let r = fx.svc.recycle(fx.scan, &RevealTarget::Node { id }, CTX);
        assert!(matches!(&r, Err(AppError::Refused(m)) if m.contains("Another item")), "{r:?}");
        drop(guard);
        assert!(fx.svc.recycle(fx.scan, &RevealTarget::Node { id }, CTX).is_ok());
    }

    #[test]
    fn unknown_targets_and_unconfigured_services_are_rejected() {
        let fx = RecycleFx::new("unknown", |p, _| remove(p));
        assert!(matches!(fx.svc.recycle(fx.scan, &RevealTarget::Node { id: 9999 }, CTX), Err(AppError::NotFound(_))));
        assert!(matches!(fx.svc.recycle(fx.scan, &RevealTarget::LargeFile { index: 99 }, CTX), Err(AppError::NotFound(_))));
        assert!(matches!(fx.svc.recycle(fx.scan + 50, &RevealTarget::Node { id: 1 }, CTX), Err(AppError::NotFound(_))));
        let plain = StorageService::new();
        assert!(matches!(plain.recycle(1, &RevealTarget::Node { id: 1 }, CTX), Err(AppError::Refused(_))));
    }

    #[test]
    fn an_item_that_vanished_since_the_scan_is_refused_before_the_shell() {
        let fx = RecycleFx::new("vanish", |_, _| panic!("must not be called"));
        let id = fx.node("other.bin");
        std::fs::remove_file(fx.dir.join("other.bin")).unwrap();
        let r = fx.svc.recycle(fx.scan, &RevealTarget::Node { id }, CTX);
        assert!(matches!(&r, Err(AppError::Refused(m)) if m.contains("gone")), "{r:?}");
        assert!(fx.journal().is_empty());
    }

    fn wait_defrag(svc: &StorageService, want: DefragState) -> DefragStatus {
        for _ in 0..80 {
            if let Some(s) = svc.defrag_status()
                && s.state == want
            {
                return s;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("defrag did not reach {want:?}: {:?}", svc.defrag_status());
    }

    #[test]
    fn defrag_job_reports_progress_refuses_a_second_and_finishes() {
        let svc = StorageService::new();
        assert!(svc.defrag_status().is_none());
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel::<()>();
        let runner: DefragRunner = Box::new(move |progress| {
            progress(5);
            progress(40);
            let _ = seen_tx.send(());
            let _ = release_rx.recv();
            Ok(())
        });
        svc.start_defrag_job("T:".into(), runner).unwrap();
        seen_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let s = svc.defrag_status().unwrap();
        assert_eq!((s.drive_id.as_str(), s.state, s.percent), ("T:", DefragState::Running, Some(40)));
        let second = svc.start_defrag_job("U:".into(), Box::new(|_| Ok(())));
        assert!(matches!(second, Err(AppError::Refused(_))), "{second:?}");

        release_tx.send(()).unwrap();
        let s = wait_defrag(&svc, DefragState::Done);
        assert_eq!((s.percent, s.error), (Some(40), None));
        // A finished job is replaced by the next one.
        svc.start_defrag_job("U:".into(), Box::new(|_| Ok(()))).unwrap();
        assert_eq!(svc.defrag_status().unwrap().drive_id, "U:");
    }

    #[test]
    fn a_failing_defrag_runner_is_reported() {
        let svc = StorageService::new();
        svc.start_defrag_job("T:".into(), Box::new(|_| Err("x".to_owned()))).unwrap();
        let s = wait_defrag(&svc, DefragState::Failed);
        assert_eq!(s.error.as_deref(), Some("x"));
    }

    #[test]
    fn a_panicking_defrag_runner_fails_the_job() {
        let svc = StorageService::new();
        svc.start_defrag_job("T:".into(), Box::new(|_| panic!("boom"))).unwrap();
        let s = wait_defrag(&svc, DefragState::Failed);
        assert!(s.error.is_some());
    }

    #[test]
    fn start_defrag_checks_elevation_and_the_drive() {
        let svc = StorageService::new();
        assert!(matches!(svc.start_defrag("C:", false), Err(AppError::NotElevated(_))));
        let used: Vec<String> = drives::list_drives().into_iter().map(|d| d.id.to_ascii_uppercase()).collect();
        let free = (b'A'..=b'Z').map(char::from).find(|c| !used.contains(&format!("{c}:"))).unwrap();
        assert!(matches!(svc.start_defrag(&format!("{free}:"), true), Err(AppError::NotFound(_))));
        assert!(svc.defrag_status().is_none());
    }

    #[test]
    fn drives_and_unknown_drive() {
        let svc = StorageService::new();
        assert!(!svc.drives().is_empty());
        assert!(matches!(svc.start("Q:\\evil"), Err(AppError::NotFound(_))));
        assert!(matches!(svc.start(""), Err(AppError::NotFound(_))));
    }
}
