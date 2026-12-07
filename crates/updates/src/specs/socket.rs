//! CPU socket name: keeps a real SMBIOS value, replaces firmware placeholders ("CPUSocket", "U3E1") with
//! a desktop socket derived from the CPUID family/model (display values), or nothing.

/// Pure. True when the SMBIOS socket string is a firmware placeholder rather than a real socket name.
pub(crate) fn is_generic(raw: &str) -> bool {
    let norm: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    const PLACEHOLDERS: [&str; 14] = [
        "cpusocket",
        "socket0",
        "socket1",
        "cpu0",
        "cpu1",
        "cpu",
        "socket",
        "u3e1",
        "tobefilledbyo.e.m.",
        "defaultstring",
        "notspecified",
        "unknown",
        "none",
        "other",
    ];
    norm.is_empty() || PLACEHOLDERS.contains(&norm.as_str()) || !norm.chars().any(|c| c.is_ascii_digit())
}

/// Pure. True when the brand string names a mobile part (model-number suffix starting with H, U or P).
pub(crate) fn is_mobile_brand(brand: &str) -> bool {
    brand.split_whitespace().any(|tok| {
        let up = tok.to_ascii_uppercase();
        let bytes = up.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i - start >= 3 {
                    return matches!(bytes.get(i), Some(b'H' | b'U' | b'P'));
                }
            } else {
                i += 1;
            }
        }
        false
    })
}

/// Pure. Desktop socket for a CPUID model; None for unknown models or a mobile brand
/// (HX laptop parts share CPUID models with desktop dies).
pub(crate) fn from_cpuid(vendor: &str, family: u32, model: u32, brand: &str) -> Option<&'static str> {
    if is_mobile_brand(brand) {
        return None;
    }
    match (vendor, family, model) {
        // Alder Lake-S, Raptor Lake-S, Raptor Lake-S refresh / ADL-S variant.
        ("Intel", 6, 0x97 | 0xB7 | 0xBF) => Some("LGA1700"),
        // Rocket Lake-S.
        ("Intel", 6, 0xA7) => Some("LGA1200"),
        // Arrow Lake-S.
        ("Intel", 6, 0xC6) => Some("LGA1851"),
        // Matisse, Vermeer.
        ("AMD", 0x17, 0x71) | ("AMD", 0x19, 0x21) => Some("AM4"),
        // Raphael, Granite Ridge.
        ("AMD", 0x19, 0x61) | ("AMD", 0x1A, 0x44) => Some("AM5"),
        _ => None,
    }
}

/// Pure. Keeps a real SMBIOS value (trimmed); replaces a missing/generic one with from_cpuid; else None.
pub(crate) fn resolve(
    raw: Option<String>,
    vendor: Option<&str>,
    family: Option<u32>,
    model: Option<u32>,
    brand: Option<&str>,
) -> Option<String> {
    if let Some(r) = raw.as_deref()
        && !is_generic(r)
    {
        return Some(r.trim().to_owned());
    }
    from_cpuid(vendor?, family?, model?, brand.unwrap_or("")).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADL: &str = "12th Gen Intel(R) Core(TM) i5-12600KF";

    #[test]
    fn generic_detection() {
        for s in ["CPUSocket", "  cpusocket ", "SOCKET 0", "U3E1", "To Be Filled By O.E.M.", "Default string", ""] {
            assert!(is_generic(s), "{s:?}");
        }
        for s in ["AM5", "AM4", "LGA1700", "FCLGA1700", "BGA1744", "Socket AM4", "sTRX4"] {
            assert!(!is_generic(s), "{s:?}");
        }
    }

    #[test]
    fn mobile_brands() {
        for b in [
            "13th Gen Intel(R) Core(TM) i9-13980HX",
            "AMD Ryzen 9 7945HX",
            "AMD Ryzen 9 7945HX3D",
            "Intel(R) Core(TM) Ultra 9 275HX",
            "12th Gen Intel(R) Core(TM) i7-12700H",
        ] {
            assert!(is_mobile_brand(b), "{b}");
        }
        for b in [
            ADL,
            "AMD Ryzen 9 9950X3D 16-Core Processor",
            "Intel(R) Core(TM) Ultra 9 285K",
            "AMD Ryzen 7 5800X 8-Core Processor",
            "Intel(R) Core(TM) i9-14900T",
            "Intel(R) Core(TM) i7-11700 @ 2.50GHz",
            "13th Gen Intel(R) Core(TM) i9-13900K",
            "11th Gen Intel(R) Core(TM) i7-11700K @ 3.60GHz",
        ] {
            assert!(!is_mobile_brand(b), "{b}");
        }
    }

    #[test]
    fn resolving() {
        let r = |raw: Option<&str>, v, f, m, b| resolve(raw.map(str::to_owned), v, f, m, b);
        assert_eq!(r(Some("CPUSocket"), Some("Intel"), Some(6), Some(0x97), Some(ADL)).as_deref(), Some("LGA1700"));
        assert_eq!(r(Some("AM5"), Some("AMD"), Some(0x19), Some(0x61), Some("x")).as_deref(), Some("AM5"));
        assert_eq!(r(Some(" LGA1700 "), Some("Intel"), Some(6), Some(0x97), Some(ADL)).as_deref(), Some("LGA1700"));
        assert_eq!(r(None, Some("Intel"), Some(6), Some(0x97), Some(ADL)).as_deref(), Some("LGA1700"));
        assert_eq!(r(Some("CPUSocket"), Some("Intel"), Some(6), Some(0x9A), Some("x")), None);
        assert_eq!(r(Some("CPUSocket"), None, None, None, None), None);
        assert_eq!(
            r(Some("U3E1"), Some("Intel"), Some(6), Some(0xB7), Some("13th Gen Intel(R) Core(TM) i9-13980HX")),
            None
        );
        assert_eq!(r(Some("U3E1"), Some("AMD"), Some(0x19), Some(0x61), Some("AMD Ryzen 9 7945HX")), None);
    }
}
