//! On/off UI settings through SystemParametersInfo (menu, tooltip and list animations and the like).

use std::ffi::c_void;

use windows::core::BOOL;
use windows::Win32::UI::WindowsAndMessaging::{
    SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};

pub fn read_bool(get: u32) -> Result<bool, String> {
    let mut value = BOOL(0);
    // SAFETY: SPI_GET* for these settings writes one BOOL through pvParam, which outlives the call.
    unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(get),
            0,
            Some((&raw mut value).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .map_err(|e| e.message())?;
    Ok(value.as_bool())
}

/// Sets the value. The caller verifies it with the op's own `get` code (see `engine::write_val_at`).
pub fn write_bool(set_action: u32, on: bool) -> Result<(), String> {
    // SAFETY: for these SPI_SET* actions pvParam carries the BOOL itself, not a pointer to it.
    unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(set_action),
            0,
            Some(usize::from(on) as *mut c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    }
    .map_err(|e| e.message())
}

#[cfg(test)]
mod tests {
    /// Read-only check on the real system: every code the catalog uses must be readable.
    #[test]
    #[ignore = "reads the real UI settings of this PC (read-only)"]
    fn real_spi_reads_succeed() {
        for (name, get) in [
            ("MenuAnimation", 0x1002),
            ("ComboBoxAnimation", 0x1004),
            ("ListBoxSmoothScrolling", 0x1006),
            ("SelectionFade", 0x1014),
            ("TooltipAnimation", 0x1016),
            ("ClientAreaAnimation", 0x1042),
        ] {
            let v = super::read_bool(get).unwrap_or_else(|e| panic!("{name}: {e}"));
            eprintln!("spi {name} = {v}");
        }
    }
}
