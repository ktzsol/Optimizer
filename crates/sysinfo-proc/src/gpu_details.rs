//! On-demand GPU sensor readings for the GPU detail view: per hardware adapter, the temperature, hot-spot, board
//! power, fan speed and core voltage that Windows (D3DKMT) and the vendor libraries of the installed display driver
//! (NVML, AMD ADL, Intel IGCL) report. Every value is `None` when its source doesn't report it; nothing here writes
//! to hardware. The vendor libraries are loaded at runtime from System32 only and nothing of them is bundled.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, PoisonError};

use core_types::GpuSensors;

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

fn read_nvidia(pci: Option<(u32, u32, u32)>) -> VendorValues {
    let Some(nvml) = pci.and_then(Nvml::open) else { return VendorValues::default() };
    VendorValues {
        temp_c: nvml.read_temperature(nvml::SENSOR_GPU).ok().and_then(plausible_c),
        hotspot_c: NVML_HOTSPOT_SENSOR.and_then(|s| nvml.read_temperature(s).ok()).and_then(plausible_c),
        power_w: nvml.read_watts().and_then(plausible_w),
        fan_rpm: nvml.read_fan_rpm().and_then(plausible_rpm),
        fan_pct: nvml.read_fan_pct().and_then(plausible_pct),
        voltage_mv: None,
    }
}

/// Vendor libraries opened on first use during one `gpu_details` call and shared by the GPUs of that vendor.
#[derive(Default)]
struct Libraries {
    adl: Option<Option<Adl>>,
    igcl: Option<Option<Igcl>>,
}

impl Libraries {
    fn read_amd(&mut self, pci: Option<(u32, u32, u32)>) -> VendorValues {
        let adl = self.adl.get_or_insert_with(Adl::open).as_ref();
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

    fn read_intel(&mut self, luid: i64, pci: Option<(u32, u32, u32)>) -> VendorValues {
        let Some(r) = self.igcl.get_or_insert_with(Igcl::open).as_ref().and_then(|i| i.read(luid, pci)) else {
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

fn read_gpu(gpu: &DxgiGpu, libs: &mut Libraries) -> GpuSensors {
    let mut out = identity(gpu);
    let kmt = KmtAdapter::open(gpu.luid, Vec::new());
    let pci = kmt.as_ref().and_then(KmtAdapter::pci_address);
    let raw = kmt.as_ref().and_then(KmtAdapter::detail_raw);
    drop(kmt);
    if let Some((bus, device, function)) = pci {
        out.pci_bus = Some(bus);
        out.pci_device = Some(device);
        out.pci_function = Some(function);
    }
    let vendor = match gpu.vendor_id {
        VENDOR_NVIDIA => read_nvidia(pci),
        VENDOR_AMD => libs.read_amd(pci),
        VENDOR_INTEL => libs.read_intel(gpu.luid, pci),
        _ => VendorValues::default(),
    };
    let m = merge(raw.as_ref().map(decode_kmt).unwrap_or_default(), vendor);
    out.temp_c = m.temp_c;
    out.hotspot_c = m.hotspot_c;
    out.power_w = m.power_w;
    out.fan_rpm = m.fan_rpm;
    out.fan_pct = m.fan_pct;
    out.voltage_mv = m.voltage_mv;
    out
}

/// One call at a time: ADL is documented as not thread-safe and IGCL keeps per-adapter history.
static CALL_LOCK: Mutex<()> = Mutex::new(());

/// Sensor readings of every hardware GPU in DXGI order. Never panics: a GPU whose read fails keeps its identity and
/// has `None` readings.
pub fn gpu_details() -> Vec<GpuSensors> {
    let _one_at_a_time = CALL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut libs = Libraries::default();
    dxgi_gpus()
        .iter()
        .map(|gpu| catch_unwind(AssertUnwindSafe(|| read_gpu(gpu, &mut libs))).unwrap_or_else(|_| identity(gpu)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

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
