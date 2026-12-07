//! Restarts the PC.

/// Asks Windows to restart the PC. Not forced: apps with unsaved work can still hold it up.
#[cfg(windows)]
pub fn restart_pc() -> Result<(), String> {
    imp::restart_pc()
}

#[cfg(not(windows))]
pub fn restart_pc() -> Result<(), String> {
    Err("Windows only".to_owned())
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::Shutdown::{
        EWX_REBOOT, ExitWindowsEx, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER, SHTDN_REASON_MINOR_OTHER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::w;

    /// Closes a handle when dropped.
    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: the handle is owned by this guard and closed once.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    fn fail(message: impl std::fmt::Display) -> String {
        format!("Couldn't restart the PC: {message}")
    }

    /// Turns on the shutdown privilege in this process's token.
    fn enable_shutdown_privilege() -> Result<(), String> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo handle needs no closing; the out-pointer is to a local.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) }
            .map_err(|e| fail(e.message()))?;
        let token = Handle(token);
        let mut luid = LUID::default();
        // SAFETY: the name is a NUL-terminated literal and the out-pointer is to a local.
        unsafe { LookupPrivilegeValueW(None, w!("SeShutdownPrivilege"), &mut luid) }.map_err(|e| fail(e.message()))?;
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
        };
        // SAFETY: the token handle is valid and `privileges` outlives the call.
        unsafe { AdjustTokenPrivileges(token.0, false, Some(&privileges), 0, None, None) }
            .map_err(|e| fail(e.message()))?;
        // AdjustTokenPrivileges succeeds even when the privilege wasn't granted; the last error says so.
        // SAFETY: reads the calling thread's last error, nothing else.
        if unsafe { GetLastError() } == ERROR_NOT_ALL_ASSIGNED {
            return Err("This account isn't allowed to restart the PC.".to_owned());
        }
        Ok(())
    }

    pub fn restart_pc() -> Result<(), String> {
        enable_shutdown_privilege()?;
        // SAFETY: plain values in; no pointers.
        unsafe {
            ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED)
        }
        .map_err(|e| fail(e.message()))
    }
}
