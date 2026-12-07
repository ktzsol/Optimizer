//! Read-only checks that gate the Windows Update download cache: the services it depends on must
//! already be stopped and no update restart may be pending. Nothing here starts or stops anything.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SUCCESS};
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RegCloseKey, RegOpenKeyExW};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOPPED,
};
use windows::core::{HSTRING, PCWSTR};

use super::catalog::Env;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SvcState {
    Stopped,
    NotStopped,
    Missing,
    Unknown(String),
}

/// Closes a service-control handle on drop.
struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful Open* call and is closed exactly once.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

pub fn service_state(name: &str) -> SvcState {
    let unknown = |what: &str, e: windows::core::Error| SvcState::Unknown(format!("{what}: {e}"));
    // SAFETY: plain SCM calls; handles are closed by RAII, the output buffer is a correctly
    // sized SERVICE_STATUS_PROCESS viewed as bytes.
    unsafe {
        let scm = match OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            Ok(h) => ScHandle(h),
            Err(e) => return unknown("service manager", e),
        };
        let svc = match OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_QUERY_STATUS) {
            Ok(h) => ScHandle(h),
            Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => return SvcState::Missing,
            Err(e) => return unknown(name, e),
        };
        let mut status = SERVICE_STATUS_PROCESS::default();
        let buffer = std::slice::from_raw_parts_mut((&raw mut status).cast::<u8>(), size_of::<SERVICE_STATUS_PROCESS>());
        let mut needed = 0u32;
        if let Err(e) = QueryServiceStatusEx(svc.0, SC_STATUS_PROCESS_INFO, Some(buffer), &mut needed) {
            return unknown(name, e);
        }
        if status.dwCurrentState == SERVICE_STOPPED { SvcState::Stopped } else { SvcState::NotStopped }
    }
}

const PENDING_KEYS: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
];

/// True if Windows has flagged a restart for updates. `PendingFileRenameOperations` is deliberately
/// not consulted: too many installers set it.
pub fn reboot_pending() -> Result<bool, String> {
    for key in PENDING_KEYS {
        let mut handle = HKEY::default();
        // SAFETY: `handle` is a valid out pointer; a successfully opened key is closed right away.
        let code = unsafe {
            RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(key), None, KEY_READ | KEY_WOW64_64KEY, &mut handle)
        };
        if code == ERROR_SUCCESS {
            // SAFETY: opened above.
            unsafe {
                let _ = RegCloseKey(handle);
            }
            return Ok(true);
        }
        if code != ERROR_FILE_NOT_FOUND {
            return Err(format!("{key}: {}", windows::core::Error::from(code.to_hresult())));
        }
    }
    Ok(false)
}

/// Why the Windows Update download cache can't be cleaned right now, if it can't. Fails closed.
pub fn wu_download_precondition(_env: &Env) -> Option<String> {
    evaluate(service_state("wuauserv"), service_state("bits"), reboot_pending())
}

fn evaluate(wuauserv: SvcState, bits: SvcState, reboot: Result<bool, String>) -> Option<String> {
    let unconfirmed = |detail: &str| Some(format!("Couldn't confirm Windows Update is idle: {detail}"));
    match wuauserv {
        SvcState::NotStopped => return Some("Windows Update is running. It stops on its own when idle; try again later.".to_owned()),
        SvcState::Unknown(d) => return unconfirmed(&d),
        SvcState::Stopped | SvcState::Missing => {}
    }
    match bits {
        SvcState::NotStopped => {
            return Some("Background Intelligent Transfer Service is running. Try again when it has stopped.".to_owned());
        }
        SvcState::Unknown(d) => return unconfirmed(&d),
        SvcState::Stopped | SvcState::Missing => {}
    }
    match reboot {
        Ok(true) => Some("A restart is pending for updates. Restart first.".to_owned()),
        Ok(false) => None,
        Err(d) => unconfirmed(&d),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_blocks_and_fails_closed() {
        use SvcState::*;
        assert_eq!(evaluate(Stopped, Stopped, Ok(false)), None);
        assert_eq!(evaluate(Missing, Missing, Ok(false)), None);
        assert!(evaluate(NotStopped, Stopped, Ok(false)).unwrap().starts_with("Windows Update is running"));
        assert!(evaluate(Stopped, NotStopped, Ok(false)).unwrap().starts_with("Background Intelligent"));
        assert!(evaluate(Stopped, Stopped, Ok(true)).unwrap().starts_with("A restart is pending"));
        assert!(evaluate(Unknown("x".into()), Stopped, Ok(false)).unwrap().contains("Couldn't confirm"));
        assert!(evaluate(Stopped, Unknown("x".into()), Ok(false)).unwrap().contains("Couldn't confirm"));
        assert!(evaluate(Stopped, Stopped, Err("denied".into())).unwrap().ends_with("denied"));
    }

    #[test]
    fn service_state_reads_the_real_scm() {
        assert!(matches!(service_state("wuauserv"), SvcState::Stopped | SvcState::NotStopped));
        assert_eq!(service_state("definitely-not-a-service-xyz"), SvcState::Missing);
    }

    #[test]
    fn reboot_pending_can_be_read() {
        assert!(reboot_pending().is_ok());
    }
}
