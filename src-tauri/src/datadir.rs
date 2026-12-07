//! The admin-only data folder under `%ProgramData%\com.ktzsol.optimizer\<user SID>`.
//!
//! The elevated app keeps its history, tweak baselines and registry backups here. `%LOCALAPPDATA%`
//! is writable by the unelevated user, who could otherwise plant a database or backup that the
//! elevated process later trusts. Standard users can create folders directly under
//! `%ProgramData%`, so an existing folder is only trusted if an administrator owns it.

use std::path::PathBuf;

/// Name of the base folder under `%ProgramData%`. Must be a name no other software uses: the base
/// folder is locked down, and a non-admin-owned folder of that name is moved aside.
const BASE_DIR_NAME: &str = "com.ktzsol.optimizer";

/// SIDs allowed to own the data folders: `BUILTIN\Administrators` and `SYSTEM`.
const TRUSTED_OWNERS: [&str; 2] = ["S-1-5-32-544", "S-1-5-18"];

/// Owner Administrators, protected DACL (no inheritance from the parent), SYSTEM and
/// Administrators full control, inherited by every file and subfolder.
#[cfg(windows)]
const SDDL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// True when `owner_sid` (string form) may own a data folder.
fn owner_allowed(owner_sid: &str) -> bool {
    TRUSTED_OWNERS.iter().any(|t| t.eq_ignore_ascii_case(owner_sid))
}

/// True when `s` looks like a SID string (`S-1-` then digit groups), so it is safe to use as a
/// folder name.
fn is_sid_string(s: &str) -> bool {
    s.strip_prefix("S-1-")
        .is_some_and(|rest| rest.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
}

/// Resolves (creating and locking down if needed) the secure data folder.
/// Returns `Err` when the process is not elevated or anything fails; the caller then falls back.
#[cfg(windows)]
pub fn secure_data_dir() -> Result<PathBuf, String> {
    imp::secure_data_dir()
}

#[cfg(not(windows))]
pub fn secure_data_dir() -> Result<PathBuf, String> {
    Err("not elevated".to_owned())
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    use core_types::wide;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
        SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_ELEVATION,
        TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::UI::Shell::{FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    use windows::core::{PCWSTR, PWSTR};

    use super::{SDDL, is_sid_string, owner_allowed};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    /// Owns a process token handle.
    struct Token(HANDLE);

    impl Token {
        fn open() -> Result<Self, String> {
            let mut h = HANDLE::default();
            // SAFETY: GetCurrentProcess is a pseudo handle; `h` is a valid out pointer.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h) }.map_err(|e| format!("OpenProcessToken: {e}"))?;
            Ok(Self(h))
        }
    }

    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: the handle was opened by `Token::open` and is closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn is_elevated() -> Result<bool, String> {
        let token = Token::open()?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        // SAFETY: the buffer is a TOKEN_ELEVATION and its exact size is passed.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some(std::ptr::from_mut(&mut elevation).cast::<c_void>()),
                u32::try_from(size_of::<TOKEN_ELEVATION>()).unwrap_or(0),
                &mut len,
            )
        }
        .map_err(|e| format!("GetTokenInformation(TokenElevation): {e}"))?;
        Ok(elevation.TokenIsElevated != 0)
    }

    /// String form of a SID. `sid` must point to a valid SID.
    fn sid_to_string(sid: PSID) -> Result<String, String> {
        let mut out = PWSTR::null();
        // SAFETY: caller guarantees `sid` is valid; `out` receives a LocalAlloc'd string.
        unsafe { ConvertSidToStringSidW(sid, &mut out) }.map_err(|e| format!("ConvertSidToStringSidW: {e}"))?;
        // SAFETY: on success `out` is a valid NUL-terminated string we own.
        let text = unsafe { out.to_string() }.map_err(|e| e.to_string());
        // SAFETY: `out.0` was allocated with LocalAlloc by the call above.
        unsafe { LocalFree(Some(HLOCAL(out.0.cast()))) };
        text
    }

    fn current_user_sid() -> Result<String, String> {
        let token = Token::open()?;
        let mut len = 0u32;
        // SAFETY: a size query with no buffer; fails with insufficient-buffer and sets `len`.
        let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut len) };
        if len == 0 {
            return Err("GetTokenInformation(TokenUser) reported no size".to_owned());
        }
        // u64 elements keep the buffer aligned for TOKEN_USER.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buf` is at least `len` bytes.
        unsafe { GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast::<c_void>()), len, &mut len) }
            .map_err(|e| format!("GetTokenInformation(TokenUser): {e}"))?;
        // SAFETY: the buffer now holds a TOKEN_USER whose SID points inside the buffer.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let text = sid_to_string(sid)?;
        if is_sid_string(&text) { Ok(text) } else { Err(format!("unexpected SID format: {text}")) }
    }

    fn program_data() -> Result<PathBuf, String> {
        // SAFETY: plain call; the returned string is freed below.
        let p = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None) }
            .map_err(|e| format!("SHGetKnownFolderPath: {e}"))?;
        // SAFETY: `p` is a valid NUL-terminated string allocated by the shell.
        let text = unsafe { p.to_string() }.map_err(|e| e.to_string());
        // SAFETY: allocated with CoTaskMemAlloc by the shell; freed once.
        unsafe { CoTaskMemFree(Some(p.0.cast_const().cast())) };
        Ok(PathBuf::from(text?))
    }

    /// Owner SID string of a file system object.
    fn owner_of(path: &Path) -> Result<String, String> {
        let name = wide(path);
        let mut owner = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `name` is NUL-terminated; out pointers are valid. `sd` owns the memory `owner` points into.
        let rc = unsafe {
            GetNamedSecurityInfoW(PCWSTR(name.as_ptr()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, &mut sd)
        };
        if rc.0 != 0 {
            return Err(format!("GetNamedSecurityInfoW failed ({})", rc.0));
        }
        let text = sid_to_string(owner);
        // SAFETY: `sd` was allocated by GetNamedSecurityInfoW with LocalAlloc.
        unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        text
    }

    /// Sets owner = Administrators and a protected SYSTEM + Administrators DACL on `path`;
    /// inheritable ACEs propagate to existing children.
    fn lock_down(path: &Path) -> Result<(), String> {
        let name = wide(path);
        let sddl = wide(SDDL);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sddl` is NUL-terminated; `sd` receives a LocalAlloc'd descriptor.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None) }
            .map_err(|e| format!("ConvertStringSecurityDescriptorToSecurityDescriptorW: {e}"))?;

        let result = (|| {
            let mut owner = PSID::default();
            let mut defaulted = windows::core::BOOL(0);
            // SAFETY: `sd` is a valid descriptor; the owner pointer points inside it.
            unsafe { GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted) }.map_err(|e| format!("GetSecurityDescriptorOwner: {e}"))?;
            let mut present = windows::core::BOOL(0);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            // SAFETY: as above; the DACL pointer points inside `sd`.
            unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) }.map_err(|e| format!("GetSecurityDescriptorDacl: {e}"))?;
            if !present.as_bool() || dacl.is_null() {
                return Err("descriptor has no DACL".to_owned());
            }
            // SAFETY: `owner` and `dacl` stay valid while `sd` is alive; `name` is NUL-terminated.
            let rc = unsafe {
                SetNamedSecurityInfoW(
                    PCWSTR(name.as_ptr()),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    Some(owner),
                    None,
                    Some(dacl),
                    None,
                )
            };
            if rc.0 == 0 { Ok(()) } else { Err(format!("SetNamedSecurityInfoW failed ({})", rc.0)) }
        })();

        // SAFETY: `sd` was allocated with LocalAlloc by the conversion call.
        unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        result
    }

    /// Makes sure `path` is a real directory owned by an administrator, moving anything else aside.
    fn ensure_trusted_dir(path: &Path) -> Result<(), String> {
        match std::fs::symlink_metadata(path) {
            Ok(md) => {
                let reparse = md.file_type().is_symlink() || md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                let trusted = !reparse && md.is_dir() && owner_of(path).is_ok_and(|o| owner_allowed(&o));
                if !trusted {
                    let mut aside = path.as_os_str().to_owned();
                    aside.push(format!(".untrusted-{}", core_types::unix_now()));
                    std::fs::rename(path, &aside).map_err(|e| format!("could not move aside {}: {e}", path.display()))?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
        if std::fs::symlink_metadata(path).is_err() {
            std::fs::create_dir(path).map_err(|e| format!("could not create {}: {e}", path.display()))?;
        }
        Ok(())
    }

    pub fn secure_data_dir() -> Result<PathBuf, String> {
        if !is_elevated()? {
            return Err("not elevated".to_owned());
        }
        let base = program_data()?.join(super::BASE_DIR_NAME);
        let user_dir = base.join(current_user_sid()?);
        ensure_trusted_dir(&base)?;
        lock_down(&base)?;
        ensure_trusted_dir(&user_dir)?;
        lock_down(&user_dir)?;
        Ok(user_dir)
    }
}
