//! AMD GPU sensors through the AMD Display Library (`atiadlxx.dll`, shipped with the AMD display driver and loaded
//! from System32 only). Read-only; AMD only; no AMD file is part of this repository.
//!
//! Every declaration below is our own, written from AMD's public, MIT-licensed display-library headers
//! (<https://github.com/GPUOpen-LibrariesAndSDKs/display-library>, commit 84c881c, "ADL 18.1 update"):
//! - `include/adl_sdk.h`: `ADL_MAIN_MALLOC_CALLBACK` is `void* (__stdcall *)(int)`.
//! - `include/adl_structures.h`: `AdapterInfo` (compiled sizeof 1572 on x64 with MSVC), `ADLSingleSensorData`
//!   `{int supported; int value}` (8), `ADLPMLogDataOutput` `{int size; ADLSingleSensorData sensors[256]}` (2052),
//!   `ADL_CONTEXT_HANDLE` is `void *`.
//! - `include/adl_defines.h`: `ADL_OK` 0, `ADL_MAX_PATH` 256, `ADL_MAX_ADAPTERS` 250, `ADL_PMLOG_MAX_SENSORS` 256 and
//!   the `ADL_PMLOG_SENSORS` ids used below.
//! - Prototypes: `Public-Documents/html/adl_8h.html` (`ADL2_Main_Control_Create/Destroy`),
//!   `adapter_8h.html` (`ADL2_Adapter_NumberOfAdapters_Get`, `ADL2_Adapter_AdapterInfo_Get`) and
//!   `group__OVERDRIVE8API.html` (`ADL2_New_QueryPMLogData_Get`).
//!
//! `ADL2_New_QueryPMLogData_Get` is deprecated since ADL 18.1 (replaced by the Overdrive8 shared-memory API); AMD
//! still exports it, and a missing export just leaves every AMD reading `None`. The public headers do not state the
//! units of the PMLog values; they are taken as degrees C, watts, millivolts, RPM and percent, and every value goes
//! through the plausibility ranges of `gpu_details` before it is reported.
//!
//! Memory contract: ADL calls our malloc callback only for buffers it returns to the caller ("ADL internally uses
//! this callback to allocate memory for the output parameters returned to the user and user is responsible to free
//! the memory"). The five functions used here fill buffers WE own (`AdapterInfo_Get`, `QueryPMLogData_Get`) or write
//! plain integers, so no pointer returned by ADL is ever kept. The callback is still a real allocator; it records
//! every block and `Adl::drop` frees whatever is left after `ADL2_Main_Control_Destroy`, so nothing leaks.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{PCSTR, w};

use crate::gpu_details::{ZeroedBuf, plausible_c, plausible_mv, plausible_pct, plausible_rpm, plausible_w};

const ADL_OK: i32 = 0;
const ADL_MAX_PATH: usize = 256;
/// `ADL_MAX_ADAPTERS`: upper bound for the adapter list we are willing to size a buffer for.
const ADL_MAX_ADAPTERS: usize = 250;
const PMLOG_MAX_SENSORS: usize = 256;

// `ADL_PMLOG_SENSORS` (adl_defines.h lines 2053-2131).
const PMLOG_TEMPERATURE_EDGE: usize = 8;
const PMLOG_FAN_RPM: usize = 14;
const PMLOG_FAN_PERCENTAGE: usize = 15;
const PMLOG_GFX_VOLTAGE: usize = 21;
const PMLOG_ASIC_POWER: usize = 23;
const PMLOG_TEMPERATURE_HOTSPOT: usize = 27;
const PMLOG_BOARD_POWER: usize = 73;

/// `AdapterInfo` of adl_structures.h on Windows (the `_WIN32` block included).
#[repr(C)]
pub(crate) struct AdapterInfo {
    i_size: i32,
    i_adapter_index: i32,
    str_udid: [u8; ADL_MAX_PATH],
    i_bus_number: i32,
    i_device_number: i32,
    i_function_number: i32,
    i_vendor_id: i32,
    str_adapter_name: [u8; ADL_MAX_PATH],
    str_display_name: [u8; ADL_MAX_PATH],
    i_present: i32,
    i_exist: i32,
    str_driver_path: [u8; ADL_MAX_PATH],
    str_driver_path_ext: [u8; ADL_MAX_PATH],
    str_pnp_string: [u8; ADL_MAX_PATH],
    i_os_display_index: i32,
}

/// `ADLSingleSensorData`.
#[repr(C)]
#[derive(Clone, Copy)]
struct SingleSensorData {
    supported: i32,
    value: i32,
}

/// `ADLPMLogDataOutput`.
#[repr(C)]
struct PmLogDataOutput {
    size: i32,
    sensors: [SingleSensorData; PMLOG_MAX_SENSORS],
}

// Sizes from the real headers compiled with MSVC (x64): AdapterInfo 1572, ADLSingleSensorData 8,
// ADLPMLogDataOutput 2052. All members are 4-byte aligned, so the sizes are the same on x86.
const ADAPTER_INFO_SIZE: usize = 1572;
const PMLOG_OUTPUT_SIZE: usize = 2052;
const _: () = assert!(size_of::<AdapterInfo>() == ADAPTER_INFO_SIZE);
const _: () = assert!(size_of::<SingleSensorData>() == 8);
const _: () = assert!(size_of::<PmLogDataOutput>() == PMLOG_OUTPUT_SIZE);

type MallocCallback = extern "system" fn(i32) -> *mut c_void;
type CreateFn = unsafe extern "C" fn(MallocCallback, i32, *mut *mut c_void) -> i32;
type DestroyFn = unsafe extern "C" fn(*mut c_void) -> i32;
type NumberOfAdaptersFn = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type AdapterInfoGetFn = unsafe extern "C" fn(*mut c_void, *mut AdapterInfo, i32) -> i32;
type QueryPmLogFn = unsafe extern "C" fn(*mut c_void, i32, *mut PmLogDataOutput) -> i32;

/// Blocks handed out by `adl_malloc`, freed by `release_callback_blocks`.
static CALLBACK_BLOCKS: Mutex<Vec<(usize, Layout)>> = Mutex::new(Vec::new());

/// The `ADL_MAIN_MALLOC_CALLBACK`: zeroed, 16-byte aligned; null for a non-positive size or on failure.
extern "system" fn adl_malloc(size: i32) -> *mut c_void {
    let Ok(bytes) = usize::try_from(size) else { return std::ptr::null_mut() };
    let Ok(layout) = Layout::from_size_align(bytes, 16) else { return std::ptr::null_mut() };
    if bytes == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: the layout has a non-zero size.
    let p = unsafe { alloc_zeroed(layout) };
    if !p.is_null() {
        CALLBACK_BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).push((p as usize, layout));
    }
    p.cast()
}

/// Frees every block `adl_malloc` still owns (the matching deallocator of the callback's allocator).
fn release_callback_blocks() {
    let blocks = std::mem::take(&mut *CALLBACK_BLOCKS.lock().unwrap_or_else(PoisonError::into_inner));
    for (p, layout) in blocks {
        // SAFETY: allocated by `adl_malloc` with exactly this layout and not freed before.
        unsafe { dealloc(p as *mut u8, layout) };
    }
}

/// What the PMLog sensors say, already range-checked.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct AmdReadings {
    pub(crate) temp_c: Option<f32>,
    pub(crate) hotspot_c: Option<f32>,
    pub(crate) power_w: Option<f32>,
    pub(crate) fan_rpm: Option<u32>,
    pub(crate) fan_pct: Option<u32>,
    pub(crate) voltage_mv: Option<u32>,
}

/// Pure: reads the PMLog sensor table `(supported, value)` per sensor id. A sensor counts only when `supported` is
/// non-zero (so a supported fan at 0 RPM is a real "stopped" reading). Power is board power (73) when supported,
/// otherwise ASIC power (23).
pub(crate) fn decode_pmlog(sensors: &[(i32, i32); PMLOG_MAX_SENSORS]) -> AmdReadings {
    let get = |id: usize| -> Option<i32> { sensors.get(id).filter(|(supported, _)| *supported != 0).map(|&(_, v)| v) };
    let power = get(PMLOG_BOARD_POWER).or_else(|| get(PMLOG_ASIC_POWER));
    let nonneg = |v: i32| u32::try_from(v).ok();
    AmdReadings {
        temp_c: get(PMLOG_TEMPERATURE_EDGE).and_then(|v| plausible_c(v as f32)),
        hotspot_c: get(PMLOG_TEMPERATURE_HOTSPOT).and_then(|v| plausible_c(v as f32)),
        power_w: power.and_then(|v| plausible_w(v as f32)),
        fan_rpm: get(PMLOG_FAN_RPM).and_then(nonneg).and_then(plausible_rpm),
        fan_pct: get(PMLOG_FAN_PERCENTAGE).and_then(nonneg).and_then(plausible_pct),
        voltage_mv: get(PMLOG_GFX_VOLTAGE).and_then(nonneg).and_then(plausible_mv),
    }
}

/// One ADL session: context created, adapter list read once.
pub(crate) struct Adl {
    ctx: *mut c_void,
    destroy: DestroyFn,
    query_pmlog: QueryPmLogFn,
    /// (ADL adapter index, bus, device, function) of every present AMD adapter.
    adapters: Vec<(i32, u32, u32, u32)>,
}

impl Adl {
    /// Loads atiadlxx.dll from System32, creates a context for the present adapters and lists them. Any failure
    /// (no AMD driver, missing export, ADL error) → None. The module stays loaded for the life of the process: AMD's
    /// own sample never unloads it either, and ADL may keep helper threads.
    pub(crate) fn open() -> Option<Self> {
        // SAFETY: loads a fixed DLL name from System32 only.
        let module = unsafe { LoadLibraryExW(w!("atiadlxx.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                // SAFETY: the export has the prototype declared by `$ty` (ADL public headers, see the module docs).
                let p = unsafe { GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr())) }?;
                // SAFETY: both are plain function pointers of equal size.
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p) }
            }};
        }
        Self::start(
            sym!("ADL2_Main_Control_Create", CreateFn),
            sym!("ADL2_Main_Control_Destroy", DestroyFn),
            sym!("ADL2_Adapter_NumberOfAdapters_Get", NumberOfAdaptersFn),
            sym!("ADL2_Adapter_AdapterInfo_Get", AdapterInfoGetFn),
            sym!("ADL2_New_QueryPMLogData_Get", QueryPmLogFn),
        )
    }

    fn start(
        create: CreateFn,
        destroy: DestroyFn,
        number_of_adapters: NumberOfAdaptersFn,
        adapter_info_get: AdapterInfoGetFn,
        query_pmlog: QueryPmLogFn,
    ) -> Option<Self> {
        let mut ctx: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid callback and out pointer; 1 = only adapters that are physically present and enabled.
        let rc = unsafe { create(adl_malloc, 1, &mut ctx) };
        if rc != ADL_OK || ctx.is_null() {
            release_callback_blocks();
            return None;
        }
        // From here on `Adl::drop` destroys the context.
        let mut adl = Self { ctx, destroy, query_pmlog, adapters: Vec::new() };
        let mut count = 0i32;
        // SAFETY: valid context and out pointer.
        if unsafe { number_of_adapters(ctx, &mut count) } != ADL_OK {
            return None;
        }
        let count = usize::try_from(count).ok().filter(|&c| c > 0)?.min(ADL_MAX_ADAPTERS);
        // Zeroed and twice the declared size: a layout mismatch then fails as an error instead of an overrun.
        let mut buf = ZeroedBuf::new(2 * count * ADAPTER_INFO_SIZE);
        let declared = i32::try_from(count * ADAPTER_INFO_SIZE).ok()?;
        // SAFETY: the buffer holds at least `declared` writable bytes and is 8-byte aligned.
        if unsafe { adapter_info_get(ctx, buf.as_mut_ptr::<AdapterInfo>(), declared) } != ADL_OK {
            return None;
        }
        // SAFETY: `count` entries lie inside the zero-initialised buffer; every bit pattern is a valid AdapterInfo.
        let infos = unsafe { std::slice::from_raw_parts(buf.as_ptr::<AdapterInfo>(), count) };
        adl.adapters = infos
            .iter()
            // No vendor filter: DXGI already established the vendor, and ADL spells it in decimal (1002) in its samples.
            .filter(|i| i.i_present != 0)
            .filter_map(|i| {
                Some((i.i_adapter_index, u32::try_from(i.i_bus_number).ok()?, u32::try_from(i.i_device_number).ok()?, u32::try_from(i.i_function_number).ok()?))
            })
            .collect();
        Some(adl)
    }

    /// PMLog readings of the first present adapter at the PCI address `(bus, device, function)`.
    pub(crate) fn read(&self, (bus, dev, func): (u32, u32, u32)) -> Option<AmdReadings> {
        let &(index, ..) = self.adapters.iter().find(|&&(_, b, d, f)| (b, d, f) == (bus, dev, func))?;
        let mut buf = ZeroedBuf::new(2 * PMLOG_OUTPUT_SIZE);
        // SAFETY: the buffer is zeroed, 8-byte aligned and at least as large as PmLogDataOutput.
        unsafe { (*buf.as_mut_ptr::<PmLogDataOutput>()).size = PMLOG_OUTPUT_SIZE as i32 };
        // SAFETY: valid context, and an output buffer of twice the declared structure size.
        if unsafe { (self.query_pmlog)(self.ctx, index, buf.as_mut_ptr::<PmLogDataOutput>()) } != ADL_OK {
            return None;
        }
        let mut table = [(0i32, 0i32); PMLOG_MAX_SENSORS];
        // SAFETY: the buffer holds a whole PmLogDataOutput; every bit pattern is valid for it.
        let out = unsafe { &*buf.as_ptr::<PmLogDataOutput>() };
        for (slot, s) in table.iter_mut().zip(out.sensors.iter()) {
            *slot = (s.supported, s.value);
        }
        Some(decode_pmlog(&table))
    }
}

impl Drop for Adl {
    fn drop(&mut self) {
        // SAFETY: destroys the context created in `start`.
        let _ = unsafe { (self.destroy)(self.ctx) };
        release_callback_blocks();
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    #[test]
    fn struct_layouts_match_the_public_headers() {
        // Offsets compiled from adl_structures.h with MSVC x64 (commit 84c881c).
        assert_eq!(offset_of!(AdapterInfo, i_size), 0);
        assert_eq!(offset_of!(AdapterInfo, i_adapter_index), 4);
        assert_eq!(offset_of!(AdapterInfo, str_udid), 8);
        assert_eq!(offset_of!(AdapterInfo, i_bus_number), 264);
        assert_eq!(offset_of!(AdapterInfo, i_device_number), 268);
        assert_eq!(offset_of!(AdapterInfo, i_function_number), 272);
        assert_eq!(offset_of!(AdapterInfo, i_vendor_id), 276);
        assert_eq!(offset_of!(AdapterInfo, str_adapter_name), 280);
        assert_eq!(offset_of!(AdapterInfo, str_display_name), 536);
        assert_eq!(offset_of!(AdapterInfo, i_present), 792);
        assert_eq!(offset_of!(AdapterInfo, i_exist), 796);
        assert_eq!(offset_of!(AdapterInfo, str_driver_path), 800);
        assert_eq!(offset_of!(AdapterInfo, str_driver_path_ext), 1056);
        assert_eq!(offset_of!(AdapterInfo, str_pnp_string), 1312);
        assert_eq!(offset_of!(AdapterInfo, i_os_display_index), 1568);
        assert_eq!(offset_of!(SingleSensorData, value), 4);
        assert_eq!(offset_of!(PmLogDataOutput, size), 0);
        assert_eq!(offset_of!(PmLogDataOutput, sensors), 4);
    }

    fn table(entries: &[(usize, i32, i32)]) -> [(i32, i32); PMLOG_MAX_SENSORS] {
        let mut t = [(0, 0); PMLOG_MAX_SENSORS];
        for &(id, supported, value) in entries {
            t[id] = (supported, value);
        }
        t
    }

    #[test]
    fn decodes_supported_sensors() {
        let r = decode_pmlog(&table(&[
            (PMLOG_TEMPERATURE_EDGE, 1, 54),
            (PMLOG_TEMPERATURE_HOTSPOT, 1, 71),
            (PMLOG_BOARD_POWER, 1, 212),
            (PMLOG_ASIC_POWER, 1, 180),
            (PMLOG_FAN_RPM, 1, 1450),
            (PMLOG_FAN_PERCENTAGE, 1, 38),
            (PMLOG_GFX_VOLTAGE, 1, 1075),
        ]));
        assert_eq!(
            r,
            AmdReadings {
                temp_c: Some(54.0),
                hotspot_c: Some(71.0),
                power_w: Some(212.0),
                fan_rpm: Some(1450),
                fan_pct: Some(38),
                voltage_mv: Some(1075),
            }
        );
    }

    #[test]
    fn unsupported_sensors_are_none_even_with_a_value() {
        let r = decode_pmlog(&table(&[(PMLOG_TEMPERATURE_EDGE, 0, 54), (PMLOG_FAN_RPM, 0, 900), (PMLOG_BOARD_POWER, 0, 90)]));
        assert_eq!(r, AmdReadings::default());
    }

    #[test]
    fn supported_fan_at_zero_is_a_reading() {
        let r = decode_pmlog(&table(&[(PMLOG_FAN_RPM, 1, 0), (PMLOG_FAN_PERCENTAGE, 1, 0)]));
        assert_eq!((r.fan_rpm, r.fan_pct), (Some(0), Some(0)));
    }

    #[test]
    fn power_falls_back_to_asic_power() {
        assert_eq!(decode_pmlog(&table(&[(PMLOG_ASIC_POWER, 1, 95)])).power_w, Some(95.0));
        // Board power wins whenever it is supported, and an unsupported board power never hides the ASIC figure.
        assert_eq!(decode_pmlog(&table(&[(PMLOG_BOARD_POWER, 1, 120), (PMLOG_ASIC_POWER, 1, 95)])).power_w, Some(120.0));
        assert_eq!(decode_pmlog(&table(&[(PMLOG_BOARD_POWER, 0, 120), (PMLOG_ASIC_POWER, 1, 95)])).power_w, Some(95.0));
    }

    #[test]
    fn implausible_values_are_none() {
        let r = decode_pmlog(&table(&[
            (PMLOG_TEMPERATURE_EDGE, 1, 400),
            (PMLOG_TEMPERATURE_HOTSPOT, 1, -5),
            (PMLOG_BOARD_POWER, 1, 5000),
            (PMLOG_FAN_RPM, 1, -1),
            (PMLOG_FAN_PERCENTAGE, 1, 250),
            (PMLOG_GFX_VOLTAGE, 1, 3),
        ]));
        assert_eq!(r, AmdReadings::default());
    }

    #[test]
    fn callback_allocates_zeroed_and_frees_everything() {
        assert!(adl_malloc(0).is_null());
        assert!(adl_malloc(-4).is_null());
        let p = adl_malloc(64).cast::<u8>();
        assert!(!p.is_null());
        // SAFETY: 64 zeroed bytes were just allocated.
        assert!(unsafe { std::slice::from_raw_parts(p, 64) }.iter().all(|&b| b == 0));
        release_callback_blocks();
        assert!(CALLBACK_BLOCKS.lock().unwrap_or_else(PoisonError::into_inner).is_empty());
    }
}
