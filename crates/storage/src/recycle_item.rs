//! Sends one item of a storage scan to the Recycle Bin.
//!
//! The app runs elevated, so this is built defensively:
//! * [`Policy`] is a pure, lexical deny list (system, user-root and cloud locations, drives with no
//!   Recycle Bin, other people's profiles, the app's own data).
//! * [`pin`] walks to the item handle-relative from the volume root and keeps every ancestor open
//!   (without DELETE sharing) while the shell moves the item, so no ancestor can be renamed or
//!   replaced by a junction in that window.
//! * [`ShellRecycler`] drives `IFileOperation` with flags that make a permanent delete impossible:
//!   the operation is vetoed in `PreDeleteItem` unless the shell says it will recycle, and success
//!   is only reported when the shell hands back the recycled copy.

use std::path::Path;
use std::sync::{Arc, Mutex};

use core_types::{AppError, DriveKind};
use windows::Win32::Globalization::CompareStringOrdinal;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_EARLYFAILURE,
    FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::core::{HRESULT, PCWSTR, Ref, implement};

use crate::cleanup::catalog::Env;
use crate::cleanup::guard::normalize;
use crate::cleanup::nt::{self, Handle, Intent, Status};

// ---------------------------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------------------------

/// Why an item may not be sent to the Recycle Bin from here. `Display` is the user-facing reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The path is ambiguous or not a plain absolute drive path.
    Unusable(String),
    /// The location rules could not be built, so nothing is allowed.
    PolicyUnavailable,
    /// Removable, network, optical, RAM and unknown drives have no Recycle Bin: it would be permanent.
    NoRecycleBin(DriveKind),
    DriveRoot,
    SystemLocation(&'static str),
    WindowsOld,
    DriveRootFile,
    UserRoot,
    OtherProfile,
    KnownFolder,
    OneDrive,
    AppData,
    OtherAccount,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unusable(why) => write!(f, "that path can't be used here ({why})"),
            Self::PolicyUnavailable => write!(f, "the protected locations couldn't be determined, so nothing is moved"),
            Self::NoRecycleBin(kind) => write!(
                f,
                "{} drives have no Recycle Bin, so the item would be deleted permanently",
                match kind {
                    DriveKind::Removable => "removable",
                    DriveKind::Network => "network",
                    DriveKind::Optical => "optical",
                    DriveKind::RamDisk => "RAM",
                    _ => "this kind of",
                }
            ),
            Self::DriveRoot => write!(f, "a whole drive can't be moved to the Recycle Bin"),
            Self::SystemLocation(what) => write!(f, "{what} is part of Windows or an installed program and isn't touched from here"),
            Self::WindowsOld => write!(
                f,
                "Windows.old holds your previous Windows installation; remove it from Settings > System > Storage"
            ),
            Self::DriveRootFile => write!(f, "this is a Windows system file (page, hibernation or dump file)"),
            Self::UserRoot => write!(f, "this is a user profile folder or the folder that holds them"),
            Self::OtherProfile => write!(f, "this belongs to another user account"),
            Self::KnownFolder => write!(
                f,
                "this is one of your standard folders (Documents, Desktop, AppData...); open it and choose items inside"
            ),
            Self::OneDrive => write!(
                f,
                "this is inside OneDrive, where removing it also deletes the cloud copy; remove it with OneDrive instead"
            ),
            Self::AppData => write!(f, "this is the app's own data"),
            Self::OtherAccount => write!(
                f,
                "the app is running as a different administrator; the item would go to their Recycle Bin"
            ),
        }
    }
}

fn is_same_or_under(path: &str, base: &str) -> bool {
    path == base || path.strip_prefix(base).is_some_and(|rest| rest.starts_with('\\'))
}

fn is_ancestor_of(path: &str, other: &str) -> bool {
    other.strip_prefix(path).is_some_and(|rest| rest.starts_with('\\'))
}

/// Whether a (lower-case) component looks like a generated 8.3 short name such as `progra~1`.
fn looks_like_short_name(component: &str) -> bool {
    let (stem, ext) = component.rsplit_once('.').unwrap_or((component, ""));
    if stem.len() > 8 || ext.len() > 3 {
        return false;
    }
    stem.rsplit_once('~').is_some_and(|(head, digits)| !head.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Locations that are never moved to the Recycle Bin. Built from the trustworthy [`Env`].
#[derive(Debug, Clone)]
pub struct Policy {
    ok: bool,
    system_root: String,
    program_files: Vec<String>,
    program_data: String,
    profile: String,
    users_dirs: Vec<String>,
    /// Exactly these, and anything above them, are refused; their contents are allowed.
    known_folders: Vec<String>,
    onedrive: Vec<String>,
    /// The app's own data directories (more than one when data and WebView2 cache are apart).
    app_data: Vec<String>,
}

impl Policy {
    pub fn from_env(env: &Env) -> Self {
        let norm = |p: &Path| normalize(&p.to_string_lossy()).ok();
        let system_root = norm(&env.system_root);
        let program_data = norm(&env.program_data);
        let profile = norm(&env.profile);
        let ok = system_root.is_some() && program_data.is_some() && profile.is_some();
        let profile_s = profile.clone().unwrap_or_default();

        // The folder that holds the profiles: the profile's parent, and `<system drive>\Users`.
        let mut users_dirs = Vec::new();
        if let Some((parent, _)) = profile_s.rsplit_once('\\').filter(|(p, _)| p.len() > 2) {
            users_dirs.push(parent.to_owned());
        }
        if let Some(root) = system_root.as_deref().and_then(|s| s.get(..2)) {
            let users = format!(r"{root}\users");
            if !users_dirs.contains(&users) {
                users_dirs.push(users);
            }
        }

        let is_onedrive = |p: &&std::path::PathBuf| {
            p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("onedrive"))
        };
        let onedrive = env.user_data.iter().filter(is_onedrive).filter_map(|p| norm(p)).collect();

        let mut known_folders: Vec<String> =
            env.user_data.iter().filter(|p| !is_onedrive(p)).filter_map(|p| norm(p)).collect();
        for sub in ["Documents", "Desktop", "Downloads", "Pictures", "Videos", "Music"] {
            known_folders.extend(norm(&env.profile.join(sub)));
        }
        for sub in [r"AppData", r"AppData\Local", r"AppData\LocalLow", r"AppData\Roaming"] {
            known_folders.extend(norm(&env.profile.join(sub)));
        }
        known_folders.extend(norm(&env.local_app_data));
        if let Some(parent) = env.local_app_data.parent() {
            known_folders.extend(norm(parent));
        }
        known_folders.sort();
        known_folders.dedup();

        Self {
            ok,
            system_root: system_root.unwrap_or_default(),
            program_files: env.program_files.iter().filter_map(|p| norm(p)).collect(),
            program_data: program_data.unwrap_or_default(),
            profile: profile_s,
            users_dirs,
            known_folders,
            onedrive,
            app_data: Vec::new(),
        }
    }

    /// Adds one of the app's own data directories to the protected set.
    pub fn with_app_data(mut self, dir: &Path) -> Self {
        let normalized = normalize(&dir.to_string_lossy()).ok();
        // Without a usable location for the app's own data nothing is allowed (fail closed).
        self.ok &= normalized.is_some();
        self.app_data.extend(normalized);
        self
    }

    /// Whether the item at `path` may be sent to the Recycle Bin. Pure and lexical; the
    /// handle-based checks in [`pin`] cover what a string can't know (links, hard links, swaps).
    pub fn check(&self, path: &str, drive_kind: DriveKind, other_account: bool) -> Result<(), Refusal> {
        let n = normalize(path).map_err(|d| Refusal::Unusable(d.to_string()))?;
        if !self.ok {
            return Err(Refusal::PolicyUnavailable);
        }
        if drive_kind != DriveKind::Fixed {
            return Err(Refusal::NoRecycleBin(drive_kind));
        }
        if n.len() == 2 {
            return Err(Refusal::DriveRoot);
        }
        let components: Vec<&str> = n[3..].split('\\').collect();
        if components.iter().any(|c| looks_like_short_name(c)) {
            return Err(Refusal::Unusable("short 8.3 file name".to_owned()));
        }
        let first = components[0];

        if first == "windows.old" {
            return Err(Refusal::WindowsOld);
        }
        if is_same_or_under(&n, &self.system_root) {
            return Err(Refusal::SystemLocation("The Windows folder"));
        }
        if first.starts_with("program files") || self.program_files.iter().any(|pf| is_same_or_under(&n, pf)) {
            return Err(Refusal::SystemLocation("Program Files"));
        }
        if is_same_or_under(&n, &self.program_data) {
            return Err(Refusal::SystemLocation("ProgramData"));
        }
        if components.iter().any(|c| matches!(*c, "system volume information" | "$recycle.bin"))
            || matches!(first, "recovery" | "$winreagent" | "config.msi")
        {
            return Err(Refusal::SystemLocation("This system folder"));
        }
        let root_file = matches!(first, "pagefile.sys" | "hiberfil.sys" | "swapfile.sys") || first.starts_with("dumpstack.log");
        if components.len() == 1 && root_file {
            return Err(Refusal::DriveRootFile);
        }

        // The profile, the folder holding profiles, and anything above the profile.
        if n == self.profile || is_ancestor_of(&n, &self.profile) {
            return Err(Refusal::UserRoot);
        }
        for dir in &self.users_dirs {
            if n == *dir {
                return Err(Refusal::UserRoot);
            }
            if is_same_or_under(&n, dir) && !is_ancestor_of(&self.profile, &n) {
                return Err(Refusal::OtherProfile);
            }
        }
        if self.known_folders.iter().any(|f| n == *f || is_ancestor_of(&n, f)) {
            return Err(Refusal::KnownFolder);
        }
        if self.onedrive.iter().any(|o| is_same_or_under(&n, o)) {
            return Err(Refusal::OneDrive);
        }
        if self.app_data.iter().any(|app| is_same_or_under(&n, app) || is_ancestor_of(&n, app)) {
            return Err(Refusal::AppData);
        }
        if other_account {
            return Err(Refusal::OtherAccount);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Pinned open
// ---------------------------------------------------------------------------------------------

/// The ancestors of the item, held open until dropped. While this is alive none of them can be
/// renamed, deleted or replaced (they are opened without DELETE sharing).
pub struct Pinned {
    _ancestors: Vec<Handle>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn same_path(a: &str, b: &str) -> bool {
    let (a, b) = (wide(a.trim_end_matches('\\')), wide(b.trim_end_matches('\\')));
    // SAFETY: both slices are valid for their lengths.
    unsafe { CompareStringOrdinal(&a, &b, true).0 == 2 }
}

fn gone() -> AppError {
    AppError::Refused("it's gone since the scan; scan the drive again".to_owned())
}

fn open_error(what: &str, st: Status) -> AppError {
    if st.is_missing() {
        gone()
    } else if st == Status::ACCESS_DENIED {
        AppError::Refused(format!("access to {what} was denied"))
    } else {
        AppError::Refused(format!("{what} couldn't be checked (status {:#010x})", st.0 as u32))
    }
}

/// Opens `expected` by walking from its volume root one component at a time and checks it is
/// exactly what the scan saw: no link on the way, no link at the end, not a multiply hard-linked
/// file, and the same final path. Returns the held ancestors; the item's own handle is closed.
pub fn pin(expected: &str) -> Result<Pinned, AppError> {
    let unified = expected.strip_prefix(r"\\?\").unwrap_or(expected).replace('/', "\\");
    let trimmed = unified.trim_end_matches('\\');
    let (drive, rest) = trimmed.split_at_checked(2).ok_or_else(|| AppError::Refused("not a drive path".into()))?;
    let components: Vec<&str> = rest.split('\\').filter(|c| !c.is_empty()).collect();
    if !drive.ends_with(':') || components.is_empty() {
        return Err(AppError::Refused("not an item below a drive root".into()));
    }

    let mut handles = vec![
        nt::open(None, &wide(&format!(r"\??\{drive}\")), Intent::Walk).map_err(|s| open_error("the drive", s))?,
    ];
    let (last, ancestors) = components.split_last().ok_or_else(gone)?;
    for component in ancestors {
        let parent = handles.last().ok_or_else(gone)?;
        let h = nt::open(Some(parent), &wide(component), Intent::Walk).map_err(|s| open_error(component, s))?;
        let (attrs, _) = nt::attribute_tag(&h).map_err(|s| open_error(component, s))?;
        if attrs & nt::ATTR_REPARSE_POINT != 0 {
            return Err(AppError::Refused(format!("{component} is a link, so the item's location is redirected")));
        }
        handles.push(h);
    }

    let parent = handles.last().ok_or_else(gone)?;
    let item = nt::open(Some(parent), &wide(last), Intent::InspectAny).map_err(|s| open_error(last, s))?;
    let (attrs, _tag) = nt::attribute_tag(&item).map_err(|s| open_error(last, s))?;
    if attrs & nt::ATTR_REPARSE_POINT != 0 {
        return Err(AppError::Refused("links and cloud files aren't moved from here".to_owned()));
    }
    let info = nt::standard(&item).map_err(|s| open_error(last, s))?;
    if info.delete_pending {
        return Err(gone());
    }
    if attrs & nt::ATTR_DIRECTORY == 0 && info.links > 1 {
        return Err(AppError::Refused(
            "this file has other hard links; moving it would not free its space".to_owned(),
        ));
    }
    match nt::final_path(&item) {
        Some(actual) if same_path(&actual, trimmed) => {}
        Some(_) => {
            return Err(AppError::Refused("the item is no longer where the scan found it; scan again".to_owned()));
        }
        None => return Err(AppError::Refused("couldn't confirm where the item is".to_owned())),
    }
    drop(item);
    Ok(Pinned { _ancestors: handles })
}

// ---------------------------------------------------------------------------------------------
// Shell recycler
// ---------------------------------------------------------------------------------------------

pub trait Recycler: Send + Sync {
    fn recycle(&self, path: &Path) -> Result<(), AppError>;
}

#[derive(Default)]
struct SinkState {
    pre_flags: Option<u32>,
    would_be_permanent: bool,
    deleted: Option<(HRESULT, bool)>,
}

/// Vetoes any delete the shell does not intend to recycle, and records what happened.
#[implement(IFileOperationProgressSink)]
struct Sink {
    state: Arc<Mutex<SinkState>>,
}

fn s_ok() -> windows::core::Result<()> {
    Ok(())
}

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        s_ok()
    }
    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        s_ok()
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        s_ok()
    }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> windows::core::Result<()> {
        s_ok()
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        s_ok()
    }
    fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> windows::core::Result<()> {
        s_ok()
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        s_ok()
    }
    fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> windows::core::Result<()> {
        s_ok()
    }
    fn PreDeleteItem(&self, dwflags: u32, _: Ref<IShellItem>) -> windows::core::Result<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pre_flags = Some(dwflags);
        if dwflags & (TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32) == 0 {
            st.would_be_permanent = true;
            // HRESULT_FROM_WIN32(ERROR_CANCELLED): vetoes the delete.
            return Err(windows::core::Error::from_hresult(HRESULT::from_win32(1223)));
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, hrdelete: HRESULT, psinewlycreated: Ref<IShellItem>) -> windows::core::Result<()> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.deleted = Some((hrdelete, !psinewlycreated.is_null()));
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        s_ok()
    }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> windows::core::Result<()> {
        s_ok()
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        s_ok()
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        s_ok()
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        s_ok()
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        s_ok()
    }
}

fn describe(hr: HRESULT) -> String {
    let message = windows::core::Error::from_hresult(hr).message();
    let message = message.trim();
    if message.is_empty() { format!("{:#010x}", hr.0 as u32) } else { format!("{message} ({:#010x})", hr.0 as u32) }
}

/// The real thing: `IFileOperation` on a dedicated STA thread.
pub struct ShellRecycler;

impl ShellRecycler {
    /// Like [`Recycler::recycle`], also returning the `dwFlags` `PreDeleteItem` was called with.
    pub fn recycle_logged(&self, path: &Path) -> (Result<(), AppError>, Option<u32>) {
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let state = Arc::new(Mutex::new(SinkState::default()));
        let thread_state = Arc::clone(&state);
        let spawned = std::thread::Builder::new().name("recycle-item".to_owned()).spawn(move || {
            // SAFETY: init/uninit are paired on this thread, and every COM object created in
            // `perform` is dropped before CoUninitialize.
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let result = perform(&wide, &thread_state);
            if initialized {
                // SAFETY: matches the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            result
        });
        let result = match spawned {
            Ok(handle) => handle
                .join()
                .unwrap_or_else(|_| Err(AppError::Internal("the Recycle Bin thread stopped unexpectedly".to_owned()))),
            Err(e) => Err(AppError::Internal(e.to_string())),
        };
        let flags = state.lock().unwrap_or_else(|e| e.into_inner()).pre_flags;
        (result, flags)
    }
}

impl Recycler for ShellRecycler {
    fn recycle(&self, path: &Path) -> Result<(), AppError> {
        self.recycle_logged(path).0
    }
}

fn perform(wide_path: &[u16], state: &Arc<Mutex<SinkState>>) -> Result<(), AppError> {
    let refused = |what: &str, e: &windows::core::Error| AppError::Refused(format!("{what}: {}", describe(e.code())));
    // SAFETY: COM calls on objects created below on this STA thread; `wide_path` is NUL-terminated
    // and outlives the calls.
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| refused("the shell couldn't start the move", &e))?;
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT | FOF_NOERRORUI
                | FOFX_EARLYFAILURE,
        )
        .map_err(|e| refused("the shell couldn't be set up", &e))?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide_path.as_ptr()), None)
            .map_err(|e| refused("the shell couldn't open the item", &e))?;
        let sink: IFileOperationProgressSink = Sink { state: Arc::clone(state) }.into();
        op.DeleteItem(&item, None).map_err(|e| refused("the shell refused the item", &e))?;
        let cookie = op.Advise(&sink).map_err(|e| refused("the shell couldn't be monitored", &e))?;
        let performed = op.PerformOperations();
        let aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool());
        let _ = op.Unadvise(cookie);

        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        if st.would_be_permanent {
            return Err(AppError::Refused(
                "too large for the Recycle Bin, or the drive has no Recycle Bin; nothing was deleted".to_owned(),
            ));
        }
        if let Err(e) = performed {
            return Err(refused("the shell couldn't move it", &e));
        }
        if aborted.unwrap_or(true) {
            return Err(AppError::Refused("the move was cancelled; nothing was deleted".to_owned()));
        }
        match st.deleted {
            Some((hr, _)) if hr.is_err() => Err(AppError::Refused(format!("the shell couldn't move it: {}", describe(hr)))),
            Some((_, true)) => Ok(()),
            Some((_, false)) => Err(AppError::Internal(
                "the item was deleted permanently instead of being recycled".to_owned(),
            )),
            None => Err(AppError::Internal("the shell gave no result, so it is unknown whether the item was moved".to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn env() -> Env {
        let p = |s: &str| PathBuf::from(s);
        Env {
            profile: p(r"C:\Users\Me"),
            local_app_data: p(r"C:\Users\Me\AppData\Local"),
            program_data: p(r"C:\ProgramData"),
            system_root: p(r"C:\Windows"),
            system32: p(r"C:\Windows\System32"),
            program_files: vec![p(r"C:\Program Files"), p(r"C:\Program Files (x86)")],
            user_data: vec![
                p(r"C:\Users\Me\Documents"),
                p(r"C:\Users\Me\Desktop"),
                p(r"D:\Downloads"), // a redirected known folder
                p(r"C:\Users\Me\Pictures"),
                p(r"C:\Users\Me\Videos"),
                p(r"C:\Users\Me\Music"),
                p(r"C:\Users\Me\OneDrive"),
                p(r"C:\Users\Me\OneDrive - Contoso"),
            ],
            redirected: false,
        }
    }

    fn policy() -> Policy {
        Policy::from_env(&env()).with_app_data(Path::new(r"C:\Users\Me\AppData\Local\com.optimizer.app"))
    }

    fn allowed(path: &str) {
        assert_eq!(policy().check(path, DriveKind::Fixed, false), Ok(()), "{path}");
    }

    fn refused(path: &str) -> Refusal {
        policy().check(path, DriveKind::Fixed, false).expect_err(path)
    }

    #[test]
    fn ordinary_locations_are_allowed() {
        allowed(r"D:\Games\OldGame");
        allowed(r"C:\Users\Me\Downloads\big.iso");
        allowed(r"C:\Users\Me\AppData\Local\SomeApp\cache");
        allowed(r"C:\Users\Me\Documents\old\stuff");
        allowed(r"D:\Downloads\big.iso");
        allowed(r"C:\Windowsish\stuff");
        allowed(r"C:\Users\Me\AppData\Local\com.optimizer.appx");
        allowed(r"\\?\D:\Games\OldGame");
        allowed(r"d:\games\oldgame\");
        allowed("D:/Games/OldGame");
    }

    #[test]
    fn drives_without_a_recycle_bin_are_refused() {
        for kind in [DriveKind::Removable, DriveKind::Network, DriveKind::Optical, DriveKind::RamDisk, DriveKind::Unknown] {
            assert_eq!(policy().check(r"E:\stuff", kind, false), Err(Refusal::NoRecycleBin(kind)));
        }
    }

    #[test]
    fn drive_roots_and_drive_root_files() {
        assert_eq!(refused(r"C:\"), Refusal::DriveRoot);
        assert_eq!(refused("D:"), Refusal::DriveRoot);
        assert_eq!(refused(r"\\?\D:\"), Refusal::DriveRoot);
        for f in ["pagefile.sys", "hiberfil.sys", "swapfile.sys", "DumpStack.log", "DumpStack.log.tmp", "PAGEFILE.SYS"] {
            assert_eq!(refused(&format!(r"C:\{f}")), Refusal::DriveRootFile, "{f}");
            assert_eq!(refused(&format!(r"D:\{f}")), Refusal::DriveRootFile, "{f}");
        }
        allowed(r"D:\Games\pagefile.sys");
    }

    #[test]
    fn system_locations_are_refused() {
        for p in [
            r"C:\Windows",
            r"C:\windows\system32",
            r"C:\WINDOWS\Temp\x",
            r"\\?\C:\Windows\System32",
            r"C:\Program Files",
            r"C:\Program Files\Foo\bar.dll",
            r"C:\Program Files (x86)\Foo",
            r"D:\Program Files\Foo",
            r"C:\ProgramData",
            r"C:\ProgramData\Foo",
            r"C:\System Volume Information",
            r"D:\System Volume Information\x",
            r"C:\$Recycle.Bin",
            r"C:\$Recycle.Bin\S-1-5-21\x",
            r"D:\stuff\$Recycle.Bin",
            r"C:\Recovery",
            r"C:\Recovery\WindowsRE",
            r"C:\$WinREAgent",
            r"C:\Config.Msi",
        ] {
            assert!(matches!(refused(p), Refusal::SystemLocation(_)), "{p}: {:?}", refused(p));
        }
        allowed(r"D:\Recovery Backups\x");
    }

    #[test]
    fn windows_old_points_to_settings() {
        for p in [r"C:\Windows.old", r"C:\WINDOWS.OLD\Users", r"D:\windows.old"] {
            assert_eq!(refused(p), Refusal::WindowsOld, "{p}");
        }
        assert!(Refusal::WindowsOld.to_string().contains("Settings > System > Storage"));
    }

    #[test]
    fn profiles_are_refused_except_inside_the_current_one() {
        assert_eq!(refused(r"C:\Users"), Refusal::UserRoot);
        assert_eq!(refused(r"C:\users\"), Refusal::UserRoot);
        assert_eq!(refused(r"C:\Users\Me"), Refusal::UserRoot);
        assert_eq!(refused(r"C:\"), Refusal::DriveRoot);
        assert_eq!(refused(r"C:\Users\Public"), Refusal::OtherProfile);
        assert_eq!(refused(r"C:\Users\Public\Documents\x"), Refusal::OtherProfile);
        assert_eq!(refused(r"C:\Users\Other"), Refusal::OtherProfile);
        assert_eq!(refused(r"C:\Users\Other\Downloads\x.iso"), Refusal::OtherProfile);
        assert_eq!(refused(r"C:\Users\Default"), Refusal::OtherProfile);
        assert_eq!(refused(r"\\?\C:\USERS\OTHER\x"), Refusal::OtherProfile);
        // A sibling that merely shares the profile's name as a prefix is another profile.
        assert_eq!(refused(r"C:\Users\Me2\x"), Refusal::OtherProfile);
    }

    #[test]
    fn known_folders_and_their_parents_are_refused_but_contents_are_not() {
        for p in [
            r"C:\Users\Me\Documents",
            r"c:\users\me\documents\",
            r"C:\Users\Me\Desktop",
            r"C:\Users\Me\Downloads",
            r"C:\Users\Me\Pictures",
            r"C:\Users\Me\Videos",
            r"C:\Users\Me\Music",
            r"D:\Downloads",
            r"C:\Users\Me\AppData",
            r"C:\Users\Me\AppData\Local",
            r"C:\Users\Me\AppData\LocalLow",
            r"C:\Users\Me\AppData\Roaming",
            r"\\?\C:\Users\Me\AppData\Roaming",
        ] {
            assert_eq!(refused(p), Refusal::KnownFolder, "{p}");
        }
        allowed(r"C:\Users\Me\AppData\Roaming\SomeApp");
        allowed(r"C:\Users\Me\AppData\LocalLow\SomeApp");
        allowed(r"C:\Users\Me\Pictures\2020");
        allowed(r"C:\Users\Me\Other");
    }

    #[test]
    fn onedrive_is_refused() {
        for p in [r"C:\Users\Me\OneDrive", r"C:\Users\Me\OneDrive\Docs\x.docx", r"C:\Users\Me\OneDrive - Contoso\x"] {
            assert_eq!(refused(p), Refusal::OneDrive, "{p}");
        }
        assert!(Refusal::OneDrive.to_string().contains("OneDrive"));
    }

    #[test]
    fn the_apps_own_data_is_refused() {
        assert_eq!(refused(r"C:\Users\Me\AppData\Local\com.optimizer.app"), Refusal::AppData);
        assert_eq!(refused(r"C:\Users\Me\AppData\Local\com.optimizer.app\optimizer.db"), Refusal::AppData);
    }

    #[test]
    fn a_different_administrator_is_refused() {
        assert_eq!(policy().check(r"D:\Games\OldGame", DriveKind::Fixed, true), Err(Refusal::OtherAccount));
        assert_eq!(policy().check(r"D:\Games\OldGame", DriveKind::Fixed, false), Ok(()));
    }

    #[test]
    fn ambiguous_paths_and_short_names_are_refused() {
        for p in [
            r"C:\PROGRA~1\Foo",
            r"C:\Progra~1",
            r"C:\Users\Me\Downloads\x.",
            r"C:\Users\Me\Downloads\x ",
            r"C:\Windows.",
            r"D:\Games\..\Windows",
            r"D:\Games\.\x",
            r"D:\Games\Old*",
            r"D:\Games\x:stream",
            r"\\server\share\x",
            r"\\?\UNC\server\share\x",
            r"Games\x",
            "",
        ] {
            assert!(matches!(refused(p), Refusal::Unusable(_)), "{p:?}: {:?}", refused(p));
        }
        allowed(r"D:\Games\a~b");
    }

    #[test]
    fn a_policy_without_system_locations_allows_nothing() {
        let mut broken = env();
        broken.system_root = PathBuf::from("Windows");
        assert_eq!(
            Policy::from_env(&broken).check(r"D:\Games\OldGame", DriveKind::Fixed, false),
            Err(Refusal::PolicyUnavailable)
        );
    }

    // ----- pinned open -------------------------------------------------------------------

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("optimizer-recycle-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            // Resolve any 8.3 alias or link in the temp path itself so the expected path is canonical.
            let real = std::fs::canonicalize(&dir).unwrap();
            let real = PathBuf::from(real.to_string_lossy().strip_prefix(r"\\?\").unwrap_or(&real.to_string_lossy()).to_owned());
            Self(real)
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }

        fn s(&self, rel: &str) -> String {
            self.path(rel).to_string_lossy().into_owned()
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
            // Remove junctions first so remove_dir_all can't follow them.
            for name in ["jx", "jx2"] {
                let _ = std::fs::remove_dir(self.0.join(name));
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn refusal_text(r: Result<Pinned, AppError>) -> String {
        match r {
            Err(AppError::Refused(m)) => m,
            Err(other) => panic!("expected Refused, got {other:?}"),
            Ok(_) => panic!("expected a refusal"),
        }
    }

    #[test]
    fn pins_a_plain_file_and_a_plain_folder() {
        let fx = Fixture::new("plain");
        std::fs::create_dir_all(fx.path(r"a\b")).unwrap();
        std::fs::write(fx.path(r"a\b\f.txt"), b"x").unwrap();
        assert!(pin(&fx.s(r"a\b\f.txt")).is_ok());
        assert!(pin(&fx.s(r"a\b")).is_ok());
        assert!(pin(&fx.s(r"a\B\F.TXT")).is_ok(), "case differences are the same item");
        assert!(pin(&format!(r"\\?\{}", fx.s(r"a\b"))).is_ok());
    }

    #[test]
    fn a_junction_ancestor_is_refused() {
        let fx = Fixture::new("anc");
        std::fs::create_dir_all(fx.path("real")).unwrap();
        std::fs::write(fx.path(r"real\f.txt"), b"x").unwrap();
        if !fx.junction(&fx.path("jx"), &fx.path("real")) {
            eprintln!("could not create a junction here; skipping");
            return;
        }
        let why = refusal_text(pin(&fx.s(r"jx\f.txt")));
        assert!(why.contains("link"), "{why}");
    }

    #[test]
    fn an_item_that_is_a_junction_is_refused() {
        let fx = Fixture::new("item");
        std::fs::create_dir_all(fx.path("real")).unwrap();
        if !fx.junction(&fx.path("jx"), &fx.path("real")) {
            eprintln!("could not create a junction here; skipping");
            return;
        }
        let why = refusal_text(pin(&fx.s("jx")));
        assert!(why.contains("links and cloud files"), "{why}");
        assert!(fx.path("real").exists());
    }

    #[test]
    fn a_hard_linked_file_is_refused_but_a_single_link_is_not() {
        let fx = Fixture::new("hard");
        std::fs::write(fx.path("one.bin"), b"x").unwrap();
        assert!(pin(&fx.s("one.bin")).is_ok());
        std::fs::hard_link(fx.path("one.bin"), fx.path("two.bin")).unwrap();
        assert!(refusal_text(pin(&fx.s("one.bin"))).contains("hard links"));
        assert!(refusal_text(pin(&fx.s("two.bin"))).contains("hard links"));
    }

    #[test]
    fn a_final_path_mismatch_is_refused() {
        let fx = Fixture::new("mismatch");
        std::fs::create_dir_all(fx.path("Some Long Folder")).unwrap();
        std::fs::write(fx.path(r"Some Long Folder\f.txt"), b"x").unwrap();
        // The 8.3 alias opens the same file but is not the path that was scanned.
        let mut buf = vec![0u16; 1024];
        let long: Vec<u16> = fx.s(r"Some Long Folder").encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `long` is NUL-terminated and `buf` is writable for its length.
        let n = unsafe { windows::Win32::Storage::FileSystem::GetShortPathNameW(PCWSTR(long.as_ptr()), Some(&mut buf)) } as usize;
        if n == 0 || n >= buf.len() {
            eprintln!("8.3 names are not available here; skipping");
            return;
        }
        let short = String::from_utf16_lossy(&buf[..n]);
        if short.eq_ignore_ascii_case(&fx.s("Some Long Folder")) {
            eprintln!("8.3 names are not available here; skipping");
            return;
        }
        let why = refusal_text(pin(&format!(r"{short}\f.txt")));
        assert!(why.contains("no longer where"), "{why}");
    }

    #[test]
    fn a_missing_item_is_refused() {
        let fx = Fixture::new("missing");
        std::fs::create_dir_all(fx.path("a")).unwrap();
        assert!(refusal_text(pin(&fx.s(r"a\nope.txt"))).contains("gone"));
        assert!(refusal_text(pin(&fx.s(r"nodir\nope.txt"))).contains("gone"));
    }

    #[test]
    fn an_ancestor_cannot_be_renamed_while_pinned() {
        let fx = Fixture::new("held");
        std::fs::create_dir_all(fx.path(r"a\b")).unwrap();
        std::fs::write(fx.path(r"a\b\f.txt"), b"x").unwrap();
        let held = pin(&fx.s(r"a\b\f.txt")).unwrap();
        assert!(std::fs::rename(fx.path("a"), fx.path("a2")).is_err(), "pinned ancestor must not be renamable");
        assert!(std::fs::rename(fx.path(r"a\b"), fx.path(r"a\b2")).is_err());
        drop(held);
        assert!(std::fs::rename(fx.path("a"), fx.path("a2")).is_ok());
    }

    // ----- live shell --------------------------------------------------------------------

    #[test]
    #[ignore = "sends one temp file to the real Recycle Bin"]
    fn live_recycle_temp_file() {
        let name = format!(
            "optimizer-m3d-live-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(&name);
        std::fs::write(&path, b"optimizer M3d live recycle test; safe to delete").unwrap();
        assert!(path.exists());
        let (result, flags) = ShellRecycler.recycle_logged(&path);
        println!("PreDeleteItem dwFlags = {flags:?} (TSF_DELETE_RECYCLE_IF_POSSIBLE = 0x80)");
        println!("recycled temp file name: {name}");
        result.expect("the shell should recycle the temp file");
        assert!(!path.exists(), "the file should be gone from its folder");
        assert!(flags.is_some_and(|f| f & 0x80 != 0), "the shell must have announced a recycle");
    }
}
