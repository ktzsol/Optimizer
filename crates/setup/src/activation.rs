//! Launches the official Microsoft Activation Scripts (MAS) in a new, visible console.
//! The command is hard-coded here; the UI never supplies a command or address.

use core_types::AppError;

/// Official MAS launcher, verbatim from https://massgrave.dev (interactive menu, no switches).
pub const MAS_COMMAND: &str = "irm https://get.activated.win | iex";

/// Arguments passed to powershell.exe.
pub(crate) fn powershell_args() -> [&'static str; 6] {
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-NoExit", "-Command", MAS_COMMAND]
}

/// Maps a spawn failure to a user-facing error. Os error 5 means security software blocked the launch.
pub(crate) fn map_spawn_error(e: &std::io::Error) -> AppError {
    if e.raw_os_error() == Some(5) {
        AppError::Refused(
            "Windows Security or your antivirus blocked the activation script (os error 5). This can happen because the command downloads and runs a script, which some security tools flag. Copy the command shown above and run it yourself in a PowerShell window opened as administrator.".to_owned(),
        )
    } else {
        AppError::Internal(format!("Couldn't start PowerShell: {e}"))
    }
}

/// Launches MAS in a new console window and returns immediately (does not wait).
pub fn run_activation_script() -> Result<(), AppError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let exe = std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        if !exe.is_file() {
            return Err(AppError::NotFound("Windows PowerShell wasn't found.".to_owned()));
        }
        std::process::Command::new(exe)
            .args(powershell_args())
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map(drop)
            .map_err(|e| map_spawn_error(&e))
    }
    #[cfg(not(windows))]
    {
        Err(AppError::Internal("unsupported".to_owned()))
    }
}
