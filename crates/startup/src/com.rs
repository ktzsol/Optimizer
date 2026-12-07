//! COM apartment management for the threads that scan.
//!
//! Tauri's blocking-pool threads have no message pump, so they join the multithreaded
//! apartment, which Shell Link and Task Scheduler both support.

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Keeps COM initialised for the current thread. All COM objects must be dropped before
/// the guard is (declare the guard first in the scope that uses them).
pub struct ComGuard {
    needs_uninit: bool,
}

impl ComGuard {
    pub fn new() -> Result<Self, String> {
        // SAFETY: plain FFI call with no pointers.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            // S_OK and S_FALSE (already initialised) both require a matching CoUninitialize.
            Ok(Self { needs_uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // The thread already runs in another apartment model; COM works, but it isn't ours to tear down.
            Ok(Self { needs_uninit: false })
        } else {
            Err(format!("COM initialisation failed: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.needs_uninit {
            // SAFETY: balances the successful CoInitializeEx in `new`.
            unsafe { CoUninitialize() };
        }
    }
}
