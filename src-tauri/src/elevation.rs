//! Process privilege level, and relaunching with administrator rights.

/// True when the current process is running with administrator rights.
#[cfg(windows)]
pub fn is_elevated() -> bool {
    // SAFETY: IsUserAnAdmin takes no arguments and has no preconditions.
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Argument the elevated copy is started with: wait for this process id to exit first, so the
/// single-instance plugin of the new copy doesn't see (and defer to) the one that is closing.
pub const WAIT_PID_FLAG: &str = "--wait-pid";

/// Relaunches this executable with a UAC prompt. Returns once the new process has been started;
/// the caller then exits. `Err("Cancelled")` means the user dismissed the prompt.
///
/// A dev build starts the dev executable the same way, so the vite dev server must be running.
#[cfg(windows)]
pub fn relaunch_elevated() -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::core::{HSTRING, PCWSTR};

    /// `SW_SHOWNORMAL`.
    const SHOW_NORMAL: i32 = 1;

    let exe = std::env::current_exe().map_err(|e| format!("could not find this program: {e}"))?;
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(format!("{WAIT_PID_FLAG} {}", std::process::id()));
    let verb = HSTRING::from("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SHOW_NORMAL,
        ..Default::default()
    };
    // SAFETY: `info` is fully initialised, and the strings it points to outlive the call.
    let result = unsafe { ShellExecuteExW(&mut info) };
    if !info.hProcess.is_invalid() {
        // SAFETY: a process handle we asked for with SEE_MASK_NOCLOSEPROCESS and own.
        let _ = unsafe { CloseHandle(info.hProcess) };
    }
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Err("Cancelled".to_owned()),
        Err(e) => Err(e.message()),
    }
}

#[cfg(not(windows))]
pub fn relaunch_elevated() -> Result<(), String> {
    Err("Restarting as administrator is only available on Windows".to_owned())
}

/// The process id after a `--wait-pid` argument, if there is one.
pub fn wait_pid_arg(args: &[String]) -> Option<u32> {
    args.windows(2).find(|w| w[0] == WAIT_PID_FLAG).and_then(|w| w[1].parse().ok())
}

/// If started with `--wait-pid <pid>`, waits up to 10 seconds for that process to exit. Ignores every error.
#[cfg(windows)]
pub fn wait_for_previous_instance() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    let args: Vec<String> = std::env::args().collect();
    let Some(pid) = wait_pid_arg(&args) else { return };
    // SAFETY: plain FFI; the handle is closed right after the wait and never used again.
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(handle, 10_000);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
pub fn wait_for_previous_instance() {}

#[cfg(test)]
mod tests {
    use super::wait_pid_arg;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn wait_pid_is_read_from_the_arguments() {
        assert_eq!(wait_pid_arg(&args(&["app.exe", "--wait-pid", "1234"])), Some(1234));
        assert_eq!(wait_pid_arg(&args(&["app.exe", "--wait-pid"])), None);
        assert_eq!(wait_pid_arg(&args(&["app.exe", "--wait-pid", "abc"])), None);
        assert_eq!(wait_pid_arg(&args(&["app.exe"])), None);
    }
}
