//! On-demand GPU sensor readings for the GPU detail view: per hardware adapter, the temperature, hot-spot, board
//! power, fan speed and core voltage that Windows (D3DKMT) and the vendor libraries of the installed display driver
//! (NVML, AMD ADL, Intel IGCL) report. Every value is `None` when its source doesn't report it; nothing here writes
//! to hardware. The vendor libraries are loaded at runtime from System32 only and nothing of them is bundled.
//!
//! Every reading goes through one lazily spawned worker thread (`gpu-sensors`). It is the only owner of ADL and IGCL in
//! the process (`adl.rs` frees its callback blocks wholesale when an `Adl` is dropped, so two live instances would free
//! each other's memory), keeps the D3DKMT adapters and one NVML session per NVIDIA GPU open between requests, answers a
//! request that arrives less than 500 ms after its last sample from that sample, and exits after 60 s without a request.
//! `gpu_details` and `gpu_live` are the same sample, shaped differently.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use core_types::{GpuLive, GpuSensors};

use crate::adl::Adl;
use crate::gpu_kmt::{DxgiGpu, KmtAdapter, KmtDetailRaw, dxgi_gpus};
use crate::igcl::Igcl;
use crate::nvml::{self, Nvml};

const VENDOR_NVIDIA: u32 = 0x10DE;
const VENDOR_AMD: u32 = 0x1002;
const VENDOR_INTEL: u32 = 0x8086;

/// NVML sensor that is reported as `hotspot_c`: NVIDIA's own hottest-part sensor, `NVML_TEMPERATURE_GPU_MAX`
/// ("Temperature from the hottest part of the GPU die"). Cards that do not support it (NVML_ERROR_NOT_SUPPORTED, e.g.
/// RTX 50) report `hotspot_c: None`; no other sensor is ever substituted.
const NVML_HOTSPOT_SENSOR: Option<u32> = Some(nvml::SENSOR_GPU_MAX);

/// Longest a caller waits for the worker before it falls back to identity-only entries.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// The worker (and with it every open library, adapter and NVML session) exits after this long without a request.
const IDLE_EXIT: Duration = Duration::from_secs(60);
/// A request this soon after the last sample is answered from it (also keeps IGCL's 50 ms minimum step safe).
const RATE_GUARD: Duration = Duration::from_millis(500);
/// Shortest wait between two attempts to rebuild the same thing (DXGI list, NVML session).
const RETRY_EVERY: Duration = Duration::from_secs(10);
/// The DXGI list is read again when it is older than this, so a GPU added while a view polls shows up.
const LIST_MAX_AGE: Duration = Duration::from_secs(60);
/// A vendor library (ADL, IGCL) that failed to open is opened again after this long; the worker never idles out under
/// polling, so a one-time failure would otherwise last until restart.
const LIB_RETRY: Duration = Duration::from_secs(60);

// Plausibility ranges. Anything outside, or non-finite, is reported as None.

/// 0..=150 °C.
pub(crate) fn plausible_c(v: f32) -> Option<f32> {
    (v.is_finite() && (0.0..=150.0).contains(&v)).then_some(v)
}

/// 0..=1500 W.
pub(crate) fn plausible_w(v: f32) -> Option<f32> {
    (v.is_finite() && (0.0..=1500.0).contains(&v)).then_some(v)
}

/// 0..=100 %.
pub(crate) fn plausible_pct(v: u32) -> Option<u32> {
    (v <= 100).then_some(v)
}

/// 100..=2000 mV.
pub(crate) fn plausible_mv(v: u32) -> Option<u32> {
    (100..=2000).contains(&v).then_some(v)
}

/// 0..=20000 RPM.
pub(crate) fn plausible_rpm(v: u32) -> Option<u32> {
    (v <= 20_000).then_some(v)
}

/// A zero-initialised, 8-byte aligned byte buffer for vendor-library output structs. Callers allocate at least twice
/// the declared struct size and declare only the real size, so a layout mismatch fails as an error, not an overrun.
pub(crate) struct ZeroedBuf(Vec<u64>);

impl ZeroedBuf {
    pub(crate) fn new(bytes: usize) -> Self {
        Self(vec![0u64; bytes.div_ceil(8).max(1)])
    }

    pub(crate) fn as_mut_ptr<T>(&mut self) -> *mut T {
        self.0.as_mut_ptr().cast()
    }

    pub(crate) fn as_ptr<T>(&self) -> *const T {
        self.0.as_ptr().cast()
    }
}

/// D3DKMT values after decoding; every zero means "the driver doesn't report it".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct KmtValues {
    temp_c: Option<f32>,
    fan_rpm: Option<u32>,
    voltage_mv: Option<u32>,
}

/// Pure: deci-°C 0 → None; fan RPM 0 → None; voltage = the highest non-zero node voltage (mV).
fn decode_kmt(raw: &KmtDetailRaw) -> KmtValues {
    KmtValues {
        temp_c: (raw.temp_deci_c != 0).then(|| raw.temp_deci_c as f32 / 10.0).and_then(plausible_c),
        fan_rpm: (raw.fan_rpm != 0).then_some(raw.fan_rpm).and_then(plausible_rpm),
        voltage_mv: raw.node_mv.iter().copied().filter(|&v| v != 0).max().and_then(plausible_mv),
    }
}

/// What a vendor library reported, range-checked.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct VendorValues {
    temp_c: Option<f32>,
    hotspot_c: Option<f32>,
    power_w: Option<f32>,
    fan_rpm: Option<u32>,
    fan_pct: Option<u32>,
    voltage_mv: Option<u32>,
}

/// Pure: combines the Windows and the vendor-library readings. The temperature is Windows' first (the vendor's
/// only fills a gap); fan speed and voltage prefer the vendor library, which names what it measures, with the
/// Windows value as the fallback; hot-spot and power come from the vendor only.
fn merge(kmt: KmtValues, vendor: VendorValues) -> VendorValues {
    VendorValues {
        temp_c: kmt.temp_c.or(vendor.temp_c),
        hotspot_c: vendor.hotspot_c,
        power_w: vendor.power_w,
        fan_rpm: vendor.fan_rpm.or(kmt.fan_rpm),
        fan_pct: vendor.fan_pct,
        voltage_mv: vendor.voltage_mv.or(kmt.voltage_mv),
    }
}

/// Pure. Whether an NVML session is dead: the power read failed and so did every other read of the same sample.
/// A single unsupported sensor (the RTX 50 series has no GPU_MAX hot-spot, every sample) never counts.
fn nvml_session_dead(power_ok: bool, other_reads_ok: &[bool]) -> bool {
    !power_ok && other_reads_ok.iter().all(|ok| !ok)
}

/// One NVML sample. The flag says the session looks dead (`nvml_session_dead`, judged on the raw call results).
fn read_nvidia(nvml: &Nvml) -> (VendorValues, bool) {
    let temp = nvml.read_temperature(nvml::SENSOR_GPU).ok();
    let hotspot = NVML_HOTSPOT_SENSOR.and_then(|s| nvml.read_temperature(s).ok());
    let power = nvml.read_watts();
    let rpm = nvml.read_fan_rpm();
    let pct = nvml.read_fan_pct();
    let dead = nvml_session_dead(power.is_some(), &[temp.is_some(), hotspot.is_some(), rpm.is_some(), pct.is_some()]);
    let values = VendorValues {
        temp_c: temp.and_then(plausible_c),
        hotspot_c: hotspot.and_then(plausible_c),
        power_w: power.and_then(plausible_w),
        fan_rpm: rpm.and_then(plausible_rpm),
        fan_pct: pct.and_then(plausible_pct),
        voltage_mv: None,
    };
    (values, dead)
}

/// Vendor libraries opened on first use by the worker thread and shared by the GPUs of that vendor. Not `Send`: built and
/// dropped on the worker thread only.
#[derive(Default)]
struct Libraries {
    adl: LibSlot<Adl>,
    igcl: LibSlot<Igcl>,
}

/// One lazily opened library. A successful open is kept; a failed open is remembered with its time and tried again after
/// `LIB_RETRY` (never because a read came back empty).
struct LibSlot<T> {
    lib: Option<T>,
    failed_at: Option<Instant>,
}

impl<T> Default for LibSlot<T> {
    fn default() -> Self {
        Self { lib: None, failed_at: None }
    }
}

impl<T> LibSlot<T> {
    fn get(&mut self, open: impl FnOnce() -> Option<T>, now: Instant) -> Option<&T> {
        if self.lib.is_none() && lib_open_due(self.failed_at, now) {
            self.lib = open();
            self.failed_at = self.lib.is_none().then_some(now);
        }
        self.lib.as_ref()
    }
}

/// Pure. Whether a library is opened now: never tried, or its last open failed at least `LIB_RETRY` ago.
fn lib_open_due(failed_at: Option<Instant>, now: Instant) -> bool {
    failed_at.is_none_or(|at| now.saturating_duration_since(at) >= LIB_RETRY)
}

impl Libraries {
    fn read_amd(&mut self, pci: Option<(u32, u32, u32)>, now: Instant) -> VendorValues {
        let adl = self.adl.get(Adl::open, now);
        let Some(r) = adl.zip(pci).and_then(|(adl, pci)| adl.read(pci)) else { return VendorValues::default() };
        VendorValues {
            temp_c: r.temp_c,
            hotspot_c: r.hotspot_c,
            power_w: r.power_w,
            fan_rpm: r.fan_rpm,
            fan_pct: r.fan_pct,
            voltage_mv: r.voltage_mv,
        }
    }

    fn read_intel(&mut self, luid: i64, pci: Option<(u32, u32, u32)>, now: Instant) -> VendorValues {
        let Some(r) = self.igcl.get(Igcl::open, now).and_then(|i| i.read(luid, pci)) else {
            return VendorValues::default();
        };
        VendorValues {
            temp_c: r.temp_c,
            hotspot_c: None,
            power_w: r.power_w,
            fan_rpm: r.fan_rpm,
            fan_pct: r.fan_pct,
            voltage_mv: r.voltage_mv,
        }
    }
}

fn identity(gpu: &DxgiGpu) -> GpuSensors {
    GpuSensors {
        name: Some(gpu.name.clone()).filter(|n| !n.is_empty()),
        vendor_id: Some(gpu.vendor_id),
        device_id: Some(gpu.device_id),
        subsys_id: Some(gpu.subsys_id),
        pci_bus: None,
        pci_device: None,
        pci_function: None,
        temp_c: None,
        hotspot_c: None,
        power_w: None,
        fan_rpm: None,
        fan_pct: None,
        voltage_mv: None,
    }
}

/// Pure. Whether a sample taken at `at` is still younger than `max` at `now`.
fn fresh(at: Instant, now: Instant, max: Duration) -> bool {
    now.saturating_duration_since(at) < max
}

/// Pure. Whether something last attempted at `last` may be attempted again at `now` (never attempted: yes).
fn retry_allowed(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|at| now.saturating_duration_since(at) >= RETRY_EVERY)
}

/// Pure. Whether the DXGI list is read (again): never read, older than `LIST_MAX_AGE`, or wanted (a list that is empty,
/// or an adapter that failed to open or read) and not tried within `RETRY_EVERY`.
fn reenumerate_due(last: Option<Instant>, wanted: bool, now: Instant) -> bool {
    match last {
        None => true,
        Some(at) => now.saturating_duration_since(at) >= LIST_MAX_AGE || (wanted && retry_allowed(last, now)),
    }
}

/// Pure. One identity-only entry per adapter, every reading `None`.
fn identity_only(gpus: &[DxgiGpu]) -> Vec<GpuSensors> {
    gpus.iter().map(identity).collect()
}

/// Pure. The runtime-varying subset of the sensor entries, same order. Destructures exhaustively so a new field has to be
/// classified here.
fn gpu_live_from(gpus: &[GpuSensors]) -> Vec<GpuLive> {
    gpus.iter()
        .map(|g| {
            let GpuSensors {
                name: _,
                vendor_id,
                device_id,
                subsys_id: _,
                pci_bus,
                pci_device,
                pci_function,
                temp_c,
                hotspot_c,
                power_w,
                fan_rpm,
                fan_pct,
                voltage_mv,
            } = g;
            GpuLive {
                vendor_id: *vendor_id,
                device_id: *device_id,
                pci_bus: *pci_bus,
                pci_device: *pci_device,
                pci_function: *pci_function,
                temp_c: *temp_c,
                hotspot_c: *hotspot_c,
                power_w: *power_w,
                fan_rpm: *fan_rpm,
                fan_pct: *fan_pct,
                voltage_mv: *voltage_mv,
            }
        })
        .collect()
}

/// What the worker keeps open for one GPU between requests.
struct GpuState {
    luid: i64,
    kmt: Option<KmtAdapter>,
    pci: Option<(u32, u32, u32)>,
    nvml: Option<Nvml>,
    /// When an NVML session was last opened (or tried), for the once-per-`RETRY_EVERY` rule.
    nvml_attempt: Option<Instant>,
}

impl GpuState {
    fn new(luid: i64) -> Self {
        Self { luid, kmt: None, pci: None, nvml: None, nvml_attempt: None }
    }
}

/// One sample of one GPU. The flag says its D3DKMT adapter failed to open or read (the adapter is closed and reopened on
/// the next sample, and the DXGI list is read again, at most once per `RETRY_EVERY`).
fn read_gpu(gpu: &DxgiGpu, st: &mut GpuState, libs: &mut Libraries, now: Instant) -> (GpuSensors, bool) {
    let mut out = identity(gpu);
    if st.kmt.is_none() {
        st.kmt = KmtAdapter::open(gpu.luid, Vec::new());
    }
    let mut raw = None;
    if let Some(kmt) = &st.kmt {
        if st.pci.is_none() {
            st.pci = kmt.pci_address();
        }
        raw = kmt.detail_raw();
    }
    let kmt_failed = raw.is_none();
    if kmt_failed {
        st.kmt = None;
    }
    let pci = st.pci;
    if let Some((bus, device, function)) = pci {
        out.pci_bus = Some(bus);
        out.pci_device = Some(device);
        out.pci_function = Some(function);
    }
    let vendor = match gpu.vendor_id {
        VENDOR_NVIDIA => {
            if st.nvml.is_none()
                && let Some(addr) = pci
                && retry_allowed(st.nvml_attempt, now)
            {
                st.nvml_attempt = Some(now);
                st.nvml = Nvml::open(addr);
            }
            match &st.nvml {
                Some(nvml) => {
                    let (values, dead) = read_nvidia(nvml);
                    if dead {
                        st.nvml = None;
                    }
                    values
                }
                None => VendorValues::default(),
            }
        }
        VENDOR_AMD => libs.read_amd(pci, now),
        VENDOR_INTEL => libs.read_intel(gpu.luid, pci, now),
        _ => VendorValues::default(),
    };
    let m = merge(raw.as_ref().map(decode_kmt).unwrap_or_default(), vendor);
    out.temp_c = m.temp_c;
    out.hotspot_c = m.hotspot_c;
    out.power_w = m.power_w;
    out.fan_rpm = m.fan_rpm;
    out.fan_pct = m.fan_pct;
    out.voltage_mv = m.voltage_mv;
    (out, kmt_failed)
}

/// One call at a time: ADL is documented as not thread-safe and IGCL keeps per-adapter history.
static CALL_LOCK: Mutex<()> = Mutex::new(());

/// Everything the worker owns. Not `Send` (ADL / IGCL): created on the worker thread.
struct Worker {
    gpus: Vec<DxgiGpu>,
    states: Vec<GpuState>,
    enumerated_at: Option<Instant>,
    /// An adapter failed to open or read: read the DXGI list again when `RETRY_EVERY` allows.
    reenumerate: bool,
    libs: Libraries,
    last: Option<(Instant, Vec<GpuSensors>)>,
}

impl Worker {
    fn new() -> Self {
        Self { gpus: Vec::new(), states: Vec::new(), enumerated_at: None, reenumerate: false, libs: Libraries::default(), last: None }
    }

    /// Reads the DXGI list when due; keeps the open adapters and sessions of the GPUs that are still there.
    fn refresh_list(&mut self, now: Instant) {
        let wanted = self.reenumerate || self.gpus.is_empty();
        if !reenumerate_due(self.enumerated_at, wanted, now) {
            return;
        }
        self.enumerated_at = Some(now);
        self.reenumerate = false;
        let mut list = dxgi_gpus();
        if list.is_empty() && !self.gpus.is_empty() {
            // A failed DXGI read is not "every GPU is gone": keep the known list; `wanted` retries within `RETRY_EVERY`.
            list = self.gpus.clone();
            self.reenumerate = true;
        }
        let mut old = std::mem::take(&mut self.states);
        self.states = list
            .iter()
            .map(|g| match old.iter().position(|s| s.luid == g.luid) {
                Some(p) => old.swap_remove(p),
                None => GpuState::new(g.luid),
            })
            .collect();
        *LAST_GPUS.lock().unwrap_or_else(PoisonError::into_inner) = Some(list.clone());
        self.gpus = list;
    }

    /// A request within `RATE_GUARD` of the last sample is answered from it; the timestamp is only set by a real sample.
    fn sample(&mut self) -> Vec<GpuSensors> {
        let now = Instant::now();
        if let Some((at, readings)) = &self.last
            && fresh(*at, now, RATE_GUARD)
        {
            return readings.clone();
        }
        let _one_at_a_time = CALL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        self.refresh_list(now);
        let Worker { gpus, states, libs, reenumerate, .. } = self;
        let out: Vec<GpuSensors> = gpus
            .iter()
            .zip(states.iter_mut())
            .map(|(gpu, st)| match catch_unwind(AssertUnwindSafe(|| read_gpu(gpu, st, libs, now))) {
                Ok((reading, kmt_failed)) => {
                    *reenumerate |= kmt_failed;
                    reading
                }
                Err(_) => identity(gpu),
            })
            .collect();
        self.last = Some((Instant::now(), out.clone()));
        out
    }
}

enum Request {
    Sample { reply: mpsc::Sender<Vec<GpuSensors>> },
}

/// Sender of the running worker. A request is sent while this lock is held, and the worker takes the same lock before it
/// decides to exit (and drops everything it owns before it clears the sender), so no request is lost between the idle
/// timeout and the exit and a new worker never opens ADL while the old one still holds it.
static WORKER: Mutex<Option<mpsc::Sender<Request>>> = Mutex::new(None);

/// The DXGI list of the last enumeration, for the identity-only fallback.
static LAST_GPUS: Mutex<Option<Vec<DxgiGpu>>> = Mutex::new(None);

/// Queues `req`, spawning the worker if none is running. `false` when the worker could not be started.
fn submit(req: Request) -> bool {
    let mut guard = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    let mut req = req;
    if let Some(tx) = guard.as_ref() {
        match tx.send(req) {
            Ok(()) => return true,
            // The worker is gone (it panicked): take the request back and start a new one.
            Err(mpsc::SendError(r)) => req = r,
        }
    }
    let (tx, rx) = mpsc::channel();
    if tx.send(req).is_err() {
        return false;
    }
    match std::thread::Builder::new().name("gpu-sensors".to_owned()).spawn(move || worker_main(&rx)) {
        Ok(_) => {
            *guard = Some(tx);
            true
        }
        Err(_) => false,
    }
}

fn handle(worker: &mut Worker, req: Request) {
    match req {
        Request::Sample { reply } => {
            let _ = reply.send(worker.sample());
        }
    }
}

fn worker_main(rx: &mpsc::Receiver<Request>) {
    let mut worker = Worker::new();
    loop {
        match rx.recv_timeout(IDLE_EXIT) {
            Ok(req) => handle(&mut worker, req),
            Err(RecvTimeoutError::Timeout) => {
                let mut guard = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
                match rx.try_recv() {
                    // A request slipped in just before the lock: serve it and keep running.
                    Ok(req) => {
                        drop(guard);
                        handle(&mut worker, req);
                    }
                    Err(_) => {
                        // Release ADL, IGCL, the adapters and the NVML sessions before another worker can start. This runs
                        // while `WORKER` is held, which is the price of sole ownership of ADL (a second live `Adl` would
                        // free the first one's callback blocks): a hung vendor teardown would block later callers
                        // (`submit`) until it returns.
                        drop(worker);
                        *guard = None;
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The worker's sample, or `None` when it did not answer within `REPLY_TIMEOUT` or could not be started.
fn sample_via_worker() -> Option<Vec<GpuSensors>> {
    let (tx, rx) = mpsc::channel();
    if !submit(Request::Sample { reply: tx }) {
        return None;
    }
    rx.recv_timeout(REPLY_TIMEOUT).ok()
}

/// Identity-only entries from the last DXGI list the worker read, or a fresh DXGI read when it never read one. Touches
/// neither the vendor libraries nor the worker.
fn fallback_sensors() -> Vec<GpuSensors> {
    let cached = LAST_GPUS.lock().unwrap_or_else(PoisonError::into_inner).clone().filter(|l| !l.is_empty());
    identity_only(&cached.unwrap_or_else(dxgi_gpus))
}

/// Sensor readings of every hardware GPU in DXGI order. Never panics: a GPU whose read fails keeps its identity and has
/// `None` readings, and so does every GPU when the sensor thread does not answer.
pub fn gpu_details() -> Vec<GpuSensors> {
    sample_via_worker().unwrap_or_else(fallback_sensors)
}

/// Live: poll no faster than every 1000 ms while the view is visible. The runtime-varying readings of every hardware GPU
/// (temperature, hot-spot, power, fan, voltage), same order and identity as `gpu_details`; the same sample, so a call
/// within 500 ms of another returns the same values. Never panics: every reading is `None` when the sensor thread does
/// not answer.
pub fn gpu_live() -> Vec<GpuLive> {
    gpu_live_from(&sample_via_worker().unwrap_or_else(fallback_sensors))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plausibility_ranges() {
        assert_eq!(plausible_c(0.0), Some(0.0));
        assert_eq!(plausible_c(150.0), Some(150.0));
        assert_eq!(plausible_c(150.1), None);
        assert_eq!(plausible_c(-0.1), None);
        assert_eq!(plausible_c(f32::NAN), None);
        assert_eq!(plausible_w(1500.0), Some(1500.0));
        assert_eq!(plausible_w(1500.5), None);
        assert_eq!(plausible_w(f32::INFINITY), None);
        assert_eq!(plausible_pct(100), Some(100));
        assert_eq!(plausible_pct(101), None);
        assert_eq!(plausible_mv(99), None);
        assert_eq!(plausible_mv(100), Some(100));
        assert_eq!(plausible_mv(2000), Some(2000));
        assert_eq!(plausible_mv(2001), None);
        assert_eq!(plausible_rpm(0), Some(0));
        assert_eq!(plausible_rpm(20_000), Some(20_000));
        assert_eq!(plausible_rpm(20_001), None);
    }

    #[test]
    fn kmt_zeros_are_none_and_voltage_is_the_highest_node() {
        let none = decode_kmt(&KmtDetailRaw { temp_deci_c: 0, fan_rpm: 0, node_mv: vec![0, 0] });
        assert_eq!(none, KmtValues::default());
        let v = decode_kmt(&KmtDetailRaw { temp_deci_c: 655, fan_rpm: 1200, node_mv: vec![0, 850, 900, 0] });
        assert_eq!(v, KmtValues { temp_c: Some(65.5), fan_rpm: Some(1200), voltage_mv: Some(900) });
        // Out of range stays None instead of being clamped.
        let bad = decode_kmt(&KmtDetailRaw { temp_deci_c: 5000, fan_rpm: 99_999, node_mv: vec![5] });
        assert_eq!(bad, KmtValues::default());
    }

    #[test]
    fn merge_prefers_windows_temperature_and_vendor_fan_and_voltage() {
        let k = KmtValues { temp_c: Some(60.0), fan_rpm: Some(1000), voltage_mv: Some(800) };
        let v = VendorValues {
            temp_c: Some(61.0),
            hotspot_c: Some(70.0),
            power_w: Some(150.0),
            fan_rpm: Some(0),
            fan_pct: Some(30),
            voltage_mv: Some(850),
        };
        let m = merge(k, v);
        assert_eq!(m.temp_c, Some(60.0));
        assert_eq!(m.hotspot_c, Some(70.0));
        assert_eq!(m.power_w, Some(150.0));
        // The vendor's "fans stopped" beats a Windows figure.
        assert_eq!(m.fan_rpm, Some(0));
        assert_eq!(m.fan_pct, Some(30));
        assert_eq!(m.voltage_mv, Some(850));
        // Gaps fall back to Windows, and the edge temperature is never used as the hot-spot.
        let m = merge(k, VendorValues::default());
        assert_eq!((m.temp_c, m.hotspot_c, m.fan_rpm, m.voltage_mv), (Some(60.0), None, Some(1000), Some(800)));
        let m = merge(KmtValues::default(), VendorValues { temp_c: Some(55.0), ..Default::default() });
        assert_eq!((m.temp_c, m.hotspot_c), (Some(55.0), None));
    }

    #[test]
    fn hotspot_is_nvidias_hottest_part_sensor() {
        assert_eq!(NVML_HOTSPOT_SENSOR, Some(nvml::SENSOR_GPU_MAX));
        assert_eq!(nvml::SENSOR_GPU_MAX, 1);
    }

    #[test]
    fn zeroed_buffer_is_zero_and_aligned() {
        let mut b = ZeroedBuf::new(1000);
        assert_eq!(b.as_mut_ptr::<u8>() as usize % 8, 0);
        // SAFETY: 1000 zeroed bytes were allocated.
        assert!(unsafe { std::slice::from_raw_parts(b.as_ptr::<u8>(), 1000) }.iter().all(|&x| x == 0));
    }

    fn gpu(name: &str, vendor_id: u32, luid: i64) -> DxgiGpu {
        DxgiGpu { name: name.to_owned(), vendor_id, device_id: 0x2C02, subsys_id: 0x1234, luid }
    }

    #[test]
    fn nvml_session_reset_rule() {
        // The RTX 50 series: no hot-spot sensor, every sample. Everything else works: never a reset.
        assert!(!nvml_session_dead(true, &[true, false, true, true]));
        assert!(!nvml_session_dead(true, &[true, false, false, false]));
        // Power fails but the temperature still reads: a single failing sensor is not a dead session.
        assert!(!nvml_session_dead(false, &[true, false, false, false]));
        assert!(!nvml_session_dead(false, &[false, false, false, true]));
        // Everything failed in the same sample: dead.
        assert!(nvml_session_dead(false, &[false, false, false, false]));
        // Only the hot-spot failing, with power ok, is never dead; power failing with nothing else to judge by is.
        assert!(!nvml_session_dead(true, &[false]));
        assert!(nvml_session_dead(false, &[]));
        assert!(!nvml_session_dead(true, &[]));
    }

    #[test]
    fn rate_guard_and_retry_windows() {
        let t0 = Instant::now();
        let max = Duration::from_millis(500);
        assert!(fresh(t0, t0 + Duration::from_millis(499), max));
        assert!(!fresh(t0, t0 + Duration::from_millis(500), max));
        assert!(fresh(t0 + Duration::from_secs(1), t0, max));
        assert!(retry_allowed(None, t0));
        assert!(!retry_allowed(Some(t0), t0 + Duration::from_secs(9)));
        assert!(retry_allowed(Some(t0), t0 + Duration::from_secs(10)));
        // The DXGI list: read once, then only when wanted and not tried within 10 s.
        assert!(reenumerate_due(None, false, t0));
        assert!(!reenumerate_due(Some(t0), false, t0 + Duration::from_secs(30)));
        assert!(!reenumerate_due(Some(t0), true, t0 + Duration::from_secs(9)));
        assert!(reenumerate_due(Some(t0), true, t0 + Duration::from_secs(10)));
        // Age: even when nothing is wanted, a list older than 60 s is read again (a GPU added while polling).
        assert!(!reenumerate_due(Some(t0), false, t0 + Duration::from_secs(59)));
        assert!(reenumerate_due(Some(t0), false, t0 + Duration::from_secs(60)));
        assert!(reenumerate_due(Some(t0), false, t0 + Duration::from_secs(600)));
    }

    #[test]
    fn a_failed_library_open_is_retried_after_a_minute_but_a_good_one_is_kept() {
        let t0 = Instant::now();
        assert!(lib_open_due(None, t0));
        assert!(!lib_open_due(Some(t0), t0 + Duration::from_secs(59)));
        assert!(lib_open_due(Some(t0), t0 + Duration::from_secs(60)));
        // A failing open: not tried again within the minute, tried again after it.
        let mut slot: LibSlot<u32> = LibSlot::default();
        let mut opens = 0;
        assert!(slot.get(|| { opens += 1; None }, t0).is_none());
        assert!(slot.get(|| { opens += 1; None }, t0 + Duration::from_secs(30)).is_none());
        assert_eq!(opens, 1);
        assert_eq!(slot.get(|| { opens += 1; Some(7) }, t0 + Duration::from_secs(61)), Some(&7));
        assert_eq!(opens, 2);
        // An open library is never opened again (an empty read is not a failed open).
        assert_eq!(slot.get(|| { opens += 1; Some(8) }, t0 + Duration::from_secs(900)), Some(&7));
        assert_eq!(opens, 2);
    }

    #[test]
    fn identity_only_entries_have_no_readings() {
        let list = [gpu("NVIDIA GeForce RTX 5080", VENDOR_NVIDIA, 1), gpu("AMD Radeon(TM) Graphics", VENDOR_AMD, 2)];
        let entries = identity_only(&list);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name.as_deref(), Some("NVIDIA GeForce RTX 5080"));
        assert_eq!((entries[1].vendor_id, entries[1].device_id), (Some(VENDOR_AMD), Some(0x2C02)));
        for e in &entries {
            assert_eq!((e.pci_bus, e.pci_device, e.pci_function), (None, None, None));
            assert_eq!((e.temp_c, e.hotspot_c, e.power_w), (None, None, None));
            assert_eq!((e.fan_rpm, e.fan_pct, e.voltage_mv), (None, None, None));
        }
        // The live view of those entries: identity kept, every reading None (never 0).
        let live = gpu_live_from(&entries);
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].vendor_id, Some(VENDOR_NVIDIA));
        for l in &live {
            assert_eq!((l.temp_c, l.hotspot_c, l.power_w, l.fan_rpm, l.fan_pct, l.voltage_mv), (None, None, None, None, None, None));
        }
        assert!(identity_only(&[]).is_empty());
    }

    #[test]
    fn live_projection_copies_identity_and_readings_in_order() {
        let a = GpuSensors {
            name: Some("A".into()),
            vendor_id: Some(VENDOR_NVIDIA),
            device_id: Some(1),
            subsys_id: Some(2),
            pci_bus: Some(1),
            pci_device: Some(0),
            pci_function: Some(0),
            temp_c: Some(40.5),
            hotspot_c: None,
            power_w: Some(25.0),
            fan_rpm: Some(0),
            fan_pct: Some(0),
            voltage_mv: Some(850),
        };
        let b = GpuSensors { name: None, vendor_id: Some(VENDOR_AMD), device_id: Some(3), pci_bus: None, hotspot_c: Some(60.0), ..a.clone() };
        let live = gpu_live_from(&[a, b]);
        assert_eq!(live.len(), 2);
        assert_eq!((live[0].vendor_id, live[0].device_id), (Some(VENDOR_NVIDIA), Some(1)));
        assert_eq!((live[0].pci_bus, live[0].pci_device, live[0].pci_function), (Some(1), Some(0), Some(0)));
        assert_eq!((live[0].temp_c, live[0].hotspot_c, live[0].power_w), (Some(40.5), None, Some(25.0)));
        // A fan at 0 RPM is a reading, not "unknown".
        assert_eq!((live[0].fan_rpm, live[0].fan_pct, live[0].voltage_mv), (Some(0), Some(0), Some(850)));
        assert_eq!((live[1].vendor_id, live[1].device_id, live[1].pci_bus), (Some(VENDOR_AMD), Some(3), None));
        assert_eq!(live[1].hotspot_c, Some(60.0));
        assert!(gpu_live_from(&[]).is_empty());
    }

    /// Live probe of `gpu_live`: one warm-up call, then 10 calls 1 s apart; a second call 100 ms after a real sample
    /// returns that sample; one sample of the values. Run with `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn gpu_live_probe() {
        // SAFETY: plain query of the process token; no arguments.
        let admin = unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() };
        println!("gpu_live_probe: IsUserAnAdmin={admin}");
        let t = Instant::now();
        let first = gpu_live();
        println!("gpu_live first call: {} ms ({} GPUs)", t.elapsed().as_millis(), first.len());
        let mut ms = Vec::new();
        let mut last = Vec::new();
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(1));
            let t = Instant::now();
            last = gpu_live();
            ms.push(t.elapsed().as_millis());
        }
        let min = ms.iter().min().copied().unwrap_or(0);
        let max = ms.iter().max().copied().unwrap_or(0);
        let avg = ms.iter().sum::<u128>() as f64 / ms.len().max(1) as f64;
        println!("gpu_live serial (1 s apart): n={} min={min} ms avg={avg:.1} ms max={max} ms samples={ms:?}", ms.len());
        std::thread::sleep(Duration::from_millis(700));
        let a = gpu_live();
        std::thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        let b = gpu_live();
        println!("gpu_live twice 100 ms apart: identical={} (second call {} ms)", a == b, t.elapsed().as_millis());
        for g in &last {
            println!("{g:?}");
        }
        // gpu_details through the same worker still has the identity and the same readings shape.
        std::thread::sleep(Duration::from_millis(600));
        let t = Instant::now();
        let details = gpu_details();
        println!("gpu_details via the worker: {} ms, {} GPUs", t.elapsed().as_millis(), details.len());
        for d in &details {
            println!("{} vendor={:?} pci=({:?},{:?},{:?}) temp={:?} hot={:?} power={:?} fan={:?}/{:?}% mv={:?}", d.name.as_deref().unwrap_or("?"), d.vendor_id, d.pci_bus, d.pci_device, d.pci_function, d.temp_c, d.hotspot_c, d.power_w, d.fan_rpm, d.fan_pct, d.voltage_mv);
        }
    }

    /// Hardware probe: every GPU's readings, the NVML hot-spot candidate next to the edge temperature, and the cost of
    /// the first and the second call. Run with `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn gpu_details_live() {
        let t = Instant::now();
        let first = gpu_details();
        let first_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let second = gpu_details();
        let second_ms = t.elapsed().as_millis();
        for g in &second {
            println!("{g:#?}");
        }
        println!("first call: {first_ms} ms ({} GPUs); second call: {second_ms} ms", first.len());
        let later: Vec<u128> = (0..5)
            .map(|_| {
                let t = Instant::now();
                let _ = gpu_details();
                t.elapsed().as_millis()
            })
            .collect();
        println!("next five calls: {later:?} ms");

        // The app's monitor keeps its own NVML session open; ours must not disturb it.
        if let Some(gpu) = dxgi_gpus().iter().find(|g| g.vendor_id == VENDOR_NVIDIA) {
            let addr = KmtAdapter::open(gpu.luid, Vec::new()).and_then(|k| k.pci_address()).expect("NVIDIA PCI address");
            let held = Nvml::open(addr).expect("held NVML session");
            let before = held.read_watts();
            let during = gpu_details();
            let after = held.read_watts();
            println!(
                "held NVML session: watts before {before:?}, gpu_details power {:?}, watts after {after:?}",
                during.iter().find(|g| g.vendor_id == Some(VENDOR_NVIDIA)).and_then(|g| g.power_w)
            );
            assert!(before.is_some() && after.is_some(), "the held NVML session stopped reading after gpu_details");
        }
        for gpu in dxgi_gpus() {
            let kmt = KmtAdapter::open(gpu.luid, Vec::new());
            println!("{}: raw D3DKMT = {:?}", gpu.name, kmt.as_ref().and_then(KmtAdapter::detail_raw));
        }
        for gpu in dxgi_gpus().iter().filter(|g| g.vendor_id == VENDOR_NVIDIA) {
            let kmt = KmtAdapter::open(gpu.luid, Vec::new()).expect("KmtAdapter::open failed");
            let Some(addr) = kmt.pci_address() else { continue };
            let t = Instant::now();
            let opened: Vec<_> = (0..5).map(|_| Nvml::open(addr).is_some()).collect();
            println!("Nvml::open + drop x5: {:?} ms total (all ok: {})", t.elapsed().as_millis(), opened.iter().all(|&o| o));
            let Some(n) = Nvml::open(addr) else { println!("{}: NVML open failed", gpu.name); continue };
            println!(
                "{}: NVML sensor 0 (GPU) = {:?}, sensor 1 (GPU_MAX, hottest part of the die) = {:?}",
                gpu.name,
                n.read_temperature(nvml::SENSOR_GPU),
                n.read_temperature(nvml::SENSOR_GPU_MAX)
            );
            println!("NVML fan %: {:?}, fan RPM: {:?}, power W: {:?}", n.read_fan_pct(), n.read_fan_rpm(), n.read_watts());
        }
    }
}
