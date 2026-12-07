//! "Show in Explorer". Uses the shell API rather than `explorer.exe /select,<path>`, whose
//! comma-separated argument parsing a hostile file name could abuse.

use std::path::Path;

use core_types::AppError;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
use windows::core::PCWSTR;

pub fn reveal(path: &str) -> Result<(), AppError> {
    if !Path::new(path).exists() {
        return Err(AppError::NotFound(format!("{path} no longer exists")));
    }
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();

    // The shell wants an STA; give it a thread of its own instead of touching pool threads.
    let handle = std::thread::Builder::new()
        .name("reveal".to_owned())
        .spawn(move || -> Result<(), String> {
            // SAFETY: standard COM init/uninit pairing on this thread; every pointer passed
            // below is valid for the duration of its call.
            unsafe {
                let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
                let result = if pidl.is_null() {
                    Err("the shell could not resolve that path".to_owned())
                } else {
                    let r = SHOpenFolderAndSelectItems(pidl, None, 0).map_err(|e| e.to_string());
                    ILFree(Some(pidl));
                    r
                };
                if initialized {
                    CoUninitialize();
                }
                result
            }
        })
        .map_err(|e| AppError::Internal(e.to_string()))?;
    handle
        .join()
        .map_err(|_| AppError::Internal("the reveal thread stopped unexpectedly".to_owned()))?
        .map_err(AppError::Os)
}
