//! Every Win32 service, read from the Service Control Manager, with start / stop / restart and start type changes.
//!
//! Listing is read-only and works without elevation. Actions open each service with only the rights they need, so
//! a standard user gets a plain "administrator rights are needed" instead of a half-done change. Nothing here is
//! journaled and nothing ever stops a dependent service on its own.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use core_types::{
    AppError, ServiceAction, ServiceInfo, ServiceStartType, ServiceStatus, ServicesList, StartTypeChoice, lock, wide,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA};
use windows::Win32::System::Services::{
    ControlService, ENUM_SERVICE_STATUS_PROCESSW, ENUM_SERVICE_STATUSW, EnumDependentServicesW, EnumServicesStatusExW,
    QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatusEx, SC_ENUM_PROCESS_INFO,
    SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_STOP, SERVICE_ACTIVE,
    SERVICE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONFIG_DESCRIPTION,
    SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DESCRIPTIONW, SERVICE_ENUMERATE_DEPENDENTS,
    SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
    SERVICE_STOP, SERVICE_WIN32, StartServiceW,
};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::{HRESULT, PCWSTR, PWSTR};

use crate::service::StartupService;
use crate::svc::{self, Handle, WriteError, WriteStage};

/// How long a start or stop may take before the page gives up waiting.
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// `dwServiceType` flag of a per-user service instance.
const SERVICE_USERSERVICE_INSTANCE: u32 = 0x80;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_DEPENDENT_SERVICES_RUNNING: u32 = 1051;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;

pub fn map_status(state: u32) -> ServiceStatus {
    match state {
        1 => ServiceStatus::Stopped,
        2 => ServiceStatus::StartPending,
        3 => ServiceStatus::StopPending,
        4 => ServiceStatus::Running,
        5 => ServiceStatus::ContinuePending,
        6 => ServiceStatus::PausePending,
        7 => ServiceStatus::Paused,
        _ => ServiceStatus::Unknown,
    }
}

pub fn map_start_type(raw: u32, delayed: bool) -> ServiceStartType {
    match raw {
        0 => ServiceStartType::Boot,
        1 => ServiceStartType::System,
        2 if delayed => ServiceStartType::AutomaticDelayed,
        2 => ServiceStartType::Automatic,
        3 => ServiceStartType::Manual,
        4 => ServiceStartType::Disabled,
        _ => ServiceStartType::Unknown,
    }
}

/// `(dwStartType, delayed flag to write)`: the flag is only written for the two automatic types.
pub fn choice_to_scm(choice: StartTypeChoice) -> (u32, Option<bool>) {
    match choice {
        StartTypeChoice::Automatic => (2, Some(false)),
        StartTypeChoice::AutomaticDelayed => (2, Some(true)),
        StartTypeChoice::Manual => (3, None),
        StartTypeChoice::Disabled => (4, None),
    }
}

/// The template a per-user service instance (`cbdhsvc_8cf16`) was cloned from (`cbdhsvc`): the name up to the last `_`.
pub fn template_name(name: &str, user_instance: bool) -> Option<&str> {
    if !user_instance {
        return None;
    }
    let (template, _) = name.rsplit_once('_')?;
    (!template.is_empty()).then_some(template)
}

/// Whether a name ends like a per-user instance: `_` plus a short hex suffix.
pub(crate) fn looks_like_instance(name: &str) -> bool {
    name.rsplit_once('_').is_some_and(|(_, suffix)| (4..=8).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A plain-English reason for a Win32 error the Services page can run into; None for everything else.
pub fn reason_for(code: u32) -> Option<&'static str> {
    Some(match code {
        5 => "Windows denied access (it is a protected service)",
        1060 => "it is no longer installed",
        1058 => "it is disabled; choose another startup type first",
        1061 => "it is busy starting or stopping; try again in a moment",
        1051 => "other running services depend on it. Stop them first",
        1053 => "it did not respond in time",
        1068 | 1075 => "a service it depends on could not start",
        1052 => "it does not accept this command",
        1072 => "it is being removed",
        _ => return None,
    })
}

fn status_word(status: ServiceStatus) -> &'static str {
    match status {
        ServiceStatus::Stopped => "stopped",
        ServiceStatus::StartPending => "starting",
        ServiceStatus::StopPending => "stopping",
        ServiceStatus::Running => "running",
        ServiceStatus::ContinuePending => "resuming",
        ServiceStatus::PausePending => "pausing",
        ServiceStatus::Paused => "paused",
        ServiceStatus::Unknown => "in an unknown state",
    }
}

/// Shown for a service in the never-touch list (or an instance of a template in it).
pub const NEVER_TOUCH_SERVICE: &str = "Windows needs this service, so Optimizer never changes it.";

const NEEDS_ADMIN: &str = "Changing services needs administrator rights.";

/// Whether Optimizer refuses every action on this service: the name, or for a per-user instance its template, is in
/// the never-touch list.
fn is_never_touch(name: &str) -> bool {
    crate::allowlist::is_never_service(name)
        || template_name(name, looks_like_instance(name)).is_some_and(crate::allowlist::is_never_service)
}

/// Why `action` is refused for this service right now; None = allowed. Mirrors the Services page menu.
pub fn action_refusal(info: &ServiceInfo, action: ServiceAction, elevated: bool) -> Option<AppError> {
    if !elevated {
        return Some(AppError::NotElevated(NEEDS_ADMIN.to_owned()));
    }
    if let Some(reason) = &info.actions_blocked_reason {
        return Some(AppError::Refused(reason.clone()));
    }
    let display = &info.display_name;
    // A stopped service reports no accepted controls, so "isn't running" is checked before "doesn't accept a stop".
    let stop_refusal = |runs: bool| {
        if !runs {
            Some(AppError::Refused(format!("{display} isn't running.")))
        } else if !info.can_stop {
            Some(AppError::Refused(format!("{display} doesn't accept a stop request.")))
        } else {
            None
        }
    };
    match action {
        ServiceAction::Start => match info.status {
            ServiceStatus::Stopped if info.start_type == ServiceStartType::Disabled => {
                Some(AppError::Refused(format!("{display} is disabled. Set another startup type first.")))
            }
            ServiceStatus::Stopped => None,
            ServiceStatus::Running => Some(AppError::Refused(format!("{display} is already running."))),
            other => Some(AppError::Refused(format!("{display} can't be started while it is {}.", status_word(other)))),
        },
        ServiceAction::Stop => stop_refusal(matches!(info.status, ServiceStatus::Running | ServiceStatus::Paused)),
        ServiceAction::Restart => stop_refusal(info.status == ServiceStatus::Running),
    }
}

/// Why a start-type change is refused right now; None = allowed.
pub fn start_type_refusal(info: &ServiceInfo, elevated: bool) -> Option<AppError> {
    if !elevated {
        return Some(AppError::NotElevated(NEEDS_ADMIN.to_owned()));
    }
    if let Some(reason) = &info.actions_blocked_reason {
        return Some(AppError::Refused(reason.clone()));
    }
    if let Some(reason) = &info.start_type_blocked_reason {
        return Some(AppError::Refused(reason.clone()));
    }
    if matches!(info.start_type, ServiceStartType::Boot | ServiceStartType::System) {
        return Some(AppError::Refused(format!("{} is a driver-level service; its startup type can't be changed here.", info.display_name)));
    }
    None
}

#[derive(Clone, Copy)]
enum Verb {
    Start,
    Stop,
    Restart,
    ChangeType,
}

impl Verb {
    fn text(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::ChangeType => "change the startup type of",
        }
    }
}

/// Why a step failed, before it is worded for the user.
#[derive(Debug)]
enum Fail {
    /// A Win32 error with the system's own text.
    Win32(u32, String),
    /// A finished reason (no further wording needed).
    Reason(String),
    /// Running services depend on this one.
    Dependents(String),
}

fn fail_of(e: windows::core::Error) -> Fail {
    Fail::Win32(svc::win32_code(&e), svc::describe(&e))
}

/// `Couldn't <verb> “<display>”: <reason>.`
fn worded(verb: Verb, display: &str, reason: &str) -> String {
    format!("Couldn't {} “{}”: {}.", verb.text(), display, reason.trim_end_matches('.'))
}

fn to_app_error(verb: Verb, display: &str, fail: Fail, elevated: bool) -> AppError {
    match fail {
        Fail::Win32(ERROR_ACCESS_DENIED, _) if !elevated => AppError::NotElevated(worded(verb, display, "administrator rights are needed")),
        Fail::Win32(ERROR_ACCESS_DENIED, _) => AppError::Refused(worded(verb, display, reason_for(ERROR_ACCESS_DENIED).unwrap_or_default())),
        Fail::Win32(ERROR_SERVICE_DOES_NOT_EXIST, _) => AppError::NotFound(worded(verb, display, "it is no longer installed")),
        Fail::Win32(code, text) => AppError::Os(worded(verb, display, reason_for(code).unwrap_or(&text))),
        Fail::Reason(reason) => AppError::Os(worded(verb, display, &reason)),
        Fail::Dependents(reason) => AppError::Refused(worded(verb, display, &reason)),
    }
}

/// Maps a failed start type write; the delayed-flag case gets its own wording.
fn write_fail(e: WriteError) -> Fail {
    if e.stage == WriteStage::Delayed {
        return Fail::Reason("Windows does not allow delayed start for this service".to_owned());
    }
    match e.code {
        Some(code) => Fail::Win32(code, e.message),
        None => Fail::Reason(e.message),
    }
}

// ---- reading ------------------------------------------------------------------------------------------------------

/// Descriptions rarely change and the page polls, so a successful read is kept for the life of the process. Keyed by
/// lowercase service name; a service with no description is cached as `None`.
static DESCRIPTIONS: LazyLock<Mutex<HashMap<String, Option<String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn pwstr_text(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a non-null PWSTR from the SCM points at a NUL-terminated string inside the caller's buffer.
    String::from_utf16_lossy(unsafe { p.as_wide() })
}

fn query_status(service: &Handle) -> windows::core::Result<SERVICE_STATUS_PROCESS> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    // SAFETY: the slice covers exactly the plain-data struct it points at.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut((&raw mut status).cast::<u8>(), size_of::<SERVICE_STATUS_PROCESS>());
        QueryServiceStatusEx(service.0, SC_STATUS_PROCESS_INFO, Some(bytes), &mut needed)?;
    }
    Ok(status)
}

/// Raw start type and display name from `QueryServiceConfigW`.
fn query_config(service: &Handle) -> windows::core::Result<(u32, String)> {
    let mut needed = 0u32;
    // SAFETY: a null buffer with size 0 only asks for the required size.
    match unsafe { QueryServiceConfigW(service.0, None, 0, &mut needed) } {
        Err(e) if e.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0) => {}
        Err(e) => return Err(e),
        Ok(()) => {}
    }
    // u64 elements keep the buffer 8-byte aligned for QUERY_SERVICE_CONFIGW.
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    let size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
    // SAFETY: the buffer is at least `size` bytes and suitably aligned.
    unsafe { QueryServiceConfigW(service.0, Some(buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()), size, &mut needed) }?;
    // SAFETY: the call above filled the buffer with a QUERY_SERVICE_CONFIGW whose strings live inside it.
    let (start, display) = unsafe {
        let config = &*buffer.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        (config.dwStartType.0, pwstr_text(config.lpDisplayName))
    };
    Ok((start, display))
}

/// A `QueryServiceConfig2W` result, in an 8-byte aligned buffer.
fn query_config2(service: &Handle, level: SERVICE_CONFIG) -> windows::core::Result<Vec<u64>> {
    let mut needed = 0u32;
    // SAFETY: a null buffer with size 0 only asks for the required size.
    match unsafe { QueryServiceConfig2W(service.0, level, None, &mut needed) } {
        Err(e) if e.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0) => {}
        Err(e) => return Err(e),
        Ok(()) => {}
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    // SAFETY: the slice covers exactly the buffer, which is zeroed and 8-byte aligned.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8);
        QueryServiceConfig2W(service.0, level, Some(bytes), &mut needed)?;
    }
    Ok(buffer)
}

fn read_delayed(service: &Handle) -> bool {
    query_config2(service, SERVICE_CONFIG_DELAYED_AUTO_START_INFO).is_ok_and(|buffer| {
        // SAFETY: a successful query filled the buffer with a SERVICE_DELAYED_AUTO_START_INFO.
        unsafe { (*buffer.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>()).fDelayedAutostart.as_bool() }
    })
}

/// Resolves `@file.dll,-123` style resource references; anything else (or a failure) is returned as is.
fn resolve_indirect(text: &str) -> String {
    if !text.starts_with('@') {
        return text.to_owned();
    }
    let source = wide(text);
    let mut out = [0u16; 1024];
    // SAFETY: `source` is NUL-terminated and `out` is a writable buffer whose length is passed along.
    match unsafe { SHLoadIndirectString(PCWSTR(source.as_ptr()), &mut out, None) } {
        Ok(()) => {
            let len = out.iter().position(|&c| c == 0).unwrap_or(out.len());
            String::from_utf16_lossy(&out[..len])
        }
        Err(_) => text.to_owned(),
    }
}

fn read_description(service: &Handle) -> windows::core::Result<Option<String>> {
    let buffer = query_config2(service, SERVICE_CONFIG_DESCRIPTION)?;
    // SAFETY: a successful query filled the buffer with a SERVICE_DESCRIPTIONW whose string lives inside it.
    let raw = pwstr_text(unsafe { (*buffer.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription });
    let text = resolve_indirect(&raw);
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

struct Config {
    start_type: ServiceStartType,
    display_name: Option<String>,
    description: Option<String>,
}

/// Start type, display name and description of a service; anything unreadable degrades to Unknown / None.
fn read_config(scm: &Handle, name: &str) -> Config {
    let key = name.to_lowercase();
    let cached = lock(&DESCRIPTIONS).get(&key).cloned();
    let Ok(service) = svc::open_raw(scm, name, SERVICE_QUERY_CONFIG) else {
        return Config { start_type: ServiceStartType::Unknown, display_name: None, description: cached.flatten() };
    };
    let (start_type, display_name) = match query_config(&service) {
        Ok((raw, display)) => {
            let delayed = raw == 2 && read_delayed(&service);
            (map_start_type(raw, delayed), (!display.is_empty()).then_some(display))
        }
        Err(_) => (ServiceStartType::Unknown, None),
    };
    let description = match cached {
        Some(description) => description,
        None => match read_description(&service) {
            Ok(description) => {
                lock(&DESCRIPTIONS).insert(key, description.clone());
                description
            }
            Err(_) => None,
        },
    };
    Config { start_type, display_name, description }
}

fn build_info(name: String, display_name: String, status: &SERVICE_STATUS_PROCESS, config: Config) -> ServiceInfo {
    ServiceInfo {
        name,
        display_name,
        description: config.description,
        status: map_status(status.dwCurrentState.0),
        pid: (status.dwProcessId != 0).then_some(status.dwProcessId),
        start_type: config.start_type,
        can_stop: status.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0,
        user_instance: status.dwServiceType.0 & SERVICE_USERSERVICE_INSTANCE != 0,
        managed_by: None,
        start_type_blocked_reason: None,
        actions_blocked_reason: None,
    }
}

/// Every Win32 service the SCM lists, with the status it reported.
fn enumerate(scm: &Handle) -> Result<Vec<(String, String, SERVICE_STATUS_PROCESS)>, Fail> {
    let mut rows = Vec::new();
    let mut resume = 0u32;
    // u64 elements keep the buffer 8-byte aligned for ENUM_SERVICE_STATUS_PROCESSW.
    let mut buffer = vec![0u64; 64 * 1024 / 8];
    for _ in 0..64 {
        let mut needed = 0u32;
        let mut returned = 0u32;
        // SAFETY: the slice covers exactly `buffer`; the out parameters outlive the call.
        let result = unsafe {
            let bytes = std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8);
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(bytes),
                &mut needed,
                &mut returned,
                Some(&raw mut resume),
                PCWSTR::null(),
            )
        };
        let more = match result {
            Ok(()) => false,
            Err(e) if e.code() == HRESULT::from_win32(ERROR_MORE_DATA.0) => true,
            Err(e) => return Err(fail_of(e)),
        };
        // Entries returned alongside ERROR_MORE_DATA are valid; their strings are copied out before the next call.
        let base = buffer.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        for i in 0..(returned as usize).min(buffer.len() * 8 / size_of::<ENUM_SERVICE_STATUS_PROCESSW>()) {
            // SAFETY: the SCM wrote `returned` consecutive entries at the start of the aligned buffer.
            let entry = unsafe { &*base.add(i) };
            rows.push((pwstr_text(entry.lpServiceName), pwstr_text(entry.lpDisplayName), entry.ServiceStatusProcess));
        }
        if !more {
            return Ok(rows);
        }
        let wanted = (needed as usize).div_ceil(8).max(1);
        if wanted > buffer.len() {
            buffer = vec![0u64; wanted];
        }
    }
    Err(Fail::Reason("the list of services kept changing".to_owned()))
}

/// The display name of one service for an error message; falls back to the key name.
fn display_of(name: &str) -> String {
    let display = svc::open_scm_with(SC_MANAGER_CONNECT).ok().and_then(|scm| {
        let service = svc::open_raw(&scm, name, SERVICE_QUERY_CONFIG).ok()?;
        query_config(&service).ok().map(|(_, display)| display)
    });
    display.filter(|d| !d.is_empty()).unwrap_or_else(|| name.to_owned())
}

// ---- acting -------------------------------------------------------------------------------------------------------

/// Polls until the service is running (`want_running`) or stopped. Gives up when it settles somewhere else or takes
/// longer than [`ACTION_TIMEOUT`].
fn wait_for(service: &Handle, want_running: bool) -> Result<(), Fail> {
    let target = if want_running { 4 } else { 1 };
    let started = Instant::now();
    loop {
        let status = query_status(service).map_err(fail_of)?;
        let current = status.dwCurrentState.0;
        if current == target {
            return Ok(());
        }
        let now = status_word(map_status(current));
        // While stopping, any other state is "not yet": a service can still report Running on the first poll after
        // the stop control, before it posts STOP_PENDING. Only a start can settle somewhere else.
        if want_running && !matches!(current, 2 | 3 | 5 | 6) {
            if current == 1 {
                let code = if status.dwWin32ExitCode == ERROR_SERVICE_SPECIFIC_ERROR {
                    status.dwServiceSpecificExitCode
                } else {
                    status.dwWin32ExitCode
                };
                return Err(Fail::Reason(format!("it stopped right after starting (exit code {code})")));
            }
            return Err(Fail::Reason(format!("it is {now} instead")));
        }
        if started.elapsed() >= ACTION_TIMEOUT {
            let verb = if want_running { "start" } else { "stop" };
            return Err(Fail::Reason(format!("it did not {verb} within {} seconds; it is now {now}", ACTION_TIMEOUT.as_secs())));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn do_start(service: &Handle) -> Result<(), Fail> {
    // SAFETY: `service` is a live handle opened with SERVICE_START; no arguments are passed.
    match unsafe { StartServiceW(service.0, None) } {
        Ok(()) => {}
        Err(e) if svc::win32_code(&e) == ERROR_SERVICE_ALREADY_RUNNING => {}
        Err(e) => return Err(fail_of(e)),
    }
    wait_for(service, true)
}

/// Display names of the running services that depend on `name`; None when they can't be listed.
fn running_dependents(scm: &Handle, name: &str) -> Option<Vec<String>> {
    let service = svc::open_raw(scm, name, SERVICE_ENUMERATE_DEPENDENTS).ok()?;
    let mut needed = 0u32;
    let mut returned = 0u32;
    // SAFETY: a null buffer with size 0 only asks for the required size.
    let probe = unsafe { EnumDependentServicesW(service.0, SERVICE_ACTIVE, None, 0, &mut needed, &mut returned) };
    if probe.is_ok() || needed == 0 {
        return None;
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    let size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
    // SAFETY: the buffer is at least `size` bytes and 8-byte aligned.
    unsafe {
        EnumDependentServicesW(service.0, SERVICE_ACTIVE, Some(buffer.as_mut_ptr().cast::<ENUM_SERVICE_STATUSW>()), size, &mut needed, &mut returned)
    }
    .ok()?;
    let base = buffer.as_ptr().cast::<ENUM_SERVICE_STATUSW>();
    let names: Vec<String> = (0..(returned as usize).min(buffer.len() * 8 / size_of::<ENUM_SERVICE_STATUSW>()))
        .map(|i| {
            // SAFETY: the call above wrote `returned` consecutive entries at the start of the buffer.
            pwstr_text(unsafe { (*base.add(i)).lpDisplayName })
        })
        .filter(|n| !n.is_empty())
        .collect();
    (!names.is_empty()).then_some(names)
}

fn do_stop(scm: &Handle, service: &Handle, name: &str) -> Result<(), Fail> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `service` is a live handle opened with SERVICE_STOP; `status` is a valid out parameter.
    match unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } {
        Ok(()) => {}
        Err(e) if svc::win32_code(&e) == ERROR_SERVICE_NOT_ACTIVE => return Ok(()),
        Err(e) if svc::win32_code(&e) == ERROR_DEPENDENT_SERVICES_RUNNING => {
            return Err(match running_dependents(scm, name) {
                Some(names) => Fail::Dependents(format!("these running services depend on it: {}. Stop them first", names.join(", "))),
                None => Fail::Dependents("other running services depend on it. Stop them first".to_owned()),
            });
        }
        Err(e) => return Err(fail_of(e)),
    }
    wait_for(service, false)
}

fn run_action(name: &str, action: ServiceAction) -> Result<(), Fail> {
    let scm = svc::open_scm_with(SC_MANAGER_CONNECT).map_err(fail_of)?;
    let rights = match action {
        ServiceAction::Start => SERVICE_START | SERVICE_QUERY_STATUS,
        ServiceAction::Stop => SERVICE_STOP | SERVICE_QUERY_STATUS,
        ServiceAction::Restart => SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS,
    };
    let service = svc::open_raw(&scm, name, rights).map_err(fail_of)?;
    match action {
        ServiceAction::Start => do_start(&service),
        ServiceAction::Stop => do_stop(&scm, &service, name),
        ServiceAction::Restart => {
            do_stop(&scm, &service, name)?;
            do_start(&service)
        }
    }
}

impl StartupService {
    /// One row, as the list would show it.
    fn info_for(&self, scm: &Handle, name: &str) -> Result<ServiceInfo, Fail> {
        let status_handle = svc::open_raw(scm, name, SERVICE_QUERY_STATUS).map_err(fail_of)?;
        let status = query_status(&status_handle).map_err(fail_of)?;
        let config = read_config(scm, name);
        let display = config.display_name.clone().unwrap_or_else(|| name.to_owned());
        let mut info = build_info(name.to_owned(), display, &status, config);
        self.fill_owner(&mut info);
        Ok(info)
    }

    fn fill_owner(&self, info: &mut ServiceInfo) {
        info.managed_by = self.service_owner(&info.name);
        info.start_type_blocked_reason = self.service_owner_block(&info.name);
        info.actions_blocked_reason = is_never_touch(&info.name).then(|| NEVER_TOUCH_SERVICE.to_owned());
    }

    fn info_by_name(&self, name: &str) -> Result<ServiceInfo, Fail> {
        let scm = svc::open_scm_with(SC_MANAGER_CONNECT).map_err(fail_of)?;
        self.info_for(&scm, name)
    }

    /// Every Win32 service Windows reports. Read-only; works without elevation.
    pub fn list_services(&self, elevated: bool) -> Result<ServicesList, AppError> {
        let listing = || -> Result<Vec<ServiceInfo>, Fail> {
            let scm = svc::open_scm_with(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE).map_err(fail_of)?;
            let rows = enumerate(&scm)?;
            Ok(rows
                .into_iter()
                .map(|(name, display, status)| {
                    let config = read_config(&scm, &name);
                    let display = if display.is_empty() { name.clone() } else { display };
                    build_info(name, display, &status, config)
                })
                .collect())
        };
        let mut services = listing().map_err(|f| match f {
            Fail::Win32(code, text) => {
                AppError::Os(format!("Couldn't list the services: {}.", reason_for(code).unwrap_or(&text).trim_end_matches('.')))
            }
            Fail::Reason(r) | Fail::Dependents(r) => AppError::Os(format!("Couldn't list the services: {r}.")),
        })?;
        for info in &mut services {
            self.fill_owner(info);
        }
        Ok(ServicesList { services, elevated })
    }

    /// Starts, stops or restarts one service and returns its new row. Never stops dependent services. The same rules
    /// as the Services page menu apply ([`action_refusal`]); a refused action touches nothing.
    pub fn service_action(&self, name: &str, action: ServiceAction, elevated: bool) -> Result<ServiceInfo, AppError> {
        if name.trim().is_empty() {
            return Err(AppError::NotFound("No service was named".to_owned()));
        }
        let verb = match action {
            ServiceAction::Start => Verb::Start,
            ServiceAction::Stop => Verb::Stop,
            ServiceAction::Restart => Verb::Restart,
        };
        let current = self.info_by_name(name).map_err(|fail| to_app_error(verb, &display_of(name), fail, elevated))?;
        if let Some(refusal) = action_refusal(&current, action, elevated) {
            return Err(refusal);
        }
        run_action(name, action)
            .and_then(|()| self.info_by_name(name))
            .map_err(|fail| to_app_error(verb, &display_of(name), fail, elevated))
    }

    /// Changes a service's start type. Refused, before touching the SCM's configuration, while the tweak that owns it
    /// is applied or when [`start_type_refusal`] says so.
    pub fn set_service_start_type(&self, name: &str, choice: StartTypeChoice, elevated: bool) -> Result<ServiceInfo, AppError> {
        if name.trim().is_empty() {
            return Err(AppError::NotFound("No service was named".to_owned()));
        }
        let current = match self.info_by_name(name) {
            Ok(info) => info,
            Err(fail) => {
                // A row that can't be read is still refused when its tweak owns it.
                if let Some(message) = self.service_owner_block(name) {
                    return Err(AppError::Refused(message));
                }
                return Err(to_app_error(Verb::ChangeType, &display_of(name), fail, elevated));
            }
        };
        if let Some(refusal) = start_type_refusal(&current, elevated) {
            return Err(refusal);
        }
        let (raw, delayed) = choice_to_scm(choice);
        svc::write_start_type(name, raw, delayed)
            .map_err(write_fail)
            .and_then(|()| {
                // A cached startup scan (the tweaks crate's profile cache) is now stale.
                self.bump();
                // The user took explicit control: an old "disabled by us" record must not bring back a stale type.
                let _ = svc::disabled_by_us_remove(name);
                self.info_by_name(name)
            })
            .map_err(|fail| to_app_error(Verb::ChangeType, &display_of(name), fail, elevated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::TargetKey;
    use crate::service::Owners;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use store::Store;
    use windows::Win32::System::Services::SERVICE_CHANGE_CONFIG;

    fn new_service() -> StartupService {
        StartupService::new(Store::open_in_memory().unwrap())
    }

    #[test]
    fn status_mapping_covers_every_state() {
        let expected = [
            (1, ServiceStatus::Stopped),
            (2, ServiceStatus::StartPending),
            (3, ServiceStatus::StopPending),
            (4, ServiceStatus::Running),
            (5, ServiceStatus::ContinuePending),
            (6, ServiceStatus::PausePending),
            (7, ServiceStatus::Paused),
            (0, ServiceStatus::Unknown),
            (8, ServiceStatus::Unknown),
        ];
        for (raw, status) in expected {
            assert_eq!(map_status(raw), status, "{raw}");
        }
    }

    #[test]
    fn start_type_mapping() {
        assert_eq!(map_start_type(0, false), ServiceStartType::Boot);
        assert_eq!(map_start_type(1, true), ServiceStartType::System);
        assert_eq!(map_start_type(2, false), ServiceStartType::Automatic);
        assert_eq!(map_start_type(2, true), ServiceStartType::AutomaticDelayed);
        assert_eq!(map_start_type(3, false), ServiceStartType::Manual);
        assert_eq!(map_start_type(3, true), ServiceStartType::Manual);
        assert_eq!(map_start_type(4, false), ServiceStartType::Disabled);
        assert_eq!(map_start_type(4, true), ServiceStartType::Disabled);
        assert_eq!(map_start_type(9, false), ServiceStartType::Unknown);
    }

    #[test]
    fn choices_map_to_scm_values() {
        assert_eq!(choice_to_scm(StartTypeChoice::Automatic), (2, Some(false)));
        assert_eq!(choice_to_scm(StartTypeChoice::AutomaticDelayed), (2, Some(true)));
        assert_eq!(choice_to_scm(StartTypeChoice::Manual), (3, None));
        assert_eq!(choice_to_scm(StartTypeChoice::Disabled), (4, None));
    }

    #[test]
    fn template_names_split_at_the_last_underscore() {
        assert_eq!(template_name("cbdhsvc_8cf16", true), Some("cbdhsvc"));
        assert_eq!(template_name("cbdhsvc_8cf16", false), None);
        assert_eq!(template_name("Spooler", true), None);
        assert_eq!(template_name("a_b_c", true), Some("a_b"));
        assert_eq!(template_name("_abc", true), None);
    }

    #[test]
    fn only_hex_suffixes_look_like_instances() {
        assert!(looks_like_instance("cbdhsvc_8cf16"));
        assert!(looks_like_instance("foo_1a2b3"));
        assert!(!looks_like_instance("Spooler"));
        assert!(!looks_like_instance("foo_bar"));
        assert!(!looks_like_instance("foo_ab"));
    }

    #[test]
    fn reasons_cover_the_listed_codes() {
        for code in [5, 1060, 1058, 1061, 1051, 1053, 1068, 1075, 1052, 1072] {
            assert!(reason_for(code).is_some(), "{code}");
        }
        assert_eq!(reason_for(0), None);
        assert_eq!(reason_for(87), None);
    }

    #[test]
    fn errors_name_the_service_and_the_verb() {
        let denied = to_app_error(Verb::Stop, "Print Queue", Fail::Win32(5, String::new()), false);
        assert_eq!(denied, AppError::NotElevated("Couldn't stop “Print Queue”: administrator rights are needed.".to_owned()));
        let protected = to_app_error(Verb::Restart, "X", Fail::Win32(5, String::new()), true);
        assert!(
            matches!(&protected, AppError::Refused(m) if m == "Couldn't restart “X”: Windows denied access (it is a protected service)."),
            "{protected:?}"
        );
        let gone = to_app_error(Verb::Start, "X", Fail::Win32(1060, String::new()), true);
        assert_eq!(gone, AppError::NotFound("Couldn't start “X”: it is no longer installed.".to_owned()));
        let other = to_app_error(Verb::ChangeType, "X", Fail::Win32(87, "The parameter is incorrect.".to_owned()), true);
        assert_eq!(other, AppError::Os("Couldn't change the startup type of “X”: The parameter is incorrect.".to_owned()));
        let delayed = write_fail(WriteError { stage: WriteStage::Delayed, code: Some(87), message: String::new() });
        assert!(matches!(&delayed, Fail::Reason(r) if r == "Windows does not allow delayed start for this service"));
    }

    fn owned(applied: &Arc<AtomicBool>) -> StartupService {
        let service = new_service();
        let flag = Arc::clone(applied);
        let mut owners = Owners::default();
        owners.services.insert("optimizer-test-svc".into(), "Test tweak".into());
        owners.services.insert("foo".into(), "Foo tweak".into());
        owners.applied = Some(Arc::new(move |_, key| matches!(key, TargetKey::Service(_)) && flag.load(Ordering::SeqCst)));
        service.set_owners(owners);
        service
    }

    const BLOCK: &str = "Managed by the tweak “Test tweak”, which is applied. Undo it on the Tweaks page to change this here.";

    #[test]
    fn owner_applied_blocks_and_names_the_owner() {
        let applied = Arc::new(AtomicBool::new(true));
        let service = owned(&applied);
        assert_eq!(service.service_owner("optimizer-test-svc").as_deref(), Some("Test tweak"));
        assert_eq!(service.service_owner("Optimizer-Test-Svc").as_deref(), Some("Test tweak"));
        assert_eq!(service.service_owner_block("optimizer-test-svc").as_deref(), Some(BLOCK));
        assert_eq!(service.service_owner("RpcSs"), None);
        assert_eq!(service.service_owner_block("RpcSs"), None);
    }

    #[test]
    fn owner_not_applied_labels_without_blocking() {
        let applied = Arc::new(AtomicBool::new(false));
        let service = owned(&applied);
        assert_eq!(service.service_owner("optimizer-test-svc").as_deref(), Some("Test tweak"));
        assert_eq!(service.service_owner_block("optimizer-test-svc"), None);
    }

    #[test]
    fn a_user_instance_falls_back_to_its_template() {
        let applied = Arc::new(AtomicBool::new(true));
        let service = owned(&applied);
        assert_eq!(service.service_owner("foo_1a2b3").as_deref(), Some("Foo tweak"));
        assert_eq!(
            service.service_owner_block("foo_1a2b3").as_deref(),
            Some("Managed by the tweak “Foo tweak”, which is applied. Undo it on the Tweaks page to change this here.")
        );
        assert_eq!(service.service_owner("foo_bar"), None, "not an instance suffix");
    }

    #[test]
    fn changing_the_start_type_of_an_owned_service_is_refused_before_the_scm() {
        let applied = Arc::new(AtomicBool::new(true));
        let service = owned(&applied);
        // The name doesn't exist: reaching the SCM would give NotFound, so Refused proves the owner check ran first.
        let err = service.set_service_start_type("optimizer-test-svc", StartTypeChoice::Disabled, true).unwrap_err();
        assert!(matches!(&err, AppError::Refused(m) if m == BLOCK), "{err:?}");
    }

    fn row(status: ServiceStatus, start_type: ServiceStartType, can_stop: bool) -> ServiceInfo {
        ServiceInfo {
            name: "demo".to_owned(),
            display_name: "Demo Service".to_owned(),
            description: None,
            status,
            pid: None,
            start_type,
            can_stop,
            user_instance: false,
            managed_by: None,
            start_type_blocked_reason: None,
            actions_blocked_reason: None,
        }
    }

    fn refused(e: Option<AppError>) -> String {
        match e {
            Some(AppError::Refused(m)) => m,
            other => panic!("expected Refused, got {other:?}"),
        }
    }

    const ALL_ACTIONS: [ServiceAction; 3] = [ServiceAction::Start, ServiceAction::Stop, ServiceAction::Restart];

    #[test]
    fn actions_need_administrator_rights_first() {
        let mut info = row(ServiceStatus::Running, ServiceStartType::Automatic, true);
        info.actions_blocked_reason = Some(NEVER_TOUCH_SERVICE.to_owned());
        for action in ALL_ACTIONS {
            assert_eq!(action_refusal(&info, action, false), Some(AppError::NotElevated("Changing services needs administrator rights.".to_owned())));
        }
        assert_eq!(start_type_refusal(&info, false), Some(AppError::NotElevated("Changing services needs administrator rights.".to_owned())));
    }

    #[test]
    fn a_blocked_service_refuses_every_action_with_its_reason() {
        let mut info = row(ServiceStatus::Running, ServiceStartType::Automatic, true);
        info.actions_blocked_reason = Some(NEVER_TOUCH_SERVICE.to_owned());
        for action in ALL_ACTIONS {
            assert_eq!(refused(action_refusal(&info, action, true)), NEVER_TOUCH_SERVICE);
        }
        assert_eq!(refused(start_type_refusal(&info, true)), NEVER_TOUCH_SERVICE);
    }

    #[test]
    fn start_is_allowed_only_for_a_stopped_service_that_is_not_disabled() {
        let start = |status, start_type| action_refusal(&row(status, start_type, false), ServiceAction::Start, true);
        assert_eq!(start(ServiceStatus::Stopped, ServiceStartType::Manual), None);
        assert_eq!(start(ServiceStatus::Stopped, ServiceStartType::Automatic), None);
        assert_eq!(refused(start(ServiceStatus::Stopped, ServiceStartType::Disabled)), "Demo Service is disabled. Set another startup type first.");
        assert_eq!(refused(start(ServiceStatus::Running, ServiceStartType::Manual)), "Demo Service is already running.");
        assert_eq!(refused(start(ServiceStatus::StartPending, ServiceStartType::Manual)), "Demo Service can't be started while it is starting.");
        assert_eq!(refused(start(ServiceStatus::Paused, ServiceStartType::Manual)), "Demo Service can't be started while it is paused.");
        assert_eq!(refused(start(ServiceStatus::StopPending, ServiceStartType::Manual)), "Demo Service can't be started while it is stopping.");
    }

    #[test]
    fn stop_needs_a_running_or_paused_service_that_accepts_it() {
        let stop = |status, can_stop| action_refusal(&row(status, ServiceStartType::Manual, can_stop), ServiceAction::Stop, true);
        assert_eq!(stop(ServiceStatus::Running, true), None);
        assert_eq!(stop(ServiceStatus::Paused, true), None);
        assert_eq!(refused(stop(ServiceStatus::Running, false)), "Demo Service doesn't accept a stop request.");
        assert_eq!(refused(stop(ServiceStatus::Paused, false)), "Demo Service doesn't accept a stop request.");
        // A stopped service accepts no controls; the useful message is that it isn't running.
        assert_eq!(refused(stop(ServiceStatus::Stopped, false)), "Demo Service isn't running.");
        assert_eq!(refused(stop(ServiceStatus::StopPending, true)), "Demo Service isn't running.");
    }

    #[test]
    fn restart_needs_a_running_service_that_accepts_a_stop() {
        let restart = |status, can_stop| action_refusal(&row(status, ServiceStartType::Manual, can_stop), ServiceAction::Restart, true);
        assert_eq!(restart(ServiceStatus::Running, true), None);
        assert_eq!(refused(restart(ServiceStatus::Running, false)), "Demo Service doesn't accept a stop request.");
        assert_eq!(refused(restart(ServiceStatus::Paused, true)), "Demo Service isn't running.");
        assert_eq!(refused(restart(ServiceStatus::Stopped, false)), "Demo Service isn't running.");
    }

    #[test]
    fn start_type_changes_are_refused_for_owned_and_driver_level_services() {
        let ok = row(ServiceStatus::Stopped, ServiceStartType::Manual, false);
        assert_eq!(start_type_refusal(&ok, true), None);
        for t in [ServiceStartType::Automatic, ServiceStartType::AutomaticDelayed, ServiceStartType::Disabled, ServiceStartType::Unknown] {
            assert_eq!(start_type_refusal(&row(ServiceStatus::Running, t, true), true), None, "{t:?}");
        }
        let mut owned = ok.clone();
        owned.start_type_blocked_reason = Some(BLOCK.to_owned());
        assert_eq!(refused(start_type_refusal(&owned, true)), BLOCK);
        for t in [ServiceStartType::Boot, ServiceStartType::System] {
            let msg = refused(start_type_refusal(&row(ServiceStatus::Running, t, true), true));
            assert_eq!(msg, "Demo Service is a driver-level service; its startup type can't be changed here.");
        }
    }

    #[test]
    fn never_touch_covers_names_and_instances_of_listed_templates() {
        assert!(is_never_touch("RpcSs"));
        assert!(is_never_touch("rpcss"));
        assert!(is_never_touch("Winmgmt_1a2b3"), "an instance of a listed template");
        assert!(!is_never_touch("Winmgmt_zzzz"), "not an instance suffix");
        assert!(!is_never_touch("lmhosts"));
        assert!(!is_never_touch("foo_1a2b3"));
    }

    #[test]
    fn fill_owner_blocks_actions_on_never_touch_services_only() {
        let service = new_service();
        let mut info = row(ServiceStatus::Running, ServiceStartType::Automatic, true);
        info.name = "RpcSs".to_owned();
        service.fill_owner(&mut info);
        assert_eq!(info.actions_blocked_reason.as_deref(), Some(NEVER_TOUCH_SERVICE));
        assert_eq!(info.start_type_blocked_reason, None, "that field stays tweak-ownership only");
        info.name = "Winmgmt_1a2b3".to_owned();
        service.fill_owner(&mut info);
        assert_eq!(info.actions_blocked_reason.as_deref(), Some(NEVER_TOUCH_SERVICE));
        info.name = "lmhosts".to_owned();
        service.fill_owner(&mut info);
        assert_eq!(info.actions_blocked_reason, None);
    }

    #[test]
    fn empty_names_are_not_found() {
        let service = new_service();
        assert!(matches!(service.service_action("  ", ServiceAction::Start, true), Err(AppError::NotFound(_))));
        assert!(matches!(service.set_service_start_type("", StartTypeChoice::Manual, true), Err(AppError::NotFound(_))));
    }

    /// Read-only: lists the real services without elevation.
    #[test]
    fn lists_real_services_without_elevation() {
        let list = new_service().list_services(false).unwrap();
        let rows = &list.services;
        println!("list_services returned {} rows", rows.len());
        assert!(!list.elevated);
        assert!(rows.len() > 50, "{}", rows.len());
        let mut names: Vec<String> = rows.iter().map(|s| s.name.to_lowercase()).collect();
        names.sort();
        let total = names.len();
        names.dedup();
        assert_eq!(names.len(), total, "names are unique");
        let rpc = rows.iter().find(|s| s.name.eq_ignore_ascii_case("RpcSs")).expect("RpcSs is listed");
        assert_eq!(rpc.status, ServiceStatus::Running);
        assert!(rpc.pid.is_some());
        assert_eq!(rpc.start_type, ServiceStartType::Automatic);
        assert!(rows.iter().any(|s| s.name.eq_ignore_ascii_case("EventLog")));
        for s in rows.iter().filter(|s| s.status == ServiceStatus::Running) {
            assert!(s.pid.is_some(), "{} is running without a PID", s.name);
        }
        let described = rows.iter().filter(|s| s.description.is_some()).count();
        assert!(described * 10 >= rows.len() * 8, "{described} of {} have a description", rows.len());
    }

    // ---- elevated round trip -----------------------------------------------------------------------------------

    const TEST_SERVICE: &str = "lmhosts";

    /// Puts the service back to what it was, even when an assertion fails halfway.
    struct Restore {
        raw: u32,
        delayed: bool,
        running: bool,
        /// The service's `DelayedAutostart` registry value before the test (None: absent).
        delayed_value: Option<u32>,
    }

    const SERVICE_KEY: &str = r"SYSTEM\CurrentControlSet\Services\lmhosts";

    fn delayed_value() -> Option<u32> {
        winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(SERVICE_KEY, winreg::enums::KEY_READ | winreg::enums::KEY_WOW64_64KEY)
            .ok()?
            .get_value::<u32, _>("DelayedAutostart")
            .ok()
    }

    fn put_delayed_value(value: Option<u32>) {
        let flags = winreg::enums::KEY_READ | winreg::enums::KEY_SET_VALUE | winreg::enums::KEY_WOW64_64KEY;
        let Ok(key) = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey_with_flags(SERVICE_KEY, flags) else {
            return;
        };
        match value {
            Some(v) => {
                let _ = key.set_value("DelayedAutostart", &v);
            }
            None => {
                let _ = key.delete_value("DelayedAutostart");
            }
        }
    }

    impl Drop for Restore {
        fn drop(&mut self) {
            // Lowest layer only, so a bug in the code under test can't hide a failed restore.
            let _ = svc::write_start_type(TEST_SERVICE, self.raw, (self.raw == 2).then_some(self.delayed));
            // The type writes may have created or changed the flag value: put it back exactly.
            put_delayed_value(self.delayed_value);
            let action = if self.running { ServiceAction::Start } else { ServiceAction::Stop };
            if let Err(e) = run_action(TEST_SERVICE, action) {
                eprintln!("could not restore the running state of {TEST_SERVICE}: {e:?}");
            }
        }
    }

    #[test]
    #[ignore = "changes a real service and restores it; run elevated"]
    fn lmhosts_round_trip_elevated() {
        let service = new_service();
        let probe = svc::open_scm_with(SC_MANAGER_CONNECT)
            .and_then(|scm| svc::open_raw(&scm, TEST_SERVICE, SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_STOP).map(|_| ()));
        if let Err(e) = probe {
            println!("skipped: cannot change {TEST_SERVICE} here (not elevated or missing): {e}");
            return;
        }
        let original = service.info_by_name(TEST_SERVICE).expect("read the original state");
        println!("original: {:?} / {:?}", original.start_type, original.status);
        let (raw, delayed) = match original.start_type {
            ServiceStartType::Automatic => (2, false),
            ServiceStartType::AutomaticDelayed => (2, true),
            ServiceStartType::Manual => (3, false),
            ServiceStartType::Disabled => (4, false),
            other => panic!("unexpected original start type {other:?}"),
        };
        let _restore = Restore { raw, delayed, running: original.status == ServiceStatus::Running, delayed_value: delayed_value() };

        let act = |action| service.service_action(TEST_SERVICE, action, true);
        let set = |choice| service.set_service_start_type(TEST_SERVICE, choice, true);
        if original.start_type == ServiceStartType::Disabled {
            set(StartTypeChoice::Manual).unwrap();
        }

        if original.status != ServiceStatus::Running {
            // Stop is refused while the service isn't running, so get it running first.
            act(ServiceAction::Start).expect("start first");
        }
        let info = act(ServiceAction::Stop).expect("stop");
        assert_eq!(info.status, ServiceStatus::Stopped);
        assert_eq!(info.pid, None);
        let info = act(ServiceAction::Start).expect("start");
        assert_eq!(info.status, ServiceStatus::Running);
        assert!(info.pid.is_some());
        let info = act(ServiceAction::Restart).expect("restart");
        assert_eq!(info.status, ServiceStatus::Running);
        assert!(info.pid.is_some());

        assert_eq!(set(StartTypeChoice::Automatic).expect("automatic").start_type, ServiceStartType::Automatic);
        assert_eq!(set(StartTypeChoice::Disabled).expect("disabled").start_type, ServiceStartType::Disabled);
        println!("start while disabled: {:?}", act(ServiceAction::Start));
        match set(StartTypeChoice::AutomaticDelayed) {
            Ok(info) => assert_eq!(info.start_type, ServiceStartType::AutomaticDelayed),
            Err(AppError::Os(m)) => {
                assert!(m.contains("does not allow delayed start"), "{m}");
                let now = service.info_by_name(TEST_SERVICE).unwrap();
                assert_eq!(now.start_type, ServiceStartType::Disabled, "type unchanged after a refused delayed start");
            }
            Err(e) => panic!("unexpected {e:?}"),
        }
        assert_eq!(set(StartTypeChoice::Automatic).expect("automatic again").start_type, ServiceStartType::Automatic);
        assert_eq!(set(StartTypeChoice::Manual).expect("manual").start_type, ServiceStartType::Manual);
    }
}
