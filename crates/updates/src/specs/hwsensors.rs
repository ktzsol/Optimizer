//! Hardware sensor readings for the CPU and Memory detail views.
//!
//! Unelevated fields (microcode revision, topology, per-core clock from the Windows performance counters, per-core
//! activity, SMBIOS memory slots) are read directly. The elevated fields go through the user-installed PawnIO driver
//! on one lazily spawned worker thread (`hw-sensors`) that owns every PawnIO handle, the performance-counter query and
//! the previous per-core samples, and exits after 60 s without a request.
//!
//! STRICTLY READ-ONLY. The only driver calls made by this file are:
//! - `AMDFamily17` / `IntelMSR`: `ioctl_read_msr` for the MSRs in `ALLOWED_MSRS` only; AMD `ioctl_read_smn` for the
//!   package temperature register 0x00059800 and the per-CCD temperature registers of `ccd_map` only.
//! - `RyzenSMU`: `ioctl_get_code_name`, `ioctl_resolve_pm_table`, `ioctl_update_pm_table` (the driver's own request to
//!   copy the telemetry table to DRAM), `ioctl_read_pm_table` (and `ioctl_get_smu_version` in the live probe only).
//! - `SmbusPIIX4` / `SmbusI801`: `ioctl_identity`; PIIX4 `ioctl_piix4_port_sel` with the argument -1 only (query);
//!   `ioctl_smbus_xfer` as a read (direction 1) of the BYTE_DATA protocol, and only to SPD addresses 0x50..=0x57
//!   (`SpdBus::read_byte` is the single place that sends a transfer and rejects any other address).
//!
//! Never called, and no wrapper for them exists: any `ioctl_write_*`, `ioctl_send_smu_command`,
//! `ioctl_read_smu_register`, `ioctl_clock_freq`, a port selection other than -1, any SMBus write or QUICK transfer.
//! Per-core MSR reads pin the worker thread to the core (processor group 0 only); with more than one processor group
//! every per-core MSR read is skipped and the elevated per-core fields stay empty.
//!
//! `cpu_live` / `memory_live` are the repeatable, polling-friendly entry points: they send the same requests to the
//! same worker (no extra driver call), keep the topology masks and the DDR5 verdict cached, and the worker answers a CPU
//! request that arrives less than 500 ms after its last hardware sample from that sample.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use core_types::{
    CcdTemp, CoreReading, CpuDetails, CpuLive, IntelPowerLimits, MemoryDetails, MemoryLive, ModuleTemp, SensorAccess, SmuLive,
    SmuReadings,
};
use windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER,
    PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_BINARY, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
use windows::core::{PCWSTR, w};

use super::pawnio::{self, PawnIo};
use super::{cpu_temp, cpuid, smbios, topology};

/// Longest a caller waits for the worker before it returns the unelevated fields with `Busy`.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// The worker (and with it every open driver handle) exits after this long without a request.
const IDLE_EXIT: Duration = Duration::from_secs(60);
/// A per-core sample younger than this is the baseline of the next delta.
const SAMPLE_FRESH: Duration = Duration::from_secs(10);
/// Wait between a fresh baseline and the sample that follows it.
const BASELINE_WAIT: Duration = Duration::from_millis(200);
/// Shortest interval over which a power or clock delta is trusted.
const MIN_DELTA_S: f64 = 0.05;
/// A CPU request this soon after the worker's last hardware sample is answered from that sample.
const RATE_GUARD: Duration = Duration::from_millis(500);
/// A module that failed to load, or a power-management table that failed to resolve, is tried again after this long.
const RETRY_AFTER: Duration = Duration::from_secs(60);

const MSR_AMD_PWR_UNIT: u32 = 0xC001_0299;
const MSR_AMD_CORE_ENERGY: u32 = 0xC001_029A;
const MSR_AMD_APERF: u32 = 0xC000_00E8;
const MSR_INTEL_APERF: u32 = 0xE8;
const MSR_INTEL_THERM_STATUS: u32 = 0x19C;
const MSR_INTEL_PERF_STATUS: u32 = 0x198;
const MSR_INTEL_TEMP_TARGET: u32 = 0x1A2;
const MSR_INTEL_RAPL_UNIT: u32 = 0x606;
const MSR_INTEL_PKG_POWER_LIMIT: u32 = 0x610;
/// The only MSRs `read_msr` will send to the driver.
const ALLOWED_MSRS: [u32; 9] = [
    MSR_AMD_PWR_UNIT,
    MSR_AMD_CORE_ENERGY,
    MSR_AMD_APERF,
    MSR_INTEL_APERF,
    MSR_INTEL_THERM_STATUS,
    MSR_INTEL_PERF_STATUS,
    MSR_INTEL_TEMP_TARGET,
    MSR_INTEL_RAPL_UNIT,
    MSR_INTEL_PKG_POWER_LIMIT,
];

/// SMN address of THM_TCON_CUR_TMP (package temperature).
const SMN_THM_TCON_CUR_TMP: u32 = 0x0005_9800;

/// Qwords to read from the power-management table (size 0x994 rounded up).
const PM_TABLE_QWORDS: usize = 307;
/// Per-core slots in the supported power-management tables.
const PM_CORE_SLOTS: usize = 16;
/// Cores per core complex in the supported desktop parts; the slot mapping is only trusted for full complexes.
const CORES_PER_CCD: usize = 8;

// ------------------------------------------------------------------------------------------------------------------
// Pure decoders
// ------------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Vendor {
    Amd,
    Intel,
}

/// Pure. AMD Zen (family 0x17/0x19/0x1A) or Intel family 6, from `cpuid::read()` values.
fn vendor_of(vendor: Option<&str>, family: Option<u32>) -> Option<Vendor> {
    match (vendor, family) {
        (Some("AMD"), Some(0x17 | 0x19 | 0x1A)) => Some(Vendor::Amd),
        (Some("Intel"), Some(6)) => Some(Vendor::Intel),
        _ => None,
    }
}

/// Pure. Whether a sample taken at `at` is still younger than `max` at `now`.
fn fresh(at: Instant, now: Instant, max: Duration) -> bool {
    now.saturating_duration_since(at) < max
}

/// Pure. Whether a failure recorded at `since` is old enough to try again.
fn retry_due(since: Instant, now: Instant) -> bool {
    now.saturating_duration_since(since) >= RETRY_AFTER
}

/// Pure. Whether any SMBIOS memory device reports DDR5.
fn has_ddr5<'a>(types: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    types.into_iter().any(|t| t == Some("DDR5"))
}

/// Pure. The runtime-varying part of a CPU reading.
fn cpu_live_from(details: CpuDetails) -> CpuLive {
    let CpuDetails { microcode_revision: _, sensor_status, cores, ccd_temps, pm_table_version: _, smu, intel_limits: _ } = details;
    CpuLive { sensor_status, cores, ccd_temps, smu: smu.map(smu_live_from) }
}

/// Pure. Drops the limits and the clocks (they are fixed by configuration), keeps the current values and the rails.
fn smu_live_from(smu: SmuReadings) -> SmuLive {
    let SmuReadings {
        ppt_limit_w: _,
        ppt_w,
        tdc_limit_a: _,
        tdc_a,
        edc_limit_a: _,
        edc_a,
        thm_limit_c: _,
        thm_c,
        soc_power_w,
        vdd_vid_v,
        vddcr_vdd_v,
        vddcr_soc_v,
        vdd_misc_v,
        cldo_vddp_v,
        vddg_iod_v,
        vddg_ccd_v,
        fclk_mhz: _,
        uclk_mhz: _,
        mclk_mhz: _,
        iod_hotspot_c,
        ccd_l3_temps_c,
    } = smu;
    SmuLive {
        ppt_w,
        tdc_a,
        edc_a,
        thm_c,
        soc_power_w,
        vdd_vid_v,
        vddcr_vdd_v,
        vddcr_soc_v,
        vdd_misc_v,
        cldo_vddp_v,
        vddg_iod_v,
        vddg_ccd_v,
        iod_hotspot_c,
        ccd_l3_temps_c,
    }
}

/// Pure. The runtime-varying part of a memory reading.
fn memory_live_from(details: MemoryDetails) -> MemoryLive {
    let MemoryDetails { slots: _, sensor_status, module_temps } = details;
    MemoryLive { sensor_status, module_temps }
}

/// The hardware-read part of one core's reading (what the worker replays inside the rate-guard window).
#[derive(Clone)]
struct CoreSensors {
    logical_cpus: Vec<u32>,
    clock_mhz: Option<u32>,
    effective_clock_mhz: Option<u32>,
    temp_c: Option<f32>,
    power_w: Option<f32>,
    voltage_v: Option<f32>,
}

/// Everything a CPU request gets from the driver and the performance counters, nothing from the request itself
/// (microcode, `logical_cpus` and `active_pct` always come from the request).
#[derive(Clone)]
struct CpuSensors {
    status: SensorAccess,
    cores: Vec<CoreSensors>,
    ccd_temps: Vec<CcdTemp>,
    pm_table_version: Option<u32>,
    smu: Option<SmuReadings>,
    intel_limits: Option<IntelPowerLimits>,
}

/// Pure. Splits the hardware-read fields off a finished CPU reading.
fn sensors_of(d: &CpuDetails) -> CpuSensors {
    CpuSensors {
        status: d.sensor_status,
        cores: d
            .cores
            .iter()
            .map(|c| CoreSensors {
                logical_cpus: c.logical_cpus.clone(),
                clock_mhz: c.clock_mhz,
                effective_clock_mhz: c.effective_clock_mhz,
                temp_c: c.temp_c,
                power_w: c.power_w,
                voltage_v: c.voltage_v,
            })
            .collect(),
        ccd_temps: d.ccd_temps.clone(),
        pm_table_version: d.pm_table_version,
        smu: d.smu.clone(),
        intel_limits: d.intel_limits.clone(),
    }
}

/// Pure. Whether `s` was taken over the same cores as the request `base`.
fn layout_matches(base: &CpuDetails, s: &CpuSensors) -> bool {
    base.cores.len() == s.cores.len() && base.cores.iter().zip(&s.cores).all(|(a, b)| a.logical_cpus == b.logical_cpus)
}

/// Pure. `base` (the request's own microcode, `logical_cpus` and `active_pct`) with the hardware-read fields of `s`.
/// The caller checked `layout_matches`.
fn merge_sensors(mut base: CpuDetails, s: &CpuSensors) -> CpuDetails {
    base.sensor_status = s.status;
    for (core, c) in base.cores.iter_mut().zip(&s.cores) {
        core.clock_mhz = c.clock_mhz;
        core.effective_clock_mhz = c.effective_clock_mhz;
        core.temp_c = c.temp_c;
        core.power_w = c.power_w;
        core.voltage_v = c.voltage_v;
    }
    base.ccd_temps.clone_from(&s.ccd_temps);
    base.pm_table_version = s.pm_table_version;
    base.smu.clone_from(&s.smu);
    base.intel_limits.clone_from(&s.intel_limits);
    base
}

/// Pure. Joules per energy-counter step from the energy-status-unit bits of the AMD power-unit MSR.
fn energy_unit_j(esu: u32) -> Option<f64> {
    (esu <= 31).then(|| 0.5f64.powi(esu as i32))
}

/// Pure. Average watts of one core over `dt_s` from two 32-bit energy counter reads (wrap-safe). `None` for a
/// too-short interval, a zero delta (counter not moving) or a result outside 0..=500 W.
fn core_power_w(prev: u32, cur: u32, unit_j: f64, dt_s: f64) -> Option<f32> {
    if dt_s < MIN_DELTA_S {
        return None;
    }
    let delta = cur.wrapping_sub(prev);
    if delta == 0 {
        return None;
    }
    let w = f64::from(delta) * unit_j / dt_s;
    (w.is_finite() && w > 0.0 && w <= 500.0).then_some(w as f32)
}

/// Pure. Average clock in MHz from two APERF reads (counts at the actual clock while running, not while halted).
/// `None` for a too-short interval, a counter that went backwards or a result above 10 GHz.
fn effective_mhz(prev: u64, cur: u64, dt_s: f64) -> Option<u32> {
    if dt_s < MIN_DELTA_S || cur < prev {
        return None;
    }
    let mhz = (cur - prev) as f64 / (dt_s * 1e6);
    (mhz.is_finite() && (1.0..=10_000.0).contains(&mhz)).then(|| mhz.round() as u32)
}

/// Pure. Per-CCD temperature registers of a CPU family/model as k10temp (Linux) documents them:
/// `(first register, number of CCD registers)`. `None` when the model has no per-CCD registers listed.
fn ccd_map(family: Option<u32>, model: Option<u32>) -> Option<(u32, usize)> {
    let (family, model) = (family?, model?);
    let (offset, count) = match (family, model) {
        (0x17, 0x01 | 0x08 | 0x11 | 0x18) => (0x154, 4),
        (0x17, 0x31 | 0x47 | 0x60 | 0x68 | 0x71) => (0x154, 8),
        (0x17, 0xA0..=0xAF) => (0x300, 8),
        (0x19, 0x00 | 0x01 | 0x08 | 0x21 | 0x50..=0x5F) => (0x154, 8),
        (0x19, 0x40..=0x4F) => (0x300, 8),
        (0x19, 0x60..=0x7F) => (0x308, 8),
        (0x19, 0x10..=0x1F | 0xA0..=0xAF) => (0x300, 12),
        (0x1A, 0x00..=0x1F) => (0x1F0, 16),
        (0x1A, 0x40..=0x4F) => (0x308, 8),
        _ => return None,
    };
    Some((SMN_THM_TCON_CUR_TMP + offset, count))
}

/// Pure. SMN addresses `read_smn` may request: the package temperature register and the CCD registers of `map`.
fn smn_allowed(addr: u32, map: Option<(u32, usize)>) -> bool {
    addr == SMN_THM_TCON_CUR_TMP || map.is_some_and(|(first, n)| (0..n as u32).any(|i| addr == first + 4 * i))
}

/// Pure. CCD temperature from its register: valid only when bit 11 is set (and the read is not an error response);
/// T = (bits 10:0) x 0.125 - 49, kept in 0..=125 degrees.
fn ccd_temp_c(raw: u32) -> Option<f32> {
    if raw == 0xFFFF_FFFF || raw & 0x800 == 0 {
        return None;
    }
    let t = (raw & 0x7FF) as f32 * 0.125 - 49.0;
    (0.0..=125.0).contains(&t).then_some(t)
}

/// Pure. Windows' `Update Revision` value (8 bytes; 4 are accepted too): the high dword if it is not zero, else the
/// low dword; 0 is `None`.
fn microcode_from_bytes(b: &[u8]) -> Option<u32> {
    let dword = |at: usize| b.get(at..at + 4).map(|d| u32::from_le_bytes([d[0], d[1], d[2], d[3]]));
    let (low, high) = (dword(0)?, dword(4).unwrap_or(0));
    let v = if high != 0 { high } else { low };
    (v != 0).then_some(v)
}

/// A PM-table core slot's values, already plausibility checked (`None` = absent).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct PmCore {
    freq_mhz: Option<f32>,
    temp_c: Option<f32>,
    voltage_v: Option<f32>,
}

/// Layout of a documented power-management table version (facts from LibreHardwareMonitor / ZenStates-Core).
struct PmLayout {
    /// Multiplier from the per-core frequency value to MHz.
    freq_scale: f32,
}

/// Pure. Only table versions whose layout is documented are decoded.
fn pm_layout(version: u32) -> Option<PmLayout> {
    match version {
        0x0062_0205 | 0x0062_1202 => Some(PmLayout { freq_scale: PM_FREQ_SCALE }),
        _ => None,
    }
}

/// The table stores per-core frequencies in GHz (live check on a Ryzen 9 9950X3D: 5.2 for the boosting core against
/// ~5.4 GHz from the performance counters; LibreHardwareMonitor's older layouts scale core clocks by 1000 as well).
const PM_FREQ_SCALE: f32 = 1000.0;

/// Float indices (byte offset / 4) of the documented tables 0x00620205 and 0x00621202.
mod pm {
    pub const PPT_LIMIT: usize = 2;
    pub const PPT: usize = 277;
    pub const TDC_LIMIT: usize = 8;
    pub const TDC: usize = 9;
    pub const EDC_LIMIT: usize = 63;
    pub const EDC: usize = 51;
    pub const THM_LIMIT: usize = 10;
    pub const THM: usize = 11;
    pub const SOC_POWER: usize = 21;
    pub const VDD_VID: usize = 0xC0 / 4;
    pub const VDDCR_SOC: usize = 0xD8 / 4;
    pub const VDD_MISC: usize = 0xEC / 4;
    pub const VDDCR_VDD: usize = 275;
    pub const CLDO_VDDP: usize = 0x434 / 4;
    pub const VDDG_IOD: usize = 0x40C / 4;
    pub const VDDG_CCD: usize = 0x414 / 4;
    pub const FCLK: usize = 0x11C / 4;
    pub const UCLK: usize = 0x12C / 4;
    pub const MCLK: usize = 0x13C / 4;
    pub const IOD_HOTSPOT: usize = 278;
    pub const CCD_L3: [usize; 2] = [595, 596];
    pub const CORE_VOLTAGE: usize = 317;
    pub const CORE_TEMP: usize = 333;
    pub const CORE_FREQ: usize = 349;
    /// Highest float index the decoder touches, plus one.
    pub const MIN_LEN: usize = 597;
}

/// Pure. Decodes a power-management table of a documented version into SMU readings and up to `cores` per-core slots
/// (at most 16). `None` for an undocumented version or a table that is too short. An exact 0.0, a non-finite value or
/// a value outside its plausible range is `None` in the result.
fn decode_pm(version: u32, table: &[f32], cores: usize) -> Option<(SmuReadings, Vec<PmCore>)> {
    let layout = pm_layout(version)?;
    if table.len() < pm::MIN_LEN {
        return None;
    }
    let pick = |i: usize, lo: f32, hi: f32| -> Option<f32> {
        let v = *table.get(i)?;
        (v.is_finite() && v != 0.0 && (lo..=hi).contains(&v)).then_some(v)
    };
    let watts = |i| pick(i, 0.0, 1000.0);
    let amps = |i| pick(i, 0.0, 1000.0);
    let degrees = |i| pick(i, 0.0, 150.0);
    let volts = |i| pick(i, 0.2, 2.0);
    let mhz = |i| pick(i, 100.0, 10_000.0);
    let smu = SmuReadings {
        ppt_limit_w: watts(pm::PPT_LIMIT),
        ppt_w: watts(pm::PPT),
        tdc_limit_a: amps(pm::TDC_LIMIT),
        tdc_a: amps(pm::TDC),
        edc_limit_a: amps(pm::EDC_LIMIT),
        edc_a: amps(pm::EDC),
        thm_limit_c: degrees(pm::THM_LIMIT),
        thm_c: degrees(pm::THM),
        soc_power_w: watts(pm::SOC_POWER),
        vdd_vid_v: volts(pm::VDD_VID),
        vddcr_vdd_v: volts(pm::VDDCR_VDD),
        vddcr_soc_v: volts(pm::VDDCR_SOC),
        vdd_misc_v: volts(pm::VDD_MISC),
        cldo_vddp_v: volts(pm::CLDO_VDDP),
        vddg_iod_v: volts(pm::VDDG_IOD),
        vddg_ccd_v: volts(pm::VDDG_CCD),
        fclk_mhz: mhz(pm::FCLK),
        uclk_mhz: mhz(pm::UCLK),
        mclk_mhz: mhz(pm::MCLK),
        iod_hotspot_c: degrees(pm::IOD_HOTSPOT),
        ccd_l3_temps_c: pm::CCD_L3.iter().filter_map(|i| degrees(*i)).collect(),
    };
    let slots = (0..cores.min(PM_CORE_SLOTS))
        .map(|s| PmCore {
            freq_mhz: table
                .get(pm::CORE_FREQ + s)
                .map(|f| f * layout.freq_scale)
                .filter(|f| f.is_finite() && *f != 0.0 && (100.0..=10_000.0).contains(f)),
            temp_c: degrees(pm::CORE_TEMP + s),
            voltage_v: volts(pm::CORE_VOLTAGE + s),
        })
        .collect();
    Some((smu, slots))
}

/// Pure. Reinterprets the qwords of a table read as little-endian f32 values (two per qword, low half first).
fn pm_floats(qwords: &[i64]) -> Vec<f32> {
    qwords
        .iter()
        .flat_map(|q| {
            let q = *q as u64;
            [f32::from_bits(q as u32), f32::from_bits((q >> 32) as u32)]
        })
        .collect()
}

/// Pure. Which PM-table slot belongs to which core, in topology order. LibreHardwareMonitor numbers the cores by
/// ranking the distinct CPUID 0x8000001E core ids (EBX bits 7:0) and uses `rank` as the slot. That is only trusted
/// here when every core reported an id, the ids are distinct, every L3 group holds exactly 8 cores (no disabled cores
/// whose slots could be skipped), and there are at most 16 cores; otherwise every slot is `None`.
fn slot_map(ids: &[Option<u32>], core_masks: &[u64], l3_masks: &[u64]) -> Vec<Option<usize>> {
    let none = vec![None; ids.len()];
    if ids.is_empty() || ids.len() != core_masks.len() || ids.len() > PM_CORE_SLOTS || l3_masks.is_empty() {
        return none;
    }
    let Some(known) = ids.iter().copied().collect::<Option<Vec<u32>>>() else { return none };
    let mut sorted = known.clone();
    sorted.sort_unstable();
    if sorted.windows(2).any(|p| p[0] == p[1]) {
        return none;
    }
    for l3 in l3_masks {
        if core_masks.iter().filter(|m| **m & l3 != 0).count() != CORES_PER_CCD {
            return none;
        }
    }
    if !core_masks.iter().all(|m| l3_masks.iter().any(|l3| *m & l3 != 0)) {
        return none;
    }
    known.iter().map(|id| sorted.iter().position(|s| s == id)).collect()
}

/// Pure. Intel per-core temperature from IA32_THERM_STATUS: valid only with bit 31 set; T = TjMax - bits 22:16.
fn intel_core_temp(raw: u64, tjmax: f32) -> Option<f32> {
    if raw & (1 << 31) == 0 {
        return None;
    }
    let t = tjmax - ((raw >> 16) & 0x7F) as f32;
    (0.0..=150.0).contains(&t).then_some(t)
}

/// Pure. Intel core voltage from IA32_PERF_STATUS bits 47:32 in 1/8192 V; 0 or an implausible value is `None`.
fn intel_core_voltage(raw: u64) -> Option<f32> {
    let v = ((raw >> 32) & 0xFFFF) as f32 / 8192.0;
    (0.2..=2.0).contains(&v).then_some(v)
}

/// Pure. Package power limits from MSR_RAPL_POWER_UNIT (0x606) and MSR_PKG_POWER_LIMIT (0x610).
fn intel_power_limits(units: u64, limit: u64) -> IntelPowerLimits {
    let power_unit = 1.0 / f64::from(1u32 << (units & 0xF));
    let time_unit = 1.0 / f64::from(1u32 << ((units >> 16) & 0xF));
    let watts = |raw: u64| (raw != 0).then_some((raw as f64 * power_unit) as f32);
    // 7-bit time window: bits 4:0 = Y, bits 6:5 = F; 2^Y x (1 + F/4) x time unit.
    let window = |field: u64| {
        let y = (field & 0x1F) as i32;
        let f = ((field >> 5) & 0x3) as f64;
        (2f64.powi(y) * (1.0 + f / 4.0) * time_unit) as f32
    };
    IntelPowerLimits {
        pl1_w: watts(limit & 0x7FFF),
        pl2_w: watts((limit >> 32) & 0x7FFF),
        pl1_enabled: limit & (1 << 15) != 0,
        pl2_enabled: limit & (1 << 47) != 0,
        pl1_window_s: (limit & 0x7FFF != 0).then(|| window((limit >> 17) & 0x7F)),
        pl2_window_s: ((limit >> 32) & 0x7FFF != 0).then(|| window((limit >> 49) & 0x7F)),
        locked: limit & (1 << 63) != 0,
    }
}

/// Pure. SPD5118 temperature from the TS_CURRENT low and high bytes: an 11-bit two's-complement value in bits 12:2 of
/// the little-endian word, 0.25 degrees per step, kept in -40..=125.
fn spd5118_temp(lo: u8, hi: u8) -> Option<f32> {
    let word = u16::from(lo) | (u16::from(hi) << 8);
    let raw = i32::from((word >> 2) & 0x7FF);
    let signed = if raw & 0x400 != 0 { raw - 0x800 } else { raw };
    let t = signed as f32 * 0.25;
    (-40.0..=125.0).contains(&t).then_some(t)
}

/// Pure. SPD hub addresses on an SMBus: 0x50..=0x57 only.
fn spd_addr_ok(addr: u8) -> bool {
    (0x50..=0x57).contains(&addr)
}

/// Pure. Per-core entries from the topology masks (processor group 0): the logical processors of each core and the
/// mean of their latest usage. Everything else is empty.
fn build_cores(core_masks: &[u64], thread_usage: &[f32]) -> Vec<CoreReading> {
    core_masks
        .iter()
        .enumerate()
        .map(|(i, mask)| {
            let logical_cpus: Vec<u32> = (0..64u32).filter(|b| mask & (1u64 << b) != 0).collect();
            let usage: Vec<f32> =
                logical_cpus.iter().filter_map(|c| thread_usage.get(*c as usize).copied()).filter(|u| u.is_finite()).collect();
            let active_pct = (!usage.is_empty()).then(|| usage.iter().sum::<f32>() / usage.len() as f32);
            CoreReading {
                core: i as u32,
                logical_cpus,
                clock_mhz: None,
                effective_clock_mhz: None,
                active_pct,
                temp_c: None,
                power_w: None,
                voltage_v: None,
            }
        })
        .collect()
}

/// Pure. Per-logical-CPU MHz from performance-counter values: frequency x performance / 100.
fn pdh_cpu_mhz(freq: f64, perf: f64) -> Option<f64> {
    (freq.is_finite() && perf.is_finite() && freq > 0.0 && perf > 0.0).then(|| freq * perf / 100.0)
}

/// Pure. Counter instance names of the "Processor Information" set are "group,index"; only group 0 is used, and the
/// "_Total" instances are ignored.
fn pdh_instance_cpu(name: &str) -> Option<usize> {
    let (group, index) = name.split_once(',')?;
    (group == "0").then(|| index.parse().ok()).flatten()
}

// ------------------------------------------------------------------------------------------------------------------
// Windows plumbing: microcode, thread pinning, performance counters
// ------------------------------------------------------------------------------------------------------------------

/// `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` value `Update Revision`.
fn microcode_registry() -> Option<u32> {
    let mut key = HKEY::default();
    // SAFETY: valid wide path literal and a valid out pointer for the key.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
            None,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if rc.is_err() {
        return None;
    }
    let mut buf = [0u8; 16];
    let mut len = buf.len() as u32;
    let mut ty = REG_BINARY;
    // SAFETY: `buf`/`len` describe a writable buffer; `key` is open; the value name is a wide literal.
    let rc = unsafe {
        RegQueryValueExW(key, w!("Update Revision"), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut len))
    };
    // SAFETY: `key` was opened above and is closed once.
    unsafe {
        let _ = RegCloseKey(key);
    }
    if rc.is_err() || ty != REG_BINARY {
        return None;
    }
    microcode_from_bytes(&buf[..(len as usize).min(buf.len())])
}

/// Pins the calling thread to one logical processor of group 0 and restores the previous affinity when dropped
/// (also on an early return).
struct PinGuard {
    previous: GROUP_AFFINITY,
}

impl PinGuard {
    fn pin(cpu: usize) -> Option<PinGuard> {
        if cpu >= 64 {
            return None;
        }
        let target = GROUP_AFFINITY { Mask: 1usize << cpu, Group: 0, Reserved: [0; 3] };
        let mut previous = GROUP_AFFINITY::default();
        // SAFETY: both pointers refer to live GROUP_AFFINITY values; the handle is the calling thread's pseudo handle.
        let ok = unsafe { SetThreadGroupAffinity(GetCurrentThread(), &target, Some(&mut previous)) };
        ok.as_bool().then_some(PinGuard { previous })
    }
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        // SAFETY: restores the affinity returned by the call that created the guard.
        unsafe {
            let _ = SetThreadGroupAffinity(GetCurrentThread(), &self.previous, None);
        }
    }
}

/// `PDH_FMT_NOCAP100`: without it PDH caps "% Processor Performance" at 100 while boosting.
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;

/// One performance-counter query over every logical processor: base frequency and `% Processor Performance`.
struct PdhClocks {
    query: PDH_HQUERY,
    frequency: PDH_HCOUNTER,
    performance: PDH_HCOUNTER,
}

impl PdhClocks {
    /// Opens the query and takes the two samples (100 ms apart) the rate counter needs.
    fn open() -> Option<PdhClocks> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: valid out pointer; a null data source means real-time data.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut frequency = PDH_HCOUNTER::default();
        let mut performance = PDH_HCOUNTER::default();
        // SAFETY: `query` is open; the paths are static NUL-terminated strings (English names, so any Windows language works).
        let added = unsafe {
            PdhAddEnglishCounterW(query, w!(r"\Processor Information(*)\Processor Frequency"), 0, &mut frequency) == 0
                && PdhAddEnglishCounterW(query, w!(r"\Processor Information(*)\% Processor Performance"), 0, &mut performance)
                    == 0
        };
        let clocks = PdhClocks { query, frequency, performance };
        // SAFETY: `query` is open. Drop closes it on every early return below.
        if !added || unsafe { PdhCollectQueryData(query) } != 0 {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
        Some(clocks)
    }

    /// Per-logical-processor MHz (group 0), index = logical processor number; `None` entries are unknown.
    fn sample(&self) -> Option<Vec<Option<f64>>> {
        // SAFETY: `query` is open for the life of `self`.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let freq = counter_array(self.frequency)?;
        let perf = counter_array(self.performance)?;
        let highest = freq.iter().chain(perf.iter()).filter_map(|(n, _)| pdh_instance_cpu(n)).max()?;
        let mut out = vec![None; highest + 1];
        for (name, f) in &freq {
            let Some(cpu) = pdh_instance_cpu(name) else { continue };
            if let Some((_, p)) = perf.iter().find(|(n, _)| n == name) {
                out[cpu] = pdh_cpu_mhz(*f, *p);
            }
        }
        Some(out)
    }
}

impl Drop for PdhClocks {
    fn drop(&mut self) {
        // SAFETY: closing the query we opened; counters are freed with it.
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// `(instance name, value)` of a wildcard counter; instances without valid data are left out.
fn counter_array(counter: PDH_HCOUNTER) -> Option<Vec<(String, f64)>> {
    let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
    let mut size = 0u32;
    let mut count = 0u32;
    // SAFETY: a null buffer with a zero size is the documented size query.
    let rc = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, None) };
    if rc != PDH_MORE_DATA || size == 0 {
        return None;
    }
    // u64 backing keeps the item array 8-byte aligned; the extra word covers a size that grew meanwhile.
    let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
    let mut size = (buf.len() * 8) as u32;
    // SAFETY: `buf` is writable for `size` bytes; the API fills items and their name strings inside it.
    let rc = unsafe {
        PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, Some(buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>()))
    };
    if rc != 0 {
        return None;
    }
    // SAFETY: on success the buffer starts with `count` initialized items.
    let items = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), count as usize) };
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        if it.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA && it.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA {
            continue;
        }
        // SAFETY: `szName` points at a NUL-terminated string inside `buf`; the format was PDH_FMT_DOUBLE.
        let (name, value) = unsafe { (it.szName.to_string().ok(), it.FmtValue.Anonymous.doubleValue) };
        if let Some(name) = name {
            out.push((name, value));
        }
    }
    Some(out)
}

// ------------------------------------------------------------------------------------------------------------------
// Driver access
// ------------------------------------------------------------------------------------------------------------------

/// Reads an MSR on the processor the calling thread currently runs on; only the MSRs in `ALLOWED_MSRS`.
fn read_msr(io: &PawnIo, msr: u32) -> Option<u64> {
    if !ALLOWED_MSRS.contains(&msr) {
        return None;
    }
    io.execute("ioctl_read_msr", &[i64::from(msr)], 1).ok()?.first().map(|v| *v as u64)
}

/// Reads one SMN register; only the package temperature register and the CCD registers of `map`. The caller holds the
/// PCI lock.
fn read_smn(io: &PawnIo, addr: u32, map: Option<(u32, usize)>) -> Option<u32> {
    if !smn_allowed(addr, map) {
        return None;
    }
    io.execute("ioctl_read_smn", &[i64::from(addr)], 1).ok()?.first().map(|v| *v as u32)
}

#[derive(Clone, Copy)]
enum LockKind {
    None,
    Pci,
    Smbus,
}

/// A lazily opened PawnIO handle with one module loaded.
enum Slot {
    Empty,
    Ready(PawnIo),
    /// The module refused or failed to load. A refusal (`Unsupported`) stays until the worker restarts; a failure is
    /// tried again after `RETRY_AFTER` (the worker never idles out while a view polls it).
    Dead(SensorAccess, Instant),
}

impl Slot {
    /// The handle with `module` loaded. Open errors are not cached (the driver may be installed or the process
    /// elevated later); load errors are.
    fn ensure(&mut self, module: &[u8], lock: LockKind) -> Result<&PawnIo, SensorAccess> {
        if self.retry_pending(Instant::now()) {
            *self = Slot::Empty;
        }
        if matches!(self, Slot::Empty) {
            let io = match PawnIo::open() {
                Ok(io) => io,
                Err(pawnio::OpenError::Missing) => return Err(SensorAccess::PawnIoMissing),
                Err(pawnio::OpenError::AccessDenied) => return Err(SensorAccess::NotElevated),
                Err(pawnio::OpenError::Other(_)) => return Err(SensorAccess::Failed),
            };
            let _guard = match lock {
                LockKind::None => None,
                LockKind::Pci => Some(pawnio::lock_pci(500).ok_or(SensorAccess::Busy)?),
                LockKind::Smbus => Some(pawnio::lock_smbus(500).ok_or(SensorAccess::Busy)?),
            };
            match io.load(module) {
                Ok(()) => *self = Slot::Ready(io),
                Err(e) => {
                    // 50 = STATUS_NOT_SUPPORTED: the module refused this CPU / chipset.
                    let status = if e.code == Some(50) { SensorAccess::Unsupported } else { SensorAccess::Failed };
                    *self = Slot::Dead(status, Instant::now());
                    return Err(status);
                }
            }
        }
        match self {
            Slot::Ready(io) => Ok(io),
            Slot::Dead(s, _) => Err(*s),
            Slot::Empty => Err(SensorAccess::Failed),
        }
    }

    /// Pure. A slot that holds a load failure (not a refusal) older than `RETRY_AFTER`.
    fn retry_pending(&self, now: Instant) -> bool {
        matches!(self, Slot::Dead(SensorAccess::Failed, since) if retry_due(*since, now))
    }
}

/// Resolved power-management table location of the loaded `RyzenSMU` module.
#[derive(Clone, Copy)]
enum PmResolve {
    Unknown,
    /// Not resolved; tried again after `RETRY_AFTER`.
    Failed(Instant),
    Ready { version: u32 },
}

impl PmResolve {
    /// Pure. Not resolved yet, or failed long enough ago to try again.
    fn needs_resolve(&self, now: Instant) -> bool {
        match self {
            PmResolve::Unknown => true,
            PmResolve::Failed(since) => retry_due(*since, now),
            PmResolve::Ready { .. } => false,
        }
    }
}

/// `ioctl_get_code_name` + `ioctl_resolve_pm_table`; the caller holds the PCI lock.
fn resolve_pm(io: &PawnIo) -> PmResolve {
    if io.execute("ioctl_get_code_name", &[], 1).is_err() {
        return PmResolve::Failed(Instant::now());
    }
    match io.execute("ioctl_resolve_pm_table", &[], 2) {
        Ok(v) => PmResolve::Ready { version: v[0] as u32 },
        Err(_) => PmResolve::Failed(Instant::now()),
    }
}

enum PmRead {
    Table(Vec<f32>),
    Busy,
    Failed,
}

/// Asks the driver to refresh the table (`ioctl_update_pm_table`) and reads it, under the PCI lock.
fn read_pm_table(io: &PawnIo) -> PmRead {
    let Some(_pci) = pawnio::lock_pci(200) else { return PmRead::Busy };
    if io.execute("ioctl_update_pm_table", &[], 0).is_err() {
        return PmRead::Failed;
    }
    match io.execute("ioctl_read_pm_table", &[], PM_TABLE_QWORDS) {
        Ok(q) => PmRead::Table(pm_floats(&q)),
        Err(_) => PmRead::Failed,
    }
}

/// SMBus controller of a platform; the only way this file talks to an SMBus.
struct SpdBus<'a> {
    io: &'a PawnIo,
}

impl SpdBus<'_> {
    /// Reads one byte register of an SPD hub: `ioctl_smbus_xfer` with direction 1 (read) and protocol 2 (BYTE_DATA).
    /// Any address outside 0x50..=0x57 is rejected before a transfer is sent. The caller holds the SMBus lock.
    fn read_byte(&self, addr: u8, reg: u8) -> Result<u8, u32> {
        if !spd_addr_ok(addr) {
            return Err(87);
        }
        let out = self.io.execute("ioctl_smbus_xfer", &[i64::from(addr), 1, i64::from(reg), 2], 1)?;
        Ok(out[0] as u8)
    }

    /// `ioctl_identity`: succeeds when the controller answered.
    fn identify(&self) -> bool {
        self.io.execute("ioctl_identity", &[], 3).is_ok()
    }
}

/// SPD5118 temperature of the hub at `addr`, or `None` when no usable sensor answers. Reads only: the page register
/// (MR11) must already select page 0 and the legacy-mode bit must be clear, otherwise the DIMM is skipped.
fn read_spd5118(bus: &SpdBus<'_>, addr: u8) -> Option<f32> {
    let mr11 = bus.read_byte(addr, 0x0B).ok()?;
    if mr11 & 0x07 != 0 || mr11 & 0x08 != 0 {
        return None;
    }
    if bus.read_byte(addr, 0x00).ok()? != 0x51 || bus.read_byte(addr, 0x01).ok()? != 0x18 {
        return None;
    }
    if bus.read_byte(addr, 0x05).ok()? & 0x02 == 0 || bus.read_byte(addr, 0x1A).ok()? & 0x01 != 0 {
        return None;
    }
    let lo = bus.read_byte(addr, 0x31).ok()?;
    let hi = bus.read_byte(addr, 0x32).ok()?;
    spd5118_temp(lo, hi)
}

// ------------------------------------------------------------------------------------------------------------------
// Per-core sampling
// ------------------------------------------------------------------------------------------------------------------

/// One pinned read of a core's counters.
#[derive(Clone, Copy)]
struct CoreSample {
    at: Instant,
    /// AMD core energy counter (low 32 bits).
    energy: u32,
    aperf: u64,
    /// Intel IA32_THERM_STATUS / IA32_PERF_STATUS.
    therm: u64,
    perf: u64,
}

/// Previous samples, valid for one core layout.
#[derive(Default)]
struct PrevSamples {
    masks: Vec<u64>,
    samples: Vec<Option<CoreSample>>,
}

fn read_core_sample(io: &PawnIo, vendor: Vendor, cpu: usize) -> Option<CoreSample> {
    let _pin = PinGuard::pin(cpu)?;
    let sample = match vendor {
        Vendor::Amd => CoreSample {
            at: Instant::now(),
            energy: read_msr(io, MSR_AMD_CORE_ENERGY)? as u32,
            aperf: read_msr(io, MSR_AMD_APERF)?,
            therm: 0,
            perf: 0,
        },
        Vendor::Intel => CoreSample {
            at: Instant::now(),
            energy: 0,
            aperf: read_msr(io, MSR_INTEL_APERF)?,
            therm: read_msr(io, MSR_INTEL_THERM_STATUS).unwrap_or(0),
            perf: read_msr(io, MSR_INTEL_PERF_STATUS).unwrap_or(0),
        },
    };
    Some(sample)
}

fn first_cpu(mask: u64) -> Option<usize> {
    (mask != 0).then(|| mask.trailing_zeros() as usize)
}

/// `(previous, current)` sample of every core. Cores without a fresh previous sample get a baseline first; one
/// 200 ms wait covers all of them.
fn sample_cores(io: &PawnIo, vendor: Vendor, masks: &[u64], prev: &mut PrevSamples) -> Vec<Option<(CoreSample, CoreSample)>> {
    if prev.masks != masks {
        prev.masks = masks.to_vec();
        prev.samples = vec![None; masks.len()];
    }
    let now = Instant::now();
    let mut baselined = false;
    for (i, mask) in masks.iter().enumerate() {
        let fresh = prev.samples[i].is_some_and(|s| now.duration_since(s.at) < SAMPLE_FRESH);
        if !fresh {
            prev.samples[i] = first_cpu(*mask).and_then(|cpu| read_core_sample(io, vendor, cpu));
            baselined |= prev.samples[i].is_some();
        }
    }
    if baselined {
        std::thread::sleep(BASELINE_WAIT);
    }
    masks
        .iter()
        .enumerate()
        .map(|(i, mask)| {
            let cur = first_cpu(*mask).and_then(|cpu| read_core_sample(io, vendor, cpu));
            let before = prev.samples[i];
            prev.samples[i] = cur;
            Some((before?, cur?))
        })
        .collect()
}

/// Core ids (CPUID 0x8000001E EBX bits 7:0) read while pinned to each core's first logical processor.
#[cfg(target_arch = "x86_64")]
fn read_core_ids(masks: &[u64]) -> Vec<Option<u32>> {
    use core::arch::x86_64::__cpuid;
    // CPUID is architecturally available on every x86_64 CPU.
    if __cpuid(0x8000_0000).eax < 0x8000_001E {
        return vec![None; masks.len()];
    }
    masks
        .iter()
        .map(|mask| {
            let _pin = PinGuard::pin(first_cpu(*mask)?)?;
            Some(__cpuid(0x8000_001E).ebx & 0xFF)
        })
        .collect()
}

#[cfg(not(target_arch = "x86_64"))]
fn read_core_ids(masks: &[u64]) -> Vec<Option<u32>> {
    vec![None; masks.len()]
}

// ------------------------------------------------------------------------------------------------------------------
// Worker thread
// ------------------------------------------------------------------------------------------------------------------

/// What a CPU request needs from the topology (all processor group 0).
#[derive(Clone)]
struct CpuCtx {
    /// More than one processor group: no per-core MSR reads.
    multi_group: bool,
    core_masks: Vec<u64>,
    l3_masks: Vec<u64>,
}

enum Request {
    Cpu { base: Box<CpuDetails>, ctx: CpuCtx, reply: mpsc::Sender<CpuDetails> },
    Memory { base: MemoryDetails, ddr5: bool, reply: mpsc::Sender<MemoryDetails> },
}

/// Sender of the running worker. A request is sent while this lock is held, and the worker takes the same lock
/// before it decides to exit, so no request is lost between the idle timeout and the exit.
static WORKER: Mutex<Option<mpsc::Sender<Request>>> = Mutex::new(None);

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
    match std::thread::Builder::new().name("hw-sensors".to_owned()).spawn(move || worker_main(&rx)) {
        Ok(_) => {
            *guard = Some(tx);
            true
        }
        Err(_) => false,
    }
}

fn worker_main(rx: &mpsc::Receiver<Request>) {
    let mut worker = Worker::new();
    loop {
        match rx.recv_timeout(IDLE_EXIT) {
            Ok(req) => worker.handle(req),
            Err(RecvTimeoutError::Timeout) => {
                let mut guard = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
                match rx.try_recv() {
                    // A request slipped in just before the lock: serve it and keep running.
                    Ok(req) => {
                        drop(guard);
                        worker.handle(req);
                    }
                    Err(_) => {
                        *guard = None;
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Cached slot mapping for one core layout.
type SlotCache = Option<(Vec<u64>, Vec<Option<usize>>)>;

/// The PM-table slot of each core. Reads each core's id once per core layout.
fn core_slots(cache: &mut SlotCache, ctx: &CpuCtx) -> Vec<Option<usize>> {
    if ctx.multi_group {
        return vec![None; ctx.core_masks.len()];
    }
    if cache.as_ref().is_none_or(|(masks, _)| *masks != ctx.core_masks) {
        let ids = read_core_ids(&ctx.core_masks);
        let map = slot_map(&ids, &ctx.core_masks, &ctx.l3_masks);
        #[cfg(test)]
        {
            *probe::LAST_IDS.lock().unwrap_or_else(PoisonError::into_inner) = Some((ids, map.clone()));
        }
        *cache = Some((ctx.core_masks.clone(), map));
    }
    cache.as_ref().map(|(_, m)| m.clone()).unwrap_or_default()
}

/// Everything the worker thread owns. Not `Send` (driver handles): created on the worker thread.
struct Worker {
    /// `None` until the first CPU request; `Some(None)` when the counters could not be opened.
    pdh: Option<Option<PdhClocks>>,
    amd: Slot,
    intel: Slot,
    smu: Slot,
    piix4: Slot,
    i801: Slot,
    pm: PmResolve,
    prev: PrevSamples,
    slots: SlotCache,
    /// The hardware part of the last CPU reading and when it was taken (rate guard).
    last_cpu: Option<(Instant, CpuSensors)>,
}

impl Worker {
    fn new() -> Worker {
        Worker {
            pdh: None,
            amd: Slot::Empty,
            intel: Slot::Empty,
            smu: Slot::Empty,
            piix4: Slot::Empty,
            i801: Slot::Empty,
            pm: PmResolve::Unknown,
            prev: PrevSamples::default(),
            slots: None,
            last_cpu: None,
        }
    }

    fn handle(&mut self, req: Request) {
        match req {
            Request::Cpu { base, ctx, reply } => {
                let _ = reply.send(self.cpu(*base, &ctx));
            }
            Request::Memory { base, ddr5, reply } => {
                let _ = reply.send(self.memory(base, ddr5));
            }
        }
    }

    fn pdh_mhz(&mut self) -> Vec<Option<f64>> {
        let pdh = self.pdh.get_or_insert_with(PdhClocks::open);
        pdh.as_ref().and_then(PdhClocks::sample).unwrap_or_default()
    }

    /// A request within `RATE_GUARD` of the last hardware sample is answered from it (merged onto the request's own
    /// base); anything else takes a new sample. The timestamp is only set by a real sample, never by a replay.
    fn cpu(&mut self, base: CpuDetails, ctx: &CpuCtx) -> CpuDetails {
        if let Some((at, sensors)) = &self.last_cpu
            && fresh(*at, Instant::now(), RATE_GUARD)
            && layout_matches(&base, sensors)
        {
            return merge_sensors(base, sensors);
        }
        let out = self.cpu_sample(base, ctx);
        // A reading that lost a lock race is not worth replaying.
        self.last_cpu = (out.sensor_status != SensorAccess::Busy).then(|| (Instant::now(), sensors_of(&out)));
        out
    }

    fn cpu_sample(&mut self, mut out: CpuDetails, ctx: &CpuCtx) -> CpuDetails {
        let mhz = self.pdh_mhz();
        for core in &mut out.cores {
            let best = core.logical_cpus.iter().filter_map(|c| mhz.get(*c as usize).copied().flatten()).fold(None, |a: Option<f64>, v| {
                Some(a.map_or(v, |a| a.max(v)))
            });
            core.clock_mhz = best.map(|v| v.round() as u32).filter(|v| *v > 0);
        }
        let id = cpuid::read();
        match vendor_of(id.vendor.as_deref(), id.family) {
            None => out.sensor_status = SensorAccess::Unsupported,
            Some(Vendor::Amd) => self.cpu_amd(&mut out, ctx, &id),
            Some(Vendor::Intel) => self.cpu_intel(&mut out, ctx),
        }
        out
    }

    fn cpu_amd(&mut self, out: &mut CpuDetails, ctx: &CpuCtx, id: &cpuid::CpuidInfo) {
        let io = match self.amd.ensure(pawnio::AMD_FAMILY17, LockKind::Pci) {
            Ok(io) => io,
            Err(s) => {
                out.sensor_status = s;
                return;
            }
        };
        out.sensor_status = SensorAccess::Ok;
        let mut busy = false;

        if !ctx.multi_group && !ctx.core_masks.is_empty() {
            let unit = read_msr(io, MSR_AMD_PWR_UNIT).and_then(|v| energy_unit_j(((v >> 8) & 0x1F) as u32));
            let samples = sample_cores(io, Vendor::Amd, &ctx.core_masks, &mut self.prev);
            for (core, s) in out.cores.iter_mut().zip(samples) {
                if let Some((a, b)) = s {
                    let dt = b.at.duration_since(a.at).as_secs_f64();
                    core.effective_clock_mhz = effective_mhz(a.aperf, b.aperf, dt);
                    core.power_w = unit.and_then(|u| core_power_w(a.energy, b.energy, u, dt));
                }
            }
        }

        let map = ccd_map(id.family, id.model);
        if let Some((first, n)) = map {
            match pawnio::lock_pci(200) {
                Some(_pci) => {
                    for i in 0..n {
                        if let Some(t) = read_smn(io, first + 4 * i as u32, map).and_then(ccd_temp_c) {
                            out.ccd_temps.push(CcdTemp { ccd: i as u8, temp_c: t });
                        }
                    }
                }
                None => busy = true,
            }
        }

        // A module that cannot load (or a table that cannot be read) only empties the PM fields.
        match self.smu.ensure(pawnio::RYZEN_SMU, LockKind::Pci) {
            Ok(smu_io) => {
                if self.pm.needs_resolve(Instant::now()) {
                    match pawnio::lock_pci(200) {
                        Some(_pci) => self.pm = resolve_pm(smu_io),
                        None => busy = true,
                    }
                }
                if let PmResolve::Ready { version } = self.pm {
                    out.pm_table_version = Some(version);
                    if pm_layout(version).is_some() {
                        match read_pm_table(smu_io) {
                            PmRead::Table(table) => {
                                #[cfg(test)]
                                {
                                    *probe::LAST_PM.lock().unwrap_or_else(PoisonError::into_inner) = Some(table.clone());
                                }
                                let slots = core_slots(&mut self.slots, ctx);
                                if let Some((smu, pm_cores)) = decode_pm(version, &table, out.cores.len()) {
                                    out.smu = Some(smu);
                                    for (core, slot) in out.cores.iter_mut().zip(slots) {
                                        let Some(pc) = slot.and_then(|s| pm_cores.get(s)) else { continue };
                                        core.temp_c = pc.temp_c;
                                        core.voltage_v = pc.voltage_v;
                                        if let Some(f) = pc.freq_mhz {
                                            core.clock_mhz = Some(f.round() as u32);
                                        }
                                    }
                                }
                            }
                            PmRead::Busy => busy = true,
                            PmRead::Failed => {}
                        }
                    }
                }
            }
            Err(SensorAccess::Busy) => busy = true,
            Err(_) => {}
        }
        if busy {
            out.sensor_status = SensorAccess::Busy;
        }
    }

    fn cpu_intel(&mut self, out: &mut CpuDetails, ctx: &CpuCtx) {
        let io = match self.intel.ensure(pawnio::INTEL_MSR, LockKind::None) {
            Ok(io) => io,
            Err(s) => {
                out.sensor_status = s;
                return;
            }
        };
        out.sensor_status = SensorAccess::Ok;
        let tjmax = read_msr(io, MSR_INTEL_TEMP_TARGET).map_or(100.0, cpu_temp::intel_tjmax);
        if !ctx.multi_group && !ctx.core_masks.is_empty() {
            let samples = sample_cores(io, Vendor::Intel, &ctx.core_masks, &mut self.prev);
            for (core, s) in out.cores.iter_mut().zip(samples) {
                if let Some((a, b)) = s {
                    let dt = b.at.duration_since(a.at).as_secs_f64();
                    core.effective_clock_mhz = effective_mhz(a.aperf, b.aperf, dt);
                    core.temp_c = intel_core_temp(b.therm, tjmax);
                    core.voltage_v = intel_core_voltage(b.perf);
                }
            }
        }
        if let (Some(units), Some(limit)) = (read_msr(io, MSR_INTEL_RAPL_UNIT), read_msr(io, MSR_INTEL_PKG_POWER_LIMIT)) {
            out.intel_limits = Some(intel_power_limits(units, limit));
        }
    }

    fn memory(&mut self, mut out: MemoryDetails, ddr5: bool) -> MemoryDetails {
        if !ddr5 {
            out.sensor_status = SensorAccess::Unsupported;
            return out;
        }
        let id = cpuid::read();
        let (slot, module, is_piix4) = match id.vendor.as_deref() {
            Some("AMD") => (&mut self.piix4, pawnio::SMBUS_PIIX4, true),
            Some("Intel") => (&mut self.i801, pawnio::SMBUS_I801, false),
            _ => {
                out.sensor_status = SensorAccess::Unsupported;
                return out;
            }
        };
        let io = match slot.ensure(module, LockKind::Smbus) {
            Ok(io) => io,
            Err(s) => {
                out.sensor_status = s;
                return out;
            }
        };
        let Some(_smbus) = pawnio::lock_smbus(200) else {
            out.sensor_status = SensorAccess::Busy;
            return out;
        };
        let bus = SpdBus { io };
        if !bus.identify() {
            out.sensor_status = SensorAccess::Failed;
            return out;
        }
        // The SPD hubs sit on the controller's port 0; never switch ports to look elsewhere.
        if is_piix4 {
            match piix4_current_port(io) {
                Ok(0) => {}
                Ok(_) => {
                    out.sensor_status = SensorAccess::Unsupported;
                    return out;
                }
                Err(_) => {
                    out.sensor_status = SensorAccess::Failed;
                    return out;
                }
            }
        }
        out.sensor_status = SensorAccess::Ok;
        for addr in 0x50..=0x57u8 {
            if let Some(temp_c) = read_spd5118(&bus, addr) {
                out.module_temps.push(ModuleTemp { smbus_address: addr, temp_c });
            }
        }
        out
    }
}

/// `ioctl_piix4_port_sel` with the argument -1: only reports the current port, never changes it.
fn piix4_current_port(io: &PawnIo) -> Result<i64, u32> {
    Ok(io.execute("ioctl_piix4_port_sel", &[-1], 1)?[0])
}

// ------------------------------------------------------------------------------------------------------------------
// Public entry points
// ------------------------------------------------------------------------------------------------------------------

/// Topology masks of the last successful topology read. A failure is never stored.
static CPU_CTX: Mutex<Option<CpuCtx>> = Mutex::new(None);

/// Reads the topology; `None` when it cannot be read.
fn read_ctx() -> Option<CpuCtx> {
    let t = topology::cpu_topology().ok()?;
    Some(CpuCtx {
        multi_group: t.group_count > 1,
        core_masks: t.cores.iter().map(|c| c.mask).collect(),
        l3_masks: t.l3_groups.iter().map(|g| g.mask).collect(),
    })
}

fn empty_ctx() -> CpuCtx {
    CpuCtx { multi_group: false, core_masks: Vec::new(), l3_masks: Vec::new() }
}

fn store_ctx(ctx: &CpuCtx) {
    *CPU_CTX.lock().unwrap_or_else(PoisonError::into_inner) = Some(ctx.clone());
}

/// The cached topology masks; reads the topology (and caches it) only while none is cached.
fn cached_ctx() -> CpuCtx {
    let cached = CPU_CTX.lock().unwrap_or_else(PoisonError::into_inner).clone();
    cached.unwrap_or_else(|| read_ctx().inspect(store_ctx).unwrap_or_else(empty_ctx))
}

/// A CPU reading with only the request's own fields (usage per core) filled.
fn cpu_base(microcode_revision: Option<u32>, ctx: &CpuCtx, thread_usage: &[f32]) -> CpuDetails {
    CpuDetails {
        microcode_revision,
        sensor_status: SensorAccess::NotElevated,
        cores: build_cores(&ctx.core_masks, thread_usage),
        ccd_temps: Vec::new(),
        pm_table_version: None,
        smu: None,
        intel_limits: None,
    }
}

/// The unelevated part of a CPU reading plus what the worker needs.
fn cheap_cpu(thread_usage: &[f32]) -> (CpuDetails, CpuCtx) {
    let ctx = read_ctx().inspect(store_ctx).unwrap_or_else(empty_ctx);
    (cpu_base(microcode_registry(), &ctx, thread_usage), ctx)
}

/// Sends a request and waits for the reply; `Err(true)` = timed out, `Err(false)` = the worker is gone.
fn call<R>(make: impl FnOnce(mpsc::Sender<R>) -> Request) -> Result<R, bool> {
    let (tx, rx) = mpsc::channel();
    if !submit(make(tx)) {
        return Err(false);
    }
    rx.recv_timeout(REPLY_TIMEOUT).map_err(|e| e == RecvTimeoutError::Timeout)
}

/// Blocking; never panics. `thread_usage` = latest usage % per logical processor (index = logical processor number).
/// Unelevated fields are always filled; the elevated ones when PawnIO is installed and the process is elevated.
pub(crate) fn cpu_details(thread_usage: &[f32]) -> CpuDetails {
    let (base, ctx) = cheap_cpu(thread_usage);
    run_cpu(base, ctx)
}

/// Sends the request; a timeout or a dead worker gives the request's own fields with `Busy` / `Failed`.
fn run_cpu(base: CpuDetails, ctx: CpuCtx) -> CpuDetails {
    let mut fallback = base.clone();
    match call(|reply| Request::Cpu { base: Box::new(base), ctx, reply }) {
        Ok(d) => d,
        Err(timed_out) => {
            fallback.sensor_status = if timed_out { SensorAccess::Busy } else { SensorAccess::Failed };
            fallback
        }
    }
}

/// Blocking; never panics. The runtime-varying CPU readings (per-core clock, activity, temperature, power and voltage,
/// per-CCD temperatures, AMD SMU current values and rails) for a view that polls. Same worker and same sensor path as
/// `cpu_details`, without re-reading the topology or the microcode. Poll no faster than every 1000 ms.
pub(crate) fn cpu_live(thread_usage: &[f32]) -> CpuLive {
    let ctx = cached_ctx();
    let base = cpu_base(None, &ctx, thread_usage);
    cpu_live_from(run_cpu(base, ctx))
}

/// Blocking; never panics. Every SMBIOS memory slot plus, for DDR5, the module temperatures.
pub(crate) fn memory_details() -> MemoryDetails {
    let raw = smbios::read_raw().unwrap_or_default();
    let slots = smbios::slots(&raw);
    let ddr5 = has_ddr5(smbios::parse(&raw).modules.iter().map(|m| m.memory_type.as_deref()));
    let base = MemoryDetails { slots, sensor_status: SensorAccess::Unsupported, module_temps: Vec::new() };
    if !ddr5 {
        return base;
    }
    run_memory(base)
}

/// Sends the DDR5 request; a timeout or a dead worker gives the request's own fields with `Busy` / `Failed`.
fn run_memory(base: MemoryDetails) -> MemoryDetails {
    let mut fallback = base.clone();
    match call(|reply| Request::Memory { base, ddr5: true, reply }) {
        Ok(d) => d,
        Err(timed_out) => {
            fallback.sensor_status = if timed_out { SensorAccess::Busy } else { SensorAccess::Failed };
            fallback
        }
    }
}

/// Whether SMBIOS reports DDR5. Cached once the SMBIOS read has succeeded; a failed read is not cached (and not
/// "not DDR5": the caller sees `None`).
static DDR5: Mutex<Option<bool>> = Mutex::new(None);

fn ddr5_cached() -> Option<bool> {
    if let Some(v) = *DDR5.lock().unwrap_or_else(PoisonError::into_inner) {
        return Some(v);
    }
    let raw = smbios::read_raw().ok()?;
    let v = has_ddr5(smbios::parse(&raw).modules.iter().map(|m| m.memory_type.as_deref()));
    *DDR5.lock().unwrap_or_else(PoisonError::into_inner) = Some(v);
    Some(v)
}

/// Pure. The answer that needs no worker for a DDR5 verdict: `Unsupported` without DDR5, `Failed` while SMBIOS cannot be
/// read (no verdict yet, so not "never available"). `None` = DDR5, ask the worker.
fn memory_gate(ddr5: Option<bool>) -> Option<SensorAccess> {
    match ddr5 {
        Some(false) => Some(SensorAccess::Unsupported),
        None => Some(SensorAccess::Failed),
        Some(true) => None,
    }
}

/// Blocking; never panics. The DDR5 module temperatures for a view that polls. Without DDR5 the answer is `Unsupported`,
/// while SMBIOS cannot be read it is `Failed` (retried on the next call); neither involves the worker. Otherwise the
/// same worker request as `memory_details`: every SMBus safety check still runs on every sample. Poll no faster than
/// every 2000 ms.
pub(crate) fn memory_live() -> MemoryLive {
    if let Some(sensor_status) = memory_gate(ddr5_cached()) {
        return MemoryLive { sensor_status, module_temps: Vec::new() };
    }
    let base = MemoryDetails { slots: Vec::new(), sensor_status: SensorAccess::Unsupported, module_temps: Vec::new() };
    memory_live_from(run_memory(base))
}

#[cfg(test)]
mod probe {
    use std::sync::Mutex;

    /// Core ids and the slot map derived from them.
    pub(super) type CoreIds = (Vec<Option<u32>>, Vec<Option<usize>>);

    /// Last decoded-from table (all floats) and last `(core ids, slot map)` of the worker, for the live probe.
    pub(super) static LAST_PM: Mutex<Option<Vec<f32>>> = Mutex::new(None);
    pub(super) static LAST_IDS: Mutex<Option<CoreIds>> = Mutex::new(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_selection() {
        assert_eq!(vendor_of(Some("AMD"), Some(0x1A)), Some(Vendor::Amd));
        assert_eq!(vendor_of(Some("AMD"), Some(0x15)), None);
        assert_eq!(vendor_of(Some("Intel"), Some(6)), Some(Vendor::Intel));
        assert_eq!(vendor_of(Some("Intel"), Some(0xF)), None);
        assert_eq!(vendor_of(None, None), None);
    }

    #[test]
    fn energy_power_with_wrap() {
        let unit = energy_unit_j(16).unwrap();
        assert_eq!(unit, 1.0 / 65536.0);
        // 10 W for 2 s = 20 J = 20 x 65536 steps.
        assert_eq!(core_power_w(1000, 1000 + 20 * 65536, unit, 2.0), Some(10.0));
        // 32-bit wrap: 0xFFFF_FF00 -> 0x100 is 0x200 steps; with a 1/512 J unit over 1 s that is 1 W.
        assert_eq!(core_power_w(0xFFFF_FF00, 0x100, 0.5f64.powi(9), 1.0), Some(1.0));
        assert_eq!(core_power_w(5, 5, unit, 1.0), None); // counter not moving
        assert_eq!(core_power_w(0, 1000, unit, 0.01), None); // interval too short
        assert_eq!(core_power_w(0, 600 * 65536, unit, 1.0), None); // over 500 W
        assert_eq!(energy_unit_j(32), None);
    }

    #[test]
    fn aperf_clock_with_limits() {
        // 4.5 GHz average over 2 s.
        assert_eq!(effective_mhz(1_000, 1_000 + 9_000_000_000, 2.0), Some(4500));
        assert_eq!(effective_mhz(5, 4, 1.0), None);
        assert_eq!(effective_mhz(0, 0, 1.0), None);
        assert_eq!(effective_mhz(0, 20_000_000_000, 1.0), None); // 20 GHz
        assert_eq!(effective_mhz(0, 1_000_000, 0.001), None);
    }

    #[test]
    fn ccd_registers() {
        assert_eq!(ccd_map(Some(0x1A), Some(0x44)), Some((0x59800 + 0x308, 8)));
        assert_eq!(ccd_map(Some(0x19), Some(0x21)), Some((0x59800 + 0x154, 8)));
        assert_eq!(ccd_map(Some(0x19), Some(0x61)), Some((0x59800 + 0x308, 8)));
        assert_eq!(ccd_map(Some(0x17), Some(0x71)), Some((0x59800 + 0x154, 8)));
        assert_eq!(ccd_map(Some(0x1A), Some(0x02)), Some((0x59800 + 0x1F0, 16)));
        assert_eq!(ccd_map(Some(0x17), Some(0x2C)), None);
        assert_eq!(ccd_map(Some(0x1A), None), None);
        let map = ccd_map(Some(0x1A), Some(0x44));
        assert!(smn_allowed(0x59800, None));
        assert!(smn_allowed(0x59B08, map));
        assert!(smn_allowed(0x59B08 + 28, map));
        assert!(!smn_allowed(0x59B08 + 32, map));
        assert!(!smn_allowed(0x59B08, None));
        assert!(!smn_allowed(0x50DF0, map));
        // bit 11 valid; (0x5C0 & 0x7FF) x 0.125 - 49 = 187 - 49 = 138? use 0x2A0: 672 x 0.125 - 49 = 35.
        assert_eq!(ccd_temp_c(0x800 | 0x2A0), Some(35.0));
        assert_eq!(ccd_temp_c(0x2A0), None); // not valid
        assert_eq!(ccd_temp_c(0), None);
        assert_eq!(ccd_temp_c(0xFFFF_FFFF), None); // error response
        assert_eq!(ccd_temp_c(0x800 | 0x7FF), None); // 207 degrees: implausible
        assert_eq!(ccd_temp_c(0x800), None); // -49
    }

    #[test]
    fn microcode_dword_choice() {
        let mut b = [0u8; 8];
        b[..4].copy_from_slice(&0x0B40_4023u32.to_le_bytes());
        assert_eq!(microcode_from_bytes(&b), Some(0x0B40_4023));
        b[4..].copy_from_slice(&0x0B40_4040u32.to_le_bytes());
        assert_eq!(microcode_from_bytes(&b), Some(0x0B40_4040));
        assert_eq!(microcode_from_bytes(&[0; 8]), None);
        assert_eq!(microcode_from_bytes(&[1, 0, 0, 0]), Some(1));
        assert_eq!(microcode_from_bytes(&[1, 0]), None);
    }

    /// A 600-float table of a documented version with plausible values everywhere used.
    fn table() -> Vec<f32> {
        let mut t = vec![0.0f32; 600];
        let set = |t: &mut Vec<f32>, i: usize, v: f32| t[i] = v;
        set(&mut t, pm::PPT_LIMIT, 200.0);
        set(&mut t, pm::PPT, 87.5);
        set(&mut t, pm::TDC_LIMIT, 160.0);
        set(&mut t, pm::TDC, 40.0);
        set(&mut t, pm::EDC_LIMIT, 225.0);
        set(&mut t, pm::EDC, 90.0);
        set(&mut t, pm::THM_LIMIT, 95.0);
        set(&mut t, pm::THM, 55.0);
        set(&mut t, pm::SOC_POWER, 12.0);
        set(&mut t, pm::VDD_VID, 1.1);
        set(&mut t, pm::VDDCR_VDD, 1.05);
        set(&mut t, pm::VDDCR_SOC, 1.0);
        set(&mut t, pm::VDD_MISC, 0.8);
        set(&mut t, pm::CLDO_VDDP, 0.9);
        set(&mut t, pm::VDDG_IOD, 0.85);
        set(&mut t, pm::VDDG_CCD, 0.75);
        set(&mut t, pm::FCLK, 2000.0);
        set(&mut t, pm::UCLK, 3000.0);
        set(&mut t, pm::MCLK, 3000.0);
        set(&mut t, pm::IOD_HOTSPOT, 50.0);
        set(&mut t, pm::CCD_L3[0], 45.0);
        for s in 0..4 {
            set(&mut t, pm::CORE_VOLTAGE + s, 1.0 + s as f32 * 0.01);
            set(&mut t, pm::CORE_TEMP + s, 50.0 + s as f32);
            set(&mut t, pm::CORE_FREQ + s, (4000.0 + s as f32) / PM_FREQ_SCALE);
        }
        t
    }

    #[test]
    fn pm_decoding() {
        let (smu, cores) = decode_pm(0x0062_0205, &table(), 4).unwrap();
        assert_eq!((smu.ppt_limit_w, smu.ppt_w), (Some(200.0), Some(87.5)));
        assert_eq!((smu.tdc_limit_a, smu.tdc_a, smu.edc_limit_a, smu.edc_a), (Some(160.0), Some(40.0), Some(225.0), Some(90.0)));
        assert_eq!((smu.thm_limit_c, smu.thm_c, smu.iod_hotspot_c, smu.soc_power_w), (Some(95.0), Some(55.0), Some(50.0), Some(12.0)));
        assert_eq!((smu.vdd_vid_v, smu.vddcr_vdd_v, smu.vddcr_soc_v, smu.vdd_misc_v), (Some(1.1), Some(1.05), Some(1.0), Some(0.8)));
        assert_eq!((smu.cldo_vddp_v, smu.vddg_iod_v, smu.vddg_ccd_v), (Some(0.9), Some(0.85), Some(0.75)));
        assert_eq!((smu.fclk_mhz, smu.uclk_mhz, smu.mclk_mhz), (Some(2000.0), Some(3000.0), Some(3000.0)));
        // CCD 2 L3 is exactly 0.0 (absent): only the first is kept.
        assert_eq!(smu.ccd_l3_temps_c, vec![45.0]);
        assert_eq!(cores.len(), 4);
        assert!((cores[2].freq_mhz.unwrap() - 4002.0).abs() < 0.01);
        assert_eq!((cores[2].temp_c, cores[2].voltage_v), (Some(52.0), Some(1.0 + 2.0f32 * 0.01)));
        // Both known versions decode; others and short tables do not.
        assert!(decode_pm(0x0062_1202, &table(), 4).is_some());
        assert!(decode_pm(0x0062_0206, &table(), 4).is_none());
        assert!(decode_pm(0x0062_0205, &table()[..596], 4).is_none());
        // At most 16 slots.
        assert_eq!(decode_pm(0x0062_0205, &table(), 40).unwrap().1.len(), 16);
    }

    #[test]
    fn pm_rejects_bad_values() {
        let mut t = table();
        t[pm::PPT] = f32::NAN;
        t[pm::TDC] = 0.0;
        t[pm::EDC] = 5000.0;
        t[pm::THM] = -3.0;
        t[pm::VDDCR_VDD] = f32::INFINITY;
        t[pm::VDDCR_SOC] = 0.1;
        t[pm::FCLK] = 50.0;
        t[pm::CORE_TEMP] = 0.0;
        t[pm::CORE_VOLTAGE + 1] = 9.0;
        t[pm::CORE_FREQ + 2] = f32::NAN;
        t[pm::CORE_FREQ + 3] = 0.0;
        t[pm::CORE_FREQ + 1] = 100_000.0 / PM_FREQ_SCALE;
        let (smu, cores) = decode_pm(0x0062_0205, &t, 4).unwrap();
        assert_eq!(smu.ppt_w, None);
        assert_eq!(smu.tdc_a, None);
        assert_eq!(smu.edc_a, None);
        assert_eq!(smu.thm_c, None);
        assert_eq!(smu.vddcr_vdd_v, None);
        assert_eq!(smu.vddcr_soc_v, None);
        assert_eq!(smu.fclk_mhz, None);
        assert_eq!(smu.ppt_limit_w, Some(200.0));
        assert_eq!(cores[0].temp_c, None);
        assert_eq!(cores[1].voltage_v, None);
        assert_eq!(cores[1].freq_mhz, None); // 100 GHz
        assert_eq!(cores[2].freq_mhz, None);
        assert_eq!(cores[3].freq_mhz, None);
        assert_eq!(cores[0].voltage_v, Some(1.0));
    }

    #[test]
    fn pm_float_reinterpretation() {
        let a = 1.5f32.to_bits() as u64;
        let b = (-2.0f32).to_bits() as u64;
        let q = (a | (b << 32)) as i64;
        assert_eq!(pm_floats(&[q]), vec![1.5, -2.0]);
    }

    #[test]
    fn slot_mapping_rules() {
        // Two full 8-core complexes (SMT: two logical CPUs per core), ids 0..16 in order.
        let cores: Vec<u64> = (0..16).map(|c| 0b11u64 << (2 * c)).collect();
        let l3 = [0x0000_FFFFu64, 0xFFFF_0000];
        let ids: Vec<Option<u32>> = (0..16).map(Some).collect();
        let map = slot_map(&ids, &cores, &l3);
        assert_eq!(map, (0..16).map(Some).collect::<Vec<_>>());
        // Ids that skip numbers still rank densely, in id order.
        let skip: Vec<Option<u32>> = (0..16).map(|i| Some(if i < 8 { i } else { i + 8 })).collect();
        assert_eq!(slot_map(&skip, &cores, &l3), (0..16).map(Some).collect::<Vec<_>>());
        // Reversed ids reverse the slots.
        let rev: Vec<Option<u32>> = (0..16).map(|i| Some(15 - i)).collect();
        assert_eq!(slot_map(&rev, &cores, &l3)[0], Some(15));
        // One unknown id, a duplicate, a partial complex, no L3 data or too many cores: nothing is mapped.
        let mut unknown = ids.clone();
        unknown[3] = None;
        assert!(slot_map(&unknown, &cores, &l3).iter().all(Option::is_none));
        let mut dup = ids.clone();
        dup[5] = Some(4);
        assert!(slot_map(&dup, &cores, &l3).iter().all(Option::is_none));
        assert!(slot_map(&ids[..15], &cores[..15], &l3).iter().all(Option::is_none));
        assert!(slot_map(&ids, &cores, &[]).iter().all(Option::is_none));
        let six: Vec<u64> = (0..6).map(|c| 0b11u64 << (2 * c)).collect();
        assert!(slot_map(&ids[..6], &six, &[0xFFF]).iter().all(Option::is_none));
        let many: Vec<u64> = (0..17).map(|c| 1u64 << c).collect();
        let many_ids: Vec<Option<u32>> = (0..17).map(Some).collect();
        assert!(slot_map(&many_ids, &many, &[0xFF, 0xFF00, 0x1_0000]).iter().all(Option::is_none));
    }

    #[test]
    fn intel_decoders() {
        // 0x19C: valid bit 31, readout 40 below TjMax 100.
        assert_eq!(intel_core_temp((1 << 31) | (40 << 16), 100.0), Some(60.0));
        assert_eq!(intel_core_temp(40 << 16, 100.0), None);
        assert_eq!(intel_core_temp((1 << 31) | (127 << 16), 100.0), None);
        // 0x198: 1.2 V = 9830.4 steps.
        assert_eq!(intel_core_voltage(9830u64 << 32), Some(9830.0 / 8192.0));
        assert_eq!(intel_core_voltage(0), None);
        assert_eq!(intel_core_voltage(1u64 << 32), None);
        // 0x606: power unit 1/8 W (3), time unit 1/1024 s (10). PL1 = 125 W = 1000 units, window Y=10 F=0 (1 s);
        // PL2 = 253 W = 2024 units, window Y=3 F=2 (2^3 x 1.5 / 1024 s).
        let units = 3u64 | (10 << 16);
        let pl1 = 1000u64 | (1 << 15) | (10u64 << 17);
        let pl2 = 2024u64 | (1 << 15) | (((3u64) | (2 << 5)) << 17);
        let limit = pl1 | (pl2 & 0x7FFF) << 32 | (1u64 << 47) | ((3u64 | (2 << 5)) << 49) | (1 << 63);
        let l = intel_power_limits(units, limit);
        assert_eq!((l.pl1_w, l.pl2_w), (Some(125.0), Some(253.0)));
        assert!(l.pl1_enabled && l.pl2_enabled && l.locked);
        assert_eq!(l.pl1_window_s, Some(1.0));
        assert_eq!(l.pl2_window_s, Some(12.0 / 1024.0));
        let off = intel_power_limits(units, 0);
        assert_eq!((off.pl1_w, off.pl2_w), (None, None));
        assert_eq!((off.pl1_window_s, off.pl2_window_s), (None, None));
        assert!(!off.pl1_enabled && !off.pl2_enabled && !off.locked);
    }

    #[test]
    fn spd5118_decoding() {
        // 25 degrees = 100 steps: word = 100 << 2 = 0x190.
        assert_eq!(spd5118_temp(0x90, 0x01), Some(25.0));
        // -10 degrees = -40 steps: 11-bit two's complement 0x7D8, word = 0x1F60.
        assert_eq!(spd5118_temp(0x60, 0x1F), Some(-10.0));
        assert_eq!(spd5118_temp(0x00, 0x00), Some(0.0));
        // 0.25 degree resolution; the two low bits are ignored.
        assert_eq!(spd5118_temp(0x07, 0x00), Some(0.25));
        // 130 degrees (word 0x820) and -50 degrees (word 0x1CE0) are out of range.
        assert_eq!(spd5118_temp(0x20, 0x08), None);
        assert_eq!(spd5118_temp(0xE0, 0x1C), None);
    }

    #[test]
    fn smbus_address_guard() {
        assert!(spd_addr_ok(0x50));
        assert!(spd_addr_ok(0x57));
        assert!(!spd_addr_ok(0x48));
        assert!(!spd_addr_ok(0x58));
        assert!(!spd_addr_ok(0x4F));
        assert!(!spd_addr_ok(0x00));
        assert!(!spd_addr_ok(0xA0));
    }

    #[test]
    fn msr_allowlist_is_reads_of_known_registers() {
        assert!(ALLOWED_MSRS.contains(&0xC001_029A));
        // The microcode patch level (0x8B) is read by the live probe only.
        assert!(!ALLOWED_MSRS.contains(&0x8B));
        assert!(!ALLOWED_MSRS.contains(&0xC001_0015));
    }

    #[test]
    fn core_entries_from_topology() {
        let usage = [10.0, 30.0, 50.0, f32::NAN, 70.0];
        let cores = build_cores(&[0b11, 0b1100, 0b1_0000, 0b10_0000], &usage);
        assert_eq!(cores.len(), 4);
        assert_eq!(cores[0].logical_cpus, vec![0, 1]);
        assert_eq!(cores[0].active_pct, Some(20.0));
        assert_eq!(cores[1].logical_cpus, vec![2, 3]);
        assert_eq!(cores[1].active_pct, Some(50.0)); // the NaN sample is ignored
        assert_eq!(cores[2].active_pct, Some(70.0));
        assert_eq!(cores[3].active_pct, None); // beyond the usage list
        assert_eq!(cores[3].core, 3);
        assert!(cores.iter().all(|c| c.temp_c.is_none() && c.power_w.is_none() && c.voltage_v.is_none() && c.clock_mhz.is_none()));
        assert!(build_cores(&[], &usage).is_empty());
    }

    #[test]
    fn performance_counter_names_and_clock() {
        assert_eq!(pdh_instance_cpu("0,5"), Some(5));
        assert_eq!(pdh_instance_cpu("0,_Total"), None);
        assert_eq!(pdh_instance_cpu("_Total"), None);
        assert_eq!(pdh_instance_cpu("1,3"), None);
        assert_eq!(pdh_cpu_mhz(4000.0, 125.0), Some(5000.0));
        assert_eq!(pdh_cpu_mhz(4000.0, 0.0), None);
        assert_eq!(pdh_cpu_mhz(f64::NAN, 100.0), None);
    }

    fn smu_all(v: f32) -> SmuReadings {
        SmuReadings {
            ppt_limit_w: Some(v + 100.0),
            ppt_w: Some(v + 1.0),
            tdc_limit_a: Some(v + 101.0),
            tdc_a: Some(v + 2.0),
            edc_limit_a: Some(v + 102.0),
            edc_a: Some(v + 3.0),
            thm_limit_c: Some(v + 103.0),
            thm_c: Some(v + 4.0),
            soc_power_w: Some(v + 5.0),
            vdd_vid_v: Some(v + 6.0),
            vddcr_vdd_v: Some(v + 7.0),
            vddcr_soc_v: Some(v + 8.0),
            vdd_misc_v: Some(v + 9.0),
            cldo_vddp_v: Some(v + 10.0),
            vddg_iod_v: Some(v + 11.0),
            vddg_ccd_v: Some(v + 12.0),
            fclk_mhz: Some(v + 200.0),
            uclk_mhz: Some(v + 201.0),
            mclk_mhz: Some(v + 202.0),
            iod_hotspot_c: Some(v + 13.0),
            ccd_l3_temps_c: vec![v + 14.0, v + 15.0],
        }
    }

    fn details_with(smu: Option<SmuReadings>) -> CpuDetails {
        let mut d = cpu_base(Some(0x0B40_4023), &CpuCtx { multi_group: false, core_masks: vec![0b11, 0b1100], l3_masks: vec![0xF] }, &[10.0, 30.0, 50.0, 70.0]);
        d.sensor_status = SensorAccess::Ok;
        d.pm_table_version = Some(0x0062_0205);
        d.ccd_temps = vec![CcdTemp { ccd: 0, temp_c: 41.0 }];
        d.smu = smu;
        d.intel_limits = Some(IntelPowerLimits {
            pl1_w: Some(125.0),
            pl2_w: None,
            pl1_enabled: true,
            pl2_enabled: false,
            pl1_window_s: None,
            pl2_window_s: None,
            locked: false,
        });
        d.cores[0].clock_mhz = Some(4500);
        d.cores[0].effective_clock_mhz = Some(4400);
        d.cores[0].temp_c = Some(55.0);
        d.cores[0].power_w = Some(3.5);
        d.cores[0].voltage_v = Some(1.1);
        d
    }

    #[test]
    fn live_cpu_projection_keeps_the_varying_fields_only() {
        let live = cpu_live_from(details_with(Some(smu_all(0.0))));
        assert_eq!(live.sensor_status, SensorAccess::Ok);
        assert_eq!(live.cores.len(), 2);
        assert_eq!((live.cores[0].clock_mhz, live.cores[0].temp_c, live.cores[0].power_w), (Some(4500), Some(55.0), Some(3.5)));
        assert_eq!(live.cores[0].active_pct, Some(20.0));
        assert_eq!(live.ccd_temps, vec![CcdTemp { ccd: 0, temp_c: 41.0 }]);
        let s = live.smu.unwrap();
        assert_eq!((s.ppt_w, s.tdc_a, s.edc_a, s.thm_c), (Some(1.0), Some(2.0), Some(3.0), Some(4.0)));
        assert_eq!((s.soc_power_w, s.vdd_vid_v, s.vddcr_vdd_v, s.vddcr_soc_v), (Some(5.0), Some(6.0), Some(7.0), Some(8.0)));
        assert_eq!((s.vdd_misc_v, s.cldo_vddp_v, s.vddg_iod_v, s.vddg_ccd_v), (Some(9.0), Some(10.0), Some(11.0), Some(12.0)));
        assert_eq!(s.iod_hotspot_c, Some(13.0));
        assert_eq!(s.ccd_l3_temps_c, vec![14.0, 15.0]);
        // No SMU (Intel, or an undecoded table): none in the projection either.
        assert_eq!(cpu_live_from(details_with(None)).smu, None);
    }

    #[test]
    fn live_cpu_projection_preserves_missing_values() {
        let none = SmuReadings {
            ppt_limit_w: None,
            ppt_w: None,
            tdc_limit_a: None,
            tdc_a: None,
            edc_limit_a: None,
            edc_a: None,
            thm_limit_c: None,
            thm_c: None,
            soc_power_w: None,
            vdd_vid_v: None,
            vddcr_vdd_v: None,
            vddcr_soc_v: None,
            vdd_misc_v: None,
            cldo_vddp_v: None,
            vddg_iod_v: None,
            vddg_ccd_v: None,
            fclk_mhz: Some(2000.0),
            uclk_mhz: None,
            mclk_mhz: None,
            iod_hotspot_c: None,
            ccd_l3_temps_c: Vec::new(),
        };
        let s = cpu_live_from(details_with(Some(none))).smu.unwrap();
        assert_eq!(
            s,
            SmuLive {
                ppt_w: None,
                tdc_a: None,
                edc_a: None,
                thm_c: None,
                soc_power_w: None,
                vdd_vid_v: None,
                vddcr_vdd_v: None,
                vddcr_soc_v: None,
                vdd_misc_v: None,
                cldo_vddp_v: None,
                vddg_iod_v: None,
                vddg_ccd_v: None,
                iod_hotspot_c: None,
                ccd_l3_temps_c: Vec::new(),
            }
        );
        let mut d = details_with(None);
        d.sensor_status = SensorAccess::NotElevated;
        let live = cpu_live_from(d);
        assert_eq!(live.sensor_status, SensorAccess::NotElevated);
        assert_eq!(live.cores.len(), 2);
    }

    #[test]
    fn live_memory_projection_drops_the_slots() {
        let d = MemoryDetails {
            slots: vec![core_types::MemorySlot {
                locator: Some("DIMM_A1".into()),
                bank_locator: None,
                populated: true,
                size_bytes: Some(1 << 34),
                total_width_bits: None,
                data_width_bits: None,
            }],
            sensor_status: SensorAccess::Ok,
            module_temps: vec![ModuleTemp { smbus_address: 0x50, temp_c: 38.5 }],
        };
        assert_eq!(memory_live_from(d), MemoryLive { sensor_status: SensorAccess::Ok, module_temps: vec![ModuleTemp { smbus_address: 0x50, temp_c: 38.5 }] });
    }

    #[test]
    fn ddr5_gate() {
        assert!(has_ddr5([Some("DDR4"), Some("DDR5")]));
        assert!(has_ddr5([None, Some("DDR5")]));
        assert!(!has_ddr5([Some("DDR4"), None]));
        assert!(!has_ddr5([]));
    }

    #[test]
    fn memory_gate_cases() {
        assert_eq!(memory_gate(Some(false)), Some(SensorAccess::Unsupported));
        assert_eq!(memory_gate(None), Some(SensorAccess::Failed));
        assert_eq!(memory_gate(Some(true)), None);
    }

    #[test]
    fn rate_guard_window() {
        let t0 = Instant::now();
        let max = Duration::from_millis(500);
        assert!(fresh(t0, t0, max));
        assert!(fresh(t0, t0 + Duration::from_millis(499), max));
        assert!(!fresh(t0, t0 + Duration::from_millis(500), max));
        assert!(!fresh(t0, t0 + Duration::from_secs(5), max));
        // A sample "from the future" (clock skew between threads) counts as fresh, never panics.
        assert!(fresh(t0 + Duration::from_secs(1), t0, max));
    }

    #[test]
    fn replayed_sensors_keep_the_requests_own_fields() {
        // The sample was taken for `cpu_live` (no microcode, activity 10/30/50/70).
        let mut sampled = details_with(Some(smu_all(0.0)));
        sampled.microcode_revision = None;
        let sensors = sensors_of(&sampled);
        // The next request (`cpu_details` within the window) has its own microcode and newer activity.
        let mut request = details_with(None);
        request.sensor_status = SensorAccess::NotElevated;
        request.cores = build_cores(&[0b11, 0b1100], &[80.0, 90.0, 20.0, 40.0]);
        request.microcode_revision = Some(0x0B40_4040);
        assert!(layout_matches(&request, &sensors));
        let merged = merge_sensors(request, &sensors);
        assert_eq!(merged.microcode_revision, Some(0x0B40_4040));
        assert_eq!(merged.cores[0].active_pct, Some(85.0));
        assert_eq!(merged.cores[0].logical_cpus, vec![0, 1]);
        assert_eq!((merged.cores[0].clock_mhz, merged.cores[0].effective_clock_mhz), (Some(4500), Some(4400)));
        assert_eq!((merged.cores[0].temp_c, merged.cores[0].power_w, merged.cores[0].voltage_v), (Some(55.0), Some(3.5), Some(1.1)));
        assert_eq!(merged.sensor_status, SensorAccess::Ok);
        assert_eq!(merged.pm_table_version, Some(0x0062_0205));
        assert_eq!(merged.smu, sampled.smu);
        assert_eq!(merged.ccd_temps, sampled.ccd_temps);
        assert_eq!(merged.intel_limits, sampled.intel_limits);
        // A different core layout is never replayed.
        let other = cpu_base(None, &CpuCtx { multi_group: false, core_masks: vec![0b1], l3_masks: vec![] }, &[]);
        assert!(!layout_matches(&other, &sensors));
        let mut moved = details_with(None);
        moved.cores = build_cores(&[0b11, 0b110000], &[]);
        assert!(!layout_matches(&moved, &sensors));
    }

    #[test]
    fn failures_are_retried_after_a_minute_but_refusals_are_not() {
        let t0 = Instant::now();
        assert!(!retry_due(t0, t0));
        assert!(!retry_due(t0, t0 + Duration::from_secs(59)));
        assert!(retry_due(t0, t0 + Duration::from_secs(60)));
        let later = t0 + Duration::from_secs(61);
        assert!(Slot::Dead(SensorAccess::Failed, t0).retry_pending(later));
        assert!(!Slot::Dead(SensorAccess::Failed, t0).retry_pending(t0 + Duration::from_secs(10)));
        assert!(!Slot::Dead(SensorAccess::Unsupported, t0).retry_pending(later));
        assert!(!Slot::Dead(SensorAccess::Busy, t0).retry_pending(later));
        assert!(!Slot::Empty.retry_pending(later));
        assert!(PmResolve::Unknown.needs_resolve(t0));
        assert!(!PmResolve::Failed(t0).needs_resolve(t0 + Duration::from_secs(5)));
        assert!(PmResolve::Failed(t0).needs_resolve(later));
        assert!(!PmResolve::Ready { version: 1 }.needs_resolve(later));
    }

    /// Prints min / avg / max milliseconds.
    fn report(name: &str, ms: &[u128]) {
        let min = ms.iter().min().copied().unwrap_or(0);
        let max = ms.iter().max().copied().unwrap_or(0);
        let avg = ms.iter().sum::<u128>() as f64 / ms.len().max(1) as f64;
        println!("{name}: n={} min={min} ms avg={avg:.1} ms max={max} ms  samples={ms:?}", ms.len());
    }

    /// Every `SmuReadings` field by name (exhaustive destructuring: a new field fails to compile here).
    fn smu_fields(s: &SmuReadings) -> Vec<(String, Option<f32>)> {
        let SmuReadings {
            ppt_limit_w,
            ppt_w,
            tdc_limit_a,
            tdc_a,
            edc_limit_a,
            edc_a,
            thm_limit_c,
            thm_c,
            soc_power_w,
            vdd_vid_v,
            vddcr_vdd_v,
            vddcr_soc_v,
            vdd_misc_v,
            cldo_vddp_v,
            vddg_iod_v,
            vddg_ccd_v,
            fclk_mhz,
            uclk_mhz,
            mclk_mhz,
            iod_hotspot_c,
            ccd_l3_temps_c,
        } = s;
        let mut v: Vec<(String, Option<f32>)> = [
            ("ppt_limit_w", ppt_limit_w),
            ("ppt_w", ppt_w),
            ("tdc_limit_a", tdc_limit_a),
            ("tdc_a", tdc_a),
            ("edc_limit_a", edc_limit_a),
            ("edc_a", edc_a),
            ("thm_limit_c", thm_limit_c),
            ("thm_c", thm_c),
            ("soc_power_w", soc_power_w),
            ("vdd_vid_v", vdd_vid_v),
            ("vddcr_vdd_v", vddcr_vdd_v),
            ("vddcr_soc_v", vddcr_soc_v),
            ("vdd_misc_v", vdd_misc_v),
            ("cldo_vddp_v", cldo_vddp_v),
            ("vddg_iod_v", vddg_iod_v),
            ("vddg_ccd_v", vddg_ccd_v),
            ("fclk_mhz", fclk_mhz),
            ("uclk_mhz", uclk_mhz),
            ("mclk_mhz", mclk_mhz),
            ("iod_hotspot_c", iod_hotspot_c),
        ]
        .into_iter()
        .map(|(n, x)| (n.to_owned(), *x))
        .collect();
        v.extend(ccd_l3_temps_c.iter().enumerate().map(|(i, t)| (format!("ccd_l3_temps_c[{i}]"), Some(*t))));
        v
    }

    /// Live probe of `cpu_live` / `memory_live` / `disk_live` (elevated for the PawnIO fields, unelevated shows the
    /// rest). Run with `-- --ignored --nocapture`. Reads the machine; read-only.
    #[test]
    #[ignore = "reads the live machine; run unelevated and elevated"]
    fn hw_live_probe() {
        use crate::specs::{disk_live, memory_live as mem_live};
        // SAFETY: plain query of the process token; no arguments.
        let admin = unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() };
        println!("hw_live_probe: IsUserAnAdmin={admin}");
        let usage = vec![12.5f32; 64];
        let tick = Duration::from_secs(1);

        let t = Instant::now();
        let _ = cpu_live(&usage);
        println!("cpu_live first call: {} ms", t.elapsed().as_millis());
        let t = Instant::now();
        let _ = mem_live();
        println!("memory_live first call: {} ms", t.elapsed().as_millis());
        let t = Instant::now();
        let first_disks = disk_live();
        println!("disk_live first call (enumeration + read): {} ms, {} NVMe drives", t.elapsed().as_millis(), first_disks.len());

        let (mut cpu_ms, mut mem_ms, mut disk_ms) = (Vec::new(), Vec::new(), Vec::new());
        let (mut cpu_last, mut mem_last, mut disk_last) = (None, None, None);
        for _ in 0..10 {
            std::thread::sleep(tick);
            let t = Instant::now();
            cpu_last = Some(cpu_live(&usage));
            cpu_ms.push(t.elapsed().as_millis());
            let t = Instant::now();
            mem_last = Some(mem_live());
            mem_ms.push(t.elapsed().as_millis());
            let t = Instant::now();
            disk_last = Some(disk_live());
            disk_ms.push(t.elapsed().as_millis());
        }
        report("cpu_live serial (1 s apart)", &cpu_ms);
        report("memory_live serial (1 s apart)", &mem_ms);
        report("disk_live serial (1 s apart)", &disk_ms);

        // Two calls 100 ms apart: the second is the first one's result.
        std::thread::sleep(Duration::from_millis(700));
        let a = cpu_live(&usage);
        std::thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        let b = cpu_live(&usage);
        println!("cpu_live twice 100 ms apart: identical={} (second call {} ms)", a == b, t.elapsed().as_millis());

        if let Some(c) = &cpu_last {
            println!("cpu_live sensor_status={:?} cores={} ccd_temps={:?}", c.sensor_status, c.cores.len(), c.ccd_temps);
            for core in c.cores.iter().take(2) {
                println!("  core {}: temp={:?} power={:?} voltage={:?} clock={:?} eff={:?} active={:?}", core.core, core.temp_c, core.power_w, core.voltage_v, core.clock_mhz, core.effective_clock_mhz, core.active_pct);
            }
            println!("  smu={:?}", c.smu);
            if let Some(s) = &c.smu {
                println!("  ppt_w={:?} iod_hotspot_c={:?}", s.ppt_w, s.iod_hotspot_c);
            }
        }
        if let Some(m) = &mem_last {
            println!("memory_live status={:?} module_temps={:?}", m.sensor_status, m.module_temps);
        }
        if let Some(d) = &disk_last {
            for e in d {
                println!(
                    "disk_live NVMe {}: composite={:?} sensors={:?}",
                    e.disk_number,
                    e.health.as_ref().and_then(|h| h.composite_temp_c),
                    e.health.as_ref().map(|h| h.temp_sensors.iter().map(|s| s.temp_c).collect::<Vec<_>>())
                );
            }
        }

        // cpu_live every 1 s and memory_live every 2 s from two threads (one shared worker) for ~10 s.
        let (mut cpu_c, mut mem_c) = (Vec::new(), Vec::new());
        std::thread::scope(|s| {
            let a = s.spawn(|| {
                let mut v = Vec::new();
                for _ in 0..10 {
                    let t = Instant::now();
                    let _ = cpu_live(&usage);
                    v.push(t.elapsed().as_millis());
                    std::thread::sleep(tick);
                }
                v
            });
            let b = s.spawn(|| {
                let mut v = Vec::new();
                for _ in 0..5 {
                    let t = Instant::now();
                    let _ = mem_live();
                    v.push(t.elapsed().as_millis());
                    std::thread::sleep(Duration::from_secs(2));
                }
                v
            });
            cpu_c = a.join().unwrap();
            mem_c = b.join().unwrap();
        });
        report("cpu_live concurrent with memory_live", &cpu_c);
        report("memory_live concurrent with cpu_live", &mem_c);

        // cpu_details 10 times 1 s apart: which SmuReadings fields and which clocks move.
        let mut stats: Vec<(String, f32, f32)> = Vec::new();
        let mut det_ms = Vec::new();
        for _ in 0..10 {
            std::thread::sleep(tick);
            let t = Instant::now();
            let d = cpu_details(&usage);
            det_ms.push(t.elapsed().as_millis());
            let Some(smu) = &d.smu else { continue };
            for (name, v) in smu_fields(smu) {
                let Some(v) = v else { continue };
                match stats.iter_mut().find(|(n, ..)| *n == name) {
                    Some((_, lo, hi)) => {
                        *lo = lo.min(v);
                        *hi = hi.max(v);
                    }
                    None => stats.push((name, v, v)),
                }
            }
        }
        report("cpu_details serial (1 s apart)", &det_ms);
        for (name, lo, hi) in &stats {
            println!("SMU {name}: min={lo} max={hi} {}", if lo == hi { "(constant)" } else { "(MOVED)" });
        }
    }

    /// Live probe (needs PawnIO and an elevated process for the PawnIO fields; the unelevated run only shows the
    /// unelevated fields). Run with `-- --ignored --nocapture`. Strictly read-only; the MSR 0x8B read (microcode patch
    /// level) and the SMU version query exist in this probe only.
    #[test]
    #[ignore = "reads the live machine; run unelevated and elevated"]
    fn hw_sensors_live() {
        // SAFETY: plain query of the process token; no arguments.
        let admin = unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() };
        println!("hw_sensors_live: IsUserAnAdmin={admin}");
        let usage = vec![12.5f32; 64];
        let t_first = Instant::now();
        let first = cpu_details(&usage);
        let cpu_first_ms = t_first.elapsed().as_millis();
        std::thread::sleep(Duration::from_secs(2));
        let t0 = Instant::now();
        let second = cpu_details(&usage);
        let cpu_ms = t0.elapsed().as_millis();
        println!("cpu first call ({cpu_first_ms} ms): status={:?} pm_table_version={:?}", first.sensor_status, first.pm_table_version.map(|v| format!("{v:#010x}")));
        println!("cpu second call ({cpu_ms} ms): status={:?}", second.sensor_status);
        println!(
            "microcode_revision(registry)={:?}",
            second.microcode_revision.map(|v| format!("{v:#010x}"))
        );
        println!("pm_table_version={:?}", second.pm_table_version.map(|v| format!("{v:#010x}")));
        println!("cores ({}):", second.cores.len());
        for c in &second.cores {
            println!("  {c:?}");
        }
        println!("ccd_temps={:?}", second.ccd_temps);
        println!("smu={:#?}", second.smu);
        println!("intel_limits={:?}", second.intel_limits);

        if let Some((ids, map)) = probe::LAST_IDS.lock().unwrap().clone() {
            println!("core ids (CPUID 0x8000001E EBX[7:0]) per topology core: {ids:?}");
            println!("slot map: {map:?}");
        }
        if let Some(t) = probe::LAST_PM.lock().unwrap().clone() {
            println!("raw PM freq floats 349..365: {:?}", &t[349..365]);
            println!("raw PM core temps 333..349: {:?}", &t[333..349]);
            println!("raw PM core volts 317..333: {:?}", &t[317..333]);
            println!("raw PM core power 301..317: {:?}", &t[301..317]);
            println!("raw PM [58]={} [59]={} (VDD misc candidates) [54]={} [83]={}", t[58], t[59], t[54], t[83]);
            println!("raw PM [48]={} [52]={} [275]={} [277]={}", t[48], t[52], t[275], t[277]);
        }
        if admin {
            microcode_msr_probe();
        }

        let t_m1 = Instant::now();
        let m1 = memory_details();
        let mem_first_ms = t_m1.elapsed().as_millis();
        let t1 = Instant::now();
        let m2 = memory_details();
        let mem_ms = t1.elapsed().as_millis();
        println!("memory first call ({mem_first_ms} ms): status={:?} temps={:?}", m1.sensor_status, m1.module_temps);
        println!("memory second call ({mem_ms} ms): status={:?}", m2.sensor_status);
        for s in &m2.slots {
            println!("  slot {s:?}");
        }
        println!("module_temps={:?}", m2.module_temps);
        println!("elapsed second calls: cpu {cpu_ms} ms, memory {mem_ms} ms");
    }

    /// MSR 0x8B (patch level) vs the registry value, and the SMU version, with their own handles. Probe only.
    fn microcode_msr_probe() {
        let Ok(io) = PawnIo::open() else {
            println!("microcode probe: PawnIO not available");
            return;
        };
        if io.load(pawnio::AMD_FAMILY17).is_ok() {
            match io.execute("ioctl_read_msr", &[0x8B], 1) {
                Ok(v) => println!("MSR 0x8B = {:#x} ; registry = {:?}", v[0] as u64, microcode_registry().map(|v| format!("{v:#010x}"))),
                Err(e) => println!("MSR 0x8B read failed: {e}"),
            }
        }
        let Ok(smu) = PawnIo::open() else { return };
        let _pci = pawnio::lock_pci(500);
        if smu.load(pawnio::RYZEN_SMU).is_ok() {
            println!("RyzenSMU code_name={:?} smu_version={:?}", smu.execute("ioctl_get_code_name", &[], 1), smu.execute("ioctl_get_smu_version", &[], 1).map(|v| format!("{:#x}", v[0])));
        }
    }
}
