//! Restarts File Explorer so shell tweaks show up without signing out.

/// Closes the shell's Explorer and starts it again as the signed-in user, never elevated.
#[cfg(windows)]
pub fn restart(elevated: bool) -> Result<(), String> {
    imp::restart(elevated)
}

#[cfg(not(windows))]
pub fn restart(_elevated: bool) -> Result<(), String> {
    Err("Windows only".to_owned())
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary,
    };
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::RestartManager::{
        RM_UNIQUE_PROCESS, RmEndSession, RmForceShutdown, RmRegisterResources, RmShutdown, RmStartSession,
    };
    use windows::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetProcessTimes, OpenProcess, OpenProcessToken,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    use windows::core::{PCWSTR, PWSTR};

    const NO_SHELL: &str = "Explorer isn't running as the desktop shell. Start it from Task Manager > Run new task > explorer.";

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

    /// An environment block from `CreateEnvironmentBlock`, destroyed when dropped.
    struct EnvBlock(*mut c_void);

    impl Drop for EnvBlock {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the block came from CreateEnvironmentBlock and is destroyed once.
                let _ = unsafe { DestroyEnvironmentBlock(self.0) };
            }
        }
    }

    fn system_root() -> PathBuf {
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
    }

    /// The process id of the window that is the desktop shell, if there is one.
    fn shell_pid() -> Option<u32> {
        // SAFETY: both calls take plain values and an out-pointer to a local.
        unsafe {
            let hwnd = GetShellWindow();
            if hwnd.is_invalid() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            (pid != 0).then_some(pid)
        }
    }

    /// Waits until a shell other than `old_pid` exists.
    fn wait_for_shell(old_pid: Option<u32>, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if shell_pid().is_some_and(|pid| Some(pid) != old_pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Starts Explorer as the current user (this process is not elevated).
    fn start_plain() -> Result<(), String> {
        let root = system_root();
        std::process::Command::new(root.join("explorer.exe"))
            .current_dir(&root)
            .spawn()
            .map(drop)
            .map_err(|e| format!("Couldn't start Explorer: {e}"))
    }

    /// Starts Explorer with the shell's own (medium integrity) token.
    fn start_with_token(token: &Handle) -> Result<(), String> {
        let root = system_root();
        let exe = core_types::wide(root.join("explorer.exe"));
        let cwd = core_types::wide(&root);
        let mut desktop = core_types::wide(r"winsta0\default");
        let mut block = EnvBlock(std::ptr::null_mut());
        // SAFETY: the out-pointer is to a local; the token handle is valid for the call.
        unsafe { CreateEnvironmentBlock(&mut block.0, Some(token.0), false) }.map_err(|e| e.message())?;
        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: every pointer refers to a local that outlives the call; the wide strings are
        // NUL-terminated and the environment block is Unicode, as CREATE_UNICODE_ENVIRONMENT says.
        unsafe {
            CreateProcessWithTokenW(
                token.0,
                Default::default(),
                PCWSTR(exe.as_ptr()),
                None,
                CREATE_UNICODE_ENVIRONMENT,
                Some(block.0.cast_const()),
                PCWSTR(cwd.as_ptr()),
                &startup,
                &mut info,
            )
        }
        .map_err(|e| format!("Couldn't start Explorer: {}", e.message()))?;
        drop((Handle(info.hProcess), Handle(info.hThread)));
        Ok(())
    }

    /// The shell's own token as a primary token, duplicated before Explorer is closed.
    fn shell_token(process: &Handle) -> Result<Handle, String> {
        let mut token = HANDLE::default();
        // SAFETY: the process handle is valid and the out-pointer is to a local.
        unsafe { OpenProcessToken(process.0, TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &mut token) }
            .map_err(|e| format!("Couldn't read the Explorer token: {}", e.message()))?;
        let token = Handle(token);
        let mut primary = HANDLE::default();
        // SAFETY: as above.
        unsafe {
            DuplicateTokenEx(
                token.0,
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut primary,
            )
        }
        .map_err(|e| format!("Couldn't copy the Explorer token: {}", e.message()))?;
        Ok(Handle(primary))
    }

    /// Asks Restart Manager to close the process. `RmRestart` is deliberately not used: it never
    /// restarts anything for an elevated caller, so Explorer is started by hand afterwards.
    fn shut_down(pid: u32, started: FILETIME) -> Result<(), String> {
        let mut session = 0u32;
        let mut key = [0u16; 33];
        // SAFETY: `key` has room for the 32-character session key plus its terminator.
        let code = unsafe { RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())) };
        if code.0 != 0 {
            return Err(format!("Couldn't close Explorer (error {})", code.0));
        }
        let app = [RM_UNIQUE_PROCESS { dwProcessId: pid, ProcessStartTime: started }];
        // SAFETY: the session is open; the slice outlives the calls.
        let result = unsafe {
            let registered = RmRegisterResources(session, None, Some(&app), None);
            if registered.0 != 0 {
                Err(registered.0)
            } else {
                let shut = RmShutdown(session, RmForceShutdown.0 as u32, None);
                if shut.0 != 0 { Err(shut.0) } else { Ok(()) }
            }
        };
        // SAFETY: ends the session started above.
        unsafe {
            let _ = RmEndSession(session);
        }
        result.map_err(|code| format!("Couldn't close Explorer (error {code})"))
    }

    pub fn restart(elevated: bool) -> Result<(), String> {
        let Some(pid) = shell_pid() else {
            if elevated {
                return Err(NO_SHELL.to_owned());
            }
            return start_plain();
        };

        // SAFETY: plain values in, a handle (owned by the guard) out.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) }
            .map(Handle)
            .map_err(|e| format!("Couldn't open Explorer: {}", e.message()))?;
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        // SAFETY: the handle is valid and the out-pointers are to locals.
        unsafe { GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) }
            .map_err(|e| format!("Couldn't read the Explorer start time: {}", e.message()))?;

        // Taken before Explorer closes, while its token can still be read.
        let token = if elevated { Some(shell_token(&process)?) } else { None };

        shut_down(pid, created)?;
        // SAFETY: the process handle has SYNCHRONIZE access.
        if unsafe { WaitForSingleObject(process.0, 15_000) } != WAIT_OBJECT_0 {
            return Err("Explorer didn't close.".to_owned());
        }

        // Windows may bring the shell back by itself (AutoRestartShell).
        if !wait_for_shell(Some(pid), Duration::from_secs(5)) {
            match &token {
                Some(token) => start_with_token(token)?,
                None => start_plain()?,
            }
            // The process was started; whether its shell window appears in time doesn't change that.
            wait_for_shell(Some(pid), Duration::from_secs(10));
        }
        Ok(())
    }
}
