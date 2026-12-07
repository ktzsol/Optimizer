//! CPU temperature and package power through the PawnIO driver. Read-only. AMD Zen: Tctl over SMN (AMDFamily17).
//! Intel: IA32_PACKAGE_THERM_STATUS MSR (IntelMSR).
use super::{cpuid, pawnio};

/// SMN address of THM_TCON_CUR_TMP.
const THM_TCON_CUR_TMP: i64 = 0x59800;
/// AMD RAPL power unit MSR (energy status unit in bits 12:8).
const AMD_MSR_RAPL_POWER_UNIT: i64 = 0xC001_0299;
/// AMD RAPL package energy status MSR (32-bit running counter).
const AMD_MSR_PKG_ENERGY_STAT: i64 = 0xC001_029B;
/// IA32_TEMPERATURE_TARGET (TjMax in bits 23:16).
const INTEL_MSR_TEMPERATURE_TARGET: i64 = 0x1A2;
/// IA32_PACKAGE_THERM_STATUS (digital readout bits 22:16; no Reading Valid bit, unlike per-core IA32_THERM_STATUS).
const INTEL_MSR_PACKAGE_THERM_STATUS: i64 = 0x1B1;
/// Intel RAPL power unit MSR (energy status unit in bits 12:8).
const INTEL_MSR_RAPL_POWER_UNIT: i64 = 0x606;
/// Intel RAPL package energy status MSR (32-bit running counter).
const INTEL_MSR_PKG_ENERGY_STATUS: i64 = 0x611;

/// Pure. Tctl in °C from the raw THM_TCON_CUR_TMP register, as Linux k10temp does.
pub(crate) fn tctl_from_raw(raw: u32) -> f32 {
    let mut t = (raw >> 21) as f32 * 0.125;
    if (raw & 0x8_0000) != 0 || (raw & 0x3_0000) == 0x3_0000 {
        t -= 49.0;
    }
    t
}

/// Pure. k10temp's tctl_offset_table, matched by brand substring.
pub(crate) fn tctl_offset(brand: &str) -> f32 {
    const TABLE: [(&str, f32); 6] = [
        ("AMD Ryzen 5 1600X", 20.0),
        ("AMD Ryzen 7 1700X", 20.0),
        ("AMD Ryzen 7 1800X", 20.0),
        ("AMD Ryzen 7 2700X", 10.0),
        ("AMD Ryzen Threadripper 19", 27.0),
        ("AMD Ryzen Threadripper 29", 27.0),
    ];
    TABLE.iter().find(|(p, _)| brand.contains(p)).map_or(0.0, |(_, o)| *o)
}

/// Pure. None for a zero register (short reads are padded with 0) or an implausible value.
pub(crate) fn temp_from_raw(raw: u32, offset: f32) -> Option<f32> {
    if raw == 0 {
        return None;
    }
    let t = tctl_from_raw(raw) - offset;
    (0.0..=125.0).contains(&t).then_some(t)
}

/// Pure. Intel package temp from IA32_PACKAGE_THERM_STATUS (no Reading Valid bit, unlike per-core
/// IA32_THERM_STATUS): None for a zero register (short reads are padded with 0); t = tjmax - bits 22:16;
/// None outside 0..=125.
pub(crate) fn intel_temp_from_raw(raw: u64, tjmax: f32) -> Option<f32> {
    if raw == 0 {
        return None;
    }
    let t = tjmax - ((raw >> 16) & 0x7F) as f32;
    (0.0..=125.0).contains(&t).then_some(t)
}

/// Pure. TjMax from IA32_TEMPERATURE_TARGET bits 23:16; 100.0 when the field is 0 or outside 50..=150.
pub(crate) fn intel_tjmax(raw: u64) -> f32 {
    let v = ((raw >> 16) & 0xFF) as f32;
    if (50.0..=150.0).contains(&v) { v } else { 100.0 }
}

#[derive(Debug, PartialEq, Eq)]
enum Vendor {
    Amd,
    Intel,
}

/// Pure. AMD Zen (family 0x17/0x19/0x1A) or Intel family 6.
fn vendor_backend(vendor: Option<&str>, family: Option<u32>) -> Option<Vendor> {
    match (vendor, family) {
        (Some("AMD"), Some(0x17 | 0x19 | 0x1A)) => Some(Vendor::Amd),
        (Some("Intel"), Some(6)) => Some(Vendor::Intel),
        _ => None,
    }
}

enum Backend {
    Amd { offset: f32 },
    Intel { tjmax: f32 },
}

/// Pure: watts from two raw 32-bit RAPL energy readings. `esu` = energy status unit bits (J per LSB = 2^-esu).
/// None when dt_s < 0.05, esu > 31, delta == 0, or the result is not finite or is outside 0..=1000 W. Handles one 32-bit wrap via wrapping_sub.
pub fn watts_from_energy(prev: u32, cur: u32, esu: u32, dt_s: f64) -> Option<f32> {
    if dt_s < 0.05 || esu > 31 {
        return None;
    }
    let delta = cur.wrapping_sub(prev);
    if delta == 0 {
        return None;
    }
    let watts = f64::from(delta) / f64::from(1u32 << esu) / dt_s;
    (watts.is_finite() && (0.0..=1000.0).contains(&watts)).then_some(watts as f32)
}

/// Owns an open PawnIO handle with the vendor's module loaded. NOT Send (HANDLE): create it on the thread that uses it.
pub struct CpuTempReader {
    io: pawnio::PawnIo,
    backend: Backend,
    /// RAPL package energy status MSR for this vendor.
    energy_msr: i64,
    /// RAPL energy status unit bits; None when the unit MSR couldn't be read (temperature still works).
    esu: Option<u32>,
    last_energy: std::cell::Cell<Option<(u32, std::time::Instant)>>,
}

/// RAPL energy status unit (bits 12:8) from a power-unit MSR; None when the read fails.
fn read_esu(io: &pawnio::PawnIo, msr: i64) -> Option<u32> {
    io.execute("ioctl_read_msr", &[msr], 1)
        .ok()
        .and_then(|v| v.first().copied())
        .map(|v| ((v >> 8) & 0x1F) as u32)
}

impl CpuTempReader {
    /// True on an AMD Zen CPU (family 0x17/0x19/0x1A) or an Intel family 6 CPU. CPUID only, no driver access.
    #[must_use]
    pub fn supported() -> bool {
        let id = cpuid::read();
        vendor_backend(id.vendor.as_deref(), id.family).is_some()
    }

    /// None unless the CPU is supported, PawnIO opens, and the module loads.
    pub fn open() -> Option<Self> {
        let id = cpuid::read();
        let vendor = vendor_backend(id.vendor.as_deref(), id.family)?;
        match vendor {
            Vendor::Amd => {
                let offset = tctl_offset(id.brand.as_deref().unwrap_or(""));
                let io = pawnio::PawnIo::open().ok()?;
                {
                    let _pci = pawnio::lock_pci(500)?;
                    if let Err(e) = io.load(pawnio::AMD_FAMILY17) {
                        eprintln!("cpu temperature: could not load the AMD module (code {:?})", e.code);
                        return None;
                    }
                }
                let esu = read_esu(&io, AMD_MSR_RAPL_POWER_UNIT);
                Some(Self {
                    io,
                    backend: Backend::Amd { offset },
                    energy_msr: AMD_MSR_PKG_ENERGY_STAT,
                    esu,
                    last_energy: std::cell::Cell::new(None),
                })
            }
            Vendor::Intel => {
                let io = pawnio::PawnIo::open().ok()?;
                if let Err(e) = io.load(pawnio::INTEL_MSR) {
                    eprintln!("cpu temperature: could not load the Intel MSR module (code {:?})", e.code);
                    return None;
                }
                let target = io
                    .execute("ioctl_read_msr", &[INTEL_MSR_TEMPERATURE_TARGET], 1)
                    .ok()
                    .and_then(|v| v.first().copied())
                    .unwrap_or(0) as u64;
                let esu = read_esu(&io, INTEL_MSR_RAPL_POWER_UNIT);
                Some(Self {
                    io,
                    backend: Backend::Intel { tjmax: intel_tjmax(target) },
                    energy_msr: INTEL_MSR_PKG_ENERGY_STATUS,
                    esu,
                    last_energy: std::cell::Cell::new(None),
                })
            }
        }
    }

    /// One register read of the package temperature; None when unavailable or implausible.
    /// AMD: SMN Tctl under the PCI lock. Intel: package thermal status MSR (no lock).
    pub fn read_c(&self) -> Option<f32> {
        match self.backend {
            Backend::Amd { offset } => {
                let _pci = pawnio::lock_pci(50)?;
                let raw = self.io.execute("ioctl_read_smn", &[THM_TCON_CUR_TMP], 1).ok()?.first().copied()? as u32;
                temp_from_raw(raw, offset)
            }
            Backend::Intel { tjmax } => {
                let raw = self.io.execute("ioctl_read_msr", &[INTEL_MSR_PACKAGE_THERM_STATUS], 1).ok()?.first().copied()? as u64;
                intel_temp_from_raw(raw, tjmax)
            }
        }
    }

    /// CPU package power in watts from the RAPL energy counter delta since the previous call; None on
    /// the first call, when the unit is unknown, or when the reading is implausible. MSR read only.
    pub fn read_pkg_watts(&self) -> Option<f32> {
        let esu = self.esu?;
        let raw = self.io.execute("ioctl_read_msr", &[self.energy_msr], 1).ok()?.first().copied()? as u32;
        let now = std::time::Instant::now();
        let prev = self.last_energy.replace(Some((raw, now)));
        let (prev_raw, prev_at) = prev?;
        watts_from_energy(prev_raw, raw, esu, now.duration_since(prev_at).as_secs_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tctl_decoding() {
        let base = 436u32 << 21;
        assert_eq!(tctl_from_raw(base), 54.5);
        assert_eq!(tctl_from_raw(base | 0x8_0000), 5.5);
        assert_eq!(tctl_from_raw(base | 0x3_0000), 5.5);
        assert_eq!(tctl_from_raw(base | 0x1_0000), 54.5);
    }

    #[test]
    fn offsets() {
        assert_eq!(tctl_offset("AMD Ryzen 7 1800X Eight-Core Processor"), 20.0);
        assert_eq!(tctl_offset("AMD Ryzen 9 9950X3D 16-Core Processor"), 0.0);
        assert_eq!(tctl_offset("AMD Ryzen Threadripper 1950X 16-Core Processor"), 27.0);
    }

    #[test]
    fn energy_watts() {
        assert_eq!(watts_from_energy(0, 65536 * 50, 16, 1.0), Some(50.0));
        // Wrap: 0xFFFF_FF00 -> 0x100 is 0x200 LSB; esu 9 (1/512 J) over 1 s = 1 W.
        assert_eq!(watts_from_energy(0xFFFF_FF00, 0x0000_0100, 9, 1.0), Some(1.0));
        assert_eq!(watts_from_energy(0, 65536, 16, 0.0), None);
        assert_eq!(watts_from_energy(5, 5, 16, 1.0), None);
        assert_eq!(watts_from_energy(0, 65536 * 2000, 16, 1.0), None);
        assert_eq!(watts_from_energy(0, 100, 32, 1.0), None);
    }

    #[test]
    fn raw_rules() {
        assert_eq!(temp_from_raw(0, 0.0), None);
        assert_eq!(temp_from_raw(436 << 21, 0.0), Some(54.5));
        assert_eq!(temp_from_raw(436 << 21, 20.0), Some(34.5));
        assert_eq!(temp_from_raw(u32::MAX, 0.0), None);
    }

    #[test]
    fn intel_temp_decoding() {
        assert_eq!(intel_temp_from_raw(0x8000_0000 | (40 << 16), 100.0), Some(60.0));
        assert_eq!(intel_temp_from_raw(40 << 16, 100.0), Some(60.0));
        assert_eq!(intel_temp_from_raw(0, 100.0), None);
        assert_eq!(intel_temp_from_raw(0x8000_0000, 100.0), Some(100.0));
        assert_eq!(intel_temp_from_raw(0x8000_0000 | (0x7F << 16), 100.0), None);
    }

    #[test]
    fn intel_tjmax_decoding() {
        assert_eq!(intel_tjmax(100 << 16), 100.0);
        assert_eq!(intel_tjmax((95 << 16) | 0x0A00_0000), 95.0);
        assert_eq!(intel_tjmax(0), 100.0);
    }

    #[test]
    fn vendor_selection() {
        assert_eq!(vendor_backend(Some("AMD"), Some(0x19)), Some(Vendor::Amd));
        assert_eq!(vendor_backend(Some("AMD"), Some(0x15)), None);
        assert_eq!(vendor_backend(Some("Intel"), Some(6)), Some(Vendor::Intel));
        assert_eq!(vendor_backend(Some("Intel"), Some(0x0F)), None);
        assert_eq!(vendor_backend(None, None), None);
    }

    /// Hardware probe (needs admin + PawnIO): prints package watts. Run with `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn probe_rapl_watts() {
        let r = CpuTempReader::open().expect("CpuTempReader::open failed (admin/PawnIO/supported CPU?)");
        println!("esu = {:?}, temp = {:?}", r.esu, r.read_c());
        let first = r.read_pkg_watts();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let second = r.read_pkg_watts();
        println!("RAPL first = {first:?}, second = {second:?} W");
    }
}
