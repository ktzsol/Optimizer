//! NVMe Identify Controller (host memory buffer request) and the SMART / Health log page, read through
//! `IOCTL_STORAGE_QUERY_PROPERTY` on `\\.\PhysicalDriveN`. Strictly read-only: only query IOCTLs are sent.
//! Parsers work on raw little-endian bytes and never panic. Serial numbers are never read.

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use core_types::DiskDram;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeIdentify, NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme,
    StorageAdapterProtocolSpecificProperty, StorageDeviceProtocolSpecificProperty,
};
use windows::core::PCWSTR;

/// Win32 ERROR_ACCESS_DENIED.
const ERROR_ACCESS_DENIED: u32 = 5;
/// NVMe Identify CNS 01h: Identify Controller.
const NVME_IDENTIFY_CNS_CONTROLLER: u32 = 1;
/// NVMe log page 02h: SMART / Health Information.
const NVME_LOG_PAGE_HEALTH_INFO: u32 = 2;

/// Bytes of the STORAGE_PROPERTY_QUERY header before the protocol-specific data.
const HEADER_LEN: usize = 8;
/// sizeof(STORAGE_PROTOCOL_SPECIFIC_DATA) (with the three extra sub-values).
const SPECIFIC_LEN: usize = 40;
const IDENTIFY_LEN: usize = 4096;
const HEALTH_LEN: usize = 512;
/// STORAGE_PROTOCOL_DATA_DESCRIPTOR Version and Size.
const DESCRIPTOR_LEN: u32 = 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NvmeIdentify {
    pub hmpre_units: u32,
    pub hmmin_units: u32,
    /// Bytes 24..64, ASCII, trimmed; probe/diagnostics only.
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct NvmeHealth {
    pub temperature_c: Option<i32>,
    pub percentage_used: Option<u32>,
    pub available_spare_pct: Option<u32>,
    pub available_spare_threshold_pct: Option<u32>,
    pub power_on_hours: Option<u64>,
    pub data_read_bytes: Option<u64>,
    pub data_written_bytes: Option<u64>,
    pub media_errors: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub critical_warning: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QueryError {
    AccessDenied,
    /// The drive did not answer within the time limit (or an earlier query of it is still stuck).
    TimedOut,
    Failed(String),
}

#[derive(Debug)]
pub(crate) struct NvmeResult {
    pub identify: Result<NvmeIdentify, QueryError>,
    pub health: Result<NvmeHealth, QueryError>,
    /// "0" or "GENERIC_READ": the desired access that produced the first success; None if nothing succeeded.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the live_disk_probe diagnostic only"))]
    pub access: Option<&'static str>,
}

fn le_u32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(s.try_into().ok()?))
}

fn le_u128_clamped(b: &[u8], at: usize) -> Option<u128> {
    let s = b.get(at..at.checked_add(16)?)?;
    Some(u128::from_le_bytes(s.try_into().ok()?))
}

fn clamp64(v: u128) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

pub(crate) fn parse_identify(buf: &[u8]) -> Option<NvmeIdentify> {
    if buf.len() < 280 {
        return None;
    }
    let model: String = buf.get(24..64)?.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { ' ' }).collect();
    let model = model.trim().to_owned();
    Some(NvmeIdentify {
        hmpre_units: le_u32(buf, 272)?,
        hmmin_units: le_u32(buf, 276)?,
        model: (!model.is_empty()).then_some(model),
    })
}

pub(crate) fn dram_from(id: &NvmeIdentify) -> DiskDram {
    DiskDram {
        uses_hmb: id.hmpre_units != 0,
        hmb_preferred_kib: u64::from(id.hmpre_units) * 4,
        hmb_min_kib: u64::from(id.hmmin_units) * 4,
    }
}

pub(crate) fn parse_health(buf: &[u8]) -> Option<NvmeHealth> {
    if buf.len() < 176 {
        return None;
    }
    let kelvin = u16::from_le_bytes([*buf.get(1)?, *buf.get(2)?]);
    let bytes_of = |at: usize| le_u128_clamped(buf, at).map(|u| clamp64(u.saturating_mul(512_000)));
    let count_of = |at: usize| le_u128_clamped(buf, at).map(clamp64);
    Some(NvmeHealth {
        critical_warning: Some(u32::from(*buf.first()?)),
        temperature_c: (kelvin != 0).then(|| i32::from(kelvin) - 273),
        available_spare_pct: Some(u32::from(*buf.get(3)?)),
        available_spare_threshold_pct: Some(u32::from(*buf.get(4)?)),
        percentage_used: Some(u32::from(*buf.get(5)?)),
        data_read_bytes: bytes_of(32),
        data_written_bytes: bytes_of(48),
        power_on_hours: count_of(128),
        unsafe_shutdowns: count_of(144),
        media_errors: count_of(160),
    })
}

/// The protocol payload of a STORAGE_PROTOCOL_DATA_DESCRIPTOR answer, or a diagnostic text.
fn payload_checked(out: &[u8], returned: usize) -> Result<&[u8], String> {
    let version = le_u32(out, 0);
    let size = le_u32(out, 4);
    let offset = le_u32(out, 24);
    let length = le_u32(out, 28);
    let (Some(v), Some(s), Some(o), Some(l)) = (version, size, offset, length) else {
        return Err(format!("descriptor too short ({} bytes returned)", returned));
    };
    let diag = || format!("descriptor rejected: version {v}, size {s}, offset {o}, length {l}, returned {returned}");
    if v != DESCRIPTOR_LEN || s != DESCRIPTOR_LEN || (o as usize) < SPECIFIC_LEN {
        return Err(diag());
    }
    let start = HEADER_LEN + o as usize;
    let end = start.checked_add(l as usize).ok_or_else(diag)?;
    if end > returned.min(out.len()) {
        return Err(diag());
    }
    out.get(start..end).ok_or_else(diag)
}

/// Option view of `payload_checked`, kept for the unit tests.
#[cfg(test)]
pub(crate) fn payload(out: &[u8], returned: usize) -> Option<&[u8]> {
    payload_checked(out, returned).ok()
}

/// Closes the handle on drop.
pub(crate) struct Handle(pub(crate) HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by CreateFileW and is closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Win32 error code inside an HRESULT from a failed call (`0x8007xxxx` -> `xxxx`).
fn win32_code(e: &windows::core::Error) -> u32 {
    let hr = e.code().0 as u32;
    if hr >> 16 == 0x8007 { hr & 0xFFFF } else { hr }
}

fn fail_from(what: &str, e: &windows::core::Error) -> QueryError {
    let code = win32_code(e);
    if code == ERROR_ACCESS_DENIED { QueryError::AccessDenied } else { QueryError::Failed(format!("{what} failed (error {code})")) }
}

pub(crate) fn open(disk_number: u32, access: u32) -> Result<Handle, QueryError> {
    open_path(&core_types::wide(format!(r"\\.\PhysicalDrive{disk_number}")), access)
}

/// Opens a NUL-terminated UTF-16 device path with the given desired access (shared read/write).
pub(crate) fn open_path(path: &[u16], access: u32) -> Result<Handle, QueryError> {
    if path.last() != Some(&0) {
        return Err(QueryError::Failed("path is not NUL-terminated".to_owned()));
    }
    // SAFETY: `path` is NUL-terminated (checked above) and outlives the call.
    let h = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .map_err(|e| fail_from("open", &e))?;
    Ok(Handle(h))
}

/// Sends one NVMe protocol-specific query and returns a copy of the payload.
fn run_query(h: &Handle, property_id: i32, data_type: i32, request_value: u32, payload_len: usize) -> Result<Vec<u8>, QueryError> {
    run_protocol_query(h, ProtocolTypeNvme.0, property_id, data_type, request_value, payload_len)
}

/// Sends one protocol-specific storage property query (`ProtocolType*`) and returns a copy of the payload.
pub(crate) fn run_protocol_query(
    h: &Handle,
    protocol_type: i32,
    property_id: i32,
    data_type: i32,
    request_value: u32,
    payload_len: usize,
) -> Result<Vec<u8>, QueryError> {
    let total = HEADER_LEN + SPECIFIC_LEN + payload_len;
    // 8-byte aligned storage, viewed as bytes.
    let mut storage = vec![0u64; total.div_ceil(8)];
    // SAFETY: the Vec<u64> owns at least `total` bytes and u8 has no alignment requirement.
    let buf: &mut [u8] = unsafe { std::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), total) };
    let mut put = |at: usize, v: u32| buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, property_id as u32);
    put(4, PropertyStandardQuery.0 as u32);
    put(8, protocol_type as u32);
    put(12, data_type as u32);
    put(16, request_value);
    put(20, 0);
    put(24, SPECIFIC_LEN as u32);
    put(28, payload_len as u32);
    let ptr = buf.as_mut_ptr();
    let mut returned = 0u32;
    // SAFETY: input and output are the same live buffer of exactly `total` bytes.
    unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(ptr.cast_const().cast()),
            total as u32,
            Some(ptr.cast()),
            total as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|e| fail_from("IOCTL", &e))?;
    // SAFETY: as above; the slice is re-created because `put` borrowed the first one.
    let out: &[u8] = unsafe { std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), total) };
    payload_checked(out, returned as usize).map(<[u8]>::to_vec).map_err(QueryError::Failed)
}

fn identify_raw(h: &Handle) -> Result<Vec<u8>, QueryError> {
    run_query(h, StorageAdapterProtocolSpecificProperty.0, NVMeDataTypeIdentify.0, NVME_IDENTIFY_CNS_CONTROLLER, IDENTIFY_LEN)
}

fn identify_query(h: &Handle) -> Result<NvmeIdentify, QueryError> {
    let p = identify_raw(h)?;
    parse_identify(&p).ok_or_else(|| QueryError::Failed(format!("identify payload too short ({} bytes)", p.len())))
}

fn health_raw(h: &Handle) -> Result<Vec<u8>, QueryError> {
    let run = |prop: i32| run_query(h, prop, NVMeDataTypeLogPage.0, NVME_LOG_PAGE_HEALTH_INFO, HEALTH_LEN);
    match run(StorageDeviceProtocolSpecificProperty.0) {
        Ok(p) => Ok(p),
        Err(QueryError::AccessDenied) => Err(QueryError::AccessDenied),
        Err(_) => run(StorageAdapterProtocolSpecificProperty.0),
    }
}

fn health_query(h: &Handle) -> Result<NvmeHealth, QueryError> {
    let p = health_raw(h)?;
    parse_health(&p).ok_or_else(|| QueryError::Failed(format!("health payload too short ({} bytes)", p.len())))
}

/// Reads Identify Controller and the SMART / Health log of `\\.\PhysicalDrive{disk_number}`. Tries desired
/// access 0, then GENERIC_READ; keeps the first success of each query.
pub(crate) fn query(disk_number: u32) -> NvmeResult {
    let levels: [(&'static str, u32); 2] = [("0", 0), ("GENERIC_READ", GENERIC_READ.0)];
    let mut identify: Option<Result<NvmeIdentify, QueryError>> = None;
    let mut health: Option<Result<NvmeHealth, QueryError>> = None;
    let mut access = None;
    for (label, desired) in levels {
        let h = match open(disk_number, desired) {
            Ok(h) => h,
            Err(e) => {
                if !matches!(identify, Some(Ok(_))) {
                    identify = Some(Err(e.clone()));
                }
                if !matches!(health, Some(Ok(_))) {
                    health = Some(Err(e));
                }
                continue;
            }
        };
        if !matches!(identify, Some(Ok(_))) {
            identify = Some(identify_query(&h));
            if matches!(identify, Some(Ok(_))) && access.is_none() {
                access = Some(label);
            }
        }
        if !matches!(health, Some(Ok(_))) {
            health = Some(health_query(&h));
            if matches!(health, Some(Ok(_))) && access.is_none() {
                access = Some(label);
            }
        }
        if matches!(identify, Some(Ok(_))) && matches!(health, Some(Ok(_))) {
            break;
        }
    }
    let not_attempted = || QueryError::Failed("not attempted".to_owned());
    NvmeResult {
        identify: identify.unwrap_or_else(|| Err(not_attempted())),
        health: health.unwrap_or_else(|| Err(not_attempted())),
        access,
    }
}

/// The raw 4096-byte Identify Controller data and 512-byte SMART / Health log of one drive; each is `None`
/// when it could not be read.
#[derive(Debug, Default)]
pub(crate) struct NvmeRaw {
    pub identify: Option<Vec<u8>>,
    pub health: Option<Vec<u8>>,
}

/// Reads the raw Identify Controller and health log payloads of `\\.\PhysicalDrive{disk_number}`. Tries desired
/// access 0, then GENERIC_READ; keeps the first success of each. Read-only query IOCTLs only.
pub(crate) fn read_raw(disk_number: u32) -> NvmeRaw {
    let mut out = NvmeRaw::default();
    for desired in [0, GENERIC_READ.0] {
        let Ok(h) = open(disk_number, desired) else { continue };
        if out.identify.is_none() {
            out.identify = identify_raw(&h).ok();
        }
        if out.health.is_none() {
            out.health = health_raw(&h).ok();
        }
        if out.identify.is_some() && out.health.is_some() {
            break;
        }
    }
    out
}

/// Result of `read_health_only`.
#[derive(Debug)]
pub(crate) enum HealthRead {
    /// The raw 512-byte SMART / Health log page.
    Payload(Vec<u8>),
    /// The drive opened but did not return the log.
    Failed,
    /// The drive could not be opened with desired access 0: it is gone, or the disk numbers moved.
    Gone,
}

/// Reads only the raw SMART / Health log of `\\.\PhysicalDrive{disk_number}` (no Identify): desired access 0, then
/// GENERIC_READ, exactly as `read_raw` does. Read-only query IOCTLs only.
pub(crate) fn read_health_only(disk_number: u32) -> HealthRead {
    let mut opened_plain = false;
    for desired in [0, GENERIC_READ.0] {
        let Ok(h) = open(disk_number, desired) else { continue };
        opened_plain |= desired == 0;
        if let Ok(payload) = health_raw(&h) {
            return HealthRead::Payload(payload);
        }
    }
    if opened_plain { HealthRead::Failed } else { HealthRead::Gone }
}

/// Disk numbers with a probe worker that has not returned yet. A hung drive keeps its worker (and thread)
/// alive; later refreshes see the number here and skip that disk instead of piling up more threads.
static IN_FLIGHT: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

fn in_flight() -> MutexGuard<'static, BTreeSet<u32>> {
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Removes a disk number from `IN_FLIGHT` when the worker ends, also on panic.
struct InFlightGuard(u32);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        in_flight().remove(&self.0);
    }
}

fn both_failed(e: &QueryError) -> NvmeResult {
    NvmeResult { identify: Err(e.clone()), health: Err(e.clone()), access: None }
}

/// Runs `f` on a worker thread and gives up after `timeout`. Never more than one live worker per disk number;
/// the worker is never joined, so a hung IOCTL cannot block the caller. A skipped or abandoned run is
/// `TimedOut`, a panic or a failed thread start is `Failed`.
pub(crate) fn run_bounded_with<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(
    disk_number: u32,
    timeout: Duration,
    f: F,
) -> Result<T, QueryError> {
    if !in_flight().insert(disk_number) {
        return Err(QueryError::TimedOut);
    }
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("nvme-probe".to_owned()).spawn(move || {
        let _guard = InFlightGuard(disk_number);
        let result = catch_unwind(AssertUnwindSafe(f)).map_err(|_| QueryError::Failed("probe panicked".to_owned()));
        // The caller may have stopped waiting.
        let _ = tx.send(result);
    });
    if let Err(e) = spawned {
        in_flight().remove(&disk_number);
        return Err(QueryError::Failed(format!("couldn't start the probe thread: {e}")));
    }
    rx.recv_timeout(timeout).unwrap_or(Err(QueryError::TimedOut))
}

fn run_bounded<F: FnOnce() -> NvmeResult + Send + 'static>(disk_number: u32, timeout: Duration, f: F) -> NvmeResult {
    run_bounded_with(disk_number, timeout, f).unwrap_or_else(|e| both_failed(&e))
}

/// `query` on a worker thread, abandoned after `timeout`. Never more than one live worker per disk number.
pub(crate) fn query_with_timeout(disk_number: u32, timeout: Duration) -> NvmeResult {
    run_bounded(disk_number, timeout, move || query(disk_number))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    fn wait_until_gone(n: u32, limit: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if !in_flight().contains(&n) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn ok_result() -> NvmeResult {
        NvmeResult { identify: Err(QueryError::AccessDenied), health: Ok(NvmeHealth::default()), access: Some("0") }
    }

    #[test]
    fn health_only_read_of_a_missing_drive_is_gone() {
        // No machine has 4 billion disks: the open fails and nothing else is attempted.
        assert!(matches!(read_health_only(u32::MAX - 500), HealthRead::Gone));
    }

    #[test]
    fn bounded_passes_the_result_through() {
        let n = u32::MAX;
        let r = run_bounded(n, Duration::from_secs(2), ok_result);
        assert_eq!(r.identify.unwrap_err(), QueryError::AccessDenied);
        assert!(r.health.is_ok());
        assert_eq!(r.access, Some("0"));
        assert!(wait_until_gone(n, Duration::from_secs(2)));
    }

    #[test]
    fn bounded_gives_up_and_skips_a_stuck_disk() {
        let n = u32::MAX - 1;
        let start = Instant::now();
        let r = run_bounded(n, Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(1));
            ok_result()
        });
        assert!(start.elapsed() < Duration::from_millis(800), "took {:?}", start.elapsed());
        assert_eq!(r.identify.unwrap_err(), QueryError::TimedOut);
        assert_eq!(r.health.unwrap_err(), QueryError::TimedOut);
        // The sleeper is still alive: a second run skips the disk without calling its closure.
        let called = std::sync::Arc::new(AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&called);
        let again = run_bounded(n, Duration::from_secs(1), move || {
            flag.store(true, Ordering::SeqCst);
            ok_result()
        });
        assert_eq!(again.health.unwrap_err(), QueryError::TimedOut);
        assert!(!called.load(Ordering::SeqCst));
        assert!(wait_until_gone(n, Duration::from_secs(3)));
    }

    #[test]
    fn bounded_survives_a_panic() {
        let n = u32::MAX - 2;
        let r = run_bounded(n, Duration::from_secs(2), || panic!("boom"));
        assert!(matches!(r.identify, Err(QueryError::Failed(_))));
        assert!(matches!(r.health, Err(QueryError::Failed(_))));
        assert!(wait_until_gone(n, Duration::from_secs(2)));
    }

    fn identify_buf() -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        b[4..24].copy_from_slice(b"SERIALSERIALSERIAL12");
        b[24..64].fill(b' ');
        b[24..38].copy_from_slice(b"Test Drive 1TB");
        b[272..276].copy_from_slice(&8192u32.to_le_bytes());
        b[276..280].copy_from_slice(&1024u32.to_le_bytes());
        b
    }

    #[test]
    fn identify_hmb_and_model() {
        let id = parse_identify(&identify_buf()).unwrap();
        assert_eq!((id.hmpre_units, id.hmmin_units), (8192, 1024));
        assert_eq!(id.model.as_deref(), Some("Test Drive 1TB"));
        let d = dram_from(&id);
        assert!(d.uses_hmb);
        assert_eq!((d.hmb_preferred_kib, d.hmb_min_kib), (32768, 4096));
    }

    #[test]
    fn identify_no_hmb_and_short() {
        let mut b = identify_buf();
        b[272..280].fill(0);
        let d = dram_from(&parse_identify(&b).unwrap());
        assert!(!d.uses_hmb);
        assert_eq!(d.hmb_preferred_kib, 0);
        assert!(parse_identify(&b[..279]).is_none());
        assert!(parse_identify(&[]).is_none());
        b[24..64].fill(0);
        assert_eq!(parse_identify(&b).unwrap().model, None);
    }

    #[test]
    fn hmb_kib_does_not_overflow() {
        let d = dram_from(&NvmeIdentify { hmpre_units: u32::MAX, hmmin_units: u32::MAX, model: None });
        assert_eq!(d.hmb_preferred_kib, u64::from(u32::MAX) * 4);
    }

    fn health_buf() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[0] = 0b10;
        b[1..3].copy_from_slice(&300u16.to_le_bytes());
        b[3] = 100;
        b[4] = 10;
        b[5] = 7;
        b[32..48].copy_from_slice(&1u128.to_le_bytes());
        b[48..64].copy_from_slice(&u128::MAX.to_le_bytes());
        b[128..144].copy_from_slice(&1234u128.to_le_bytes());
        b[144..160].copy_from_slice(&5u128.to_le_bytes());
        b[160..176].copy_from_slice(&2u128.to_le_bytes());
        b
    }

    #[test]
    fn health_fields() {
        let h = parse_health(&health_buf()).unwrap();
        assert_eq!(h.temperature_c, Some(27));
        assert_eq!(h.critical_warning, Some(2));
        assert_eq!((h.available_spare_pct, h.available_spare_threshold_pct, h.percentage_used), (Some(100), Some(10), Some(7)));
        assert_eq!(h.data_read_bytes, Some(512_000));
        assert_eq!(h.data_written_bytes, Some(u64::MAX));
        assert_eq!(h.power_on_hours, Some(1234));
        assert_eq!((h.unsafe_shutdowns, h.media_errors), (Some(5), Some(2)));
    }

    #[test]
    fn health_zero_temperature_and_short() {
        let mut b = health_buf();
        b[1..3].fill(0);
        assert_eq!(parse_health(&b).unwrap().temperature_c, None);
        assert!(parse_health(&b[..175]).is_none());
    }

    fn descriptor(version: u32, size: u32, offset: u32, length: u32, total: usize) -> Vec<u8> {
        let mut b = vec![0u8; total];
        b[0..4].copy_from_slice(&version.to_le_bytes());
        b[4..8].copy_from_slice(&size.to_le_bytes());
        b[24..28].copy_from_slice(&offset.to_le_bytes());
        b[28..32].copy_from_slice(&length.to_le_bytes());
        b
    }

    #[test]
    fn payload_validation() {
        let ok = descriptor(48, 48, 40, 512, 8 + 40 + 512);
        assert_eq!(payload(&ok, ok.len()).map(<[u8]>::len), Some(512));
        let bad_version = descriptor(40, 48, 40, 512, 560);
        assert!(payload(&bad_version, 560).is_none());
        let bad_size = descriptor(48, 40, 40, 512, 560);
        assert!(payload(&bad_size, 560).is_none());
        let low_offset = descriptor(48, 48, 32, 512, 560);
        assert!(payload(&low_offset, 560).is_none());
        let too_long = descriptor(48, 48, 40, 513, 560);
        assert!(payload(&too_long, 560).is_none());
        // Fewer bytes returned than the descriptor claims.
        assert!(payload(&ok, 100).is_none());
        let huge = descriptor(48, 48, u32::MAX, u32::MAX, 560);
        assert!(payload(&huge, 560).is_none());
        assert!(payload(&[0u8; 10], 10).is_none());
    }
}
