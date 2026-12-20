//! GPU board power, fan and temperature through NVML (nvml.dll from the NVIDIA driver, System32 only). Read-only;
//! NVIDIA only. The declarations are our own, written from NVIDIA's public NVML header (`nvml.h`, CUDA NVML
//! development package 13.5.79, mirrored at <https://github.com/NVIDIA/go-nvml/blob/main/gen/nvml/nvml.h>); no
//! NVIDIA header is part of this repository.

use std::ffi::{CString, c_char, c_void};

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{PCSTR, w};

type NvmlReturn = i32;
type NvmlDevice = *mut c_void;

type InitFn = unsafe extern "C" fn() -> NvmlReturn;
type HandleByPciFn = unsafe extern "C" fn(*const c_char, *mut NvmlDevice) -> NvmlReturn;
type PowerUsageFn = unsafe extern "C" fn(NvmlDevice, *mut u32) -> NvmlReturn;
type ShutdownFn = unsafe extern "C" fn() -> NvmlReturn;
/// `nvmlDeviceGetFanSpeed(device, unsigned int *speed)`: percent of the maximum fan speed (nvml.h line 6570).
type FanSpeedFn = unsafe extern "C" fn(NvmlDevice, *mut u32) -> NvmlReturn;
/// `nvmlDeviceGetFanSpeedRPM(device, nvmlFanSpeedInfo_t *)` (nvml.h line 6619; driver 565 and newer).
type FanSpeedRpmFn = unsafe extern "C" fn(NvmlDevice, *mut FanSpeedInfo) -> NvmlReturn;
/// `nvmlDeviceGetTemperature(device, nvmlTemperatureSensors_t, unsigned int *temp)` (nvml.h line 6711, deprecated
/// in NVML 13 but still exported).
type TemperatureFn = unsafe extern "C" fn(NvmlDevice, u32, *mut u32) -> NvmlReturn;
/// `nvmlDeviceGetTemperatureV(device, nvmlTemperature_t *)` (nvml.h line 6773).
type TemperatureVFn = unsafe extern "C" fn(NvmlDevice, *mut Temperature) -> NvmlReturn;

/// `nvmlFanSpeedInfo_v1_t` (nvml.h line 1427): version, fan index, speed in RPM.
#[repr(C)]
struct FanSpeedInfo {
    version: u32,
    fan: u32,
    speed: u32,
}
/// `nvmlTemperature_v1_t` (nvml.h line 6745): version, sensor type, temperature in degrees C.
#[repr(C)]
struct Temperature {
    version: u32,
    sensor_type: u32,
    temperature: i32,
}
const _: () = assert!(size_of::<FanSpeedInfo>() == 12);
const _: () = assert!(size_of::<Temperature>() == 12);

/// `NVML_STRUCT_VERSION(data, ver)` is `sizeof(nvml<data>_v<ver>_t) | (ver << 24)` (nvml.h line 141).
const fn struct_version(size: usize, ver: u32) -> u32 {
    size as u32 | (ver << 24)
}
/// `nvmlFanSpeedInfo_v1` = 12 | 1 << 24.
const FAN_SPEED_INFO_V1: u32 = struct_version(size_of::<FanSpeedInfo>(), 1);
/// `nvmlTemperature_v1` = 12 | 1 << 24.
const TEMPERATURE_V1: u32 = struct_version(size_of::<Temperature>(), 1);

/// `NVML_TEMPERATURE_GPU` (nvml.h line 1186): "Temperature sensor for the GPU die".
pub(crate) const SENSOR_GPU: u32 = 0;
/// `NVML_TEMPERATURE_GPU_MAX` (nvml.h line 1188): "Temperature from the hottest part of the GPU die"; reported as
/// the GPU hot-spot (`gpu_details::NVML_HOTSPOT_SENSOR`).
pub(crate) const SENSOR_GPU_MAX: u32 = 1;

pub(crate) struct Nvml {
    module: HMODULE,
    device: NvmlDevice,
    power_usage: PowerUsageFn,
    shutdown: ShutdownFn,
    // Newer exports: an older driver without them still gets power readings, these just stay None.
    fan_speed: Option<FanSpeedFn>,
    fan_speed_rpm: Option<FanSpeedRpmFn>,
    temperature: Option<TemperatureFn>,
    temperature_v: Option<TemperatureVFn>,
}

// SAFETY: NVML handles are thread-safe and the struct is only used from the sampler thread.
unsafe impl Send for Nvml {}

/// Pure: the two PCI bus-id spellings NVML may accept, tried in order.
fn bus_ids(bus: u32, device: u32, function: u32) -> [String; 2] {
    [format!("{bus:x}:{device:x}.{function:x}"), format!("0000:{bus:02x}:{device:02x}.{function:x}")]
}

/// Pure: milliwatts to watts; non-finite or outside 0..=2000 W → None.
fn watts_from_mw(mw: u32) -> Option<f32> {
    let w = mw as f32 / 1000.0;
    (w.is_finite() && (0.0..=2000.0).contains(&w)).then_some(w)
}

impl Nvml {
    /// Loads nvml.dll from System32 only, inits NVML and gets the device for the PCI address
    /// (`(bus, device, function)`). Any failure → None.
    pub(crate) fn open(addr: (u32, u32, u32)) -> Option<Self> {
        // SAFETY: loads a fixed DLL name from System32 only (no env-var or user-writable search path).
        let module = unsafe { LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        let result = Self::init(module, addr);
        if result.is_none() {
            // SAFETY: `module` was loaded above and nothing from it is used after this.
            let _ = unsafe { FreeLibrary(module) };
        }
        result
    }

    fn init(module: HMODULE, (bus, dev, func): (u32, u32, u32)) -> Option<Self> {
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                // SAFETY: the export has the prototype declared by `$ty` (NVML C API, nvml.h).
                let p = unsafe { GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr())) }?;
                // SAFETY: both are plain function pointers of equal size.
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p) }
            }};
        }
        let init: InitFn = sym!("nvmlInit_v2", InitFn);
        let by_pci: HandleByPciFn = sym!("nvmlDeviceGetHandleByPciBusId_v2", HandleByPciFn);
        let power_usage: PowerUsageFn = sym!("nvmlDeviceGetPowerUsage", PowerUsageFn);
        let shutdown: ShutdownFn = sym!("nvmlShutdown", ShutdownFn);
        macro_rules! opt_sym {
            ($name:literal, $ty:ty) => {{
                // SAFETY: the export has the prototype declared by `$ty` (NVML C API, nvml.h).
                unsafe { GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr())) }
                    // SAFETY: both are plain function pointers of equal size.
                    .map(|p| unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p) })
            }};
        }
        let fan_speed = opt_sym!("nvmlDeviceGetFanSpeed", FanSpeedFn);
        let fan_speed_rpm = opt_sym!("nvmlDeviceGetFanSpeedRPM", FanSpeedRpmFn);
        let temperature = opt_sym!("nvmlDeviceGetTemperature", TemperatureFn);
        let temperature_v = opt_sym!("nvmlDeviceGetTemperatureV", TemperatureVFn);

        // SAFETY: nvmlInit_v2 takes no arguments.
        if unsafe { init() } != 0 {
            return None;
        }
        let mut device: NvmlDevice = std::ptr::null_mut();
        for id in bus_ids(bus, dev, func) {
            let c = CString::new(id).ok()?;
            let mut h: NvmlDevice = std::ptr::null_mut();
            // SAFETY: `c` is a NUL-terminated string and `h` a valid out pointer.
            if unsafe { by_pci(c.as_ptr(), &mut h) } == 0 && !h.is_null() {
                device = h;
                break;
            }
        }
        if device.is_null() {
            // SAFETY: balances the successful nvmlInit_v2 above.
            let _ = unsafe { shutdown() };
            return None;
        }
        Some(Self { module, device, power_usage, shutdown, fan_speed, fan_speed_rpm, temperature, temperature_v })
    }

    /// nvmlDeviceGetPowerUsage (milliwatts) / 1000. Any non-zero nvmlReturn → None.
    pub(crate) fn read_watts(&self) -> Option<f32> {
        let mut mw = 0u32;
        // SAFETY: `device` is a valid handle from open() and `mw` a valid out pointer.
        if unsafe { (self.power_usage)(self.device, &mut mw) } != 0 {
            return None;
        }
        watts_from_mw(mw)
    }

    /// nvmlDeviceGetFanSpeed: percent of the maximum fan speed. None when not exported or the device has no fan.
    /// NVML says the value "may exceed 100%"; the caller's plausibility range then drops it.
    pub(crate) fn read_fan_pct(&self) -> Option<u32> {
        let f = self.fan_speed?;
        let mut pct = 0u32;
        // SAFETY: valid device handle and out pointer.
        (unsafe { f(self.device, &mut pct) } == 0).then_some(pct)
    }

    /// nvmlDeviceGetFanSpeedRPM for fan 0 (driver 565 and newer). None when not exported or not supported.
    pub(crate) fn read_fan_rpm(&self) -> Option<u32> {
        let f = self.fan_speed_rpm?;
        let mut info = FanSpeedInfo { version: FAN_SPEED_INFO_V1, fan: 0, speed: 0 };
        // SAFETY: valid device handle and a correctly versioned, correctly sized out struct.
        (unsafe { f(self.device, &mut info) } == 0).then_some(info.speed)
    }

    /// Temperature in degrees C for an NVML sensor (`SENSOR_GPU` / `SENSOR_GPU_MAX`): nvmlDeviceGetTemperatureV when
    /// exported, else nvmlDeviceGetTemperature. Err carries the non-zero nvmlReturn (or -1 when neither is exported).
    pub(crate) fn read_temperature(&self, sensor: u32) -> Result<f32, i32> {
        if let Some(f) = self.temperature_v {
            let mut t = Temperature { version: TEMPERATURE_V1, sensor_type: sensor, temperature: 0 };
            // SAFETY: valid device handle and a correctly versioned, correctly sized in/out struct.
            let rc = unsafe { f(self.device, &mut t) };
            return if rc == 0 { Ok(t.temperature as f32) } else { Err(rc) };
        }
        let f = self.temperature.ok_or(-1)?;
        let mut deg = 0u32;
        // SAFETY: valid device handle and out pointer.
        let rc = unsafe { f(self.device, sensor, &mut deg) };
        if rc == 0 { Ok(deg as f32) } else { Err(rc) }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: shuts down the session opened in open(), then unloads the module it came from.
        unsafe {
            let _ = (self.shutdown)();
            let _ = FreeLibrary(self.module);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_id_formats() {
        assert_eq!(bus_ids(1, 0, 0), ["1:0.0".to_owned(), "0000:01:00.0".to_owned()]);
        assert_eq!(bus_ids(0x2b, 0x1f, 3), ["2b:1f.3".to_owned(), "0000:2b:1f.3".to_owned()]);
    }

    /// Hardware probe: first NVIDIA DXGI adapter -> PCI address -> NVML power. Run with `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn probe_nvml_watts() {
        use crate::gpu_kmt::{KmtAdapter, dxgi_candidates};
        let cands = dxgi_candidates();
        let &(luid, _) = cands.iter().max_by_key(|(_, vram)| *vram).expect("no DXGI adapter");
        let kmt = KmtAdapter::open(luid, Vec::new()).expect("KmtAdapter::open failed");
        let addr = kmt.pci_address().expect("pci_address failed");
        println!("pci address (bus,dev,fn) = {addr:?}; ids tried = {:?}", bus_ids(addr.0, addr.1, addr.2));
        let nvml = Nvml::open(addr).expect("Nvml::open failed");
        println!("NVML watts = {:?}", nvml.read_watts());
    }

    #[test]
    fn struct_versions_match_nvml_macro() {
        // NVML_STRUCT_VERSION(FanSpeedInfo, 1) and (Temperature, 1): sizeof 12 | (1 << 24).
        assert_eq!(FAN_SPEED_INFO_V1, 0x0100_000C);
        assert_eq!(TEMPERATURE_V1, 0x0100_000C);
        assert_eq!(std::mem::offset_of!(FanSpeedInfo, fan), 4);
        assert_eq!(std::mem::offset_of!(FanSpeedInfo, speed), 8);
        assert_eq!(std::mem::offset_of!(Temperature, sensor_type), 4);
        assert_eq!(std::mem::offset_of!(Temperature, temperature), 8);
    }

    #[test]
    fn watts_rules() {
        assert_eq!(watts_from_mw(250_500), Some(250.5));
        assert_eq!(watts_from_mw(0), Some(0.0));
        assert_eq!(watts_from_mw(3_000_000), None);
    }
}
