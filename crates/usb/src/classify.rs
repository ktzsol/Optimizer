//! Classifies a USB host controller as CPU-direct, chipset, add-on or virtual from its PCI id and
//! the PCI ids of its parent bridges. Pure logic, no Win32.
//!
//! Source: device names from the pci.ids database (fetched 2026-11-11). Rule: ids not listed stay
//! Unknown; nothing is guessed. To support a new controller add its id to the matching table.

use core_types::UsbAttachment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PciId {
    pub vendor: u16,
    pub device: u16,
}

pub(crate) struct Classified {
    pub attachment: UsbAttachment,
    pub note: Option<String>,
}

/// Groups of device ids sharing one note.
type Table = &'static [(&'static [u16], &'static str)];

const VMWARE: u16 = 0x15AD;
const QEMU: u16 = 0x1B36;
const AMD: u16 = 0x1022;
const INTEL: u16 = 0x8086;

const VIRTUAL: &[(u16, u16, &str)] = &[
    (VMWARE, 0x0774, "VMware virtual controller"),
    (VMWARE, 0x0779, "VMware virtual controller"),
    (QEMU, 0x000D, "QEMU virtual controller"),
];

const AMD_CHIPSET: Table = &[
    (&[0x43B9], "AMD X370 chipset"),
    (&[0x43BA], "AMD X399 chipset"),
    (&[0x43BB], "AMD 300 Series chipset"),
    (&[0x43BC], "AMD A320 chipset"),
    (&[0x43D5], "AMD 400 Series chipset"),
    (&[0x43EE], "AMD 500 Series chipset"),
    (&[0x43EC], "AMD A520 chipset"),
    (&[0x43F7], "AMD 600 Series chipset"),
    (&[0x43FC, 0x43FD], "AMD 800 Series chipset"),
];
const AMD_CPU: Table = &[
    (&[0x145C, 0x145F, 0x15E0, 0x15E1, 0x1639, 0x15B6, 0x15B7, 0x15B8, 0x15BB], "Built into the AMD processor"),
    (&[0x161A, 0x161B, 0x161C, 0x161D, 0x161E, 0x15D6, 0x15D7], "Built into the AMD processor (USB4)"),
];
const AMD_AMBIGUOUS: u16 = 0x149C;

const INTEL_CHIPSET: Table = &[
    (&[0x1E31], "Intel 7 Series chipset"),
    (&[0x8C31], "Intel 8 Series chipset"),
    (&[0x8CB1], "Intel 9 Series chipset"),
    (&[0x8D31], "Intel X99/C610 chipset"),
    (&[0xA12F], "Intel 100 Series chipset"),
    (&[0xA1AF, 0xA22F], "Intel C620 chipset"),
    (&[0xA2AF], "Intel 200 Series chipset"),
    (&[0xA36D], "Intel 300 Series chipset"),
    (&[0xA3AF, 0x06ED], "Intel 400 Series chipset"),
    (&[0x43ED], "Intel 500 Series chipset"),
    (&[0x7AE0], "Intel 600 Series chipset"),
    (&[0x7A60], "Intel 700 Series chipset"),
    (&[0x7F6E], "Intel 800 Series chipset"),
    (&[0x6E6E], "Intel chipset"),
    (
        &[0x9C31, 0x9CB1, 0x9D2F, 0x9DED, 0x02ED, 0xA0ED, 0x34ED, 0x4DED, 0x51ED, 0x54ED],
        "Intel chipset (on the processor package)",
    ),
    (
        &[0x1C26, 0x1C2D, 0x1E26, 0x1E2D, 0x8C26, 0x8C2D, 0x8CA6, 0x8CAD, 0x9C26, 0x3B34, 0x3B3C, 0x8D26, 0x8D2D],
        "Intel chipset (USB 2.0 controller)",
    ),
];
const INTEL_CPU: Table = &[
    (
        &[0x7E7D, 0x7EC0, 0x777D, 0xA87D, 0xD37D, 0xE37D, 0xE47D, 0x464E, 0x4B7D, 0x0F35, 0x22B5, 0x31A8, 0x19D0, 0x18D0],
        "Built into the Intel processor",
    ),
    (
        &[0x8A13, 0x9A13, 0x9A17, 0x461E, 0xA71E, 0xA831, 0xE331, 0xE431, 0xD331, 0xD431],
        "Built into the Intel processor (Thunderbolt / USB4 ports)",
    ),
];
const INTEL_ADDON: Table = &[(
    &[0x15B5, 0x15B6, 0x15C1, 0x15D4, 0x15DB, 0x15E9, 0x15EC, 0x15F0, 0x0B27, 0x1135, 0x1138, 0x5782, 0x5787, 0x5785, 0x57A5],
    "Intel Thunderbolt controller",
)];

const VENDORS: &[(u16, &str)] = &[
    (0x1B21, "ASMedia"),
    (0x1912, "Renesas"),
    (0x1106, "VIA"),
    (0x1B73, "Fresco Logic"),
    (0x1B6F, "Etron"),
    (0x104C, "Texas Instruments"),
    (0x1033, "NEC"),
];

const AMD_CPU_GPP: &[u16] = &[0x1483, 0x1453, 0x14DB, 0x1634, 0x1633];
const AMD_CHIPSET_BRIDGES: &[u16] = &[0x43E9, 0x43EA, 0x43C7, 0x57AD, 0x57A3, 0x57A4];
const X570_BRIDGES: &[u16] = &[0x57AD, 0x57A3, 0x57A4];
const AMD_CPU_ROOT_PORT: u16 = 0x1484;

fn find(table: Table, device: u16) -> Option<&'static str> {
    table.iter().find(|(ids, _)| ids.contains(&device)).map(|(_, note)| *note)
}

fn amd(a: &[PciId], list: &[u16]) -> impl Iterator<Item = PciId> {
    let list = list.to_vec();
    a.iter().copied().filter(move |p| p.vendor == AMD && list.contains(&p.device))
}

fn lanes(ancestors: &[PciId]) -> &'static str {
    if ancestors.len() == 1 && amd(ancestors, AMD_CPU_GPP).next().is_some() {
        " on CPU PCIe lanes"
    } else if amd(ancestors, AMD_CHIPSET_BRIDGES).next().is_some() {
        " on chipset PCIe lanes"
    } else {
        ""
    }
}

fn result(attachment: UsbAttachment, note: Option<&str>) -> Classified {
    Classified { attachment, note: note.map(str::to_owned) }
}

/// `ancestors` = PCI ids of the controller's parents, nearest first, stopping at the first non-PCI
/// devnode (the root complex is not included).
pub(crate) fn classify(controller: Option<PciId>, ancestors: &[PciId]) -> Classified {
    let Some(c) = controller else { return result(UsbAttachment::Unknown, None) };
    if let Some((_, _, note)) = VIRTUAL.iter().find(|(v, d, _)| *v == c.vendor && *d == c.device) {
        return result(UsbAttachment::Virtual, Some(note));
    }
    match c.vendor {
        AMD => {
            if let Some(n) = find(AMD_CHIPSET, c.device) {
                return result(UsbAttachment::Chipset, Some(n));
            }
            if let Some(n) = find(AMD_CPU, c.device) {
                return result(UsbAttachment::Cpu, Some(n));
            }
            if c.device == AMD_AMBIGUOUS {
                if amd(ancestors, X570_BRIDGES).next().is_some() {
                    return result(UsbAttachment::Chipset, Some("AMD X570 chipset"));
                }
                if ancestors.first().is_some_and(|p| p.vendor == AMD && p.device == AMD_CPU_ROOT_PORT) {
                    return result(UsbAttachment::Cpu, Some("Built into the AMD processor"));
                }
                return result(UsbAttachment::Unknown, Some("Could be the processor or the X570 chipset"));
            }
            result(UsbAttachment::Unknown, None)
        }
        INTEL => {
            if let Some(n) = find(INTEL_CHIPSET, c.device) {
                return result(UsbAttachment::Chipset, Some(n));
            }
            if let Some(n) = find(INTEL_CPU, c.device) {
                return result(UsbAttachment::Cpu, Some(n));
            }
            if let Some(n) = find(INTEL_ADDON, c.device) {
                return Classified { attachment: UsbAttachment::AddOn, note: Some(format!("{n}{}", lanes(ancestors))) };
            }
            result(UsbAttachment::Unknown, None)
        }
        v => match VENDORS.iter().find(|(id, _)| *id == v) {
            Some((_, name)) => {
                Classified { attachment: UsbAttachment::AddOn, note: Some(format!("{name} controller{}", lanes(ancestors))) }
            }
            None => result(UsbAttachment::Unknown, None),
        },
    }
}

/// Parses "PCI\VEN_1022&DEV_43F7&SUBSYS_...": case-insensitive; None for non-PCI ids or malformed hex.
pub(crate) fn parse_pci_id(s: &str) -> Option<PciId> {
    let upper = s.trim().to_ascii_uppercase();
    let rest = upper.strip_prefix("PCI\\")?;
    let rest = rest.strip_prefix("VEN_")?;
    let vendor = rest.get(..4)?;
    let rest = rest.get(4..)?.strip_prefix("&DEV_")?;
    let device = rest.get(..4)?;
    let hex = |h: &str| (h.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u16::from_str_radix(h, 16).ok()).flatten();
    Some(PciId { vendor: hex(vendor)?, device: hex(device)? })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn id(vendor: u16, device: u16) -> PciId {
        PciId { vendor, device }
    }
    fn cls(v: u16, d: u16, anc: &[PciId]) -> (UsbAttachment, Option<String>) {
        let c = classify(Some(id(v, d)), anc);
        (c.attachment, c.note)
    }

    #[test]
    fn parses_pci_ids() {
        assert_eq!(parse_pci_id("PCI\\VEN_1022&DEV_43F7&SUBSYS_12345678&REV_01\\4&1&0&0"), Some(id(0x1022, 0x43F7)));
        assert_eq!(parse_pci_id("pci\\ven_1b21&dev_2142"), Some(id(0x1B21, 0x2142)));
        assert_eq!(parse_pci_id("PCI\\VEN_8086&DEV_A0ED"), Some(id(0x8086, 0xA0ED)));
        assert_eq!(parse_pci_id("USB\\VID_1022&PID_43F7"), None);
        assert_eq!(parse_pci_id("ACPI\\PNP0A08\\0"), None);
        assert_eq!(parse_pci_id("PCI\\VEN_10&DEV_43F7"), None);
        assert_eq!(parse_pci_id("PCI\\VEN_ZZZZ&DEV_43F7"), None);
        assert_eq!(parse_pci_id("PCI\\VEN_1022&DEV_43"), None);
        assert_eq!(parse_pci_id("PCI\\VEN_+022&DEV_43F7"), None);
        assert_eq!(parse_pci_id(""), None);
    }

    #[test]
    fn rules() {
        use UsbAttachment::*;
        assert_eq!(classify(None, &[]).attachment, Unknown);
        assert_eq!(classify(None, &[]).note, None);
        assert_eq!(cls(0x15AD, 0x0774, &[]), (Virtual, Some("VMware virtual controller".into())));
        assert_eq!(cls(0x15AD, 0x0779, &[]).0, Virtual);
        assert_eq!(cls(0x1B36, 0x000D, &[]), (Virtual, Some("QEMU virtual controller".into())));
        assert_eq!(cls(0x1022, 0x43F7, &[]), (Chipset, Some("AMD 600 Series chipset".into())));
        assert_eq!(cls(0x1022, 0x43FD, &[]), (Chipset, Some("AMD 800 Series chipset".into())));
        assert_eq!(cls(0x1022, 0x43EC, &[]).1.as_deref(), Some("AMD A520 chipset"));
        assert_eq!(cls(0x1022, 0x15B6, &[]), (Cpu, Some("Built into the AMD processor".into())));
        assert_eq!(cls(0x1022, 0x161A, &[]), (Cpu, Some("Built into the AMD processor (USB4)".into())));
        assert_eq!(cls(0x1022, 0x9999, &[]), (Unknown, None));
        assert_eq!(cls(0x8086, 0xA36D, &[]), (Chipset, Some("Intel 300 Series chipset".into())));
        assert_eq!(cls(0x8086, 0x06ED, &[]).1.as_deref(), Some("Intel 400 Series chipset"));
        assert_eq!(cls(0x8086, 0x9D2F, &[]), (Chipset, Some("Intel chipset (on the processor package)".into())));
        assert_eq!(cls(0x8086, 0x8C26, &[]), (Chipset, Some("Intel chipset (USB 2.0 controller)".into())));
        assert_eq!(cls(0x8086, 0x7EC0, &[]), (Cpu, Some("Built into the Intel processor".into())));
        assert_eq!(
            cls(0x8086, 0x9A13, &[]),
            (Cpu, Some("Built into the Intel processor (Thunderbolt / USB4 ports)".into()))
        );
        assert_eq!(cls(0x8086, 0x15D4, &[]), (AddOn, Some("Intel Thunderbolt controller".into())));
        assert_eq!(cls(0x8086, 0x9999, &[]), (Unknown, None));
        assert_eq!(cls(0x1B21, 0x2142, &[]), (AddOn, Some("ASMedia controller".into())));
        for (v, name) in VENDORS {
            assert_eq!(cls(*v, 0x0001, &[]), (AddOn, Some(format!("{name} controller"))));
        }
        assert_eq!(cls(0x10EC, 0x0001, &[]), (Unknown, None));
    }

    #[test]
    fn ambiguous_149c() {
        use UsbAttachment::*;
        let chain = [id(0x1022, 0x57AD), id(0x1022, 0x57A3)];
        assert_eq!(cls(0x1022, 0x149C, &chain), (Chipset, Some("AMD X570 chipset".into())));
        let deep = [id(0x1022, 0x1484), id(0x1022, 0x57A4)];
        assert_eq!(cls(0x1022, 0x149C, &deep).0, Chipset);
        assert_eq!(cls(0x1022, 0x149C, &[id(0x1022, 0x1484)]), (Cpu, Some("Built into the AMD processor".into())));
        assert_eq!(
            cls(0x1022, 0x149C, &[id(0x1022, 0x1483)]),
            (Unknown, Some("Could be the processor or the X570 chipset".into()))
        );
        assert_eq!(cls(0x1022, 0x149C, &[]).0, Unknown);
    }

    #[test]
    fn addon_lanes() {
        let note = |anc: &[PciId]| cls(0x1B21, 0x2142, anc).1.unwrap();
        assert_eq!(note(&[id(0x1022, 0x1483)]), "ASMedia controller on CPU PCIe lanes");
        assert_eq!(note(&[id(0x1022, 0x43EA), id(0x1022, 0x43E9)]), "ASMedia controller on chipset PCIe lanes");
        assert_eq!(note(&[id(0x1022, 0x1483), id(0x1022, 0x1234)]), "ASMedia controller");
        assert_eq!(note(&[id(0x8086, 0x1901)]), "ASMedia controller");
        assert_eq!(note(&[]), "ASMedia controller");
        let tb = cls(0x8086, 0x15D4, &[id(0x1022, 0x1483)]);
        assert_eq!(tb.1.as_deref(), Some("Intel Thunderbolt controller on CPU PCIe lanes"));
    }

    #[test]
    fn no_duplicate_ids_per_vendor() {
        let check = |tables: &[Table], extra: &[u16]| {
            let mut seen: HashSet<u16> = extra.iter().copied().collect();
            for t in tables {
                for (ids, _) in *t {
                    for d in *ids {
                        assert!(seen.insert(*d), "duplicate device id {d:04X}");
                    }
                }
            }
        };
        check(&[AMD_CHIPSET, AMD_CPU], &[AMD_AMBIGUOUS]);
        check(&[INTEL_CHIPSET, INTEL_CPU, INTEL_ADDON], &[]);
    }
}
