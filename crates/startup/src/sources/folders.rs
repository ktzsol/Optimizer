//! Startup-folder entries. Shortcuts are read with `IPersistFile::Load` and never
//! `Resolve`d: resolving can search the disk and rewrite the `.lnk`.

use std::path::{Path, PathBuf};

use core_types::{StartupScope, StartupSource};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink};
use windows::core::{Interface, PCWSTR};

use super::registry::{approved_state, approved_toggle};
use crate::com::ComGuard;
use crate::raw::{ApprovedKey, Hive, RawEntry};

const STARTUP_SUBPATH: &str = r"Microsoft\Windows\Start Menu\Programs\Startup";
const COMMON_STARTUP_SUBPATH: &str = r"Microsoft\Windows\Start Menu\Programs\StartUp";

/// Target and arguments stored in a shortcut, or `None` for links with no filesystem path
/// (MSI-advertised or shell-namespace-only links).
fn read_link(path: &Path) -> Option<(String, String)> {
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    // SAFETY: COM is initialised by the caller's `ComGuard`; all pointers passed below are to
    // live local buffers.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut target = [0u16; 1024];
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
        let mut args = [0u16; 2048];
        let _ = link.GetArguments(&mut args);
        let to_string = |buf: &[u16]| {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len])
        };
        let target = to_string(&target);
        (!target.is_empty()).then(|| (target, to_string(&args)))
    }
}

fn quoted(path: &str) -> String {
    if path.contains(' ') && !path.starts_with('"') { format!("\"{path}\"") } else { path.to_owned() }
}

pub fn folder_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let com = ComGuard::new();
    let _guard = match com {
        Ok(g) => g,
        Err(e) => {
            warnings.push(format!("Startup folders: {e}"));
            return Vec::new();
        }
    };

    let mut dirs: Vec<(PathBuf, StartupScope, Hive)> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push((PathBuf::from(appdata).join(STARTUP_SUBPATH), StartupScope::User, Hive::User));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        dirs.push((PathBuf::from(program_data).join(COMMON_STARTUP_SUBPATH), StartupScope::Machine, Hive::Machine));
    }

    let mut out = Vec::new();
    for (dir, scope, hive) in dirs {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for item in read.flatten() {
            let path = item.path();
            if !path.is_file() {
                continue;
            }
            let file_name = item.file_name().to_string_lossy().into_owned();
            if file_name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }

            let is_link = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
            let command = if is_link {
                match read_link(&path) {
                    Some((target, args)) if args.trim().is_empty() => quoted(&target),
                    Some((target, args)) => format!("{} {}", quoted(&target), args.trim()),
                    // Unresolved links are shown by their own path so they still appear.
                    None => quoted(&path.to_string_lossy()),
                }
            } else {
                quoted(&path.to_string_lossy())
            };

            out.push(RawEntry {
                name: file_name.clone(),
                source: StartupSource::StartupFolder,
                scope,
                location: dir.to_string_lossy().into_owned(),
                command,
                state: approved_state(hive, ApprovedKey::StartupFolder, &file_name),
                toggle: approved_toggle(hive, ApprovedKey::StartupFolder, &file_name),
                target_override: None,
                winlogon_deviation: None,
                group: None,
                note: None,
                dependents: Vec::new(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_only_wraps_paths_with_spaces() {
        assert_eq!(quoted("C:\\a\\b.exe"), "C:\\a\\b.exe");
        assert_eq!(quoted("C:\\a b\\c.exe"), "\"C:\\a b\\c.exe\"");
        assert_eq!(quoted("\"C:\\a b\\c.exe\""), "\"C:\\a b\\c.exe\"");
    }

    #[test]
    fn shortcut_round_trip_reads_target_and_arguments() {
        // Build a real .lnk in a temp dir with the same COM API, then read it back.
        use windows::Win32::System::Com::IPersistFile;
        use windows::core::HSTRING;
        let _guard = ComGuard::new().expect("com");
        let dir = std::env::temp_dir().join(format!("optimizer-lnk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lnk = dir.join("t.lnk");
        // SAFETY: COM initialised above; strings outlive each call.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from("C:\\Windows\\System32\\notepad.exe")).unwrap();
            link.SetArguments(&HSTRING::from("--hello world")).unwrap();
            let file: IPersistFile = link.cast().unwrap();
            file.Save(&HSTRING::from(lnk.to_string_lossy().as_ref()), true).unwrap();
        }
        let (target, args) = read_link(&lnk).expect("link readable");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(target.to_lowercase().ends_with("notepad.exe"), "{target}");
        assert_eq!(args, "--hello world");
    }

    #[test]
    fn this_machines_startup_folders_load() {
        let mut warnings = Vec::new();
        let entries = folder_entries(&mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        for e in &entries {
            assert!(!e.command.is_empty());
            assert!(!e.name.eq_ignore_ascii_case("desktop.ini"));
        }
    }
}
