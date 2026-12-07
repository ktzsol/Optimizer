//! Intel integrated-memory-controller (IMC) register decoding over the MCHBAR window (read through the
//! signed PawnIO `IntelMCHBAR` module). Pure functions over register reads so they test without hardware.
//! Register offsets and field positions are facts documented in THIRD_PARTY_NOTICES.md; results carry
//! no 'unverified' label (only Alder Lake DDR4 primary timings are hardware-checked); when decoding fails the
//! caller returns a raw register dump for diagnosis.

use core_types::TimingSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntelGen {
    /// Skylake, Kaby Lake, Coffee Lake and Comet Lake desktop.
    Skl,
    Rkl,
    /// Alder Lake and Raptor Lake.
    Adl,
    /// Meteor Lake and Arrow Lake.
    Mtl,
}

/// Family 6 display model to generation and display name.
pub(crate) fn generation(family: u32, model: u32) -> Option<(IntelGen, &'static str)> {
    if family != 6 {
        return None;
    }
    Some(match model {
        0x5E => (IntelGen::Skl, "Skylake"),
        0x9E => (IntelGen::Skl, "Kaby/Coffee Lake"),
        0xA5 => (IntelGen::Skl, "Comet Lake"),
        0xA7 => (IntelGen::Rkl, "Rocket Lake"),
        0x97 | 0x9A => (IntelGen::Adl, "Alder Lake"),
        0xB7 | 0xBA | 0xBF => (IntelGen::Adl, "Raptor Lake"),
        0xAA => (IntelGen::Mtl, "Meteor Lake"),
        0xC6 => (IntelGen::Mtl, "Arrow Lake"),
        _ => return None,
    })
}

/// Size of the MCHBAR window the PawnIO module maps for this generation.
fn window(ig: IntelGen) -> u32 {
    match ig {
        IntelGen::Skl => 0x8000,
        IntelGen::Rkl => 0x10000,
        IntelGen::Adl | IntelGen::Mtl => 0x20000,
    }
}

const MC1: u32 = 0x10000;
const MAD_IN_USE: u32 = 0x003F_003F;
const MTL_DIMM_MASK: u32 = 0x007F_007F;

fn bits(v: u32, shift: u32, mask: u32) -> u32 {
    (v >> shift) & mask
}

/// Dword offsets (ascending ranges, step 4) for the raw dump; always aligned and inside the window.
pub(crate) fn dump_offsets(ig: IntelGen, chan_off: u32) -> Vec<u32> {
    let off = chan_off;
    let mut v: Vec<u32> = Vec::new();
    let mut range = |a: u32, b: u32| {
        let mut x = a;
        while x < b {
            v.push(x);
            x += 4;
        }
    };
    match ig {
        IntelGen::Skl | IntelGen::Rkl => {
            range(0x5000, 0x5024);
            range(0x5E00, 0x5E08);
            if ig == IntelGen::Rkl {
                range(0x5F60, 0x5F64);
            }
            range(0x4000 + off, 0x4100 + off);
            range(0x4280 + off, 0x4300 + off);
        }
        IntelGen::Adl => {
            range(0x5918, 0x591C);
            range(0x5E04, 0x5E08);
            range(0x5F60, 0x5F64);
            range(0xD800 + off, 0xD820 + off);
            range(0xE000 + off, 0xE100 + off);
            range(0xE400 + off, 0xE460 + off);
        }
        IntelGen::Mtl => {
            let mc = off & MC1;
            range(0x13D98, 0x13D9C);
            range(0xD800 + mc, 0xD820 + mc);
            range(0xE000 + off, 0xE100 + off);
            range(0xE138 + off, 0xE13C + off);
            range(0xE400 + off, 0xE460 + off);
        }
    }
    let w = window(ig);
    let mut out: Vec<u32> = Vec::with_capacity(v.len());
    for x in v {
        if x % 4 == 0 && x < w && !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IntelDecoded {
    /// "DDR3" (unsupported), "DDR4" or "DDR5" as reported by the IMC.
    pub ddr_from_imc: Option<&'static str>,
    pub channels: u32,
    pub chan_off: u32,
}

/// Finds the populated channel and the memory type. `None` when no channel looks populated.
pub(crate) fn locate(ig: IntelGen, read: &dyn Fn(u32) -> Option<u32>) -> Option<IntelDecoded> {
    match ig {
        IntelGen::Skl | IntelGen::Rkl => {
            let used0 = read(0x500C)? & MAD_IN_USE != 0;
            let used1 = read(0x5010)? & MAD_IN_USE != 0;
            let channels = u32::from(used0) + u32::from(used1);
            if channels == 0 {
                return None;
            }
            let chan_off = if used0 { 0 } else { 0x400 };
            let ddr = if ig == IntelGen::Skl {
                if read(0x401C + chan_off)? & 3 != 0 { "DDR3" } else { "DDR4" }
            } else {
                "DDR4"
            };
            Some(IntelDecoded { ddr_from_imc: Some(ddr), channels, chan_off })
        }
        IntelGen::Adl => {
            let present = |mc: u32| -> bool {
                read(0xD80C + mc).is_some_and(|v| v != 0xFFFF_FFFF && ((v >> 16) & 0x7F) + (v & 0x7F) > 0)
            };
            let (p0, p1) = (present(0), present(MC1));
            let channels = u32::from(p0) + u32::from(p1);
            if channels == 0 {
                return None;
            }
            let chan_off = if p0 { 0 } else { MC1 };
            let ddr = if matches!(read(0xD800 + chan_off)? & 7, 1 | 2) { "DDR5" } else { "DDR4" };
            Some(IntelDecoded { ddr_from_imc: Some(ddr), channels, chan_off })
        }
        IntelGen::Mtl => {
            // Per memory controller: present unless the DIMM register reads all ones; the channel
            // is populated when its DIMM size fields are non-zero. A lone DIMM may sit on CH1 (+0x800).
            let mut channels = 0;
            let mut chan_off = None;
            for mc in [0, MC1] {
                let Some(v0) = read(0xD80C + mc) else { continue };
                if v0 == 0xFFFF_FFFF {
                    continue;
                }
                let c0 = v0 & MTL_DIMM_MASK != 0;
                let c1 = read(0xD810 + mc).is_some_and(|v| v != 0xFFFF_FFFF && v & MTL_DIMM_MASK != 0);
                channels += u32::from(c0) + u32::from(c1);
                if chan_off.is_none() && (c0 || c1) {
                    chan_off = Some(mc + if c0 { 0 } else { 0x800 });
                }
            }
            Some(IntelDecoded { ddr_from_imc: Some("DDR5"), channels, chan_off: chan_off? })
        }
    }
}

fn sane(t: &TimingSet) -> bool {
    (8..=80).contains(&t.cl) && (8..=150).contains(&t.rcd_rd) && (8..=150).contains(&t.rp) && (8..=255).contains(&t.ras)
}

fn basic(cl: u32, rcd: u32, rp: u32, ras: u32) -> TimingSet {
    TimingSet { cl, rcd_rd: rcd, rp, ras, ..TimingSet::default() }
}

/// Decodes tCL/tRCD/tRP/tRAS of the channel at `chan_off`; `None` when a read fails or the values are implausible.
pub(crate) fn decode(
    ig: IntelGen,
    chan_off: u32,
    read: &dyn Fn(u32) -> Option<u32>,
    read64: &dyn Fn(u32) -> Option<u64>,
) -> Option<TimingSet> {
    let off = chan_off;
    let t = match ig {
        IntelGen::Skl | IntelGen::Rkl => {
            let cl = bits(read(0x4070 + off)?, 16, 0x1F);
            let t0 = read(0x4000 + off)?;
            let rcd = t0 & 0x3F;
            let ras = if ig == IntelGen::Skl { bits(t0, 8, 0x7F) } else { bits(t0, 9, 0x7F) };
            basic(cl, rcd, rcd, ras)
        }
        IntelGen::Adl => {
            let cl = bits(read(0xE070 + off)?, 16, 0x7F);
            let rp = (read64(0xE000 + off)? & 0xFF) as u32;
            let w = read(0xE004 + off)?;
            basic(cl, bits(w, 19, 0xFF), rp, bits(w, 10, 0x1FF))
        }
        IntelGen::Mtl => {
            let cl = bits(read(0xE070 + off)?, 16, 0x7F);
            let rcd = bits(read(0xE138 + off)?, 22, 0xFF);
            let rp = read(0xE000 + off)? & 0xFF;
            let ras = bits(read(0xE004 + off)?, 13, 0x1FF);
            basic(cl, rcd, rp, ras)
        }
    };
    sane(&t).then_some(t)
}

/// Data-rate candidates in MT/s derived from the IMC clock registers, most likely first.
pub(crate) fn imc_rate_candidates(ig: IntelGen, read: &dyn Fn(u32) -> Option<u32>) -> Vec<u32> {
    let raw: Vec<f64> = match ig {
        IntelGen::Skl => {
            let Some(r) = read(0x5E00).map(|v| v & 0xF) else { return Vec::new() };
            if r < 3 {
                return Vec::new();
            }
            let r = f64::from(r);
            vec![r * 133.333 * 2.0, r * 100.0 * 2.0]
        }
        IntelGen::Rkl => {
            let (Some(b), Some(m)) = (read(0x5F60), read(0x5E04)) else { return Vec::new() };
            let mut f = f64::from(m & 0xFF) * (f64::from(b) / 1000.0);
            if m & 0x10000 != 0 {
                f *= 2.0;
            }
            if m & 0xF00 == 0 {
                f *= 1.3334;
            }
            vec![f, f * 2.0]
        }
        IntelGen::Adl => {
            let (Some(b), Some(p), Some(m)) = (read(0x5F60), read(0x5918), read(0x5E04)) else { return Vec::new() };
            let mut f = f64::from((p >> 2) & 0xFF) * (f64::from(b) / 1000.0);
            f *= f64::from(1u32 << ((m >> 12) & 3));
            if m & 0xF00 == 0 {
                f *= 1.3334;
            }
            vec![f, f * 2.0]
        }
        IntelGen::Mtl => {
            let Some(p) = read(0x13D98) else { return Vec::new() };
            let base = match (p >> 20) & 0xF {
                1 => 200.0,
                2 => 100.0,
                0xA => 133.33,
                0xB => 66.67,
                0xC => 33.33,
                _ => 200.0,
            };
            let f = base * f64::from((p >> 12) & 0xFF) * f64::from(((p >> 24) & 1) + 1) * 2.0;
            vec![f, f / 2.0]
        }
    };
    let mut out: Vec<u32> = Vec::new();
    for c in raw {
        let c = c.round();
        if (800.0..=12000.0).contains(&c) && !out.contains(&(c as u32)) {
            out.push(c as u32);
        }
    }
    out
}

/// Picks the candidate within 3% of the SMBIOS configured speed. Returns `(rate, came_from_smbios)`.
pub(crate) fn pick_rate(candidates: &[u32], smbios_configured: Option<u32>) -> (Option<u32>, bool) {
    match smbios_configured.filter(|s| *s > 0) {
        Some(s) => {
            for c in candidates {
                if u64::from(c.abs_diff(s)) * 100 <= u64::from(s) * 3 {
                    return (Some(*c), false);
                }
            }
            (Some(s), true)
        }
        None => (candidates.first().copied(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    type Regs = HashMap<u32, u32>;

    fn rd(m: &Regs) -> impl Fn(u32) -> Option<u32> + '_ {
        move |o| Some(m.get(&o).copied().unwrap_or(0))
    }

    fn rd64(m: &Regs) -> impl Fn(u32) -> Option<u64> + '_ {
        move |o| {
            let lo = u64::from(m.get(&o).copied().unwrap_or(0));
            let hi = u64::from(m.get(&(o + 4)).copied().unwrap_or(0));
            Some(lo | (hi << 32))
        }
    }

    fn skl(off: u32) -> Regs {
        let mut m = Regs::new();
        m.insert(if off == 0 { 0x500C } else { 0x5010 }, 0x0000_0001);
        m.insert(0x4070 + off, 16 << 16);
        m.insert(0x4000 + off, 18 | (36 << 8));
        m.insert(0x5E00, 12);
        m
    }

    #[test]
    fn generation_table() {
        assert_eq!(generation(6, 0xA5), Some((IntelGen::Skl, "Comet Lake")));
        assert_eq!(generation(6, 0x5E).map(|g| g.0), Some(IntelGen::Skl));
        assert_eq!(generation(6, 0x9E).map(|g| g.0), Some(IntelGen::Skl));
        assert_eq!(generation(6, 0xA7).map(|g| g.0), Some(IntelGen::Rkl));
        assert_eq!(generation(6, 0x97).map(|g| g.1), Some("Alder Lake"));
        assert_eq!(generation(6, 0xB7).map(|g| g.1), Some("Raptor Lake"));
        assert_eq!(generation(6, 0xBF).map(|g| g.0), Some(IntelGen::Adl));
        assert_eq!(generation(6, 0xAA).map(|g| g.0), Some(IntelGen::Mtl));
        assert_eq!(generation(6, 0xC6).map(|g| g.1), Some("Arrow Lake"));
        assert_eq!(generation(6, 0x8E), None);
        assert_eq!(generation(6, 0x4E), None);
        assert_eq!(generation(6, 0xA6), None);
        assert_eq!(generation(6, 0xFF), None);
        assert_eq!(generation(0x17, 0xA5), None);
    }

    #[test]
    fn skl_decode_ddr4_3200() {
        let m = skl(0);
        let loc = locate(IntelGen::Skl, &rd(&m)).unwrap();
        assert_eq!(loc, IntelDecoded { ddr_from_imc: Some("DDR4"), channels: 1, chan_off: 0 });
        let t = decode(IntelGen::Skl, 0, &rd(&m), &rd64(&m)).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rp, t.ras), (16, 18, 18, 36));
        assert_eq!(t.rc, None);
        assert_eq!(imc_rate_candidates(IntelGen::Skl, &rd(&m)), vec![3200, 2400]);
    }

    #[test]
    fn skl_channel1_only_and_ddr3() {
        let m = skl(0x400);
        let loc = locate(IntelGen::Skl, &rd(&m)).unwrap();
        assert_eq!((loc.channels, loc.chan_off), (1, 0x400));
        let t = decode(IntelGen::Skl, 0x400, &rd(&m), &rd64(&m)).unwrap();
        assert_eq!((t.cl, t.ras), (16, 36));
        let mut both = skl(0);
        both.insert(0x5010, 0x0001_0000);
        assert_eq!(locate(IntelGen::Skl, &rd(&both)).unwrap().channels, 2);
        let mut d3 = skl(0);
        d3.insert(0x401C, 1);
        assert_eq!(locate(IntelGen::Skl, &rd(&d3)).unwrap().ddr_from_imc, Some("DDR3"));
        assert!(locate(IntelGen::Skl, &rd(&Regs::new())).is_none());
        let mut slow = skl(0);
        slow.insert(0x5E00, 2);
        assert!(imc_rate_candidates(IntelGen::Skl, &rd(&slow)).is_empty());
    }

    #[test]
    fn rkl_tras_shift_nine() {
        let mut m = skl(0);
        m.insert(0x4000, 18 | (36 << 9));
        let t = decode(IntelGen::Rkl, 0, &rd(&m), &rd64(&m)).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rp, t.ras), (16, 18, 18, 36));
        assert_eq!(locate(IntelGen::Rkl, &rd(&m)).unwrap().ddr_from_imc, Some("DDR4"));
        // bclk 100 MHz, ratio 24, gear-2 bit set, ratio field nonzero: f = 2400 * 2.
        m.insert(0x5F60, 100_000);
        m.insert(0x5E04, 24 | 0x10000 | 0x100);
        assert_eq!(imc_rate_candidates(IntelGen::Rkl, &rd(&m)), vec![4800, 9600]);
        // Zero ratio-select nibble applies the 1.3334 factor: 12 * 100 * 1.3334 = 1600.
        m.insert(0x5E04, 12);
        assert_eq!(imc_rate_candidates(IntelGen::Rkl, &rd(&m)), vec![1600, 3200]);
    }

    fn adl() -> Regs {
        let mut m = Regs::new();
        m.insert(0xD80C, 0x0010_0010);
        m.insert(0xD800, 2);
        m.insert(0xE070, 30 << 16);
        // qword at 0xE000: low dword holds tRP; high dword (0xE004) holds tRAS/tRCD.
        m.insert(0xE000, 36);
        m.insert(0xE004, (76 << 10) | (36 << 19));
        m.insert(0x5F60, 100_000);
        m.insert(0x5918, 30 << 2);
        m.insert(0x5E04, 0x1100);
        m
    }

    #[test]
    fn adl_ddr5_decode() {
        let m = adl();
        let loc = locate(IntelGen::Adl, &rd(&m)).unwrap();
        assert_eq!(loc, IntelDecoded { ddr_from_imc: Some("DDR5"), channels: 1, chan_off: 0 });
        let t = decode(IntelGen::Adl, 0, &rd(&m), &rd64(&m)).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rp, t.ras), (30, 36, 36, 76));
        // 30 * 100 << 1 = 6000 (gear field 1); no 1.3334 because the nibble is non-zero.
        assert_eq!(imc_rate_candidates(IntelGen::Adl, &rd(&m)), vec![6000, 12000]);
    }

    #[test]
    fn adl_ddr4_type_and_mc1_only() {
        let mut m = adl();
        m.insert(0xD800, 0);
        assert_eq!(locate(IntelGen::Adl, &rd(&m)).unwrap().ddr_from_imc, Some("DDR4"));
        // Move everything to MC1; MC0 reads as absent (all ones).
        let mut n = Regs::new();
        for (k, v) in &m {
            n.insert(if matches!(*k, 0xD80C | 0xD800 | 0xE070 | 0xE000 | 0xE004) { k + MC1 } else { *k }, *v);
        }
        n.insert(0xD80C, 0xFFFF_FFFF);
        let loc = locate(IntelGen::Adl, &rd(&n)).unwrap();
        assert_eq!((loc.channels, loc.chan_off), (1, MC1));
        let t = decode(IntelGen::Adl, MC1, &rd(&n), &rd64(&n)).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rp, t.ras), (30, 36, 36, 76));
    }

    #[test]
    fn mtl_decode_and_rate() {
        let mut m = Regs::new();
        m.insert(0xD80C, 0x0000_0010);
        m.insert(0xE070, 40 << 16);
        m.insert(0xE138, 38 << 22);
        m.insert(0xE000, 38);
        m.insert(0xE004, 80 << 13);
        let loc = locate(IntelGen::Mtl, &rd(&m)).unwrap();
        assert_eq!((loc.channels, loc.chan_off, loc.ddr_from_imc), (1, 0, Some("DDR5")));
        let t = decode(IntelGen::Mtl, 0, &rd(&m), &rd64(&m)).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rp, t.ras), (40, 38, 38, 80));
        // base 200 (code 1) * ratio 24 * gear 1 * 2 = 9600, and half of it.
        m.insert(0x13D98, (1 << 20) | (24 << 12));
        assert_eq!(imc_rate_candidates(IntelGen::Mtl, &rd(&m)), vec![9600, 4800]);
        // base 100 (code 2) * 30 * gear 2 (bit 24) * 2 = 12000 and 6000.
        m.insert(0x13D98, (2 << 20) | (30 << 12) | (1 << 24));
        assert_eq!(imc_rate_candidates(IntelGen::Mtl, &rd(&m)), vec![12000, 6000]);
        // Only CH1 populated: +0x800.
        let mut n = Regs::new();
        n.insert(0xD810, 0x0000_0010);
        assert_eq!(locate(IntelGen::Mtl, &rd(&n)).unwrap().chan_off, 0x800);
        n.insert(0xD80C, 0xFFFF_FFFF);
        n.insert(0xD80C + MC1, 0);
        n.insert(0xD810 + MC1, 0x10);
        assert_eq!(locate(IntelGen::Mtl, &rd(&n)).unwrap().chan_off, MC1 + 0x800);
    }

    #[test]
    fn pick_rate_cases() {
        // 133-multiple candidate matches SMBIOS 3200.
        assert_eq!(pick_rate(&[3200, 2400], Some(3200)), (Some(3200), false));
        // 100-reference candidate matches SMBIOS 2400 (within 3%).
        assert_eq!(pick_rate(&[3200, 2400], Some(2400)), (Some(2400), false));
        assert_eq!(pick_rate(&[3200, 2400], Some(3190)), (Some(3200), false));
        // No match: SMBIOS fallback.
        assert_eq!(pick_rate(&[3200, 2400], Some(2933)), (Some(2933), true));
        assert_eq!(pick_rate(&[], Some(2933)), (Some(2933), true));
        // No SMBIOS: first candidate.
        assert_eq!(pick_rate(&[3200, 2400], None), (Some(3200), false));
        assert_eq!(pick_rate(&[], None), (None, false));
    }

    #[test]
    fn sanity_rejection() {
        let mut m = skl(0);
        m.insert(0x4070, 3 << 16);
        assert!(decode(IntelGen::Skl, 0, &rd(&m), &rd64(&m)).is_none());
        let mut m = skl(0);
        m.insert(0x4000, 2 | (36 << 8));
        assert!(decode(IntelGen::Skl, 0, &rd(&m), &rd64(&m)).is_none());
        assert!(decode(IntelGen::Skl, 0, &rd(&Regs::new()), &rd64(&Regs::new())).is_none());
        assert!(decode(IntelGen::Adl, 0, &|_| None, &|_| None).is_none());
    }

    #[test]
    fn dump_offsets_aligned_and_in_window() {
        for ig in [IntelGen::Skl, IntelGen::Rkl, IntelGen::Adl, IntelGen::Mtl] {
            let offs: &[u32] = match ig {
                IntelGen::Skl | IntelGen::Rkl => &[0, 0x400],
                IntelGen::Adl => &[0, MC1],
                IntelGen::Mtl => &[0, 0x800, MC1, MC1 + 0x800],
            };
            for off in offs {
                let d = dump_offsets(ig, *off);
                assert!(!d.is_empty());
                assert!(d.iter().all(|x| x % 4 == 0 && *x < window(ig)), "{ig:?} {off:#x}");
            }
        }
        assert!(dump_offsets(IntelGen::Skl, 0).contains(&0x5E00));
        assert!(dump_offsets(IntelGen::Mtl, 0).contains(&0x13D98));
    }
}
