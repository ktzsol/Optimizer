//! Walks a verified root and counts or deletes what is inside it.
//!
//! The traversal is iterative (an explicit stack, depth-capped) and handle-relative: every
//! directory is held open while it is worked in, children are opened relative to it and judged
//! from their own handles, and the same code serves dry runs (`Mode::Count`, no DELETE access
//! requested) and real runs, so a preview and the run it leads to can't drift apart in logic.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Globalization::CompareStringOrdinal;

use super::nt::{
    self, DELETE_DIR_FLAGS, DELETE_FILE_FLAGS, DirEntry, Handle, Intent, Status, TAG_MOUNT_POINT, TAG_SYMLINK,
};

const MAX_DEPTH: usize = 256;
/// 100 ns ticks between 1601-01-01 and 1970-01-01.
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
const TICKS_PER_SEC: i64 = 10_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Dry run: count what a real run would remove.
    Count,
    Delete,
}

/// What a traversal found or did. Counts are per category (shared across its roots).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// Files (and links) eligible (`Count`) or deleted (`Delete`).
    pub files: u64,
    /// Allocated bytes of those files.
    pub bytes: u64,
    pub young_files: u64,
    pub young_bytes: u64,
    pub in_use: u64,
    pub denied: u64,
    /// Hard-linked files and special reparse points (cloud, dedup, ...), left alone on purpose.
    pub special: u64,
    pub other: u64,
    pub dirs_removed: u64,
}

pub struct Settings<'a> {
    pub mode: Mode,
    /// Current time in 100 ns ticks since 1601 (injected so tests can age things).
    pub now_ticks: i64,
    pub min_age_secs: u64,
    pub cancel: &'a AtomicBool,
    /// Stop a category that would delete more than this (the preview plus slack).
    pub byte_cap: Option<u64>,
    /// Called with the freed bytes after each file is deleted.
    pub on_delete: &'a (dyn Fn(u64) + Sync),
}

pub fn now_ticks() -> i64 {
    let ticks = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as i64);
    UNIX_EPOCH_TICKS + ticks
}

#[derive(Debug, PartialEq, Eq)]
pub enum RootError {
    /// The directory doesn't exist: nothing to clean.
    Missing,
    /// Not safe to touch; the string says why.
    Refused(String),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn same_path(a: &str, b: &str) -> bool {
    let (a, b) = (wide(a.trim_end_matches('\\')), wide(b.trim_end_matches('\\')));
    // SAFETY: both slices are valid for their lengths.
    unsafe { CompareStringOrdinal(&a, &b, true).0 == 2 }
}

/// Opens `expected` by walking from its volume root one component at a time (each opened
/// relative to its parent, none allowed to be a reparse point), and holds every ancestor open.
/// Returns the handles; the last one is the root directory.
fn open_root(expected: &str) -> Result<Vec<Handle>, RootError> {
    let unified = expected.strip_prefix(r"\\?\").unwrap_or(expected).replace('/', "\\");
    let trimmed = unified.trim_end_matches('\\');
    let (drive, rest) = trimmed.split_at_checked(2).ok_or_else(|| RootError::Refused("not a drive path".into()))?;
    if !drive.ends_with(':') || rest.is_empty() {
        return Err(RootError::Refused("not a directory below a drive root".into()));
    }
    match crate::drives::file_system(drive) {
        Some(fs) if fs.eq_ignore_ascii_case("NTFS") => {}
        Some(fs) => return Err(RootError::Refused(format!("{drive} is {fs}, not NTFS"))),
        None => return Err(RootError::Refused(format!("{drive} is not ready"))),
    }

    let refuse = |what: &str, st: Status| {
        if st.is_missing() { RootError::Missing } else { RootError::Refused(format!("{what}: status {:#010x}", st.0 as u32)) }
    };
    let mut handles = vec![nt::open(None, &wide(&format!(r"\??\{drive}\")), Intent::Walk).map_err(|s| refuse("volume", s))?];
    let components: Vec<&str> = rest.split('\\').filter(|c| !c.is_empty()).collect();
    for (i, component) in components.iter().enumerate() {
        let last = i + 1 == components.len();
        let intent = if last { Intent::ListDir { delete: false } } else { Intent::Walk };
        let parent = handles.last().ok_or_else(|| RootError::Refused("no parent".into()))?;
        let h = nt::open(Some(parent), &wide(component), intent).map_err(|s| refuse(component, s))?;
        let (attrs, _) = nt::attribute_tag(&h).map_err(|s| refuse(component, s))?;
        if attrs & nt::ATTR_REPARSE_POINT != 0 {
            return Err(RootError::Refused(format!("{component} is a link; folders on the way are redirected")));
        }
        handles.push(h);
    }
    let root = handles.last().ok_or_else(|| RootError::Refused("empty path".into()))?;
    match nt::final_path(root) {
        Some(actual) if same_path(&actual, trimmed) => Ok(handles),
        Some(actual) => Err(RootError::Refused(format!("resolves to {actual}, not the expected location"))),
        None => Err(RootError::Refused("could not confirm the final path".into())),
    }
}

struct Frame {
    handle: Handle,
    entries: Vec<DirEntry>,
    next: usize,
    /// Nothing inside was left behind, so the directory itself may go.
    clean: bool,
    /// Old enough to remove once empty (never true for the root).
    removable: bool,
}

enum Step {
    Descend(Frame),
    Done,
    /// Left in place (skipped for some reason): the parent directory can't be removed.
    Kept,
    Stop(String),
}

fn classify(t: &mut Tally, st: Status) {
    if st == Status::SHARING_VIOLATION {
        t.in_use += 1;
    } else if st == Status::ACCESS_DENIED || st == Status::CANNOT_DELETE {
        t.denied += 1;
    } else if st == Status::DELETE_PENDING || st.is_missing() {
        // Already going away or already gone: nothing to report.
    } else {
        t.other += 1;
    }
}

fn is_link_tag(tag: u32) -> bool {
    tag == TAG_SYMLINK || tag == TAG_MOUNT_POINT
}

/// A symlink or junction opened as the link itself: remove the link, never the target.
fn handle_link(h: &Handle, tag: u32, young: bool, s: &Settings, t: &mut Tally) -> Step {
    if !is_link_tag(tag) {
        t.special += 1;
        return Step::Kept;
    }
    if young {
        t.young_files += 1;
        return Step::Kept;
    }
    if s.mode == Mode::Delete
        && let Err(st) = nt::set_delete(h, DELETE_FILE_FLAGS)
    {
        classify(t, st);
        return Step::Kept;
    }
    t.files += 1;
    Step::Done
}

fn handle_entry(parent: &Handle, e: &DirEntry, depth: usize, s: &Settings, t: &mut Tally) -> Step {
    let delete = s.mode == Mode::Delete;
    let gate = i64::try_from(s.min_age_secs).unwrap_or(i64::MAX).saturating_mul(TICKS_PER_SEC);
    // A gate of 0 means "no age limit" (clock skew must not make a fresh file look too new).
    let young = gate > 0 && e.newest > s.now_ticks.saturating_sub(gate);

    if e.is_dir() {
        let mut removable = !young;
        let h = match nt::open(Some(parent), &e.name, Intent::ListDir { delete }) {
            Ok(h) => h,
            // Can't be deleted itself (protected, or someone's working directory): still clean
            // inside it, as the dry run does, but never try to remove it.
            Err(st) if delete && (st == Status::ACCESS_DENIED || st == Status::SHARING_VIOLATION) => {
                match nt::open(Some(parent), &e.name, Intent::ListDir { delete: false }) {
                    Ok(h) => {
                        removable = false;
                        h
                    }
                    Err(_) => {
                        classify(t, st);
                        return Step::Kept;
                    }
                }
            }
            Err(st) => {
                classify(t, st);
                return Step::Kept;
            }
        };
        // Judge from the opened handle: whatever the listing said, a swapped-in junction shows here.
        let (attrs, tag) = match nt::attribute_tag(&h) {
            Ok(v) => v,
            Err(st) => {
                classify(t, st);
                return Step::Kept;
            }
        };
        if attrs & nt::ATTR_REPARSE_POINT != 0 {
            return handle_link(&h, tag, young, s, t);
        }
        if depth >= MAX_DEPTH {
            t.other += 1;
            return Step::Kept;
        }
        return match nt::list(&h) {
            Ok(entries) => Step::Descend(Frame { handle: h, entries, next: 0, clean: true, removable }),
            Err(st) => {
                classify(t, st);
                Step::Kept
            }
        };
    }

    // Too new to touch: decided from the listing, before any exclusive open could briefly lock a
    // file a running program has just written. (Links still need their tag read, so they open.)
    if young && e.attributes & nt::ATTR_REPARSE_POINT == 0 {
        t.young_files += 1;
        t.young_bytes += e.allocation;
        return Step::Kept;
    }

    let intent = if delete { Intent::DeleteFile } else { Intent::InspectFile };
    let h = match nt::open(Some(parent), &e.name, intent) {
        Ok(h) => h,
        Err(st) => {
            classify(t, st);
            return Step::Kept;
        }
    };
    let (attrs, tag) = match nt::attribute_tag(&h) {
        Ok(v) => v,
        Err(st) => {
            classify(t, st);
            return Step::Kept;
        }
    };
    if attrs & nt::ATTR_REPARSE_POINT != 0 {
        return handle_link(&h, tag, young, s, t);
    }
    let info = match nt::standard(&h) {
        Ok(i) => i,
        Err(st) => {
            classify(t, st);
            return Step::Kept;
        }
    };
    if info.delete_pending {
        // Already on its way out (another program deleted it); nothing for us to do.
        return Step::Kept;
    }
    if info.links > 1 {
        t.special += 1;
        return Step::Kept;
    }
    if young {
        t.young_files += 1;
        t.young_bytes += info.allocation;
        return Step::Kept;
    }
    if delete {
        if let Some(cap) = s.byte_cap
            && t.bytes + info.allocation > cap
        {
            return Step::Stop("more data than the preview showed; stopped as a precaution".to_owned());
        }
        if let Err(st) = nt::set_delete(&h, DELETE_FILE_FLAGS) {
            classify(t, st);
            return Step::Kept;
        }
        (s.on_delete)(info.allocation);
    }
    t.files += 1;
    t.bytes += info.allocation;
    Step::Done
}

/// Counts or deletes the contents of `expected` (never the directory itself). `Ok(Some(why))`
/// means the walk stopped early (cancelled or over the byte cap).
pub fn clean_root(expected: &str, s: &Settings, t: &mut Tally) -> Result<Option<String>, RootError> {
    let handles = open_root(expected)?;
    // `handles` keeps every ancestor open for the whole run; the root is the last one.
    let mut handles = handles;
    let root = handles.pop().ok_or_else(|| RootError::Refused("empty path".into()))?;
    let entries = nt::list(&root).map_err(|st| RootError::Refused(format!("can't list: status {:#010x}", st.0 as u32)))?;

    let mut stack = vec![Frame { handle: root, entries, next: 0, clean: true, removable: false }];
    let mut stopped = None;
    while let Some(top) = stack.last_mut() {
        if s.cancel.load(Ordering::Relaxed) {
            stopped = Some("cancelled".to_owned());
            break;
        }
        if top.next < top.entries.len() {
            let entry = top.entries[top.next].clone();
            top.next += 1;
            let depth = stack.len();
            let parent = &stack[depth - 1].handle;
            match handle_entry(parent, &entry, depth, s, t) {
                Step::Descend(frame) => stack.push(frame),
                Step::Done => {}
                Step::Kept => stack[depth - 1].clean = false,
                Step::Stop(why) => {
                    stopped = Some(why);
                    break;
                }
            }
        } else if let Some(frame) = stack.pop() {
            let removed = s.mode == Mode::Delete
                && frame.removable
                && frame.clean
                && match nt::set_delete(&frame.handle, DELETE_DIR_FLAGS) {
                    Ok(()) => {
                        t.dirs_removed += 1;
                        true
                    }
                    Err(st) => {
                        classify(t, st);
                        false
                    }
                };
            if !removed && let Some(parent) = stack.last_mut() {
                parent.clean = false;
            }
        }
    }
    drop(stack);
    drop(handles);
    Ok(stopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};

    /// A scratch tree under the real temp dir, removed on drop.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Self {
            let base = fs::canonicalize(std::env::temp_dir()).unwrap();
            let base = PathBuf::from(base.to_string_lossy().trim_start_matches(r"\\?\"));
            let dir = base.join(format!("optimizer-exec-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("root")).unwrap();
            fs::create_dir_all(dir.join("precious")).unwrap();
            fs::write(dir.join("precious").join("keep.txt"), b"do not delete me").unwrap();
            Self(dir)
        }

        fn root(&self) -> PathBuf {
            self.0.join("root")
        }

        fn precious_intact(&self) -> bool {
            fs::read(self.0.join("precious").join("keep.txt")).is_ok_and(|b| b == b"do not delete me")
        }

        fn junction(&self, link: &Path, target: &Path) -> bool {
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![9u8; bytes]).unwrap();
    }

    fn run(root: &Path, mode: Mode, min_age_secs: u64, cap: Option<u64>) -> (Result<Option<String>, RootError>, Tally) {
        let cancel = AtomicBool::new(false);
        run_with(root, mode, min_age_secs, cap, &cancel)
    }

    fn run_with(
        root: &Path,
        mode: Mode,
        min_age_secs: u64,
        cap: Option<u64>,
        cancel: &AtomicBool,
    ) -> (Result<Option<String>, RootError>, Tally) {
        let settings = Settings { mode, now_ticks: now_ticks(), min_age_secs, cancel, byte_cap: cap, on_delete: &|_| {} };
        let mut tally = Tally::default();
        let result = clean_root(&root.to_string_lossy(), &settings, &mut tally);
        (result, tally)
    }

    fn is_empty(dir: &Path) -> bool {
        fs::read_dir(dir).unwrap().next().is_none()
    }

    #[test]
    fn deletes_nested_contents_but_keeps_the_root() {
        let f = Fixture::new("nested");
        write(&f.root().join("a.tmp"), 5000);
        write(&f.root().join("sub").join("b.tmp"), 70_000);
        write(&f.root().join("sub").join("deeper").join("c.tmp"), 1);
        fs::create_dir_all(f.root().join("empty dir")).unwrap();
        let ro = f.root().join("readonly.tmp");
        write(&ro, 10);
        let mut perms = fs::metadata(&ro).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro, perms).unwrap();

        let (counted, count) = run(&f.root(), Mode::Count, 0, None);
        assert_eq!(counted, Ok(None));
        assert_eq!(count.files, 4);
        assert!(count.bytes >= 5000 + 70_000);
        assert!(!is_empty(&f.root()), "a dry run must not delete anything");

        let (deleted, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(deleted, Ok(None));
        assert_eq!((tally.files, tally.bytes), (count.files, count.bytes), "preview and run agree");
        assert_eq!(tally.dirs_removed, 3, "sub, deeper, empty dir");
        assert!(f.root().is_dir() && is_empty(&f.root()), "the root itself stays");
        assert!(f.precious_intact());
    }

    #[test]
    fn a_junction_is_removed_as_a_link_and_its_target_is_untouched() {
        let f = Fixture::new("junction");
        write(&f.root().join("plain.tmp"), 100);
        if !f.junction(&f.root().join("link"), &f.0.join("precious")) {
            eprintln!("could not create a junction here; skipping");
            return;
        }
        let (r, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(r, Ok(None));
        assert!(f.precious_intact(), "the junction target must survive");
        assert!(is_empty(&f.root()), "link and file are gone");
        assert_eq!(tally.files, 2, "plain.tmp and the link");
    }

    #[test]
    fn a_directory_symlink_is_removed_as_a_link() {
        let f = Fixture::new("symlink");
        if std::os::windows::fs::symlink_dir(f.0.join("precious"), f.root().join("slink")).is_err() {
            eprintln!("symlinks need privilege or developer mode here; skipping");
            return;
        }
        let (r, _) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(r, Ok(None));
        assert!(f.precious_intact());
        assert!(is_empty(&f.root()));
    }

    #[test]
    fn a_root_that_is_a_junction_is_refused() {
        let f = Fixture::new("rootjunction");
        if !f.junction(&f.0.join("jroot"), &f.0.join("precious")) {
            eprintln!("could not create a junction here; skipping");
            return;
        }
        let (r, tally) = run(&f.0.join("jroot"), Mode::Delete, 0, None);
        assert!(matches!(r, Err(RootError::Refused(_))), "{r:?}");
        assert_eq!(tally, Tally::default());
        assert!(f.precious_intact());

        // A junction anywhere on the way is just as bad.
        write(&f.0.join("precious").join("inner").join("x.tmp"), 10);
        let (r, _) = run(&f.0.join("jroot").join("inner"), Mode::Delete, 0, None);
        assert!(matches!(r, Err(RootError::Refused(_))), "{r:?}");
        assert!(f.0.join("precious").join("inner").join("x.tmp").exists());
    }

    #[test]
    fn missing_root_means_nothing_to_clean() {
        let f = Fixture::new("missing");
        assert_eq!(run(&f.0.join("nope"), Mode::Delete, 0, None).0, Err(RootError::Missing));
        assert_eq!(run(&f.0.join("nope").join("deeper"), Mode::Count, 0, None).0, Err(RootError::Missing));
    }

    #[test]
    fn hard_linked_files_are_left_alone() {
        let f = Fixture::new("hardlink");
        write(&f.root().join("solo.tmp"), 10);
        fs::hard_link(f.0.join("precious").join("keep.txt"), f.root().join("linked.tmp")).unwrap();
        let (r, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(r, Ok(None));
        assert_eq!((tally.files, tally.special), (1, 1));
        assert!(f.root().join("linked.tmp").exists());
        assert!(f.precious_intact());
        assert!(!f.root().join("solo.tmp").exists());
    }

    #[test]
    fn files_open_in_another_program_are_skipped_and_reported() {
        let f = Fixture::new("inuse");
        write(&f.root().join("free.tmp"), 10);
        write(&f.root().join("busy").join("locked.tmp"), 10);
        let _holder = fs::OpenOptions::new().read(true).share_mode(0).open(f.root().join("busy").join("locked.tmp")).unwrap();

        let (r, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(r, Ok(None));
        assert_eq!((tally.files, tally.in_use), (1, 1));
        assert!(f.root().join("busy").join("locked.tmp").exists());
        assert!(f.root().join("busy").is_dir(), "a directory with a survivor is kept");
        assert!(!f.root().join("free.tmp").exists());
    }

    #[test]
    fn the_age_gate_keeps_recent_files() {
        let f = Fixture::new("age");
        write(&f.root().join("new.tmp"), 4096);
        write(&f.root().join("dir").join("new2.tmp"), 4096);

        let (_, tally) = run(&f.root(), Mode::Delete, 3600, None);
        assert_eq!((tally.files, tally.young_files), (0, 2));
        assert!(tally.young_bytes >= 8192);
        assert!(f.root().join("new.tmp").exists() && f.root().join("dir").is_dir());

        let (_, count) = run(&f.root(), Mode::Count, 3600, None);
        assert_eq!((count.files, count.young_files), (0, 2), "the preview applies the same gate");

        let (_, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(tally.files, 2);
        assert!(is_empty(&f.root()));
    }

    #[test]
    fn a_young_directory_survives_even_when_its_files_are_old() {
        let f = Fixture::new("youngdir");
        write(&f.root().join("dir").join("a.tmp"), 10);
        // Pretend it is three days from now: files count as old, but gate the directory at "forever".
        let cancel = AtomicBool::new(false);
        let settings = Settings {
            mode: Mode::Delete,
            now_ticks: now_ticks() + 3 * 24 * 3600 * TICKS_PER_SEC,
            min_age_secs: 24 * 3600,
            cancel: &cancel,
            byte_cap: None,
            on_delete: &|_| {},
        };
        let mut tally = Tally::default();
        assert_eq!(clean_root(&f.root().to_string_lossy(), &settings, &mut tally), Ok(None));
        assert_eq!(tally.files, 1);
        assert!(is_empty(&f.root()), "old file and old directory both go");
    }

    #[test]
    fn long_paths_and_hostile_names_are_cleaned() {
        let f = Fixture::new("longnames");
        let mut deep = PathBuf::from(format!(r"\\?\{}", f.root().display()));
        for _ in 0..5 {
            deep.push("d".repeat(100));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("file.tmp"), b"x").unwrap();
        assert!(deep.to_string_lossy().len() > 500);

        let verbatim_root = PathBuf::from(format!(r"\\?\{}", f.root().display()));
        for name in ["İstanbul 🗂.txt", "trailing.", "trailing space ", "CON", "nul.txt", "a b\u{200b}c.tmp"] {
            fs::write(verbatim_root.join(name), b"x").unwrap();
        }
        let (r, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(r, Ok(None));
        assert_eq!(tally.files, 7);
        assert_eq!(tally.dirs_removed, 5);
        assert!(is_empty(&f.root()));
    }

    #[test]
    fn a_very_deep_tree_does_not_overflow_the_stack() {
        let f = Fixture::new("deep");
        let mut deep = PathBuf::from(format!(r"\\?\{}", f.root().display()));
        for _ in 0..300 {
            deep.push("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("bottom.tmp"), b"x").unwrap();
        let (r, tally) = run(&f.root(), Mode::Delete, 0, None);
        assert_eq!(r, Ok(None));
        assert!(tally.other >= 1, "the depth cap is reported");
        assert!(f.root().join("d").exists(), "what is beyond the cap is left in place");
    }

    #[test]
    fn cancel_and_byte_cap_stop_the_walk_early() {
        let f = Fixture::new("stop");
        for i in 0..5 {
            write(&f.root().join(format!("f{i}.tmp")), 20_000);
        }
        let cancel = AtomicBool::new(true);
        let (r, tally) = run_with(&f.root(), Mode::Delete, 0, None, &cancel);
        assert_eq!(r, Ok(Some("cancelled".to_owned())));
        assert_eq!(tally.files, 0);

        let (r, tally) = run(&f.root(), Mode::Delete, 0, Some(30_000));
        assert!(matches!(r, Ok(Some(ref why)) if why.contains("preview")), "{r:?}");
        assert!(tally.bytes <= 30_000 && tally.files < 5);
        assert!(!is_empty(&f.root()));
    }

    #[test]
    fn the_root_must_be_a_drive_path_below_a_root() {
        assert!(matches!(open_root("C:\\"), Err(RootError::Refused(_))));
        assert!(matches!(open_root("relative"), Err(RootError::Refused(_))));
        assert!(matches!(open_root(r"\\server\share\x"), Err(RootError::Refused(_))));
        assert!(matches!(open_root(r"Q:\definitely\not\here"), Err(RootError::Refused(_) | RootError::Missing)));
    }

    #[test]
    fn relative_opens_accept_exactly_one_component() {
        let f = Fixture::new("choke");
        write(&f.root().join("sub").join("x.tmp"), 1);
        let handles = open_root(&f.root().to_string_lossy()).unwrap();
        let root = handles.last().unwrap();
        for bad in ["", ".", "..", "sub\\x.tmp", "sub/x.tmp", "..\\precious"] {
            let name: Vec<u16> = bad.encode_utf16().collect();
            assert!(
                nt::open(Some(root), &name, Intent::ListDir { delete: true }).is_err(),
                "{bad:?} must not be accepted"
            );
        }
        assert!(nt::open(Some(root), &"sub".encode_utf16().collect::<Vec<_>>(), Intent::ListDir { delete: false }).is_ok());
    }

    #[test]
    fn young_files_are_decided_from_the_listing() {
        let f = Fixture::new("youngopen");
        write(&f.root().join("new.tmp"), 4096);
        // Held open with no sharing: an open attempt would fail with a sharing violation, so the
        // age gate must have been applied before trying.
        let _holder = fs::OpenOptions::new().read(true).share_mode(0).open(f.root().join("new.tmp")).unwrap();
        let (_, tally) = run(&f.root(), Mode::Delete, 3600, None);
        assert_eq!((tally.young_files, tally.in_use), (1, 0));
    }

    #[test]
    fn same_path_ignores_case_and_trailing_slash() {
        assert!(same_path(r"C:\Users\Me\AppData", r"c:\users\me\appdata\"));
        assert!(same_path(r"C:\İstanbul", r"c:\İstanbul"));
        assert!(!same_path(r"C:\Users\Me", r"C:\Users\Me2"));
    }
}

