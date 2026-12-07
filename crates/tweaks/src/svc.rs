//! Service start types via the Service Control Manager, plus start/stop helpers for callers that need a running service.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ENUM_SERVICE_TYPE, OpenSCManagerW, OpenServiceW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatus, SC_HANDLE, SC_MANAGER_CONNECT,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_ERROR,
    SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_TYPE,
    SERVICE_STATUS, StartServiceW,
};
use windows::Win32::System::Services::{ControlService, SERVICE_CONTROL_STOP, SERVICE_STOP, SERVICE_STOPPED};
use windows::core::{HRESULT, PCWSTR};

use crate::model::{ServiceCurrent, StartType};

/// Closes a service or SCM handle when dropped.
pub(crate) struct Handle(pub(crate) SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful Open* call and is closed exactly once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

pub(crate) fn describe(e: &windows::core::Error) -> String {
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

pub fn read(name: &str) -> Result<ServiceCurrent, String> {
    let scm = open_scm()?;
    let Some(service) = open_service(&scm, name, SERVICE_QUERY_CONFIG)? else { return Ok(ServiceCurrent::NotPresent) };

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
            ServiceCurrent::Start(if info.fDelayedAutostart.as_bool() { StartType::AutoDelayed } else { StartType::Auto })
        }
        3 => ServiceCurrent::Start(StartType::Manual),
        4 => ServiceCurrent::Start(StartType::Disabled),
        n => ServiceCurrent::Other(n),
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

pub fn write(name: &str, start: &ServiceCurrent) -> Result<(), String> {
    let (raw, delayed) = match start {
        ServiceCurrent::NotPresent => return Err("The service isn't installed".to_owned()),
        ServiceCurrent::Start(StartType::Auto) => (2, Some(false)),
        ServiceCurrent::Start(StartType::AutoDelayed) => (2, Some(true)),
        ServiceCurrent::Start(StartType::Manual) => (3, None),
        ServiceCurrent::Start(StartType::Disabled) => (4, None),
        ServiceCurrent::Other(n) => (*n, Some(false)),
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
    .map_err(|e| describe(&e))?;
    if let Some(flag) = delayed {
        let result = set_delayed(&service, flag);
        // A boot/system start type can't be delayed; that failure is expected and harmless.
        if matches!(start, ServiceCurrent::Start(_)) {
            result?;
        }
    }
    Ok(())
}

/// Opens a service that must exist; a missing one reports the Win32 "does not exist" message.
pub(crate) fn open_existing(name: &str, access: u32) -> Result<Handle, String> {
    let scm = open_scm()?;
    open_service(&scm, name, access)?
        .ok_or_else(|| describe(&windows::core::Error::from(HRESULT::from_win32(ERROR_SERVICE_DOES_NOT_EXIST.0))))
}

/// The raw `dwCurrentState` of an open service (needs SERVICE_QUERY_STATUS).
pub(crate) fn state(service: &Handle) -> Result<u32, String> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `service` is a live handle with SERVICE_QUERY_STATUS and `status` is a local struct.
    unsafe { QueryServiceStatus(service.0, &mut status) }.map_err(|e| describe(&e))?;
    Ok(status.dwCurrentState.0)
}

/// Polls until the service reaches `wanted` (`true`) or `timeout` passes (`false`).
pub(crate) fn wait_for(service: &Handle, wanted: u32, timeout: Duration) -> Result<bool, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if state(service)? == wanted {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Starts an open service (already running is fine) and waits for it to run.
pub(crate) fn start_once(service: &Handle, timeout: Duration) -> Result<(), String> {
    // SAFETY: `service` is a live handle with SERVICE_START; no arguments are passed.
    match unsafe { StartServiceW(service.0, None) } {
        Ok(()) => {}
        Err(e) if e.code() == HRESULT::from_win32(ERROR_SERVICE_ALREADY_RUNNING.0) => {}
        Err(e) => return Err(describe(&e)),
    }
    if wait_for(service, SERVICE_RUNNING.0, timeout)? { Ok(()) } else { Err("it didn't reach the running state in time".to_owned()) }
}

/// Whether the service is in the running state. A missing service is an error.
pub(crate) fn is_running(name: &str) -> Result<bool, String> {
    let service = open_existing(name, SERVICE_QUERY_STATUS)?;
    Ok(state(&service)? == SERVICE_RUNNING.0)
}

/// Starts a service (a no-op when running) and waits up to `timeout` for the running state.
pub(crate) fn start_and_wait(name: &str, timeout: Duration) -> Result<(), String> {
    let service = open_existing(name, SERVICE_START | SERVICE_QUERY_STATUS)?;
    start_once(&service, timeout)
}

/// Sends STOP and waits up to `timeout` for the stopped state.
pub(crate) fn stop_and_wait(name: &str, timeout: Duration) -> Result<(), String> {
    let service = open_existing(name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    if state(&service)? == SERVICE_STOPPED.0 {
        return Ok(());
    }
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `service` is a live handle with SERVICE_STOP and `status` is a local struct.
    unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) }.map_err(|e| describe(&e))?;
    if wait_for(&service, SERVICE_STOPPED.0, timeout)? { Ok(()) } else { Err("it didn't stop in time".to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_that_does_not_exist_reads_as_not_present() {
        assert_eq!(read("OptimizerNoSuchService").unwrap(), ServiceCurrent::NotPresent);
    }

    #[test]
    fn a_core_service_reads_a_start_type() {
        // RpcSs exists on every Windows install and is automatic.
        assert_eq!(read("RpcSs").unwrap(), ServiceCurrent::Start(StartType::Auto));
    }
}
