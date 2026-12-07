//! Opens the Windows Update settings page and vendor web pages. Nothing here accepts a
//! caller-built command: the Settings URI is a constant and vendor addresses are validated
//! by the caller before they get here.

use core_types::AppError;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, IDispatch, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
    SVGIO_BACKGROUND, ShellExecuteW, ShellWindows, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BSTR, Interface, PCWSTR, w};

use crate::com::ComGuard;

pub fn open_windows_update_settings() -> Result<(), AppError> {
    // SAFETY: all arguments are static NUL-terminated wide strings or null.
    let result = unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:windowsupdate"), None, None, SW_SHOWNORMAL) };
    // ShellExecuteW returns an HINSTANCE-typed value greater than 32 on success.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(AppError::Os(format!("couldn't open Windows Update settings (code {})", result.0 as usize)))
    }
}

/// Opens `url` in the default browser. The caller has already validated the address.
///
/// When `elevated` is true the page is opened through the desktop shell (Explorer), so the
/// browser starts at the user's normal rights instead of inheriting this process's admin token.
/// That path never falls back to a plain `ShellExecuteW`.
pub fn open_url(url: &str, elevated: bool) -> Result<(), AppError> {
    if !elevated {
        let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the other
        // arguments are static strings or null.
        let result = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL) };
        return if result.0 as usize > 32 {
            Ok(())
        } else {
            Err(AppError::Os(format!("couldn't open the browser (code {})", result.0 as usize)))
        };
    }

    let target = url.to_owned();
    let outcome = std::thread::Builder::new()
        .name("updates-open-url".to_owned())
        .spawn(move || open_via_desktop_shell(&target))
        .map_err(|e| e.to_string())
        .and_then(|handle| handle.join().map_err(|_| "the shell helper stopped unexpectedly".to_owned()))
        .and_then(|r| r);
    outcome.map_err(|reason| {
        AppError::Refused(format!(
            "Couldn't open the browser without admin rights. Open this address yourself: {url} ({reason})"
        ))
    })
}

/// The documented "run unelevated from an elevated process" technique: ask the desktop's
/// shell view (owned by the non-elevated Explorer) to ShellExecute the address.
fn open_via_desktop_shell(url: &str) -> Result<(), String> {
    let _com = ComGuard::sta()?;
    let err = |what: &str, e: windows::core::Error| format!("{what}: {:?}", e.code());
    // SAFETY: COM is initialised on this thread by `_com`, which outlives every interface
    // pointer below (they are dropped first, in reverse declaration order). All pointers
    // passed are to live locals.
    unsafe {
        let windows_list: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).map_err(|e| err("ShellWindows", e))?;
        let location = VARIANT::from(CSIDL_DESKTOP as i32);
        let root = VARIANT::default();
        let mut hwnd = 0i32;
        let desktop: IDispatch = windows_list
            .FindWindowSW(&location, &root, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)
            .map_err(|e| err("FindWindowSW", e))?;
        let provider: IServiceProvider = desktop.cast().map_err(|e| err("IServiceProvider", e))?;
        let browser: IShellBrowser =
            provider.QueryService(&SID_STopLevelBrowser).map_err(|e| err("QueryService", e))?;
        let view = browser.QueryActiveShellView().map_err(|e| err("QueryActiveShellView", e))?;
        let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND).map_err(|e| err("GetItemObject", e))?;
        let folder_view: IShellFolderViewDual = background.cast().map_err(|e| err("IShellFolderViewDual", e))?;
        let application = folder_view.Application().map_err(|e| err("Application", e))?;
        let shell: IShellDispatch2 = application.cast().map_err(|e| err("IShellDispatch2", e))?;
        shell
            .ShellExecute(
                &BSTR::from(url),
                &VARIANT::from(""),
                &VARIANT::from(""),
                &VARIANT::from("open"),
                &VARIANT::from(SW_SHOWNORMAL.0),
            )
            .map_err(|e| err("ShellExecute", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opens a browser tab"]
    fn live_open_via_desktop_shell() {
        let r = open_url("https://www.nvidia.com/en-us/drivers/", true);
        println!("{r:?}");
        assert!(r.is_ok(), "{r:?}");
    }
}
