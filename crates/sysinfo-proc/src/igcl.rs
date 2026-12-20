//! Intel GPU sensors through the Intel Graphics Control Library (`ControlLib.dll`, shipped with the Intel graphics
//! driver and loaded from System32 only). Read-only; Intel only; no Intel header or binary is part of this
//! repository.
//!
//! Every declaration below is our own, written from Intel's public header and sample/wrapper sources
//! (<https://github.com/intel/drivers.gpu.control-library>, commit 1db55c3, files `include/igcl_api.h`,
//! `Source/cApiWrapper.cpp`, `Samples/Telemetry_Samples/Sample_TelemetryAPP.cpp`). The sizes and offsets asserted
//! below were obtained by compiling that header with MSVC for x64 (`sizeof` / `offsetof`), not by hand:
//! - `ctl_init_args_t` 36, `ctl_application_id_t` 16, `ctl_device_adapter_properties_t` 320,
//!   `ctl_oc_telemetry_item_t` 24, `ctl_power_telemetry_t` 1024 (`CTL_PSU_COUNT` 5, `CTL_FAN_COUNT` 5).
//! - Loader: `ControlLib.dll` for 64-bit, `LoadLibraryExW(.., LOAD_LIBRARY_SEARCH_SYSTEM32)`, and `FreeLibrary` after a
//!   successful `ctlClose` (`cApiWrapper.cpp`, `CTL_DLL_NAME`, `ctlInit`, `ctlClose`).
//! - Call sequence as in the telemetry sample: `ctlInit` (`Size` = sizeof, `Version` 0, `AppVersion` =
//!   `CTL_MAKE_VERSION(CTL_IMPL_MAJOR_VERSION 1, CTL_IMPL_MINOR_VERSION 1)`, `flags` = `CTL_INIT_FLAG_USE_LEVEL_ZERO`
//!   as in `Samples/Overclocking_Sample`), `ctlEnumerateDevices` (count first,
//!   then handles), `ctlGetDeviceProperties` (`Size` = sizeof, `Version` 2, `pDeviceID` pointing at a LUID-sized
//!   buffer and `device_id_size` = 8), then `ctlPowerTelemetryGet`.
//!
//! Not verified by the sample (it only calls the V2 telemetry function): the `Version` value passed with
//! `ctl_power_telemetry_t` to `ctlPowerTelemetryGet`. The V2 sample uses 1 for the V2 struct, so 1 is tried first and
//! 0 after a failure. This is an input value, not a layout doubt; a rejected call just leaves the Intel readings None.
//!
//! Power is the energy counter delta over the timestamp delta of two telemetry snapshots (the header's own recipe).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{PCSTR, w};

use crate::gpu_details::{ZeroedBuf, plausible_c, plausible_mv, plausible_pct, plausible_rpm, plausible_w};

/// `CTL_RESULT_SUCCESS`.
const CTL_RESULT_SUCCESS: u32 = 0;
/// `CTL_MAKE_VERSION(CTL_IMPL_MAJOR_VERSION, CTL_IMPL_MINOR_VERSION)` = (1 << 16) | 1.
const APP_VERSION: u32 = (1 << 16) | 1;
/// `CTL_DEVICE_TYPE_GRAPHICS`.
const CTL_DEVICE_TYPE_GRAPHICS: u32 = 1;
const PCI_VENDOR_INTEL: u32 = 0x8086;
/// `CTL_INIT_FLAG_USE_LEVEL_ZERO` (bit 0): "Use Level0 or not. This is usually required for telemetry, performance,
/// frequency related APIs" (igcl_api.h line 121). The overclocking sample passes exactly this flag; the firmware
/// flag `CTL_INIT_FLAG_IGSC_FUL` of the telemetry sample is not needed to read telemetry and is left out.
const INIT_FLAG_USE_LEVEL_ZERO: u32 = 1;
const CTL_MAX_DEVICE_NAME_LEN: usize = 100;
const CTL_MAX_RESERVED_SIZE: usize = 108;
const CTL_FAN_COUNT: usize = 5;

// `ctl_units_t` / `ctl_data_type_t` values used (igcl_api.h lines 492-534).
const UNITS_VOLTS: u32 = 3;
const UNITS_CELSIUS: u32 = 5;
const UNITS_JOULES: u32 = 6;
const UNITS_SECONDS: u32 = 7;
const UNITS_RPM: u32 = 9;
const UNITS_PERCENT: u32 = 11;
const UNITS_MILLIVOLTS: u32 = 13;
const TYPE_INT32: u32 = 4;
const TYPE_UINT32: u32 = 5;
const TYPE_INT64: u32 = 6;
const TYPE_UINT64: u32 = 7;
const TYPE_FLOAT: u32 = 8;
const TYPE_DOUBLE: u32 = 9;

/// `ctl_init_args_t`. `ctl_version_info_t`, `ctl_init_flags_t` are `uint32_t`; `ctl_application_id_t` is 16 bytes.
#[repr(C)]
struct InitArgs {
    size: u32,
    version: u8,
    app_version: u32,
    flags: u32,
    supported_version: u32,
    application_uid: [u8; 16],
}

/// `ctl_device_adapter_properties_t`; enums are `u32`, `ctl_firmware_version_t` (24 bytes) and
/// `ctl_adapter_bdf_t` (3 bytes: bus, device, function) are byte arrays.
#[repr(C)]
struct DeviceAdapterProperties {
    size: u32,
    version: u8,
    p_device_id: *mut c_void,
    device_id_size: u32,
    device_type: u32,
    supported_subfunction_flags: u32,
    driver_version: u64,
    firmware_version: [u8; 24],
    pci_vendor_id: u32,
    pci_device_id: u32,
    rev_id: u32,
    num_eus_per_sub_slice: u32,
    num_sub_slices_per_slice: u32,
    num_slices: u32,
    name: [u8; CTL_MAX_DEVICE_NAME_LEN],
    graphics_adapter_properties: u32,
    frequency: u32,
    pci_subsys_id: u16,
    pci_subsys_vendor_id: u16,
    adapter_bdf: [u8; 3],
    num_xe_cores: u32,
    reserved: [u8; CTL_MAX_RESERVED_SIZE],
}

/// `ctl_oc_telemetry_item_t`: `bool bSupported` (1 byte, kept as `u8` so any byte value is valid), `ctl_units_t`,
/// `ctl_data_type_t`, and the 8-byte `ctl_data_value_t` union held as raw bytes' worth of `u64`.
#[repr(C)]
#[derive(Clone, Copy)]
struct TelemetryItem {
    b_supported: u8,
    units: u32,
    data_type: u32,
    value: u64,
}

/// `ctl_power_telemetry_t` up to and including `fanSpeed[CTL_FAN_COUNT]`; the members in between and after are not
/// used and kept as padding so that the declared size equals the header's (1024).
#[repr(C)]
struct PowerTelemetry {
    size: u32,
    version: u8,
    time_stamp: TelemetryItem,
    gpu_energy_counter: TelemetryItem,
    gpu_voltage: TelemetryItem,
    gpu_current_clock_frequency: TelemetryItem,
    gpu_current_temperature: TelemetryItem,
    /// globalActivityCounter .. totalCardEnergyCounter, psu[5].
    unused_mid: [u8; 560],
    fan_speed: [TelemetryItem; CTL_FAN_COUNT],
    /// gpuVrTemp .. vramWriteBandwidth.
    unused_tail: [u8; 216],
}

const INIT_ARGS_SIZE: usize = 36;
const DEVICE_PROPERTIES_SIZE: usize = 320;
const TELEMETRY_SIZE: usize = 1024;
const _: () = assert!(size_of::<InitArgs>() == INIT_ARGS_SIZE);
const _: () = assert!(size_of::<TelemetryItem>() == 24);
const _: () = assert!(size_of::<PowerTelemetry>() == TELEMETRY_SIZE);
// The device properties hold a pointer, so the size only holds for 64-bit builds.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<DeviceAdapterProperties>() == DEVICE_PROPERTIES_SIZE);

type InitFn = unsafe extern "C" fn(*mut InitArgs, *mut *mut c_void) -> u32;
type CloseFn = unsafe extern "C" fn(*mut c_void) -> u32;
type EnumerateDevicesFn = unsafe extern "C" fn(*mut c_void, *mut u32, *mut *mut c_void) -> u32;
type GetDevicePropertiesFn = unsafe extern "C" fn(*mut c_void, *mut DeviceAdapterProperties) -> u32;
type PowerTelemetryGetFn = unsafe extern "C" fn(*mut c_void, *mut PowerTelemetry) -> u32;

/// Pure: a telemetry item as f64 when it is supported, has the wanted units and a numeric type.
fn item_value(item: &TelemetryItem, units: u32) -> Option<f64> {
    if item.b_supported == 0 || item.units != units {
        return None;
    }
    let v = item.value;
    let n = match item.data_type {
        TYPE_FLOAT => f64::from(f32::from_bits(v as u32)),
        TYPE_DOUBLE => f64::from_bits(v),
        TYPE_UINT32 => f64::from(v as u32),
        TYPE_INT32 => f64::from(v as u32 as i32),
        TYPE_UINT64 => v as f64,
        TYPE_INT64 => v as i64 as f64,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

/// One telemetry snapshot, decoded.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Snapshot {
    /// `timeStamp` in seconds.
    pub(crate) time_s: Option<f64>,
    /// `gpuEnergyCounter` in joules.
    pub(crate) energy_j: Option<f64>,
    pub(crate) temp_c: Option<f32>,
    pub(crate) voltage_mv: Option<u32>,
    pub(crate) fan_rpm: Option<u32>,
    pub(crate) fan_pct: Option<u32>,
}

/// Pure: decodes the used items of a telemetry struct; each only when `bSupported` and the units match.
fn decode_snapshot(t: &PowerTelemetry) -> Snapshot {
    let voltage = item_value(&t.gpu_voltage, UNITS_VOLTS)
        .map(|v| v * 1000.0)
        .or_else(|| item_value(&t.gpu_voltage, UNITS_MILLIVOLTS));
    let fan = |units: u32| t.fan_speed.first().and_then(|f| item_value(f, units)).filter(|v| *v >= 0.0);
    Snapshot {
        time_s: item_value(&t.time_stamp, UNITS_SECONDS),
        energy_j: item_value(&t.gpu_energy_counter, UNITS_JOULES),
        temp_c: item_value(&t.gpu_current_temperature, UNITS_CELSIUS).and_then(|v| plausible_c(v as f32)),
        voltage_mv: voltage.filter(|v| *v >= 0.0).and_then(|v| plausible_mv(v.round() as u32)),
        fan_rpm: fan(UNITS_RPM).and_then(|v| plausible_rpm(v.round() as u32)),
        fan_pct: fan(UNITS_PERCENT).and_then(|v| plausible_pct(v.round() as u32)),
    }
}

/// Pure: average power in watts between two snapshots. None when a value is missing, time doesn't advance, or the
/// energy counter went backwards.
pub(crate) fn power_between(a: &Snapshot, b: &Snapshot) -> Option<f32> {
    let dt = b.time_s? - a.time_s?;
    let de = b.energy_j? - a.energy_j?;
    if dt <= 0.0 || de < 0.0 {
        return None;
    }
    plausible_w((de / dt) as f32)
}

/// What a read of one Intel GPU yields.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct IntelReadings {
    pub(crate) temp_c: Option<f32>,
    pub(crate) power_w: Option<f32>,
    pub(crate) fan_rpm: Option<u32>,
    pub(crate) fan_pct: Option<u32>,
    pub(crate) voltage_mv: Option<u32>,
}

/// The previous snapshot per adapter LUID, with the time it was taken, so a repeated call needs no sleep.
static PREVIOUS: Mutex<Option<HashMap<i64, (Instant, Snapshot)>>> = Mutex::new(None);
/// A stored snapshot older than this is not used for a delta.
const MAX_SAMPLE_AGE: Duration = Duration::from_secs(10);
/// Telemetry is rate limited to 50 ms by the library; two snapshots closer than this show no time difference.
const MIN_TIME_STEP_S: f64 = 0.05;
const SECOND_SAMPLE_DELAY: Duration = Duration::from_millis(100);

/// One Intel adapter found by IGCL.
struct Device {
    handle: *mut c_void,
    luid: Option<i64>,
    /// (bus, device, function); needs properties Version > 1.
    bdf: (u32, u32, u32),
}

/// One IGCL session.
pub(crate) struct Igcl {
    module: HMODULE,
    api: *mut c_void,
    close: CloseFn,
    telemetry_get: PowerTelemetryGetFn,
    devices: Vec<Device>,
}

impl Igcl {
    /// Loads ControlLib.dll from System32, initialises IGCL and lists the Intel graphics adapters. Any failure
    /// (no Intel driver, missing export, IGCL error) → None.
    pub(crate) fn open() -> Option<Self> {
        // SAFETY: loads a fixed DLL name from System32 only.
        let module = unsafe { LoadLibraryExW(w!("ControlLib.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                // SAFETY: the export has the prototype declared by `$ty` (igcl_api.h, see the module docs).
                let p = unsafe { GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr())) };
                let Some(p) = p else {
                    // SAFETY: nothing from the module is used after this.
                    let _ = unsafe { FreeLibrary(module) };
                    return None;
                };
                // SAFETY: both are plain function pointers of equal size.
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p) }
            }};
        }
        let init: InitFn = sym!("ctlInit", InitFn);
        let close: CloseFn = sym!("ctlClose", CloseFn);
        let enumerate: EnumerateDevicesFn = sym!("ctlEnumerateDevices", EnumerateDevicesFn);
        let properties: GetDevicePropertiesFn = sym!("ctlGetDeviceProperties", GetDevicePropertiesFn);
        let telemetry_get: PowerTelemetryGetFn = sym!("ctlPowerTelemetryGet", PowerTelemetryGetFn);

        let mut args = ZeroedBuf::new(2 * INIT_ARGS_SIZE);
        // SAFETY: zeroed, 8-byte aligned buffer of twice the struct size.
        unsafe {
            let a = args.as_mut_ptr::<InitArgs>();
            (*a).size = INIT_ARGS_SIZE as u32;
            (*a).version = 0;
            (*a).app_version = APP_VERSION;
            (*a).flags = INIT_FLAG_USE_LEVEL_ZERO;
        }
        let mut api: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid in/out pointers; the struct is over-allocated and declares its size.
        let rc = unsafe { init(args.as_mut_ptr::<InitArgs>(), &mut api) };
        if rc != CTL_RESULT_SUCCESS || api.is_null() {
            // SAFETY: nothing from the module is used after this.
            let _ = unsafe { FreeLibrary(module) };
            return None;
        }
        let mut igcl = Self { module, api, close, telemetry_get, devices: Vec::new() };
        igcl.devices = igcl.list_devices(enumerate, properties);
        Some(igcl)
    }

    fn list_devices(&self, enumerate: EnumerateDevicesFn, properties: GetDevicePropertiesFn) -> Vec<Device> {
        let mut count = 0u32;
        // SAFETY: valid API handle and out pointer; a null handle array asks for the count.
        if unsafe { enumerate(self.api, &mut count, std::ptr::null_mut()) } != CTL_RESULT_SUCCESS || count == 0 || count > 64 {
            return Vec::new();
        }
        let mut handles = vec![std::ptr::null_mut::<c_void>(); 2 * count as usize];
        let mut declared = count;
        // SAFETY: the handle array holds twice the declared count.
        if unsafe { enumerate(self.api, &mut declared, handles.as_mut_ptr()) } != CTL_RESULT_SUCCESS {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &handle in handles.iter().take((declared as usize).min(count as usize)) {
            if handle.is_null() {
                continue;
            }
            let mut props = ZeroedBuf::new(2 * DEVICE_PROPERTIES_SIZE);
            let mut luid_buf = ZeroedBuf::new(64);
            // SAFETY: zeroed, aligned buffers of at least twice the declared sizes; `p_device_id` points at the
            // LUID buffer, whose declared size is the 8 bytes of a LUID.
            let rc = unsafe {
                let p = props.as_mut_ptr::<DeviceAdapterProperties>();
                (*p).size = DEVICE_PROPERTIES_SIZE as u32;
                (*p).version = 2;
                (*p).p_device_id = luid_buf.as_mut_ptr::<c_void>();
                (*p).device_id_size = 8;
                (properties)(handle, p)
            };
            if rc != CTL_RESULT_SUCCESS {
                continue;
            }
            // SAFETY: the buffer holds a whole DeviceAdapterProperties; every bit pattern is valid for it.
            let p = unsafe { &*props.as_ptr::<DeviceAdapterProperties>() };
            if p.pci_vendor_id != PCI_VENDOR_INTEL || p.device_type != CTL_DEVICE_TYPE_GRAPHICS {
                continue;
            }
            // SAFETY: the LUID buffer is 64 zero-initialised bytes (a LUID is `u32 low, i32 high`).
            let raw = unsafe { std::slice::from_raw_parts(luid_buf.as_ptr::<u8>(), 8) };
            let low = u32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let high = i32::from_ne_bytes([raw[4], raw[5], raw[6], raw[7]]);
            let luid = ((i64::from(high)) << 32) | i64::from(low);
            let [bus, device, function] = p.adapter_bdf;
            out.push(Device {
                handle,
                luid: (luid != 0).then_some(luid),
                bdf: (u32::from(bus), u32::from(device), u32::from(function)),
            });
        }
        out
    }

    fn snapshot(&self, handle: *mut c_void) -> Option<Snapshot> {
        // Version 1 first (what Intel's samples use for the telemetry structs), then 0.
        for version in [1u8, 0] {
            let mut buf = ZeroedBuf::new(2 * TELEMETRY_SIZE);
            // SAFETY: zeroed, aligned buffer of twice the struct size, declaring the real size.
            let rc = unsafe {
                let t = buf.as_mut_ptr::<PowerTelemetry>();
                (*t).size = TELEMETRY_SIZE as u32;
                (*t).version = version;
                (self.telemetry_get)(handle, t)
            };
            if rc == CTL_RESULT_SUCCESS {
                // SAFETY: the buffer holds a whole PowerTelemetry; every bit pattern is valid for it.
                return Some(decode_snapshot(unsafe { &*buf.as_ptr::<PowerTelemetry>() }));
            }
        }
        None
    }

    /// Readings of the Intel adapter with this LUID, else the one at this PCI address. Power needs two snapshots:
    /// the previous call's when it is under 10 s old, otherwise a second one 100 ms after the first.
    pub(crate) fn read(&self, luid: i64, pci: Option<(u32, u32, u32)>) -> Option<IntelReadings> {
        let dev = self
            .devices
            .iter()
            .find(|d| d.luid == Some(luid))
            .or_else(|| pci.and_then(|a| self.devices.iter().find(|d| d.bdf == a && d.bdf != (0, 0, 0))))?;
        let first = self.snapshot(dev.handle)?;
        let now = Instant::now();
        let previous = PREVIOUS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .get(&luid)
            .copied()
            .filter(|(at, prev)| {
                now.duration_since(*at) < MAX_SAMPLE_AGE
                    && matches!((prev.time_s, first.time_s), (Some(a), Some(b)) if b - a >= MIN_TIME_STEP_S)
            });
        let (a, b) = match previous {
            Some((_, prev)) => (prev, first),
            None => {
                std::thread::sleep(SECOND_SAMPLE_DELAY);
                (first, self.snapshot(dev.handle).unwrap_or(first))
            }
        };
        PREVIOUS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(luid, (Instant::now(), b));
        Some(IntelReadings {
            temp_c: b.temp_c,
            power_w: power_between(&a, &b),
            fan_rpm: b.fan_rpm,
            fan_pct: b.fan_pct,
            voltage_mv: b.voltage_mv,
        })
    }
}

impl Drop for Igcl {
    fn drop(&mut self) {
        // SAFETY: closes the API handle opened in `open`; like Intel's own wrapper, the library is unloaded only
        // when the close reports plain success.
        unsafe {
            if (self.close)(self.api) == CTL_RESULT_SUCCESS {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn struct_layouts_match_the_public_header() {
        // Offsets compiled from igcl_api.h with MSVC x64 (commit 1db55c3).
        assert_eq!(offset_of!(InitArgs, size), 0);
        assert_eq!(offset_of!(InitArgs, version), 4);
        assert_eq!(offset_of!(InitArgs, app_version), 8);
        assert_eq!(offset_of!(InitArgs, flags), 12);
        assert_eq!(offset_of!(InitArgs, supported_version), 16);
        assert_eq!(offset_of!(InitArgs, application_uid), 20);

        assert_eq!(size_of::<DeviceAdapterProperties>(), 320);
        assert_eq!(offset_of!(DeviceAdapterProperties, size), 0);
        assert_eq!(offset_of!(DeviceAdapterProperties, version), 4);
        assert_eq!(offset_of!(DeviceAdapterProperties, p_device_id), 8);
        assert_eq!(offset_of!(DeviceAdapterProperties, device_id_size), 16);
        assert_eq!(offset_of!(DeviceAdapterProperties, device_type), 20);
        assert_eq!(offset_of!(DeviceAdapterProperties, supported_subfunction_flags), 24);
        assert_eq!(offset_of!(DeviceAdapterProperties, driver_version), 32);
        assert_eq!(offset_of!(DeviceAdapterProperties, firmware_version), 40);
        assert_eq!(offset_of!(DeviceAdapterProperties, pci_vendor_id), 64);
        assert_eq!(offset_of!(DeviceAdapterProperties, pci_device_id), 68);
        assert_eq!(offset_of!(DeviceAdapterProperties, rev_id), 72);
        assert_eq!(offset_of!(DeviceAdapterProperties, name), 88);
        assert_eq!(offset_of!(DeviceAdapterProperties, graphics_adapter_properties), 188);
        assert_eq!(offset_of!(DeviceAdapterProperties, frequency), 192);
        assert_eq!(offset_of!(DeviceAdapterProperties, pci_subsys_id), 196);
        assert_eq!(offset_of!(DeviceAdapterProperties, adapter_bdf), 200);
        assert_eq!(offset_of!(DeviceAdapterProperties, num_xe_cores), 204);
        assert_eq!(offset_of!(DeviceAdapterProperties, reserved), 208);

        assert_eq!(offset_of!(TelemetryItem, b_supported), 0);
        assert_eq!(offset_of!(TelemetryItem, units), 4);
        assert_eq!(offset_of!(TelemetryItem, data_type), 8);
        assert_eq!(offset_of!(TelemetryItem, value), 16);

        assert_eq!(offset_of!(PowerTelemetry, size), 0);
        assert_eq!(offset_of!(PowerTelemetry, version), 4);
        assert_eq!(offset_of!(PowerTelemetry, time_stamp), 8);
        assert_eq!(offset_of!(PowerTelemetry, gpu_energy_counter), 32);
        assert_eq!(offset_of!(PowerTelemetry, gpu_voltage), 56);
        assert_eq!(offset_of!(PowerTelemetry, gpu_current_clock_frequency), 80);
        assert_eq!(offset_of!(PowerTelemetry, gpu_current_temperature), 104);
        assert_eq!(offset_of!(PowerTelemetry, fan_speed), 688);
        assert_eq!(offset_of!(PowerTelemetry, unused_tail), 808);
    }

    fn item(units: u32, data_type: u32, value: u64) -> TelemetryItem {
        TelemetryItem { b_supported: 1, units, data_type, value }
    }

    fn blank() -> PowerTelemetry {
        // SAFETY: the struct is plain integers; all-zero is a valid (nothing supported) value.
        unsafe { std::mem::zeroed() }
    }

    #[test]
    fn item_value_needs_support_units_and_numeric_type() {
        let mut i = item(UNITS_CELSIUS, TYPE_DOUBLE, 55.5f64.to_bits());
        assert_eq!(item_value(&i, UNITS_CELSIUS), Some(55.5));
        assert_eq!(item_value(&i, UNITS_VOLTS), None);
        i.b_supported = 0;
        assert_eq!(item_value(&i, UNITS_CELSIUS), None);
        assert_eq!(item_value(&item(UNITS_CELSIUS, 10, 0), UNITS_CELSIUS), None);
        assert_eq!(item_value(&item(UNITS_CELSIUS, TYPE_DOUBLE, f64::NAN.to_bits()), UNITS_CELSIUS), None);
        assert_eq!(item_value(&item(UNITS_RPM, TYPE_UINT32, 1200), UNITS_RPM), Some(1200.0));
        assert_eq!(item_value(&item(UNITS_RPM, TYPE_FLOAT, u64::from(900.5f32.to_bits())), UNITS_RPM), Some(900.5));
        assert_eq!(item_value(&item(UNITS_RPM, TYPE_INT32, u64::from((-5i32) as u32)), UNITS_RPM), Some(-5.0));
    }

    #[test]
    fn snapshot_converts_units() {
        let mut t = blank();
        t.time_stamp = item(UNITS_SECONDS, TYPE_DOUBLE, 1000.25f64.to_bits());
        t.gpu_energy_counter = item(UNITS_JOULES, TYPE_DOUBLE, 5000.0f64.to_bits());
        t.gpu_current_temperature = item(UNITS_CELSIUS, TYPE_DOUBLE, 61.0f64.to_bits());
        t.gpu_voltage = item(UNITS_VOLTS, TYPE_DOUBLE, 0.85f64.to_bits());
        t.fan_speed[0] = item(UNITS_RPM, TYPE_DOUBLE, 0f64.to_bits());
        let s = decode_snapshot(&t);
        assert_eq!(s.time_s, Some(1000.25));
        assert_eq!(s.energy_j, Some(5000.0));
        assert_eq!(s.temp_c, Some(61.0));
        assert_eq!(s.voltage_mv, Some(850));
        // A supported fan at 0 RPM is a real "stopped" reading.
        assert_eq!((s.fan_rpm, s.fan_pct), (Some(0), None));

        t.gpu_voltage = item(UNITS_MILLIVOLTS, TYPE_UINT32, 900);
        t.fan_speed[0] = item(UNITS_PERCENT, TYPE_DOUBLE, 40.0f64.to_bits());
        let s = decode_snapshot(&t);
        assert_eq!(s.voltage_mv, Some(900));
        assert_eq!((s.fan_rpm, s.fan_pct), (None, Some(40)));
    }

    #[test]
    fn unsupported_or_implausible_items_are_none() {
        let mut t = blank();
        t.gpu_current_temperature = item(UNITS_CELSIUS, TYPE_DOUBLE, 900.0f64.to_bits());
        t.gpu_voltage = item(UNITS_VOLTS, TYPE_DOUBLE, (-0.5f64).to_bits());
        assert_eq!(decode_snapshot(&t), Snapshot::default());
    }

    #[test]
    fn power_is_energy_over_time() {
        let a = Snapshot { time_s: Some(100.0), energy_j: Some(1000.0), ..Default::default() };
        let b = Snapshot { time_s: Some(100.5), energy_j: Some(1010.0), ..Default::default() };
        assert_eq!(power_between(&a, &b), Some(20.0));
        // Same timestamp (rate-limited call), counter reset and missing data give no power.
        assert_eq!(power_between(&a, &a), None);
        assert_eq!(power_between(&b, &a), None);
        let reset = Snapshot { time_s: Some(101.0), energy_j: Some(5.0), ..Default::default() };
        assert_eq!(power_between(&a, &reset), None);
        assert_eq!(power_between(&a, &Snapshot::default()), None);
        let huge = Snapshot { time_s: Some(100.5), energy_j: Some(1_000_000.0), ..Default::default() };
        assert_eq!(power_between(&a, &huge), None);
    }
}
