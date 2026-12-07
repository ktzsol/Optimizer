//! GPU board power through NVML (nvml.dll from the NVIDIA driver, System32 only). Read-only; NVIDIA only.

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

pub(crate) struct Nvml {
    module: HMODULE,
    device: NvmlDevice,
    power_usage: PowerUsageFn,
    shutdown: ShutdownFn,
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
        Some(Self { module, device, power_usage, shutdown })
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
    fn watts_rules() {
        assert_eq!(watts_from_mw(250_500), Some(250.5));
        assert_eq!(watts_from_mw(0), Some(0.0));
        assert_eq!(watts_from_mw(3_000_000), None);
    }
}
