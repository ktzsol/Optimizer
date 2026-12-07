//! The fixed list of things cleanup may remove. The UI can only name these ids.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_Profile,
    FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::GUID;

use super::guard::{Denied, Guard, normalize};

/// Where a category's files come from.
#[derive(Clone, Copy)]
pub enum Source {
    /// Directories whose *contents* are deleted (the directories themselves stay).
    Dirs(fn(&Env) -> Vec<PathBuf>),
    /// The current user's Recycle Bin (all drives), emptied through the shell.
    RecycleBin,
    /// A Disk Cleanup handler shipped with Windows, run on the system volume.
    Handler(&'static HandlerSpec),
}

/// A Disk Cleanup (`IEmptyVolumeCache2`) handler, identified by compiled-in constants only.
pub struct HandlerSpec {
    /// Subkey of `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches`.
    pub key_name: &'static str,
    pub clsid: GUID,
    /// File name inside the System32 directory, e.g. `thumbcache.dll`.
    pub dll: &'static str,
}

pub static THUMBS: HandlerSpec = HandlerSpec {
    key_name: "Thumbnail Cache",
    clsid: GUID::from_u128(0x889900c3_59f3_4c2f_ae21_a409ea01e605),
    dll: "thumbcache.dll",
};

pub static DOSVC: HandlerSpec = HandlerSpec {
    key_name: "Delivery Optimization Files",
    clsid: GUID::from_u128(0x4057c1ad_a51f_40bb_b960_22888ceb9812),
    dll: "domgmt.dll",
};

pub struct Category {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub needs_admin: bool,
    /// Lives in the signed-in user's profile (refused under over-the-shoulder elevation).
    pub per_user: bool,
    /// Items changed more recently than this are left alone (running programs).
    pub min_age_secs: u64,
    pub source: Source,
    /// Extra live condition; `Some(reason)` blocks the category. Checked at analyze time and
    /// again right before the category runs.
    pub precondition: Option<fn(&Env) -> Option<String>>,
}

/// Trustworthy locations. Nothing here comes from an environment variable or from per-user
/// shell-folder registry values an unprivileged process could redirect.
#[derive(Debug, Clone)]
pub struct Env {
    pub profile: PathBuf,
    pub local_app_data: PathBuf,
    pub program_data: PathBuf,
    pub system_root: PathBuf,
    /// From `GetSystemDirectoryW`; where handler DLLs are loaded from.
    pub system32: PathBuf,
    pub program_files: Vec<PathBuf>,
    pub user_data: Vec<PathBuf>,
    /// Set when the LocalAppData known folder is not `<profile>\AppData\Local`.
    pub redirected: bool,
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the returned string is copied and freed with CoTaskMemFree exactly once.
    unsafe {
        let pwstr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = pwstr.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(pwstr.0.cast_const().cast()));
        path
    }
}

fn system_directory() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is writable for its full length.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}

fn system32_directory() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is writable for its full length.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}

impl Env {
    pub fn from_system() -> Result<Self, String> {
        let profile = known_folder(&FOLDERID_Profile).ok_or("the profile folder could not be determined")?;
        let local_app_data = profile.join("AppData").join("Local");
        let reported = known_folder(&FOLDERID_LocalAppData);
        let redirected = reported.is_none_or(|r| !r.to_string_lossy().eq_ignore_ascii_case(&local_app_data.to_string_lossy()));

        let user_data = [
            &FOLDERID_Documents,
            &FOLDERID_Desktop,
            &FOLDERID_Downloads,
            &FOLDERID_Pictures,
            &FOLDERID_Videos,
            &FOLDERID_Music,
        ]
        .iter()
        .filter_map(|id| known_folder(id))
        .chain(["Documents", "Desktop", "Downloads", "Pictures", "Videos", "Music"].map(|d| profile.join(d)))
        .collect::<Vec<_>>();
        let mut user_data = user_data;
        // OneDrive roots (consumer and business) live directly under the profile.
        if let Ok(entries) = std::fs::read_dir(&profile) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().to_lowercase().starts_with("onedrive") {
                    user_data.push(e.path());
                }
            }
        }

        Ok(Self {
            profile,
            local_app_data,
            program_data: known_folder(&FOLDERID_ProgramData).ok_or("ProgramData could not be determined")?,
            system_root: system_directory().ok_or("the Windows folder could not be determined")?,
            system32: system32_directory().ok_or("the System32 folder could not be determined")?,
            program_files: [&FOLDERID_ProgramFiles, &FOLDERID_ProgramFilesX86]
                .iter()
                .filter_map(|id| known_folder(id))
                .collect(),
            user_data,
            redirected,
        })
    }

    pub fn guard(&self) -> Result<Guard, Denied> {
        let s = |p: &Path| p.to_string_lossy().into_owned();
        Guard::new(
            &s(&self.profile),
            // Folders redirected to a network share can't be a cleanup root anyway; skip them
            // instead of failing the whole guard.
            &self.user_data.iter().map(|p| s(p)).filter(|p| normalize(p).is_ok()).collect::<Vec<_>>(),
            &s(&self.system_root),
            &self.program_files.iter().map(|p| s(p)).collect::<Vec<_>>(),
            &s(&self.program_data),
            &s(&self.local_app_data),
        )
    }
}

/// `User Data`-style browser layout: `Default` and `Profile N` directories, each with cache leaves.
fn chromium_caches(base: PathBuf) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(&base) else { return Vec::new() };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_profile = name == "Default" || name.strip_prefix("Profile ").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()));
        if is_profile {
            for leaf in ["Cache", "Code Cache", "GPUCache"] {
                out.push(base.join(&name).join(leaf));
            }
        }
    }
    out
}

fn firefox_caches(base: PathBuf) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(&base) else { return Vec::new() };
    entries.flatten().filter(|e| e.path().is_dir()).map(|e| e.path().join("cache2")).collect()
}

pub fn categories() -> &'static [Category] {
    const DAY: u64 = 24 * 3600;
    static ALL: &[Category] = &[
        Category {
            id: "user_temp",
            name: "Your temporary files",
            description: "Files programs left in your Temp folder. Anything changed in the last 24 hours is kept.",
            needs_admin: false,
            per_user: true,
            min_age_secs: DAY,
            source: Source::Dirs(|e| vec![e.local_app_data.join("Temp")]),
            precondition: None,
        },
        Category {
            id: "windows_temp",
            name: "Windows temporary files",
            description: "Files in the system Temp folder. Anything changed in the last 7 days is kept.",
            needs_admin: true,
            per_user: false,
            min_age_secs: 7 * DAY,
            source: Source::Dirs(|e| vec![e.system_root.join("Temp")]),
            precondition: None,
        },
        Category {
            id: "crash_dumps",
            name: "Your crash dumps",
            description: "Memory dumps programs wrote after crashing (CrashDumps in your profile).",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.local_app_data.join("CrashDumps")]),
            precondition: None,
        },
        Category {
            id: "system_dumps",
            name: "System crash dumps",
            description: "Small memory dumps Windows wrote after a crash (Windows\\Minidump).",
            needs_admin: true,
            per_user: false,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.system_root.join("Minidump")]),
            precondition: None,
        },
        Category {
            id: "wer_reports",
            name: "Windows error reports",
            description: "Queued and archived crash reports (diagnostic history) kept by Windows Error Reporting.",
            needs_admin: true,
            per_user: false,
            min_age_secs: 0,
            source: Source::Dirs(|e| {
                let wer = e.program_data.join("Microsoft").join("Windows").join("WER");
                vec![wer.join("ReportQueue"), wer.join("ReportArchive")]
            }),
            precondition: None,
        },
        Category {
            id: "shader_cache",
            name: "DirectX shader cache",
            description: "Compiled shaders games and apps rebuild when needed. The first launch afterwards may stutter once.",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.local_app_data.join("D3DSCache")]),
            precondition: None,
        },
        Category {
            id: "browser_cache_edge",
            name: "Microsoft Edge cache",
            description: "Only Edge's cache folders (Cache, Code Cache, GPUCache). Close Edge first; passwords, history and cookies are not touched.",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| chromium_caches(e.local_app_data.join("Microsoft").join("Edge").join("User Data"))),
            precondition: None,
        },
        Category {
            id: "browser_cache_chrome",
            name: "Google Chrome cache",
            description: "Only Chrome's cache folders (Cache, Code Cache, GPUCache). Close Chrome first; passwords, history and cookies are not touched.",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| chromium_caches(e.local_app_data.join("Google").join("Chrome").join("User Data"))),
            precondition: None,
        },
        Category {
            id: "browser_cache_firefox",
            name: "Firefox cache",
            description: "Only Firefox's cache2 folders. Close Firefox first; passwords, history and cookies are not touched.",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| firefox_caches(e.local_app_data.join("Mozilla").join("Firefox").join("Profiles"))),
            precondition: None,
        },
        Category {
            id: "recycle_bin",
            name: "Recycle Bin",
            description: "Permanently removes everything you already deleted, on all drives.",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::RecycleBin,
            precondition: None,
        },
        Category {
            id: "wu_download",
            name: "Windows Update download cache",
            description: "Updates Windows has already downloaded. It downloads them again if it still needs them. Offered only while Windows Update is idle and no restart is pending.",
            needs_admin: true,
            per_user: false,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.system_root.join("SoftwareDistribution").join("Download")]),
            precondition: Some(super::precheck::wu_download_precondition),
        },
        Category {
            id: "thumbnail_cache",
            name: "Thumbnail cache",
            description: "Cached picture and video previews. Windows rebuilds them as you open folders; files Explorer has open are kept.",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Handler(&THUMBS),
            precondition: None,
        },
        Category {
            id: "delivery_optimization",
            name: "Delivery Optimization cache",
            description: "Update files Windows keeps to share with other PCs. Windows downloads them again if it needs them.",
            needs_admin: true,
            per_user: false,
            min_age_secs: 0,
            source: Source::Handler(&DOSVC),
            precondition: None,
        },
    ];
    ALL
}

#[cfg(test)]
pub fn find(id: &str) -> Option<&'static Category> {
    categories().iter().find(|c| c.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_env(root: &Path) -> Env {
        Env {
            profile: root.join("Users").join("Me"),
            local_app_data: root.join("Users").join("Me").join("AppData").join("Local"),
            program_data: root.join("ProgramData"),
            system_root: root.join("Windows"),
            system32: root.join("Windows").join("System32"),
            program_files: vec![root.join("Program Files")],
            user_data: vec![root.join("Users").join("Me").join("Documents")],
            redirected: false,
        }
    }

    #[test]
    fn ids_are_unique_and_found() {
        let mut ids: Vec<_> = categories().iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), categories().len());
        assert!(find("user_temp").is_some());
        assert!(find("../../Windows").is_none());
        assert!(find("").is_none());
    }

    #[test]
    fn every_catalog_root_passes_the_guard_and_none_is_user_data() {
        let env = fake_env(Path::new("C:\\"));
        let guard = env.guard().unwrap();
        for cat in categories() {
            let Source::Dirs(roots) = cat.source else { continue };
            // Browser categories enumerate the disk; the fake tree has none, so also try known leaves.
            let mut list = roots(&env);
            if list.is_empty() {
                list.push(env.local_app_data.join("Google").join("Chrome").join("User Data").join("Default").join("Cache"));
            }
            for root in list {
                guard.check_root(&root.to_string_lossy()).unwrap_or_else(|e| panic!("{}: {} ({e})", cat.id, root.display()));
            }
        }
    }

    #[test]
    fn chromium_profile_enumeration_only_yields_cache_leaves() {
        let dir = std::env::temp_dir().join(format!("optimizer-catalog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for p in ["Default", "Profile 1", "Profile 22", "Profile x", "System Profile", "Crashpad"] {
            std::fs::create_dir_all(dir.join(p)).unwrap();
        }
        let roots = chromium_caches(dir.clone());
        let leaves: std::collections::HashSet<_> =
            roots.iter().map(|r| r.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(leaves, ["Cache", "Code Cache", "GPUCache"].map(String::from).into_iter().collect());
        assert_eq!(roots.len(), 9, "Default + Profile 1 + Profile 22, three leaves each: {roots:?}");
        assert!(roots.iter().all(|r| !r.to_string_lossy().contains("Crashpad") && !r.to_string_lossy().contains("Profile x")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_environment_resolves_and_is_consistent() {
        let env = Env::from_system().unwrap();
        assert!(env.local_app_data.starts_with(&env.profile));
        assert!(env.system_root.join("System32").is_dir());
        for id in ["wu_download", "thumbnail_cache", "delivery_optimization"] {
            assert!(find(id).is_some(), "{id}");
        }
        for spec in [&THUMBS, &DOSVC] {
            assert!(env.system32.join(spec.dll).is_file(), "{}", spec.dll);
        }
        let guard = env.guard().unwrap();
        assert!(guard.check_root(&env.local_app_data.join("Temp").to_string_lossy()).is_ok() || env.redirected);
        assert!(guard.check_root(&env.profile.to_string_lossy()).is_err());
        assert!(guard.check_root(&env.system_root.join("System32").to_string_lossy()).is_err());
    }
}
