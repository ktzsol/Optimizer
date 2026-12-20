//! Raw SMBIOS table: firmware, board, socket and per-DIMM details. `parse` is pure and never
//! indexes out of bounds, so a truncated or hostile table can only yield fewer fields.

use core_types::{MemoryModule, MemorySlot};
use windows::Win32::System::SystemInformation::{FIRMWARE_TABLE_PROVIDER, GetSystemFirmwareTable};

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Smbios {
    pub version: Option<String>,
    pub bios_vendor: Option<String>,
    pub bios_version: Option<String>,
    pub bios_date: Option<String>,
    pub system_manufacturer: Option<String>,
    pub system_product: Option<String>,
    pub board_manufacturer: Option<String>,
    pub board_product: Option<String>,
    pub board_version: Option<String>,
    pub socket: Option<String>,
    pub bus_mhz: Option<u32>,
    pub slots_total: Option<u32>,
    pub modules: Vec<MemoryModule>,
}

/// One structure: its formatted area plus its string set. All reads are bounds-checked.
struct Record<'a> {
    data: &'a [u8],
    strings: Vec<&'a [u8]>,
}

impl Record<'_> {
    fn u8(&self, off: usize) -> Option<u8> {
        self.data.get(off).copied()
    }

    fn u16(&self, off: usize) -> Option<u16> {
        let b = self.data.get(off..off.checked_add(2)?)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&self, off: usize) -> Option<u32> {
        let b = self.data.get(off..off.checked_add(4)?)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// 1-based string reference stored at `off`; 0, missing or blank -> `None`.
    fn string(&self, off: usize) -> Option<String> {
        let idx = usize::from(self.u8(off)?);
        let raw = self.strings.get(idx.checked_sub(1)?)?;
        let s = String::from_utf8_lossy(raw);
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    }
}

/// Splits the table into records; stops at type 127 or on any out-of-bounds structure.
fn records(table: &[u8]) -> Vec<(u8, Record<'_>)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(head) = table.get(pos..pos + 4) {
        let (ty, len) = (head[0], usize::from(head[1]));
        if ty == 127 || len < 4 {
            break;
        }
        let Some(data) = table.get(pos..pos + len) else { break };
        let start = pos + len;
        // The string set ends at the first double NUL (an empty set is just two NULs).
        let end = (start..table.len().saturating_sub(1)).find(|&i| table[i] == 0 && table[i + 1] == 0);
        let (area_end, next) = match end {
            Some(i) => (i, i + 2),
            None => (table.len(), table.len()),
        };
        let strings: Vec<&[u8]> = if area_end > start { table[start..area_end].split(|b| *b == 0).collect() } else { Vec::new() };
        out.push((ty, Record { data, strings }));
        pos = next;
    }
    out
}

const MANUFACTURER_IDS: [(&str, &str); 7] = [
    ("80CE", "Samsung"),
    ("80AD", "SK hynix"),
    ("802C", "Micron"),
    ("859B", "Crucial"),
    ("0198", "Kingston"),
    ("029E", "Corsair"),
    ("04CD", "G.Skill"),
];

/// JEDEC-style hex ids become names; "Unknown"/"Undefined" become `None`.
pub(crate) fn normalize_manufacturer(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("unknown") || t.eq_ignore_ascii_case("undefined") {
        return None;
    }
    if (4..=16).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        let key = t[..4].to_ascii_uppercase();
        if let Some((_, name)) = MANUFACTURER_IDS.iter().find(|(id, _)| *id == key) {
            return Some((*name).to_owned());
        }
    }
    Some(t.to_owned())
}

fn memory_type(code: u8) -> Option<&'static str> {
    Some(match code {
        0x0F => "SDRAM",
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => return None,
    })
}

fn form_factor(code: u8) -> Option<&'static str> {
    Some(match code {
        0x09 => "DIMM",
        0x0D => "SODIMM",
        0x0F => "FB-DIMM",
        _ => return None,
    })
}

/// SMBIOS dates are MM/DD/YYYY; anything else is kept as is.
fn bios_date(raw: String) -> String {
    let p: Vec<&str> = raw.split('/').collect();
    if let [m, d, y] = p[..]
        && m.len() == 2
        && d.len() == 2
        && y.len() == 4
        && [m, d, y].iter().all(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return format!("{y}-{m}-{d}");
    }
    raw
}

fn nonzero_u32(v: Option<u16>) -> Option<u32> {
    v.filter(|s| *s != 0).map(u32::from)
}

/// Size of a type-17 record in bytes. `None` for an empty slot (0), an unknown size (0xFFFF) or a truncated record.
fn size_bytes(r: &Record<'_>) -> Option<u64> {
    Some(match r.u16(0x0C)? {
        0 | 0xFFFF => return None,
        0x7FFF => u64::from(r.u32(0x1C)? & 0x7FFF_FFFF) * 1024 * 1024,
        v if v & 0x8000 != 0 => u64::from(v & 0x7FFF) * 1024,
        v => u64::from(v) * 1024 * 1024,
    })
}

fn module(r: &Record<'_>) -> Option<MemoryModule> {
    let size_bytes = size_bytes(r)?;
    let speed = |off: usize, ext: usize| match r.u16(off) {
        Some(0xFFFF) => r.u32(ext).filter(|v| *v != 0),
        other => nonzero_u32(other),
    };
    Some(MemoryModule {
        locator: r.string(0x10),
        bank_locator: r.string(0x11),
        manufacturer: r.string(0x17).and_then(|m| normalize_manufacturer(&m)),
        part_number: r.string(0x1A),
        size_bytes,
        memory_type: r.u8(0x12).and_then(memory_type).map(str::to_owned),
        form_factor: r.u8(0x0E).and_then(form_factor).map(str::to_owned),
        speed_mts: speed(0x15, 0x54),
        configured_speed_mts: speed(0x20, 0x58),
        rank: r.u8(0x1B).map(|v| v & 0x0F).filter(|v| *v != 0),
        data_width: r.u16(0x0A).filter(|v| *v != 0xFFFF),
        min_voltage_mv: r.u16(0x22).filter(|v| *v != 0),
        max_voltage_mv: r.u16(0x24).filter(|v| *v != 0),
        configured_voltage_mv: r.u16(0x26).filter(|v| *v != 0),
    })
}

/// `buf` is the `GetSystemFirmwareTable("RSMB")` result: an 8-byte header, then the table.
pub(crate) fn parse(buf: &[u8]) -> Smbios {
    let mut out = Smbios::default();
    if buf.len() < 8 {
        return out;
    }
    out.version = Some(format!("{}.{}", buf[1], buf[2]));
    let declared = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    let table = &buf[8..buf.len().min(8usize.saturating_add(declared))];

    let mut seen_cpu = false;
    for (ty, r) in records(table) {
        match ty {
            0 => {
                out.bios_vendor = r.string(0x04);
                out.bios_version = r.string(0x05);
                out.bios_date = r.string(0x08).map(bios_date);
            }
            1 => {
                out.system_manufacturer = r.string(0x04);
                out.system_product = r.string(0x05);
            }
            2 => {
                out.board_manufacturer = r.string(0x04);
                out.board_product = r.string(0x05);
                out.board_version = r.string(0x06);
            }
            4 if !seen_cpu => {
                seen_cpu = true;
                out.socket = r.string(0x04);
                out.bus_mhz = nonzero_u32(r.u16(0x12));
            }
            16 if r.u8(0x05) == Some(0x03) => {
                if let Some(n) = r.u16(0x0D) {
                    out.slots_total = Some(out.slots_total.unwrap_or(0) + u32::from(n));
                }
            }
            17 => out.modules.extend(module(&r)),
            _ => {}
        }
    }
    out
}

/// Every type-17 (memory device) record in file order, empty slots included. A size of 0 or 0xFFFF (unknown) is
/// reported as not populated. Never indexes out of bounds.
pub(crate) fn slots(buf: &[u8]) -> Vec<MemorySlot> {
    if buf.len() < 8 {
        return Vec::new();
    }
    let declared = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    let table = &buf[8..buf.len().min(8usize.saturating_add(declared))];
    let width = |v: Option<u16>| v.filter(|w| *w != 0 && *w != 0xFFFF);
    records(table)
        .into_iter()
        .filter(|(ty, _)| *ty == 17)
        .map(|(_, r)| {
            let size = size_bytes(&r);
            MemorySlot {
                locator: r.string(0x10),
                bank_locator: r.string(0x11),
                populated: size.is_some(),
                size_bytes: size,
                total_width_bits: width(r.u16(0x08)),
                data_width_bits: width(r.u16(0x0A)),
            }
        })
        .collect()
}

/// The raw `GetSystemFirmwareTable("RSMB")` result (8-byte header, then the table).
pub(crate) fn read_raw() -> Result<Vec<u8>, String> {
    let sig = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    // SAFETY: a `None` buffer is the documented size query.
    let size = unsafe { GetSystemFirmwareTable(sig, 0, None) } as usize;
    if size == 0 {
        return Err("GetSystemFirmwareTable returned no data".to_owned());
    }
    let mut buf = vec![0u8; size];
    // SAFETY: `buf` is writable for exactly `size` bytes.
    let got = unsafe { GetSystemFirmwareTable(sig, 0, Some(&mut buf)) } as usize;
    if got == 0 || got > size {
        return Err("GetSystemFirmwareTable failed".to_owned());
    }
    buf.truncate(got);
    Ok(buf)
}

/// Reads and parses the firmware table.
pub(crate) fn read() -> Result<Smbios, String> {
    Ok(parse(&read_raw()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn structure(ty: u8, formatted_len: usize, set: &dyn Fn(&mut Vec<u8>), strings: &[&str]) -> Vec<u8> {
        let mut v = vec![0u8; formatted_len];
        v[0] = ty;
        v[1] = formatted_len as u8;
        set(&mut v);
        if strings.is_empty() {
            v.extend([0, 0]);
        } else {
            for s in strings {
                v.extend(s.as_bytes());
                v.push(0);
            }
            v.push(0);
        }
        v
    }

    fn put16(v: &mut [u8], off: usize, x: u16) {
        v[off..off + 2].copy_from_slice(&x.to_le_bytes());
    }

    fn fixture() -> Vec<u8> {
        let mut t = Vec::new();
        t.extend(structure(0, 0x18, &|v| { v[4] = 1; v[5] = 2; v[8] = 3; }, &["AMI", "F31", "03/15/2024"]));
        t.extend(structure(2, 0x10, &|v| { v[4] = 1; v[5] = 2; v[6] = 3; }, &["ASUS", "ROG STRIX", "Rev 1.xx"]));
        t.extend(structure(4, 0x30, &|v| { v[4] = 1; put16(v, 0x12, 100); }, &["AM5"]));
        t.extend(structure(16, 0x17, &|v| { v[5] = 3; put16(v, 0x0D, 4); }, &[]));
        // Empty slot.
        t.extend(structure(17, 0x5C, &|v| { put16(v, 0x0C, 0); v[0x10] = 1; }, &["DIMM_A1"]));
        // 16 GB DDR5 via extended size.
        t.extend(structure(
            17,
            0x5C,
            &|v| {
                put16(v, 0x0C, 0x7FFF);
                v[0x1C..0x20].copy_from_slice(&16384u32.to_le_bytes());
                put16(v, 0x0A, 64);
                v[0x0E] = 0x09;
                v[0x10] = 1;
                v[0x11] = 2;
                v[0x12] = 0x22;
                put16(v, 0x15, 0xFFFF);
                v[0x54..0x58].copy_from_slice(&6400u32.to_le_bytes());
                v[0x17] = 3;
                v[0x1A] = 4;
                v[0x1B] = 2;
                put16(v, 0x20, 6000);
                put16(v, 0x22, 1100);
                put16(v, 0x24, 1100);
                put16(v, 0x26, 1100);
            },
            &["DIMM_B2", "BANK 1", "859B", "CT16G48C40U5"],
        ));
        // Truncated type 17 (length 0x15): must not panic.
        t.extend(structure(17, 0x15, &|v| put16(v, 0x0C, 8192), &["X"]));
        t.extend(structure(127, 4, &|_| {}, &[]));
        // Anything after the terminator must be ignored.
        t.extend(structure(2, 0x10, &|v| v[4] = 1, &["IGNORED"]));

        let mut buf = vec![0, 3, 6, 0];
        buf.extend((t.len() as u32).to_le_bytes());
        buf.extend(t);
        buf
    }

    #[test]
    fn parses_fixture() {
        let s = parse(&fixture());
        assert_eq!(s.version.as_deref(), Some("3.6"));
        assert_eq!(s.bios_vendor.as_deref(), Some("AMI"));
        assert_eq!(s.bios_version.as_deref(), Some("F31"));
        assert_eq!(s.bios_date.as_deref(), Some("2024-03-15"));
        assert_eq!(s.board_manufacturer.as_deref(), Some("ASUS"));
        assert_eq!(s.board_product.as_deref(), Some("ROG STRIX"));
        assert_eq!(s.board_version.as_deref(), Some("Rev 1.xx"));
        assert_eq!(s.socket.as_deref(), Some("AM5"));
        assert_eq!(s.bus_mhz, Some(100));
        assert_eq!(s.slots_total, Some(4));
        // The empty slot is skipped; the truncated entry still yields a 8 GB module without panicking.
        assert_eq!(s.modules.len(), 2);
        let m = &s.modules[0];
        assert_eq!(m.size_bytes, 16 * 1024 * 1024 * 1024);
        assert_eq!(m.memory_type.as_deref(), Some("DDR5"));
        assert_eq!(m.form_factor.as_deref(), Some("DIMM"));
        assert_eq!(m.locator.as_deref(), Some("DIMM_B2"));
        assert_eq!(m.bank_locator.as_deref(), Some("BANK 1"));
        assert_eq!(m.manufacturer.as_deref(), Some("Crucial"));
        assert_eq!(m.part_number.as_deref(), Some("CT16G48C40U5"));
        assert_eq!((m.speed_mts, m.configured_speed_mts), (Some(6400), Some(6000)));
        assert_eq!(m.rank, Some(2));
        assert_eq!(m.data_width, Some(64));
        assert_eq!(m.configured_voltage_mv, Some(1100));
        let t = &s.modules[1];
        assert_eq!(t.size_bytes, 8192 * 1024 * 1024);
        assert_eq!((t.speed_mts, t.manufacturer.clone(), t.rank), (None, None, None));
    }

    #[test]
    fn never_panics_on_truncation() {
        let full = fixture();
        for n in 0..full.len() {
            let _ = parse(&full[..n]);
        }
    }

    #[test]
    fn size_encodings() {
        let mk = |size: u16| {
            let mut v = vec![0u8; 0x5C];
            v[0] = 17;
            v[1] = 0x5C;
            put16(&mut v, 0x0C, size);
            v.extend([0, 0]);
            let mut buf = vec![0, 3, 0, 0];
            buf.extend((v.len() as u32).to_le_bytes());
            buf.extend(v);
            parse(&buf).modules
        };
        assert!(mk(0xFFFF).is_empty());
        assert_eq!(mk(0x8000 | 512)[0].size_bytes, 512 * 1024);
        assert_eq!(mk(4096)[0].size_bytes, 4096 * 1024 * 1024);
    }

    #[test]
    fn slots_include_empty_and_unknown() {
        let mut t = Vec::new();
        // Empty slot with widths set (firmware often leaves them).
        t.extend(structure(17, 0x5C, &|v| { put16(v, 0x0C, 0); put16(v, 0x08, 64); put16(v, 0x0A, 64); v[0x10] = 1; v[0x11] = 2; }, &["DIMM_A1", "BANK 0"]));
        // 16 GB via the extended size, 80-bit total (ECC) and 64-bit data.
        t.extend(structure(17, 0x5C, &|v| {
            put16(v, 0x0C, 0x7FFF);
            v[0x1C..0x20].copy_from_slice(&16384u32.to_le_bytes());
            put16(v, 0x08, 80);
            put16(v, 0x0A, 64);
            v[0x10] = 1;
        }, &["DIMM_B2"]));
        // Unknown size, unknown widths.
        t.extend(structure(17, 0x5C, &|v| { put16(v, 0x0C, 0xFFFF); put16(v, 0x08, 0xFFFF); put16(v, 0x0A, 0xFFFF); }, &[]));
        // Truncated record with no size field at all.
        t.extend(structure(17, 0x0A, &|_| {}, &[]));
        t.extend(structure(2, 0x10, &|v| v[4] = 1, &["IGNORED"]));
        t.extend(structure(127, 4, &|_| {}, &[]));
        let mut buf = vec![0, 3, 6, 0];
        buf.extend((t.len() as u32).to_le_bytes());
        buf.extend(t);

        let s = slots(&buf);
        assert_eq!(s.len(), 4);
        assert_eq!((s[0].locator.as_deref(), s[0].bank_locator.as_deref()), (Some("DIMM_A1"), Some("BANK 0")));
        assert!(!s[0].populated);
        assert_eq!(s[0].size_bytes, None);
        assert_eq!((s[0].total_width_bits, s[0].data_width_bits), (Some(64), Some(64)));
        assert!(s[1].populated);
        assert_eq!(s[1].size_bytes, Some(16 * 1024 * 1024 * 1024));
        assert_eq!((s[1].total_width_bits, s[1].data_width_bits), (Some(80), Some(64)));
        assert!(!s[2].populated);
        assert_eq!((s[2].total_width_bits, s[2].data_width_bits), (None, None));
        assert!(!s[3].populated);
        for n in 0..buf.len() {
            let _ = slots(&buf[..n]);
        }
    }

    #[test]
    fn manufacturer_names() {
        assert_eq!(normalize_manufacturer("80CE").as_deref(), Some("Samsung"));
        assert_eq!(normalize_manufacturer("859B000000000000").as_deref(), Some("Crucial"));
        assert_eq!(normalize_manufacturer("04cd").as_deref(), Some("G.Skill"));
        assert_eq!(normalize_manufacturer("1234").as_deref(), Some("1234"));
        assert_eq!(normalize_manufacturer("Kingston").as_deref(), Some("Kingston"));
        assert_eq!(normalize_manufacturer("UNKNOWN"), None);
        assert_eq!(normalize_manufacturer("undefined"), None);
        assert_eq!(normalize_manufacturer("  "), None);
    }
}
