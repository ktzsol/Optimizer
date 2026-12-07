//! Service start types via the Service Control Manager, plus the registry record of services
//! this app switched to manual. Never starts or stops a service.
//!
//! The record lives in HKLM (not the app's database) because an elevated session and a normal
//! one use different database files; a database record would hide our disabled services from a
//! non-elevated scan. HKLM is readable by every user and writable only by administrators.

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_DOES_NOT_EXIST};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ENUM_SERVICE_TYPE, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, SC_HANDLE, SC_MANAGER_CONNECT,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_ERROR,
    SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_START_TYPE,
};
use windows::core::{HRESULT, PCWSTR};
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvcStart {
    Boot,
    System,
    Auto,
    AutoDelayed,
    Manual,
    Disabled,
}

impl SvcStart {
    /// The word stored in the disabled-by-us record and journal.
    pub fn word(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::System => "system",
            Self::Auto => "auto",
            Self::AutoDelayed => "auto_delayed",
            Self::Manual => "manual",
            Self::Disabled => "disabled",
        }
    }

    /// Only the two automatic types are ever recorded and restored.
    pub fn from_record(word: &str) -> Option<Self> {
        match word {
            "auto" => Some(Self::Auto),
            "auto_delayed" => Some(Self::AutoDelayed),
            _ => None,
        }
    }
}

/// Closes a service or SCM handle when dropped.
struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful Open* call and is closed exactly once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn describe(e: &windows::core::Error) -> String {
    let message = e.message();
    let message = message.trim();
    if message.is_empty() { format!("{e}") } else { message.to_owned() }
}

fn open_scm() -> Result<Handle, String> {
    // SAFETY: null machine and database names mean the local active database.
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map(Handle)
        .map_err(|e| format!("Service Control Manager unavailable: {}", describe(&e)))
}

/// `Ok(None)` when the service doesn't exist.
fn open_service(scm: &Handle, name: &str, access: u32) -> Result<Option<Handle>, String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `scm` is a live handle.
    match unsafe { OpenServiceW(scm.0, PCWSTR(wide.as_ptr()), access) } {
        Ok(h) => Ok(Some(Handle(h))),
        Err(e) if e.code() == HRESULT::from_win32(ERROR_SERVICE_DOES_NOT_EXIST.0) => Ok(None),
        Err(e) => Err(describe(&e)),
    }
}

/// Current start type. Opens with query access only, so it works without elevation.
pub fn read_start(name: &str) -> Result<SvcStart, String> {
    let scm = open_scm()?;
    let Some(service) = open_service(&scm, name, SERVICE_QUERY_CONFIG)? else {
        return Err("The service isn't installed".to_owned());
    };

    let mut needed = 0u32;
    // SAFETY: a null buffer with size 0 only asks for the required size.
    let probe = unsafe { QueryServiceConfigW(service.0, None, 0, &mut needed) };
    match probe {
        Err(e) if e.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0) => {}
        Err(e) => return Err(describe(&e)),
        Ok(()) => {}
    }
    // u64 elements keep the buffer 8-byte aligned for QUERY_SERVICE_CONFIGW.
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    let size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
    // SAFETY: the buffer is at least `size` bytes and suitably aligned.
    unsafe { QueryServiceConfigW(service.0, Some(buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()), size, &mut needed) }
        .map_err(|e| describe(&e))?;
    // SAFETY: the call above filled the buffer with a QUERY_SERVICE_CONFIGW.
    let start = unsafe { (*buffer.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()).dwStartType.0 };

    Ok(match start {
        0 => SvcStart::Boot,
        1 => SvcStart::System,
        2 => {
            let mut info = SERVICE_DELAYED_AUTO_START_INFO::default();
            let mut needed = 0u32;
            // SAFETY: `info` is a plain 4-byte struct and the slice covers exactly it.
            let queried = unsafe {
                let bytes = std::slice::from_raw_parts_mut(
                    (&raw mut info).cast::<u8>(),
                    size_of::<SERVICE_DELAYED_AUTO_START_INFO>(),
                );
                QueryServiceConfig2W(service.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(bytes), &mut needed)
            };
            queried.map_err(|e| describe(&e))?;
            if info.fDelayedAutostart.as_bool() { SvcStart::AutoDelayed } else { SvcStart::Auto }
        }
        3 => SvcStart::Manual,
        4 => SvcStart::Disabled,
        n => return Err(format!("Unknown service start type {n}")),
    })
}

fn set_delayed(service: &Handle, delayed: bool) -> Result<(), String> {
    let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: delayed.into() };
    // SAFETY: `info` is a valid SERVICE_DELAYED_AUTO_START_INFO for this info level.
    unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
            Some((&raw const info).cast::<core::ffi::c_void>()),
        )
    }
    .map_err(|e| describe(&e))
}

/// Changes the start type. Only Auto, AutoDelayed and Manual are accepted.
pub fn write_start(name: &str, start: SvcStart) -> Result<(), String> {
    let (raw, delayed) = match start {
        SvcStart::Auto => (2, Some(false)),
        SvcStart::AutoDelayed => (2, Some(true)),
        SvcStart::Manual => (3, None),
        SvcStart::Boot | SvcStart::System | SvcStart::Disabled => {
            return Err("This app only switches services between automatic and manual".to_owned());
        }
    };
    let scm = open_scm()?;
    let Some(service) = open_service(&scm, name, SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG)? else {
        return Err("The service isn't installed".to_owned());
    };
    // SAFETY: every string argument is null, which leaves that setting unchanged.
    unsafe {
        ChangeServiceConfigW(
            service.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(raw),
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
    .map_err(|e| {
        let text = describe(&e);
        if text.to_lowercase().contains("access is denied") { "Requires administrator".to_owned() } else { text }
    })?;
    if let Some(flag) = delayed {
        set_delayed(&service, flag)?;
    }
    Ok(())
}

const RECORD_PATH: &str = r"SOFTWARE\Optimizer\Startup\DisabledServices";

fn open_record(write: bool) -> Option<RegKey> {
    let flags = KEY_WOW64_64KEY | if write { KEY_SET_VALUE | KEY_READ } else { KEY_READ };
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(RECORD_PATH, flags).ok()
}

/// Names of services this app switched to manual. A missing key means none.
pub fn disabled_by_us_all() -> Vec<String> {
    open_record(false).map(|k| k.enum_values().flatten().map(|(name, _)| name).collect()).unwrap_or_default()
}

/// The start type (`auto` / `auto_delayed`) a service had before this app disabled it.
pub fn disabled_by_us_get(name: &str) -> Option<String> {
    open_record(false)?.get_value::<String, _>(name).ok()
}

pub fn disabled_by_us_put(name: &str, previous: &str) -> Result<(), String> {
    let (key, _) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .create_subkey_with_flags(RECORD_PATH, KEY_WOW64_64KEY | KEY_SET_VALUE | KEY_READ)
        .map_err(|e| format!("could not record the previous start type: {e}"))?;
    key.set_value(name, &previous).map_err(|e| format!("could not record the previous start type: {e}"))
}

/// Removes the record; a missing value (or key) is fine.
pub fn disabled_by_us_remove(name: &str) -> Result<(), String> {
    let Some(key) = open_record(true) else { return Ok(()) };
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not clear the previous start type record: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_words_round_trip_only_for_automatic_types() {
        assert_eq!(SvcStart::from_record("auto"), Some(SvcStart::Auto));
        assert_eq!(SvcStart::from_record("auto_delayed"), Some(SvcStart::AutoDelayed));
        assert_eq!(SvcStart::from_record("manual"), None);
        assert_eq!(SvcStart::AutoDelayed.word(), "auto_delayed");
    }

    #[test]
    fn only_automatic_and_manual_may_be_written() {
        assert!(write_start("DoesNotMatter", SvcStart::Disabled).is_err());
        assert!(write_start("DoesNotMatter", SvcStart::Boot).is_err());
    }

    /// Read-only: queries a service every Windows install has.
    #[test]
    fn reads_a_real_service_without_elevation() {
        assert!(read_start("EventLog").is_ok());
        assert!(read_start("DefinitelyNotAService-xyz").is_err());
    }

    #[test]
    fn missing_record_key_reads_as_empty() {
        // Read-only: the key normally doesn't exist; either way these must not fail or write.
        let _ = disabled_by_us_all();
        assert!(disabled_by_us_get("NoSuchService-xyz").is_none());
    }
}
