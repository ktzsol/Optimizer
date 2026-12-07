//! File work on one drive root: recognise Windows install media, and write or remove the answer
//! files. The only names in the root ever created, replaced or deleted are the two answer files,
//! their temporary files, dated backup copies of foreign answer files, and the `OptimizerSetup`
//! folder this app makes for the installer (never a folder of that name it didn't make). The
//! installer is only copied, never opened or run.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use core_types::{AnswerFileState, AnswerFileWritten, AppError};

use crate::unattend::MARKER;

/// Read by Setup's first phase (windowsPE), which caches it for the later phases.
pub(crate) const ANSWER_FILE: &str = "autounattend.xml";
/// Read directly by the specialize and oobeSystem phases from removable media.
pub(crate) const LATE_ANSWER_FILE: &str = "unattend.xml";
/// Both files this app owns in a drive root, in write order.
pub(crate) const OWNED_FILES: [&str; 2] = [ANSWER_FILE, LATE_ANSWER_FILE];

/// The folder holding the installer the answer file runs, and the installer inside it.
pub(crate) const INSTALLER_DIR: &str = "OptimizerSetup";
pub(crate) const INSTALLER_FILE: &str = "Optimizer-setup.exe";
/// Carries the marker; this is what makes the folder ours.
const INSTALLER_NOTE: &str = "README.txt";
const MIN_INSTALLER: u64 = 100 * 1024;
const MAX_INSTALLER: u64 = 500 * 1024 * 1024;

/// More than any answer file needs; a bigger file is not ours.
const MAX_ANSWER_FILE: u64 = 1024 * 1024;

fn sources(root: &Path, name: &str) -> PathBuf {
    root.join("sources").join(name)
}

/// True when the root looks like Windows install media: the setup boot image plus an install image.
pub(crate) fn has_setup_files(root: &Path) -> bool {
    sources(root, "boot.wim").is_file()
        && ["install.wim", "install.esd", "install.swm"].iter().any(|name| sources(root, name).is_file())
}

/// Rufus and similar tools put their own answer file here when asked to customise the install.
pub(crate) fn has_creator_answer_file(root: &Path) -> bool {
    root.join("sources").join("$OEM$").join("$$").join("Panther").join("unattend.xml").is_file()
}

/// More than any `lang.ini` needs.
const MAX_LANG_INI: u64 = 64 * 1024;

/// The display languages the install files hold: the keys of `[Available UI Languages]` in
/// `sources\lang.ini`, as written, in file order. Empty when the file is missing or unreadable.
pub(crate) fn media_languages(root: &Path) -> Vec<String> {
    let mut content = Vec::new();
    if std::fs::File::open(sources(root, "lang.ini")).and_then(|f| f.take(MAX_LANG_INI).read_to_end(&mut content)).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&content);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut in_section = false;
    let mut languages: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name.trim().eq_ignore_ascii_case("Available UI Languages");
            continue;
        }
        if !in_section {
            continue;
        }
        let key = line.split('=').next().unwrap_or("").trim();
        let looks_like_tag = (2..=20).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if looks_like_tag && !languages.iter().any(|l| l.eq_ignore_ascii_case(key)) {
            languages.push(key.to_owned());
        }
    }
    languages
}

/// Whether one named file exists in the root, and whether this app wrote it. A file that can't
/// be read counts as someone else's.
fn file_state(root: &Path, name: &str) -> AnswerFileState {
    let path = root.join(name);
    if !path.exists() {
        return AnswerFileState::None;
    }
    let mut content = Vec::new();
    let ours = std::fs::File::open(&path)
        .and_then(|f| f.take(MAX_ANSWER_FILE + 1).read_to_end(&mut content))
        .is_ok_and(|read| read as u64 <= MAX_ANSWER_FILE && String::from_utf8_lossy(&content).contains(MARKER));
    if ours { AnswerFileState::Ours } else { AnswerFileState::Other }
}

/// Combined state of both answer files: any foreign one makes it `Other`, else any of ours `Ours`.
pub(crate) fn answer_file_state(root: &Path) -> AnswerFileState {
    let states = OWNED_FILES.map(|name| file_state(root, name));
    if states.contains(&AnswerFileState::Other) {
        AnswerFileState::Other
    } else if states.contains(&AnswerFileState::Ours) {
        AnswerFileState::Ours
    } else {
        AnswerFileState::None
    }
}

fn os_error(action: &str, path: &Path, e: &std::io::Error) -> AppError {
    let hint = match e.kind() {
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            " The drive may be write-protected, or the file is open in another program."
        }
        std::io::ErrorKind::StorageFull => " The drive is full.",
        _ => "",
    };
    AppError::Os(format!("Couldn't {action} {}: {e}.{hint}", path.display()))
}

/// Writes one file under a temporary name and renames it into place, so a failure never leaves
/// half a file where Setup would read it. The temporary file is removed on failure.
fn write_one(root: &Path, name: &str, xml: &str) -> std::io::Result<PathBuf> {
    let target = root.join(name);
    let temp = root.join(format!("{name}.optimizer-tmp"));
    let written = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(xml.as_bytes())?;
        // Flush to the stick now: it may be pulled out as soon as the app says it is done.
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, &target)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(target)
}

fn installer_dir(root: &Path) -> PathBuf {
    root.join(INSTALLER_DIR)
}

/// Whether the installer folder exists, and whether this app made it (its README carries the marker).
pub(crate) fn installer_state(root: &Path) -> AnswerFileState {
    let dir = installer_dir(root);
    if !dir.exists() {
        return AnswerFileState::None;
    }
    let mut content = Vec::new();
    let ours = std::fs::File::open(dir.join(INSTALLER_NOTE))
        .and_then(|f| f.take(MAX_ANSWER_FILE + 1).read_to_end(&mut content))
        .is_ok_and(|read| read as u64 <= MAX_ANSWER_FILE && String::from_utf8_lossy(&content).contains(MARKER));
    if ours { AnswerFileState::Ours } else { AnswerFileState::Other }
}

/// Checks that `path` can be used as the installer and returns its size. Only reads metadata.
pub(crate) fn check_installer(path: &Path) -> Result<u64, AppError> {
    let meta = std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .ok_or_else(|| AppError::Refused("The Optimizer installer can't be found.".to_owned()))?;
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Err(AppError::Refused("The Optimizer installer isn't an .exe file.".to_owned()));
    }
    let size = meta.len();
    if size < MIN_INSTALLER {
        return Err(AppError::Refused("The Optimizer installer is too small to be an installer.".to_owned()));
    }
    if size > MAX_INSTALLER {
        return Err(AppError::Refused("The Optimizer installer is too large (over 500 MB).".to_owned()));
    }
    Ok(size)
}

const FOREIGN_INSTALLER_FOLDER: &str =
    "This drive already has an OptimizerSetup folder that Optimizer didn't make. Rename or remove it first.";

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Copies `source` to the installer folder on the drive, README first so the folder is marked as
/// ours before anything big is written. Returns the path of the copy.
fn copy_installer(root: &Path, source: &Path) -> Result<PathBuf, AppError> {
    if installer_state(root) == AnswerFileState::Other {
        return Err(AppError::Refused(FOREIGN_INSTALLER_FOLDER.to_owned()));
    }
    let dir = installer_dir(root);
    let target = dir.join(INSTALLER_FILE);
    std::fs::create_dir_all(&dir).map_err(|e| os_error("create", &dir, &e))?;
    let note = format!(
        "{MARKER}\r\nWindows Setup runs {INSTALLER_FILE} from this folder once, at the first sign-in, if the answer file on this drive asks for it. Deleting this folder is safe.\r\n"
    );
    write_one(&dir, INSTALLER_NOTE, &note).map_err(|e| os_error("write", &dir.join(INSTALLER_NOTE), &e))?;
    if same_file(source, &target) {
        return Ok(target);
    }
    let temp = dir.join(format!("{INSTALLER_FILE}.optimizer-tmp"));
    let copied = (|| {
        let mut input = std::fs::File::open(source)?;
        let mut output = std::fs::File::create(&temp)?;
        std::io::copy(&mut input, &mut output)?;
        // Flush to the stick now: it may be pulled out as soon as the app says it is done.
        output.sync_all()?;
        drop(output);
        std::fs::rename(&temp, &target)
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&temp);
        return Err(os_error("copy the installer to", &target, &e));
    }
    Ok(target)
}

fn remove_if_there(path: &Path) -> Result<(), AppError> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(os_error("remove", path, &e)),
        _ => Ok(()),
    }
}

/// Deletes the installer, a leftover temporary copy and the README, then the folder if it is empty.
/// A folder this app didn't make is never touched.
fn remove_installer(root: &Path) -> Result<(), AppError> {
    if installer_state(root) != AnswerFileState::Ours {
        return Ok(());
    }
    let dir = installer_dir(root);
    remove_if_there(&dir.join(INSTALLER_FILE))?;
    remove_if_there(&dir.join(format!("{INSTALLER_FILE}.optimizer-tmp")))?;
    remove_if_there(&dir.join(INSTALLER_NOTE))?;
    // Only an empty folder goes; anything the user added stays.
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

/// Whole megabytes, rounded up.
fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024)
}

/// Writes `xml` as both answer files in `root`. Answer files made by something else are only
/// replaced when `replace_other` is set, and are copied to dated backups first. With `installer`
/// the file is copied to the drive first (`free` is the drive's free space in bytes); without it
/// an installer this app left there earlier is removed. Nothing is touched until every check has passed.
pub(crate) fn write_to_root(
    root: &Path,
    xml: &str,
    replace_other: bool,
    now: u64,
    installer: Option<&Path>,
    free: u64,
) -> Result<AnswerFileWritten, AppError> {
    let foreign: Vec<&str> = OWNED_FILES.into_iter().filter(|name| file_state(root, name) == AnswerFileState::Other).collect();
    if !foreign.is_empty() && !replace_other {
        return Err(AppError::Refused(
            "This drive already has an answer file that Optimizer didn't make. Nothing was changed.".to_owned(),
        ));
    }
    let backups: Vec<(PathBuf, PathBuf)> = foreign
        .iter()
        .map(|name| {
            let stem = name.strip_suffix(".xml").unwrap_or(name);
            (root.join(name), root.join(format!("{stem}.backup-{now}.xml")))
        })
        .collect();
    for (_, backup) in &backups {
        if backup.exists() {
            return Err(AppError::Refused(format!("A backup named {} already exists. Try again in a moment.", backup.display())));
        }
    }
    let state_before = installer_state(root);
    if let Some(source) = installer {
        if state_before == AnswerFileState::Other {
            return Err(AppError::Refused(FOREIGN_INSTALLER_FOLDER.to_owned()));
        }
        let size = check_installer(source)?;
        let target = installer_dir(root).join(INSTALLER_FILE);
        // The copy already on the drive is replaced, so its space counts as free. Re-using the very
        // same file needs no space at all.
        if !same_file(source, &target) {
            let existing = if state_before == AnswerFileState::Ours { std::fs::metadata(&target).map_or(0, |m| m.len()) } else { 0 };
            let needed = size + 1024 * 1024;
            if free.saturating_add(existing) < needed {
                return Err(AppError::Refused(format!(
                    "Not enough free space on the drive for the installer ({} MB needed).",
                    megabytes(needed)
                )));
            }
        }
    }
    for (source, backup) in &backups {
        std::fs::copy(source, backup).map_err(|e| os_error("back up the existing answer file to", backup, &e))?;
    }

    let mut installer_path = None;
    if let Some(source) = installer {
        installer_path = Some(copy_installer(root, source)?.to_string_lossy().into_owned());
    }
    let written = (|| {
        let mut paths = Vec::new();
        for name in OWNED_FILES {
            let target = write_one(root, name, xml).map_err(|e| os_error("write", &root.join(name), &e))?;
            paths.push(target.to_string_lossy().into_owned());
        }
        Ok(paths)
    })();
    let paths = match written {
        Ok(paths) => paths,
        Err(e) => {
            // Don't leave behind an installer that was only copied for this write.
            if installer.is_some() && state_before == AnswerFileState::None {
                let _ = remove_installer(root);
            }
            return Err(e);
        }
    };
    if installer.is_none() {
        // The stick must not keep an installer the answer file no longer runs.
        remove_installer(root)?;
    }
    let backup_paths = backups.iter().map(|(_, backup)| backup.to_string_lossy().into_owned()).collect();
    Ok(AnswerFileWritten { paths, backup_paths, installer_path })
}

/// Deletes the answer files and the installer folder in `root` that this app wrote. Anything else
/// is left alone. It is an error only when nothing there is ours.
pub(crate) fn remove_from_root(root: &Path) -> Result<(), AppError> {
    let states = OWNED_FILES.map(|name| file_state(root, name));
    let installer = installer_state(root);
    if states.iter().all(|s| *s == AnswerFileState::None) && installer == AnswerFileState::None {
        return Err(AppError::NotFound("This drive has no answer file.".to_owned()));
    }
    if !states.contains(&AnswerFileState::Ours) && installer != AnswerFileState::Ours {
        return Err(AppError::Refused(
            "The answer file on this drive wasn't made by Optimizer, so it was left alone. Delete it yourself if you want it gone.".to_owned(),
        ));
    }
    for (name, state) in OWNED_FILES.into_iter().zip(states) {
        if state == AnswerFileState::Ours {
            let target = root.join(name);
            std::fs::remove_file(&target).map_err(|e| os_error("remove", &target, &e))?;
        }
    }
    remove_installer(root)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A scratch folder standing in for a drive root; removed on drop.
    pub(crate) struct Root(pub PathBuf);

    impl Root {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "optimizer-install-media-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// A root that looks like install media.
        pub(crate) fn media() -> Self {
            let root = Self::new();
            root.put("sources/boot.wim", "x");
            root.put("sources/install.esd", "x");
            root
        }

        pub(crate) fn put(&self, rel: &str, content: &str) {
            let path = rel.split('/').fold(self.0.clone(), |p, part| p.join(part));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> =
                std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).unwrap()
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const OURS: &str = "<!-- Generated by Optimizer 1.0 --><unattend/>";

    #[test]
    fn setup_files_need_boot_and_an_install_image() {
        let root = Root::new();
        assert!(!has_setup_files(&root.0));
        root.put("sources/boot.wim", "x");
        assert!(!has_setup_files(&root.0));
        for image in ["install.wim", "install.esd", "install.swm"] {
            let root = Root::new();
            root.put("sources/boot.wim", "x");
            root.put(&format!("sources/{image}"), "x");
            assert!(has_setup_files(&root.0), "{image}");
        }
        let only_image = Root::new();
        only_image.put("sources/install.wim", "x");
        assert!(!has_setup_files(&only_image.0));
    }

    #[test]
    fn languages_come_from_the_ui_language_section() {
        let root = Root::media();
        root.put(
            "sources/lang.ini",
            "[Available UI Languages]\nen-US = 3\n; comment\n\nde-DE=2\nEN-us = 1\n[Fallback Languages]\nen-US = en-us\nfr-FR = en-us\n",
        );
        assert_eq!(media_languages(&root.0), ["en-US", "de-DE"]);
        let wrong = Root::media();
        wrong.put("sources/lang.ini", "[Fallback Languages]\nfr-FR = en-us\n");
        assert!(media_languages(&wrong.0).is_empty());
        assert!(media_languages(&Root::media().0).is_empty());
    }

    #[test]
    fn languages_cope_with_a_bom_crlf_and_odd_keys() {
        let root = Root::media();
        root.put("sources/lang.ini", "\u{feff}[available ui languages]\r\n  fr-FR = 3\r\nx = 1\r\nthis is not a tag = 1\r\n");
        assert_eq!(media_languages(&root.0), ["fr-FR"]);
    }

    #[test]
    fn creator_answer_file_is_noticed() {
        let root = Root::media();
        assert!(!has_creator_answer_file(&root.0));
        root.put("sources/$OEM$/$$/Panther/unattend.xml", "<unattend/>");
        assert!(has_creator_answer_file(&root.0));
    }

    #[test]
    fn state_tells_ours_from_other() {
        let root = Root::media();
        assert_eq!(answer_file_state(&root.0), AnswerFileState::None);
        root.put(ANSWER_FILE, "<unattend/>");
        assert_eq!(answer_file_state(&root.0), AnswerFileState::Other);
        root.put(ANSWER_FILE, OURS);
        assert_eq!(answer_file_state(&root.0), AnswerFileState::Ours);
        // Too large to be ours, even with the marker in it.
        root.put(ANSWER_FILE, &format!("{OURS}{}", " ".repeat(1024 * 1024)));
        assert_eq!(answer_file_state(&root.0), AnswerFileState::Other);
        // A folder with that name is not ours either.
        let odd = Root::media();
        std::fs::create_dir(odd.0.join(ANSWER_FILE)).unwrap();
        assert_eq!(answer_file_state(&odd.0), AnswerFileState::Other);
    }

    #[test]
    fn state_combines_both_files() {
        let root = Root::media();
        root.put(LATE_ANSWER_FILE, OURS);
        assert_eq!(answer_file_state(&root.0), AnswerFileState::Ours);
        root.put(ANSWER_FILE, OURS);
        root.put(LATE_ANSWER_FILE, "<theirs/>");
        assert_eq!(answer_file_state(&root.0), AnswerFileState::Other);
    }

    #[test]
    fn write_creates_both_files_and_leaves_no_temp() {
        let root = Root::media();
        let out = write_to_root(&root.0, OURS, false, 100, None, u64::MAX).unwrap();
        assert!(out.backup_paths.is_empty());
        assert_eq!(out.paths.len(), 2);
        assert_eq!(out.paths[0], root.0.join(ANSWER_FILE).to_string_lossy());
        assert_eq!(out.paths[1], root.0.join(LATE_ANSWER_FILE).to_string_lossy());
        assert_eq!(root.read(ANSWER_FILE), OURS);
        assert_eq!(root.read(LATE_ANSWER_FILE), OURS);
        assert_eq!(root.names(), ["autounattend.xml", "sources", "unattend.xml"]);
    }

    #[test]
    fn our_own_files_are_overwritten_without_a_backup() {
        let root = Root::media();
        root.put(ANSWER_FILE, OURS);
        root.put(LATE_ANSWER_FILE, OURS);
        let newer = format!("{OURS}<!-- v2 -->");
        let out = write_to_root(&root.0, &newer, false, 100, None, u64::MAX).unwrap();
        assert!(out.backup_paths.is_empty());
        assert_eq!(root.read(ANSWER_FILE), newer);
        assert_eq!(root.read(LATE_ANSWER_FILE), newer);
        assert_eq!(root.names(), ["autounattend.xml", "sources", "unattend.xml"]);
    }

    /// Every file name and content in the root, for "nothing was changed" checks.
    fn snapshot(root: &Root) -> Vec<(String, String)> {
        root.names()
            .into_iter()
            .map(|n| {
                let content = std::fs::read_to_string(root.0.join(&n)).unwrap_or_default();
                (n, content)
            })
            .collect()
    }

    #[test]
    fn foreign_files_are_refused_unless_replacing() {
        for foreign in [vec![ANSWER_FILE], vec![LATE_ANSWER_FILE], vec![ANSWER_FILE, LATE_ANSWER_FILE]] {
            let root = Root::media();
            for name in &foreign {
                root.put(name, "<theirs/>");
            }
            let before = snapshot(&root);
            assert!(matches!(write_to_root(&root.0, OURS, false, 100, None, u64::MAX), Err(AppError::Refused(_))), "{foreign:?}");
            assert_eq!(snapshot(&root), before, "{foreign:?}");
        }
    }

    #[test]
    fn foreign_files_are_backed_up_before_replacing() {
        for foreign in [vec![ANSWER_FILE], vec![LATE_ANSWER_FILE], vec![ANSWER_FILE, LATE_ANSWER_FILE]] {
            let root = Root::media();
            for name in &foreign {
                root.put(name, &format!("<theirs-{name}/>"));
            }
            let out = write_to_root(&root.0, OURS, true, 100, None, u64::MAX).unwrap();
            let expected: Vec<String> = foreign
                .iter()
                .map(|name| root.0.join(format!("{}.backup-100.xml", name.strip_suffix(".xml").unwrap())).to_string_lossy().into_owned())
                .collect();
            assert_eq!(out.backup_paths, expected, "{foreign:?}");
            for (name, backup) in foreign.iter().zip(&expected) {
                assert_eq!(std::fs::read_to_string(backup).unwrap(), format!("<theirs-{name}/>"));
            }
            assert_eq!(root.read(ANSWER_FILE), OURS);
            assert_eq!(root.read(LATE_ANSWER_FILE), OURS);
            assert_eq!(answer_file_state(&root.0), AnswerFileState::Ours);
        }
    }

    #[test]
    fn an_existing_backup_is_never_overwritten() {
        let root = Root::media();
        root.put(ANSWER_FILE, "<theirs/>");
        root.put("autounattend.backup-100.xml", "<older/>");
        assert!(matches!(write_to_root(&root.0, OURS, true, 100, None, u64::MAX), Err(AppError::Refused(_))));
        assert_eq!(root.read(ANSWER_FILE), "<theirs/>");
        assert_eq!(root.read("autounattend.backup-100.xml"), "<older/>");
    }

    #[test]
    fn an_existing_backup_of_the_second_file_stops_everything() {
        let root = Root::media();
        root.put(ANSWER_FILE, "<theirs/>");
        root.put(LATE_ANSWER_FILE, "<theirs2/>");
        root.put("unattend.backup-100.xml", "<older/>");
        let before = snapshot(&root);
        assert!(matches!(write_to_root(&root.0, OURS, true, 100, None, u64::MAX), Err(AppError::Refused(_))));
        assert_eq!(snapshot(&root), before);
        assert!(!root.0.join("autounattend.backup-100.xml").exists());
    }

    #[test]
    fn a_failed_write_reports_an_os_error() {
        let gone = Root::new().0.join("missing");
        assert!(matches!(write_to_root(&gone, OURS, false, 100, None, u64::MAX), Err(AppError::Os(_))));
    }

    #[test]
    fn remove_only_deletes_our_files() {
        let root = Root::media();
        assert!(matches!(remove_from_root(&root.0), Err(AppError::NotFound(_))));
        root.put(ANSWER_FILE, "<theirs/>");
        assert!(matches!(remove_from_root(&root.0), Err(AppError::Refused(_))));
        assert_eq!(root.read(ANSWER_FILE), "<theirs/>");
        root.put(ANSWER_FILE, OURS);
        root.put(LATE_ANSWER_FILE, OURS);
        remove_from_root(&root.0).unwrap();
        assert_eq!(root.names(), ["sources"]);
    }

    #[test]
    fn remove_leaves_a_foreign_file_alone() {
        let root = Root::media();
        root.put(ANSWER_FILE, OURS);
        root.put(LATE_ANSWER_FILE, "<theirs/>");
        remove_from_root(&root.0).unwrap();
        assert_eq!(root.names(), ["sources", "unattend.xml"]);
        assert_eq!(root.read(LATE_ANSWER_FILE), "<theirs/>");
    }

    /// A fake installer in its own scratch folder, big enough to pass the size check.
    fn fake_installer(content: char) -> (Root, PathBuf) {
        let src = Root::new();
        let path = src.0.join("Optimizer_1.0.0_x64-setup.exe");
        std::fs::write(&path, content.to_string().repeat(MIN_INSTALLER as usize + 10)).unwrap();
        (src, path)
    }

    fn installed(root: &Root) -> PathBuf {
        root.0.join(INSTALLER_DIR).join(INSTALLER_FILE)
    }

    #[test]
    fn the_installer_is_copied_and_recognised_as_ours() {
        let root = Root::media();
        let (_src, path) = fake_installer('a');
        assert_eq!(installer_state(&root.0), AnswerFileState::None);
        let out = write_to_root(&root.0, OURS, false, 100, Some(&path), u64::MAX).unwrap();
        assert_eq!(out.installer_path.as_deref(), Some(installed(&root).to_string_lossy().as_ref()));
        assert_eq!(std::fs::read(installed(&root)).unwrap(), std::fs::read(&path).unwrap());
        assert_eq!(installer_state(&root.0), AnswerFileState::Ours);
        assert!(std::fs::read_to_string(root.0.join(INSTALLER_DIR).join(INSTALLER_NOTE)).unwrap().contains(MARKER));
        let mut inside: Vec<String> =
            std::fs::read_dir(root.0.join(INSTALLER_DIR)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        inside.sort();
        assert_eq!(inside, ["Optimizer-setup.exe", "README.txt"]);
    }

    #[test]
    fn a_foreign_installer_folder_is_refused_and_untouched() {
        let root = Root::media();
        root.put("OptimizerSetup/mine.txt", "keep");
        let (_src, path) = fake_installer('a');
        let before = snapshot(&root);
        assert_eq!(installer_state(&root.0), AnswerFileState::Other);
        assert!(matches!(write_to_root(&root.0, OURS, false, 100, Some(&path), u64::MAX), Err(AppError::Refused(_))));
        assert_eq!(snapshot(&root), before);
        assert_eq!(root.read("OptimizerSetup/mine.txt"), "keep");
        assert!(!root.0.join(ANSWER_FILE).exists());
    }

    #[test]
    fn a_bad_installer_is_refused_before_anything_is_written() {
        let root = Root::media();
        let src = Root::new();
        let small = src.0.join("small.exe");
        std::fs::write(&small, "x").unwrap();
        let wrong = src.0.join("setup.msi");
        std::fs::write(&wrong, "x".repeat(MIN_INSTALLER as usize + 1)).unwrap();
        let folder = src.0.join("dir.exe");
        std::fs::create_dir(&folder).unwrap();
        let before = snapshot(&root);
        for path in [small, wrong, folder, src.0.join("missing.exe")] {
            assert!(matches!(write_to_root(&root.0, OURS, false, 100, Some(&path), u64::MAX), Err(AppError::Refused(_))), "{path:?}");
            assert_eq!(snapshot(&root), before);
        }
        let upper = src.0.join("SETUP.EXE");
        std::fs::write(&upper, "x".repeat(MIN_INSTALLER as usize)).unwrap();
        assert_eq!(check_installer(&upper).unwrap(), MIN_INSTALLER);
    }

    #[test]
    fn not_enough_space_leaves_nothing_behind() {
        let root = Root::media();
        let (_src, path) = fake_installer('a');
        let before = snapshot(&root);
        let err = write_to_root(&root.0, OURS, false, 100, Some(&path), 1000).unwrap_err();
        assert!(matches!(&err, AppError::Refused(m) if m.contains("Not enough free space")), "{err:?}");
        assert_eq!(snapshot(&root), before);
        assert!(!root.0.join(INSTALLER_DIR).exists());
    }

    #[test]
    fn a_rewrite_replaces_the_installer_and_counts_its_space() {
        let root = Root::media();
        let (_a, first) = fake_installer('a');
        let (_b, second) = fake_installer('b');
        write_to_root(&root.0, OURS, false, 100, Some(&first), u64::MAX).unwrap();
        // Free space alone is too little (the file needs its size plus 1 MiB); the old copy's size makes up the difference.
        write_to_root(&root.0, OURS, false, 100, Some(&second), 1024 * 1024).unwrap();
        assert_eq!(std::fs::read(installed(&root)).unwrap(), std::fs::read(&second).unwrap());
        // The copy already on the drive can be chosen again.
        write_to_root(&root.0, OURS, false, 100, Some(&installed(&root)), 0).unwrap();
        assert_eq!(std::fs::read(installed(&root)).unwrap(), std::fs::read(&second).unwrap());
    }

    #[test]
    fn writing_without_an_installer_removes_ours_but_not_a_foreign_folder() {
        let root = Root::media();
        let (_src, path) = fake_installer('a');
        write_to_root(&root.0, OURS, false, 100, Some(&path), u64::MAX).unwrap();
        let out = write_to_root(&root.0, OURS, false, 100, None, u64::MAX).unwrap();
        assert_eq!(out.installer_path, None);
        assert!(!root.0.join(INSTALLER_DIR).exists());
        let other = Root::media();
        other.put("OptimizerSetup/mine.txt", "keep");
        write_to_root(&other.0, OURS, false, 100, None, u64::MAX).unwrap();
        assert_eq!(other.read("OptimizerSetup/mine.txt"), "keep");
    }

    #[test]
    fn remove_takes_our_installer_and_never_a_foreign_folder() {
        let root = Root::media();
        let (_src, path) = fake_installer('a');
        write_to_root(&root.0, OURS, false, 100, Some(&path), u64::MAX).unwrap();
        // A leftover temporary copy goes too; a file the user added keeps the folder.
        root.put("OptimizerSetup/Optimizer-setup.exe.optimizer-tmp", "x");
        root.put("OptimizerSetup/extra.txt", "keep");
        remove_from_root(&root.0).unwrap();
        assert_eq!(root.names(), ["OptimizerSetup", "sources"]);
        assert_eq!(root.read("OptimizerSetup/extra.txt"), "keep");
        let other = Root::media();
        other.put(ANSWER_FILE, OURS);
        other.put("OptimizerSetup/Optimizer-setup.exe", "theirs");
        remove_from_root(&other.0).unwrap();
        assert_eq!(other.read("OptimizerSetup/Optimizer-setup.exe"), "theirs");
    }

    #[test]
    fn remove_works_with_only_our_installer_folder() {
        let root = Root::media();
        let (_src, path) = fake_installer('a');
        write_to_root(&root.0, OURS, false, 100, Some(&path), u64::MAX).unwrap();
        std::fs::remove_file(root.0.join(ANSWER_FILE)).unwrap();
        std::fs::remove_file(root.0.join(LATE_ANSWER_FILE)).unwrap();
        // A foreign answer file stays untouched.
        root.put(LATE_ANSWER_FILE, "<theirs/>");
        remove_from_root(&root.0).unwrap();
        assert_eq!(root.names(), ["sources", "unattend.xml"]);
        assert_eq!(root.read(LATE_ANSWER_FILE), "<theirs/>");
        // A foreign installer folder alone is not ours: still an error, nothing changed.
        let other = Root::media();
        other.put("OptimizerSetup/mine.txt", "keep");
        assert!(matches!(remove_from_root(&other.0), Err(AppError::Refused(_))));
        assert_eq!(other.read("OptimizerSetup/mine.txt"), "keep");
    }
}
