//! CPUID decoding (user mode). The pure decoders are separate so they test without hardware.
use super::bit;

/// Raw CPUID facts; `None`/empty on targets without CPUID.
#[derive(Debug, Default)]
pub(crate) struct CpuidInfo {
    pub vendor: Option<String>,
    pub brand: Option<String>,
    pub family: Option<u32>,
    pub model: Option<u32>,
    pub stepping: Option<u32>,
    pub ext_family: Option<u32>,
    pub ext_model: Option<u32>,
    pub instructions: Vec<String>,
}

/// `(display family, display model, stepping, ext family, ext model)` from leaf 1 EAX.
pub(crate) fn decode_signature(eax: u32) -> (u32, u32, u32, u32, u32) {
    let stepping = eax & 0xF;
    let model = (eax >> 4) & 0xF;
    let family = (eax >> 8) & 0xF;
    let ext_model = (eax >> 16) & 0xF;
    let ext_family = (eax >> 20) & 0xFF;
    let disp_family = if family == 0xF { family + ext_family } else { family };
    let disp_model = if family == 6 || family == 0xF { (ext_model << 4) | model } else { model };
    (disp_family, disp_model, stepping, ext_family, ext_model)
}

pub(crate) fn map_vendor(raw: &str) -> String {
    match raw {
        "AuthenticAMD" => "AMD".to_owned(),
        "GenuineIntel" => "Intel".to_owned(),
        other => other.to_owned(),
    }
}

/// Trims and collapses runs of whitespace.
pub(crate) fn clean_brand(raw: &str) -> String {
    raw.trim_matches(|c: char| c == '\0' || c.is_whitespace()).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn instruction_sets(l1_ecx: u32, l1_edx: u32, l7_ebx: u32, l7s1_eax: u32, e1_ecx: u32, e1_edx: u32) -> Vec<String> {
    let table: [(&str, bool); 23] = [
        ("MMX", bit(l1_edx, 23)),
        ("SSE", bit(l1_edx, 25)),
        ("SSE2", bit(l1_edx, 26)),
        ("SSE3", bit(l1_ecx, 0)),
        ("SSSE3", bit(l1_ecx, 9)),
        ("SSE4.1", bit(l1_ecx, 19)),
        ("SSE4.2", bit(l1_ecx, 20)),
        ("SSE4A", bit(e1_ecx, 6)),
        ("x86-64", bit(e1_edx, 29)),
        ("VT-x", bit(l1_ecx, 5)),
        ("AMD-V", bit(e1_ecx, 2)),
        ("AES", bit(l1_ecx, 25)),
        ("AVX", bit(l1_ecx, 28)),
        ("AVX2", bit(l7_ebx, 5)),
        ("AVX-512F", bit(l7_ebx, 16)),
        ("AVX-VNNI", bit(l7s1_eax, 4)),
        ("FMA3", bit(l1_ecx, 12)),
        ("F16C", bit(l1_ecx, 29)),
        ("BMI1", bit(l7_ebx, 3)),
        ("BMI2", bit(l7_ebx, 8)),
        ("ADX", bit(l7_ebx, 19)),
        ("SHA", bit(l7_ebx, 29)),
        ("POPCNT", bit(l1_ecx, 23)),
    ];
    table.iter().filter(|(_, on)| *on).map(|(n, _)| (*n).to_owned()).collect()
}

#[cfg(target_arch = "x86_64")]
pub(crate) fn read() -> CpuidInfo {
    use core::arch::x86_64::{__cpuid, __cpuid_count};

    // CPUID is architecturally available on every x86_64 CPU.
    let l0 = __cpuid(0);
    let max_basic = l0.eax;
    let mut raw = Vec::with_capacity(12);
    for r in [l0.ebx, l0.edx, l0.ecx] {
        raw.extend_from_slice(&r.to_le_bytes());
    }
    let vendor = String::from_utf8_lossy(&raw).trim_matches('\0').to_owned();

    let mut info = CpuidInfo { vendor: (!vendor.is_empty()).then(|| map_vendor(&vendor)), ..CpuidInfo::default() };
    if max_basic < 1 {
        return info;
    }
    let l1 = __cpuid(1);
    let (f, m, s, ef, em) = decode_signature(l1.eax);
    info.family = Some(f);
    info.model = Some(m);
    info.stepping = Some(s);
    info.ext_family = Some(ef);
    info.ext_model = Some(em);

    let (l7_ebx, l7s1_eax) = if max_basic >= 7 {
        let s0 = __cpuid_count(7, 0);
        let s1 = if s0.eax >= 1 { __cpuid_count(7, 1).eax } else { 0 };
        (s0.ebx, s1)
    } else {
        (0, 0)
    };

    let max_ext = __cpuid(0x8000_0000).eax;
    let (e1_ecx, e1_edx) = if max_ext >= 0x8000_0001 {
        let e1 = __cpuid(0x8000_0001);
        (e1.ecx, e1.edx)
    } else {
        (0, 0)
    };
    if max_ext >= 0x8000_0004 {
        let mut bytes = Vec::with_capacity(48);
        for leaf in 0x8000_0002..=0x8000_0004u32 {
            let r = __cpuid(leaf);
            for v in [r.eax, r.ebx, r.ecx, r.edx] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        let brand = clean_brand(&String::from_utf8_lossy(&bytes));
        info.brand = (!brand.is_empty()).then_some(brand);
    }
    info.instructions = instruction_sets(l1.ecx, l1.edx, l7_ebx, l7s1_eax, e1_ecx, e1_edx);
    info
}

#[cfg(not(target_arch = "x86_64"))]
pub(crate) fn read() -> CpuidInfo {
    CpuidInfo::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_raphael() {
        assert_eq!(decode_signature(0x00A6_0F12), (0x19, 0x61, 2, 0xA, 6));
    }

    #[test]
    fn signature_intel_family6() {
        let (f, m, s, _, _) = decode_signature(0x000B_0671);
        assert_eq!((f, m, s), (6, 0xB7, 1));
    }

    #[test]
    fn vendor_and_brand() {
        assert_eq!(map_vendor("AuthenticAMD"), "AMD");
        assert_eq!(map_vendor("GenuineIntel"), "Intel");
        assert_eq!(map_vendor("VIA VIA VIA "), "VIA VIA VIA ");
        assert_eq!(clean_brand("  AMD  Ryzen 7   7800X3D \0\0"), "AMD Ryzen 7 7800X3D");
    }

    #[test]
    fn instruction_bits() {
        assert!(instruction_sets(0, 0, 0, 0, 0, 0).is_empty());
        let v = instruction_sets(1 | (1 << 28), 1 << 26, 1 << 5, 0, 1 << 6, 1 << 29);
        assert_eq!(v, ["SSE2", "SSE3", "SSE4A", "x86-64", "AVX", "AVX2"]);
        let v = instruction_sets(1 << 5, 0, 0, 1 << 4, 1 << 2, 0);
        assert_eq!(v, ["VT-x", "AMD-V", "AVX-VNNI"]);
        let v = instruction_sets(1 << 23, 1 << 23, (1 << 3) | (1 << 8) | (1 << 19) | (1 << 29) | (1 << 16), 0, 0, 0);
        assert_eq!(v, ["MMX", "AVX-512F", "BMI1", "BMI2", "ADX", "SHA", "POPCNT"]);
    }
}
