//! Prepares a Windows install USB so the next install creates a local account and skips the
//! Microsoft account sign-in, by placing the same answer file twice in its root: as
//! `autounattend.xml` (read by Setup's first phase) and as `unattend.xml` (read by the later ones).
//!
//! The UI passes only a drive id and the options. A drive is accepted when a fresh drive listing
//! says it is a ready, non-system removable or fixed volume and it holds Windows Setup files.
//! The first-phase pass can answer the language, the edition (generic install key) and the
//! licence; the disk is never touched, so Setup still asks where to install.

mod locales;
mod media;
mod unattend;
mod validate;

use std::path::{Path, PathBuf};

use core_types::{
    AnswerFileOptions, AnswerFileState, AnswerFileWritten, AppError, DriveInfo, DriveKind, InstallDrive, LocaleChoice, OwnInstaller,
};

/// Finds the drive root for a listed drive. The path is built from the listing, never from UI text.
type RootOf = fn(&DriveInfo) -> PathBuf;

fn drive_root(drive: &DriveInfo) -> PathBuf {
    PathBuf::from(format!("{}\\", drive.id))
}

/// Optical and network drives are left out: a mounted ISO is read-only, and a share is not
/// something a PC boots from.
fn could_be_install_media(drive: &DriveInfo) -> bool {
    matches!(drive.kind, DriveKind::Removable | DriveKind::Fixed) && !drive.is_system && drive.scannable
}

fn candidates_in(drives: &[DriveInfo], root_of: RootOf) -> Vec<InstallDrive> {
    drives
        .iter()
        .filter(|d| could_be_install_media(d))
        .filter_map(|d| {
            let root = root_of(d);
            media::has_setup_files(&root).then(|| InstallDrive {
                id: d.id.clone(),
                label: d.label.clone(),
                fs: d.fs.clone(),
                removable: d.kind == DriveKind::Removable,
                free: d.free,
                answer_file: media::answer_file_state(&root),
                creator_answer_file: media::has_creator_answer_file(&root),
                languages: media::media_languages(&root),
                installer: media::installer_state(&root) == AnswerFileState::Ours,
            })
        })
        .collect()
}

fn find_drive<'a>(drives: &'a [DriveInfo], drive_id: &str, root_of: RootOf) -> Result<(&'a DriveInfo, PathBuf), AppError> {
    let drive = drives
        .iter()
        .find(|d| d.id.eq_ignore_ascii_case(drive_id))
        .ok_or_else(|| AppError::NotFound("That drive is no longer connected.".to_owned()))?;
    let root = root_of(drive);
    if !could_be_install_media(drive) || !media::has_setup_files(&root) {
        return Err(AppError::Refused(format!("{} isn't a Windows install drive, so nothing was changed.", drive.id)));
    }
    Ok((drive, root))
}

fn find_root(drives: &[DriveInfo], drive_id: &str, root_of: RootOf) -> Result<PathBuf, AppError> {
    find_drive(drives, drive_id, root_of).map(|(_, root)| root)
}

fn write_in(
    drives: &[DriveInfo],
    drive_id: &str,
    options: &AnswerFileOptions,
    replace_other: bool,
    exe: Option<&Path>,
    root_of: RootOf,
) -> Result<AnswerFileWritten, AppError> {
    // Bad options are reported before the drive is looked at.
    let xml = preview(options)?;
    // Without the option no installer is looked for, so nothing is copied.
    let installer = if options.install_optimizer {
        Some(exe.and_then(installer_beside).ok_or_else(|| {
            AppError::Refused(
                "This copy of Optimizer doesn't have its installer next to it. Install Optimizer with its current installer, then try again."
                    .to_owned(),
            )
        })?)
    } else {
        None
    };
    let (drive, root) = find_drive(drives, drive_id, root_of)?;
    media::write_to_root(&root, &xml, replace_other, core_types::unix_now(), installer.as_deref(), drive.free)
}

/// The installer kept next to the app's exe, if there is one that can be used.
fn installer_beside(exe: &Path) -> Option<PathBuf> {
    let path = exe.parent()?.join(media::INSTALLER_FILE);
    media::check_installer(&path).ok().map(|_| path)
}

/// The installer this copy of the app was installed from (the NSIS installer keeps a copy next to
/// the exe), if it is there. `app_version` is the app's own version.
#[must_use]
pub fn own_installer(app_version: &str) -> Option<OwnInstaller> {
    let path = installer_beside(&std::env::current_exe().ok()?)?;
    let size = media::check_installer(&path).ok()?;
    Some(OwnInstaller { version: app_version.to_owned(), size })
}

/// The answer file text for these options, or why they can't be used.
pub fn preview(options: &AnswerFileOptions) -> Result<String, AppError> {
    Ok(unattend::render(&validate::check(options)?))
}

/// The languages, regions and keyboards the answer file can be set to.
#[must_use]
pub fn locales() -> Vec<LocaleChoice> {
    locales::LOCALES
        .iter()
        .map(|l| LocaleChoice { tag: l.tag.to_owned(), name: l.name.to_owned(), display_language: l.display_language })
        .collect()
}

/// The drives in `drives` (a fresh listing) that hold Windows install files.
#[must_use]
pub fn candidates(drives: &[DriveInfo]) -> Vec<InstallDrive> {
    candidates_in(drives, drive_root)
}

/// Writes the answer files for `options` to the install drive `drive_id`. Answer files made by
/// something else are only replaced when `replace_other` is set, after backup copies.
/// With `options.install_optimizer` the installer kept next to the app is copied to the drive, where
/// the answer file runs it once at the first sign-in; the app never runs it itself.
pub fn write(
    drives: &[DriveInfo],
    drive_id: &str,
    options: &AnswerFileOptions,
    replace_other: bool,
) -> Result<AnswerFileWritten, AppError> {
    let exe = std::env::current_exe().ok();
    write_in(drives, drive_id, options, replace_other, exe.as_deref(), drive_root)
}

/// Removes the answer files from the install drive `drive_id`, if this app wrote them.
pub fn remove(drives: &[DriveInfo], drive_id: &str) -> Result<(), AppError> {
    media::remove_from_root(&find_root(drives, drive_id, drive_root)?)
}

#[cfg(test)]
mod tests {
    use core_types::AnswerFileState;

    use super::*;
    use crate::media::tests::Root;

    /// In tests the label carries the scratch folder that stands in for the drive.
    fn label_root(drive: &DriveInfo) -> PathBuf {
        PathBuf::from(&drive.label)
    }

    fn drive(id: &str, kind: DriveKind, root: &Root) -> DriveInfo {
        DriveInfo {
            id: id.to_owned(),
            label: root.0.to_string_lossy().into_owned(),
            fs: "FAT32".to_owned(),
            kind,
            media: core_types::DriveMedia::Unknown,
            total: 100,
            free: 40,
            used: 60,
            is_system: false,
            scannable: true,
            not_scannable_reason: None,
        }
    }

    fn options(account: &str) -> AnswerFileOptions {
        AnswerFileOptions {
            account_name: account.to_owned(),
            password: None,
            computer_name: None,
            skip_network: true,
            locale: None,
            edition: core_types::InstallEdition::Ask,
            accept_license: false,
            privacy: core_types::PrivacyLevel::Off,
            install_optimizer: false,
        }
    }

    #[test]
    fn the_locale_list_matches_the_table() {
        let list = locales();
        assert_eq!(list.len(), locales::LOCALES.len());
        assert_eq!(list[0].tag, "en-US");
        assert!(list.iter().any(|l| l.tag == "en-CA" && !l.display_language));
    }

    #[test]
    fn candidates_report_the_languages_on_the_media() {
        let usb = Root::media();
        usb.put("sources/lang.ini", "[Available UI Languages]\nfr-FR = 3\n");
        let found = candidates_in(&[drive("E:", DriveKind::Removable, &usb)], label_root);
        assert_eq!(found[0].languages, ["fr-FR"]);
    }

    #[test]
    fn real_roots_come_from_the_drive_id() {
        let root = Root::new();
        assert_eq!(drive_root(&drive("E:", DriveKind::Removable, &root)), PathBuf::from("E:\\"));
    }

    #[test]
    fn only_ready_non_system_install_media_are_candidates() {
        let usb = Root::media();
        let ssd = Root::media();
        let plain = Root::new();
        let iso = Root::media();
        let share = Root::media();
        let system = Root::media();
        let not_ready = Root::media();
        usb.put("autounattend.xml", "<theirs/>");
        usb.put("sources/$OEM$/$$/Panther/unattend.xml", "<x/>");
        let mut system_drive = drive("C:", DriveKind::Fixed, &system);
        system_drive.is_system = true;
        let mut empty_reader = drive("H:", DriveKind::Removable, &not_ready);
        empty_reader.scannable = false;
        let drives = [
            system_drive,
            drive("D:", DriveKind::Fixed, &plain),
            drive("E:", DriveKind::Removable, &usb),
            drive("F:", DriveKind::Fixed, &ssd),
            drive("G:", DriveKind::Optical, &iso),
            empty_reader,
            drive("Z:", DriveKind::Network, &share),
        ];
        let found = candidates_in(&drives, label_root);
        assert_eq!(found.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["E:", "F:"]);
        assert!(found[0].removable);
        assert_eq!(found[0].answer_file, AnswerFileState::Other);
        assert!(found[0].creator_answer_file);
        assert_eq!(found[0].free, 40);
        assert!(!found[1].removable);
        assert_eq!(found[1].answer_file, AnswerFileState::None);
        assert!(!found[1].creator_answer_file);
    }

    #[test]
    fn write_then_list_then_remove() {
        let usb = Root::media();
        let drives = [drive("E:", DriveKind::Removable, &usb)];
        let out = write_in(&drives, "e:", &options("Sam"), false, None, label_root).unwrap();
        assert!(out.paths[0].ends_with("autounattend.xml"));
        assert!(out.paths[1].ends_with("unattend.xml"));
        let expected = preview(&options("Sam")).unwrap();
        for path in &out.paths {
            assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
        }
        assert_eq!(candidates_in(&drives, label_root)[0].answer_file, AnswerFileState::Ours);
        media::remove_from_root(&find_root(&drives, "E:", label_root).unwrap()).unwrap();
        assert_eq!(candidates_in(&drives, label_root)[0].answer_file, AnswerFileState::None);
    }

    #[test]
    fn unknown_and_unsuitable_drives_are_refused() {
        let usb = Root::media();
        let plain = Root::new();
        let iso = Root::media();
        let system = Root::media();
        let mut system_drive = drive("C:", DriveKind::Fixed, &system);
        system_drive.is_system = true;
        let drives = [
            system_drive,
            drive("D:", DriveKind::Fixed, &plain),
            drive("E:", DriveKind::Removable, &usb),
            drive("G:", DriveKind::Optical, &iso),
        ];
        assert!(matches!(write_in(&drives, "Q:", &options("Sam"), false, None, label_root), Err(AppError::NotFound(_))));
        assert!(matches!(write_in(&drives, "E:\\", &options("Sam"), false, None, label_root), Err(AppError::NotFound(_))));
        for id in ["C:", "D:", "G:"] {
            assert!(matches!(write_in(&drives, id, &options("Sam"), true, None, label_root), Err(AppError::Refused(_))), "{id}");
            assert!(matches!(find_root(&drives, id, label_root), Err(AppError::Refused(_))), "{id}");
        }
        for root in [&plain, &iso, &system] {
            assert!(!root.0.join("autounattend.xml").exists());
            assert!(!root.0.join("unattend.xml").exists());
        }
    }

    #[test]
    fn bad_options_never_reach_the_drive() {
        let usb = Root::media();
        let drives = [drive("E:", DriveKind::Removable, &usb)];
        assert!(matches!(write_in(&drives, "E:", &options("Administrator"), false, None, label_root), Err(AppError::Refused(_))));
        assert!(!usb.0.join("autounattend.xml").exists());
        assert!(!usb.0.join("unattend.xml").exists());
        assert!(matches!(preview(&options("")), Err(AppError::Refused(_))));
    }

    /// A scratch "install folder": an exe path and the installer beside it, `len` bytes long.
    fn app_with_installer(len: usize) -> (Root, PathBuf) {
        let dir = Root::new();
        std::fs::write(dir.0.join(media::INSTALLER_FILE), vec![b'a'; len]).unwrap();
        let exe = dir.0.join("optimizer.exe");
        (dir, exe)
    }

    #[test]
    fn the_installer_beside_the_exe_is_found_missing_or_too_small() {
        let (dir, exe) = app_with_installer(200 * 1024);
        assert_eq!(installer_beside(&exe), Some(dir.0.join("Optimizer-setup.exe")));
        let (_small_dir, small_exe) = app_with_installer(10);
        assert_eq!(installer_beside(&small_exe), None);
        let empty = Root::new();
        assert_eq!(installer_beside(&empty.0.join("optimizer.exe")), None);
    }

    #[test]
    fn the_installer_option_needs_the_installer_beside_the_app() {
        let usb = Root::media();
        let drives = [drive("E:", DriveKind::Removable, &usb)];
        let mut o = options("Sam");
        o.install_optimizer = true;
        let (_small_dir, small_exe) = app_with_installer(10);
        let empty = Root::new();
        let missing = empty.0.join("optimizer.exe");
        for exe in [None, Some(small_exe.as_path()), Some(missing.as_path())] {
            let err = write_in(&drives, "E:", &o, false, exe, label_root).unwrap_err();
            assert!(matches!(&err, AppError::Refused(m) if m.contains("doesn't have its installer next to it")), "{err:?}");
        }
        assert!(!usb.0.join("autounattend.xml").exists());
    }

    #[test]
    fn the_installer_is_copied_only_when_the_option_is_on() {
        let usb = Root::media();
        let mut roomy = drive("E:", DriveKind::Removable, &usb);
        roomy.free = u64::MAX;
        let drives = [roomy];
        let (_dir, exe) = app_with_installer(200 * 1024);
        let out = write_in(&drives, "E:", &options("Sam"), false, Some(&exe), label_root).unwrap();
        assert_eq!(out.installer_path, None);
        assert!(!usb.0.join("OptimizerSetup").exists());
        assert!(!candidates_in(&drives, label_root)[0].installer);
        assert!(!std::fs::read_to_string(&out.paths[0]).unwrap().contains("FirstLogonCommands"));

        let mut on = options("Sam");
        on.install_optimizer = true;
        let out = write_in(&drives, "E:", &on, false, Some(&exe), label_root).unwrap();
        assert!(out.installer_path.is_some());
        assert!(candidates_in(&drives, label_root)[0].installer);
        assert!(std::fs::read_to_string(&out.paths[0]).unwrap().contains("FirstLogonCommands"));
    }
}
