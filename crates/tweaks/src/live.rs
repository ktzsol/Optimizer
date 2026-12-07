//! Pushes per-user settings the catalog just wrote to the registry into the running session, so
//! they apply without signing out. The registry already holds the values, so nothing is persisted
//! here (`SPIF_SENDCHANGE` only, no `SPIF_UPDATEINIFILE`).

use crate::model::LiveRefresh;

#[cfg(windows)]
pub fn refresh(kind: LiveRefresh) -> Result<(), String> {
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows::Win32::UI::Accessibility::{STICKYKEYS, STICKYKEYS_FLAGS};
    use windows::Win32::UI::WindowsAndMessaging::{
        ANIMATIONINFO, SPI_GETSTICKYKEYS, SPI_SETANIMATION, SPI_SETMENUSHOWDELAY, SPI_SETMOUSE, SPI_SETSTICKYKEYS, SPIF_SENDCHANGE,
        SystemParametersInfoW,
    };

    match kind {
        LiveRefresh::Mouse => {
            let base = r"Control Panel\Mouse";
            let mut mouse = [
                read_number::<i32>(base, "MouseThreshold1")?,
                read_number::<i32>(base, "MouseThreshold2")?,
                read_number::<i32>(base, "MouseSpeed")?,
            ];
            // SAFETY: SPI_SETMOUSE reads three ints from the array, which outlives the call.
            unsafe { SystemParametersInfoW(SPI_SETMOUSE, 0, Some(mouse.as_mut_ptr().cast::<c_void>()), SPIF_SENDCHANGE) }
                .map_err(|e| e.message())
        }
        LiveRefresh::StickyKeys => {
            let flags = read_number::<u32>(r"Control Panel\Accessibility\StickyKeys", "Flags")?;
            let size = size_of::<STICKYKEYS>() as u32;
            let mut keys = STICKYKEYS { cbSize: size, ..Default::default() };
            // SAFETY: `keys` is a STICKYKEYS with cbSize set, which both calls read and fill.
            unsafe {
                SystemParametersInfoW(SPI_GETSTICKYKEYS, size, Some((&raw mut keys).cast::<c_void>()), Default::default())
                    .map_err(|e| e.message())?;
                keys.dwFlags = STICKYKEYS_FLAGS(flags);
                SystemParametersInfoW(SPI_SETSTICKYKEYS, size, Some((&raw mut keys).cast::<c_void>()), SPIF_SENDCHANGE)
                    .map_err(|e| e.message())
            }
        }
        LiveRefresh::Animation => {
            let min = read_number::<i32>(r"Control Panel\Desktop\WindowMetrics", "MinAnimate")?;
            let size = size_of::<ANIMATIONINFO>() as u32;
            let mut info = ANIMATIONINFO { cbSize: size, iMinAnimate: min };
            // SAFETY: `info` is an ANIMATIONINFO with cbSize set.
            unsafe { SystemParametersInfoW(SPI_SETANIMATION, size, Some((&raw mut info).cast::<c_void>()), SPIF_SENDCHANGE) }
                .map_err(|e| e.message())
        }
        LiveRefresh::MenuDelay => {
            let delay = read_number::<u32>(r"Control Panel\Desktop", "MenuShowDelay")?;
            // SAFETY: SPI_SETMENUSHOWDELAY takes the delay in uiParam and no pointer.
            unsafe { SystemParametersInfoW(SPI_SETMENUSHOWDELAY, delay, None, SPIF_SENDCHANGE) }.map_err(|e| e.message())
        }
    }
}

/// A decimal REG_SZ under HKCU. A missing or non-numeric value is an error, so nothing is pushed.
#[cfg(windows)]
fn read_number<T: std::str::FromStr>(path: &str, name: &str) -> Result<T, String> {
    use crate::model::{Hive, RegCurrent};

    match crate::reg::read(Hive::Hkcu, path, name)? {
        RegCurrent::Sz(text) => text.trim().parse().map_err(|_| format!("{name} isn't a number")),
        _ => Err(format!("{name} isn't set")),
    }
}

#[cfg(not(windows))]
pub fn refresh(_kind: LiveRefresh) -> Result<(), String> {
    Err("Windows only".to_owned())
}
