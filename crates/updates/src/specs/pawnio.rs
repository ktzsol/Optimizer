//! Minimal raw client for the PawnIO driver (`\\?\GLOBALROOT\Device\PawnIO`). The control codes and the
//! 32-byte function-name framing follow the driver's public interface as used by LibreHardwareMonitor.
//! Only the embedded, signed `AMDFamily17`, `IntelMCHBAR`, `IntelMSR`, `RyzenSMU`, `SmbusPIIX4` and `SmbusI801`
//! modules are ever loaded, and only these read-only ioctls are called:
//! - `AMDFamily17`: `ioctl_read_msr`, `ioctl_read_smn` (addresses restricted by the caller)
//! - `IntelMSR`: `ioctl_read_msr`
//! - `IntelMCHBAR`: `ioctl_read_dword`, `ioctl_read_qword`
//! - `RyzenSMU`: `ioctl_get_code_name`, `ioctl_resolve_pm_table`, `ioctl_update_pm_table`
//!   (the driver's own copy-table-to-DRAM request), `ioctl_read_pm_table` (`ioctl_get_smu_version` in the live
//!   test probe only)
//! - `SmbusPIIX4` / `SmbusI801`: `ioctl_identity`, `ioctl_piix4_port_sel` with the argument -1 only (query),
//!   `ioctl_smbus_xfer` as a read (direction 1) of the BYTE_DATA protocol on SPD addresses 0x50..=0x57 only.
//!
//! Never called: any `ioctl_write_*`, `ioctl_send_smu_command`, `ioctl_read_smu_register`, `ioctl_clock_freq`,
//! `ioctl_piix4_port_sel` with a port, and any SMBus write or QUICK transfer.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, HANDLE,
    WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::w;

/// The signed `AMDFamily17` PawnIO module (LGPL-2.1-or-later; see THIRD_PARTY_NOTICES.md).
pub(crate) const AMD_FAMILY17: &[u8] = include_bytes!("../../resources/pawnio/AMDFamily17.bin");

/// The signed `IntelMCHBAR` PawnIO module (LGPL-2.1-or-later; see THIRD_PARTY_NOTICES.md).
pub(crate) const INTEL_MCHBAR: &[u8] = include_bytes!("../../resources/pawnio/IntelMCHBAR.bin");

/// The signed `IntelMSR` PawnIO module (LGPL-2.1-or-later; see THIRD_PARTY_NOTICES.md).
pub(crate) const INTEL_MSR: &[u8] = include_bytes!("../../resources/pawnio/IntelMSR.bin");

/// The signed `RyzenSMU` PawnIO module (LGPL-2.1-or-later; see THIRD_PARTY_NOTICES.md).
pub(crate) const RYZEN_SMU: &[u8] = include_bytes!("../../resources/pawnio/RyzenSMU.bin");

/// The signed `SmbusPIIX4` PawnIO module (LGPL-2.1-or-later; see THIRD_PARTY_NOTICES.md).
pub(crate) const SMBUS_PIIX4: &[u8] = include_bytes!("../../resources/pawnio/SmbusPIIX4.bin");

/// The signed `SmbusI801` PawnIO module (LGPL-2.1-or-later; see THIRD_PARTY_NOTICES.md).
pub(crate) const SMBUS_I801: &[u8] = include_bytes!("../../resources/pawnio/SmbusI801.bin");

const IOCTL_LOAD: u32 = 0xA1B2_2084;
const IOCTL_EXECUTE: u32 = 0xA1B2_2104;
const NAME_LEN: usize = 32;

#[derive(Debug)]
pub(crate) enum OpenError {
    Missing,
    AccessDenied,
    Other(String),
}

/// A failed module load, with the Win32 error (low 16 bits of the HRESULT) when one was reported.
#[derive(Debug)]
pub(crate) struct LoadError {
    pub code: Option<u32>,
    pub message: String,
}

pub(crate) struct PawnIo {
    handle: HANDLE,
}

impl Drop for PawnIo {
    fn drop(&mut self) {
        // SAFETY: `handle` was returned by CreateFileW and is closed exactly once here.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Function name (NUL padded to 32 bytes) followed by the little-endian i64 arguments.
pub(crate) fn build_execute_input(name: &str, args: &[i64]) -> Result<Vec<u8>, String> {
    if !name.is_ascii() || name.len() >= NAME_LEN {
        return Err(format!("invalid function name '{name}'"));
    }
    let mut buf = vec![0u8; NAME_LEN];
    buf[..name.len()].copy_from_slice(name.as_bytes());
    for a in args {
        buf.extend_from_slice(&a.to_le_bytes());
    }
    Ok(buf)
}

impl PawnIo {
    pub(crate) fn open() -> Result<PawnIo, OpenError> {
        // SAFETY: the path is a valid NUL-terminated wide string literal; no other pointers are passed.
        let r = unsafe {
            CreateFileW(
                w!(r"\\?\GLOBALROOT\Device\PawnIO"),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        match r {
            Ok(handle) => Ok(PawnIo { handle }),
            Err(e) => {
                let code = e.code();
                if code == ERROR_FILE_NOT_FOUND.to_hresult() || code == ERROR_PATH_NOT_FOUND.to_hresult() {
                    Err(OpenError::Missing)
                } else if code == ERROR_ACCESS_DENIED.to_hresult() {
                    Err(OpenError::AccessDenied)
                } else {
                    Err(OpenError::Other(format!("{code:?}")))
                }
            }
        }
    }

    pub(crate) fn load(&self, module: &[u8]) -> Result<(), LoadError> {
        let mut returned = 0u32;
        // SAFETY: `module` is a valid readable buffer of the stated length; there is no output buffer.
        unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_LOAD,
                Some(module.as_ptr().cast()),
                module.len() as u32,
                None,
                0,
                Some(&mut returned),
                None,
            )
        }
        .map_err(|e| LoadError {
            // HRESULT_FROM_WIN32 (0x8007xxxx) keeps the Win32 code in the low 16 bits; other HRESULTs have none.
            code: ((e.code().0 as u32) & 0xFFFF_0000 == 0x8007_0000).then_some((e.code().0 as u32) & 0xFFFF),
            message: format!("loading the PawnIO module failed: {:?}", e.code()),
        })
    }

    /// Returns `out_len` values (missing ones padded with 0) or the Win32 error code.
    pub(crate) fn execute(&self, name: &str, input: &[i64], out_len: usize) -> Result<Vec<i64>, u32> {
        let bytes = build_execute_input(name, input).map_err(|_| 87u32)?;
        // u64-backed buffers keep both regions 8-byte aligned.
        let mut inbuf = vec![0u64; bytes.len().div_ceil(8)];
        // SAFETY: `inbuf` spans at least `bytes.len()` bytes and u8 has no alignment requirement.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), inbuf.as_mut_ptr().cast::<u8>(), bytes.len()) };
        let mut outbuf = vec![0u64; out_len.max(1)];
        let mut returned = 0u32;
        // SAFETY: both buffers are live for the call and the lengths passed do not exceed their sizes.
        let r = unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_EXECUTE,
                Some(inbuf.as_ptr().cast()),
                bytes.len() as u32,
                Some(outbuf.as_mut_ptr().cast()),
                (out_len * 8) as u32,
                Some(&mut returned),
                None,
            )
        };
        if let Err(e) = r {
            // HRESULT_FROM_WIN32 keeps the code in the low 16 bits.
            return Err((e.code().0 as u32) & 0xFFFF);
        }
        let got = (returned as usize / 8).min(out_len);
        let mut out: Vec<i64> = outbuf.iter().take(got).map(|v| *v as i64).collect();
        out.resize(out_len, 0);
        Ok(out)
    }
}

/// Holder of a machine-wide hardware-bus mutex (PCI or SMBus) that other hardware tools also use.
pub(crate) struct PciLock(HANDLE);

impl Drop for PciLock {
    fn drop(&mut self) {
        // SAFETY: the handle is a mutex owned by this thread (acquired in `lock_pci`) and is closed once.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

pub(crate) fn lock_pci(timeout_ms: u32) -> Option<PciLock> {
    lock_named(w!("Global\\Access_PCI"), timeout_ms)
}

/// The SMBus mutex other hardware tools take around SPD / sensor transfers.
pub(crate) fn lock_smbus(timeout_ms: u32) -> Option<PciLock> {
    lock_named(w!("Global\\Access_SMBUS.HTP.Method"), timeout_ms)
}

fn lock_named(name: windows::core::PCWSTR, timeout_ms: u32) -> Option<PciLock> {
    // SAFETY: the name is a valid NUL-terminated wide string literal; default security.
    let h = unsafe { CreateMutexW(None, false, name) }.ok()?;
    // SAFETY: `h` is a valid mutex handle.
    let r = unsafe { WaitForSingleObject(h, timeout_ms) };
    if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
        Some(PciLock(h))
    } else {
        // SAFETY: not acquired; just close the handle.
        unsafe {
            let _ = CloseHandle(h);
        }
        None
    }
}

/// `DisplayVersion` of the PawnIO uninstall entry (64-bit registry view).
pub(crate) fn installed_version() -> Option<String> {
    let mut key = HKEY::default();
    // SAFETY: valid wide path literal and a valid out pointer for the key.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO"),
            None,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if rc.is_err() {
        return None;
    }
    let mut buf = [0u16; 128];
    let mut len = std::mem::size_of_val(&buf) as u32;
    let mut ty = REG_SZ;
    // SAFETY: `buf`/`len` describe a writable buffer; `key` is open; the value name is a wide literal.
    let rc = unsafe {
        RegQueryValueExW(key, w!("DisplayVersion"), None, Some(&mut ty), Some(buf.as_mut_ptr().cast()), Some(&mut len))
    };
    // SAFETY: `key` was opened above and is closed once.
    unsafe {
        let _ = RegCloseKey(key);
    }
    if rc.is_err() || ty != REG_SZ {
        return None;
    }
    let units = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..units]);
    let s = s.trim_end_matches('\0').trim().to_owned();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execute_input_layout() {
        let b = build_execute_input("ioctl_read_smn", &[0x50204, -1]).unwrap();
        assert_eq!(b.len(), 32 + 16);
        assert_eq!(&b[..14], b"ioctl_read_smn");
        assert!(b[14..32].iter().all(|x| *x == 0));
        assert_eq!(&b[32..40], &0x50204i64.to_le_bytes());
        assert_eq!(&b[40..48], &(-1i64).to_le_bytes());
    }

    #[test]
    fn execute_name_limit() {
        assert!(build_execute_input(&"a".repeat(31), &[]).is_ok());
        assert!(build_execute_input(&"a".repeat(32), &[]).is_err());
        assert!(build_execute_input("é", &[]).is_err());
    }

    #[test]
    fn module_is_embedded() {
        assert_eq!(AMD_FAMILY17.len(), 10652);
        assert_eq!(INTEL_MCHBAR.len(), 13332);
        assert_eq!(INTEL_MSR.len(), 5324);
        assert_eq!(RYZEN_SMU.len(), 50764);
        assert_eq!(SMBUS_PIIX4.len(), 42404);
        assert_eq!(SMBUS_I801.len(), 55540);
    }
}
