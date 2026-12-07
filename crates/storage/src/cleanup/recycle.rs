//! The current user's Recycle Bin, through the shell API (which needs an STA thread).

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW};
use windows::core::PCWSTR;

/// What the bin holds right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BinInfo {
    pub bytes: u64,
    pub items: u64,
}

pub trait Bin: Send + Sync {
    fn query(&self) -> Result<BinInfo, String>;
    /// Permanently removes everything in the bin. An already-empty bin is success.
    fn empty(&self) -> Result<(), String>;
}

pub struct ShellBin;

/// Runs `f` on a fresh STA thread.
fn on_sta<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    std::thread::Builder::new()
        .name("recycle-bin".to_owned())
        .spawn(move || {
            // SAFETY: init/uninit are paired on this thread.
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let result = f();
            if initialized {
                // SAFETY: matches the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            result
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "the Recycle Bin thread stopped unexpectedly".to_owned())?
}

impl Bin for ShellBin {
    fn query(&self) -> Result<BinInfo, String> {
        on_sta(|| {
            let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..SHQUERYRBINFO::default() };
            // SAFETY: `info` is a valid, correctly sized SHQUERYRBINFO.
            unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.map_err(|e| e.to_string())?;
            Ok(BinInfo { bytes: info.i64Size.max(0) as u64, items: info.i64NumItems.max(0) as u64 })
        })
    }

    fn empty(&self) -> Result<(), String> {
        on_sta(|| {
            // SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND
            // SAFETY: plain call; no window, all drives.
            match unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), 0x1 | 0x2 | 0x4) } {
                Ok(()) => Ok(()),
                // E_UNEXPECTED is what the shell returns when there is nothing to empty.
                Err(e) if e.code().0 as u32 == 0x8000_FFFF => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        })
    }
}
