//! AMD Zen unified-memory-controller (UMC) register decoding. Pure functions over register words so they
//! test without hardware; the register layout is documented as facts in THIRD_PARTY_NOTICES.md.

use core_types::TimingSet;

use super::bit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ddr {
    Ddr4,
    Ddr5,
}

pub(crate) const MAX_CHANNELS: u32 = 12;
/// Offset of channel `ch` is `ch << 20`.
pub(crate) const fn channel_base(ch: u32) -> u32 {
    ch << 20
}

const REG_RATIO: u32 = 0x50200;

fn bits(v: u32, hi: u32, lo: u32) -> u32 {
    (v >> lo) & (u32::MAX >> (31 - (hi - lo)))
}

/// `reg_df0` = 0x50DF0, `reg_dimm0` = 0x50000, `reg_dimm1` = 0x50008.
pub(crate) fn channel_enabled(reg_df0: u32, reg_dimm0: u32, reg_dimm1: u32) -> bool {
    !bit(reg_df0, 19) && (bit(reg_dimm0, 0) || bit(reg_dimm1, 0))
}

/// Memory clock in MHz from the ratio register 0x50200, rounded to a whole MHz.
pub(crate) fn mclk_mhz(ddr: Ddr, reg_50200: u32) -> u32 {
    match ddr {
        // Ratio = (v[6:0]) / 3 in units of the 100 MHz reference.
        Ddr::Ddr4 => ((reg_50200 & 0x7F) * 100 + 1) / 3,
        // Ratio = v[15:0] / 100 in units of the 100 MHz reference, i.e. v[15:0] MHz.
        Ddr::Ddr5 => reg_50200 & 0xFFFF,
    }
}

/// Data rate in MT/s; `None` outside 800..=12000.
pub(crate) fn data_rate_mts(ddr: Ddr, reg_50200: u32) -> Option<u32> {
    let mts = match ddr {
        Ddr::Ddr4 => ((reg_50200 & 0x7F) * 200 + 1) / 3,
        Ddr::Ddr5 => {
            // WckRatioMode [27:26]: 0 plain DDR5; 1 and 2 are LPDDR5 WCK ratios (data = 4x / 8x of the clock).
            let mult = match bits(reg_50200, 27, 26) {
                0 => 2,
                1 => 4,
                2 => 8,
                _ => return None,
            };
            (reg_50200 & 0xFFFF) * mult
        }
    };
    (800..=12000).contains(&mts).then_some(mts)
}

/// `read` takes the absolute channel-0 offset (the caller adds the channel base); `None` fails the decode.
pub(crate) fn decode(ddr: Ddr, read: &dyn Fn(u32) -> Option<u32>) -> Option<TimingSet> {
    let r = |off: u32| read(off);
    let r200 = r(REG_RATIO)?;
    let r204 = r(0x50204)?;
    let r208 = r(0x50208)?;
    let r20c = r(0x5020C)?;
    let r210 = r(0x50210)?;
    let r214 = r(0x50214)?;
    let r218 = r(0x50218)?;
    let r220 = r(0x50220)?;
    let r224 = r(0x50224)?;
    let r230 = r(0x50230)?;
    let r254 = r(0x50254)?;
    let r12c = r(0x5012C)?;

    let (rfc, rfc2, rfc4, rfc_sb) = match ddr {
        Ddr::Ddr4 => {
            let a = r(0x50260)?;
            let b = r(0x50264)?;
            let v = if a != b && a == 0x2106_0138 { b } else { a };
            (bits(v, 10, 0), bits(v, 21, 11), Some(bits(v, 31, 22)), None)
        }
        Ddr::Ddr5 => {
            let mut v = 0;
            for off in [0x50260, 0x50264, 0x50268, 0x5026C] {
                let x = r(off).unwrap_or(0);
                if x != 0 && x != 0x00C0_0138 {
                    v = x;
                    break;
                }
            }
            let mut sb = 0;
            for off in [0x502C0, 0x502C4, 0x502C8, 0x502CC] {
                let x = bits(r(off).unwrap_or(0), 10, 0);
                if x != 0 {
                    sb = x;
                    break;
                }
            }
            (bits(v, 15, 0), bits(v, 31, 16), None, Some(sb))
        }
    };

    let ddr5 = ddr == Ddr::Ddr5;
    let t = TimingSet {
        cl: bits(r204, 5, 0),
        rcd_rd: bits(r204, 21, 16),
        rcd_wr: Some(bits(r204, 29, 24)),
        rp: bits(r208, 21, 16),
        ras: bits(r204, 14, 8),
        rc: Some(bits(r208, 7, 0)),
        rrd_s: Some(bits(r20c, 4, 0)),
        rrd_l: Some(bits(r20c, 12, 8)),
        faw: Some(if ddr5 { bits(r210, 7, 0) } else { bits(r210, 6, 0) }),
        wtr_s: Some(bits(r214, 12, 8)),
        wtr_l: Some(bits(r214, 22, 16)),
        wr: Some(if ddr5 { bits(r218, 7, 0) } else { bits(r218, 6, 0) }),
        rtp: Some(bits(r20c, 28, 24)),
        cwl: Some(bits(r214, 5, 0)),
        rdrd_scl: Some(if ddr5 { bits(r220, 29, 24) } else { bits(r220, 27, 24) }),
        wrwr_scl: Some(bits(r224, 29, 24)),
        cke: Some(bits(r254, 28, 24)),
        refi: Some(bits(r230, 15, 0)),
        rfc: Some(rfc),
        rfc2: Some(rfc2),
        rfc4,
        rfc_sb,
        gdm: Some(bit(r200, if ddr5 { 18 } else { 11 })),
        cmd_2t: Some(bit(r200, if ddr5 { 17 } else { 10 })),
        power_down: Some(bit(r12c, 28)),
        bank_group_swap: ddr5.then(|| bit(r200, 16)),
    };
    (t.cl >= 8 && t.cl <= 80 && t.ras >= t.cl && t.rc.unwrap_or(0) >= t.ras).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn put(m: &mut HashMap<u32, u32>, off: u32, fields: &[(u32, u32, u32)]) {
        let mut v = m.get(&off).copied().unwrap_or(0);
        for (hi, lo, val) in fields {
            let mask = u32::MAX >> (31 - (hi - lo));
            v |= (val & mask) << lo;
        }
        m.insert(off, v);
    }

    fn dec(ddr: Ddr, m: &HashMap<u32, u32>) -> Option<TimingSet> {
        decode(ddr, &|o| Some(m.get(&o).copied().unwrap_or(0)))
    }

    fn ddr4_regs() -> HashMap<u32, u32> {
        let mut m = HashMap::new();
        put(&mut m, 0x50200, &[(6, 0, 54), (11, 11, 1)]);
        put(&mut m, 0x50204, &[(29, 24, 19), (21, 16, 19), (14, 8, 39), (5, 0, 16)]);
        put(&mut m, 0x50208, &[(21, 16, 19), (7, 0, 58)]);
        put(&mut m, 0x5020C, &[(28, 24, 10), (12, 8, 9), (4, 0, 6)]);
        put(&mut m, 0x50210, &[(6, 0, 30)]);
        put(&mut m, 0x50214, &[(22, 16, 14), (12, 8, 4), (5, 0, 14)]);
        put(&mut m, 0x50218, &[(6, 0, 20)]);
        put(&mut m, 0x50220, &[(27, 24, 4)]);
        put(&mut m, 0x50224, &[(29, 24, 4)]);
        put(&mut m, 0x50230, &[(15, 0, 14060)]);
        put(&mut m, 0x50254, &[(28, 24, 8)]);
        put(&mut m, 0x5012C, &[(28, 28, 1)]);
        put(&mut m, 0x50260, &[(10, 0, 630), (21, 11, 465), (31, 22, 285)]);
        m
    }

    fn ddr5_regs() -> HashMap<u32, u32> {
        let mut m = HashMap::new();
        put(&mut m, 0x50200, &[(15, 0, 3000), (18, 18, 1), (16, 16, 1)]);
        put(&mut m, 0x50204, &[(29, 24, 36), (21, 16, 36), (14, 8, 76), (5, 0, 30)]);
        put(&mut m, 0x50208, &[(29, 24, 36), (21, 16, 36), (15, 8, 112), (7, 0, 112)]);
        put(&mut m, 0x5020C, &[(28, 24, 12), (12, 8, 12), (4, 0, 8)]);
        put(&mut m, 0x50210, &[(7, 0, 32)]);
        put(&mut m, 0x50214, &[(22, 16, 24), (12, 8, 8), (5, 0, 28)]);
        put(&mut m, 0x50218, &[(7, 0, 48)]);
        put(&mut m, 0x50220, &[(29, 24, 5)]);
        put(&mut m, 0x50224, &[(29, 24, 6)]);
        put(&mut m, 0x50230, &[(15, 0, 11700)]);
        put(&mut m, 0x50254, &[(28, 24, 1)]);
        put(&mut m, 0x50260, &[(15, 0, 884), (31, 16, 480)]);
        put(&mut m, 0x502C0, &[(10, 0, 500)]);
        m
    }

    #[test]
    fn channel_truth_table() {
        assert!(channel_enabled(0, 1, 0));
        assert!(channel_enabled(0, 0, 1));
        assert!(channel_enabled(0, 1, 1));
        assert!(!channel_enabled(0, 0, 0));
        assert!(!channel_enabled(1 << 19, 1, 1));
        assert!(channel_enabled(!(1 << 19), 1, 0));
        assert!(channel_enabled(0, 0xFFFF_FFFF, 0));
    }

    #[test]
    fn rates() {
        assert_eq!(data_rate_mts(Ddr::Ddr4, 0x30), Some(3200));
        assert_eq!(mclk_mhz(Ddr::Ddr4, 0x30), 1600);
        assert_eq!(data_rate_mts(Ddr::Ddr4, 54), Some(3600));
        assert_eq!(data_rate_mts(Ddr::Ddr5, 3000), Some(6000));
        assert_eq!(mclk_mhz(Ddr::Ddr5, 3000), 3000);
        assert_eq!(data_rate_mts(Ddr::Ddr5, 0), None);
        assert_eq!(data_rate_mts(Ddr::Ddr5, 0xFFFF), None);
        assert_eq!(data_rate_mts(Ddr::Ddr4, 0), None);
        assert_eq!(data_rate_mts(Ddr::Ddr5, (3 << 26) | 3000), None);
    }

    #[test]
    fn ddr4_decode_round_trip() {
        let t = dec(Ddr::Ddr4, &ddr4_regs()).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rcd_wr, t.rp, t.ras, t.rc), (16, 19, Some(19), 19, 39, Some(58)));
        assert_eq!((t.rrd_s, t.rrd_l, t.faw, t.wtr_s, t.wtr_l, t.wr), (Some(6), Some(9), Some(30), Some(4), Some(14), Some(20)));
        assert_eq!((t.rtp, t.cwl, t.rdrd_scl, t.wrwr_scl, t.cke, t.refi), (Some(10), Some(14), Some(4), Some(4), Some(8), Some(14060)));
        assert_eq!((t.rfc, t.rfc2, t.rfc4, t.rfc_sb), (Some(630), Some(465), Some(285), None));
        assert_eq!((t.gdm, t.cmd_2t, t.power_down), (Some(true), Some(false), Some(true)));
        assert_eq!(t.bank_group_swap, None);
    }

    #[test]
    fn ddr4_rfc_alternate_register() {
        let mut m = ddr4_regs();
        m.insert(0x50260, 0x2106_0138);
        put(&mut m, 0x50264, &[(10, 0, 700)]);
        assert_eq!(dec(Ddr::Ddr4, &m).unwrap().rfc, Some(700));
        // Equal registers: keep the first even if it is the placeholder value.
        m.insert(0x50264, 0x2106_0138);
        assert_eq!(dec(Ddr::Ddr4, &m).unwrap().rfc, Some(0x138));
        // Differing but the first is not the placeholder: keep the first.
        m.insert(0x50260, 630);
        m.insert(0x50264, 700);
        assert_eq!(dec(Ddr::Ddr4, &m).unwrap().rfc, Some(630));
    }

    #[test]
    fn ddr5_decode_round_trip() {
        let t = dec(Ddr::Ddr5, &ddr5_regs()).unwrap();
        assert_eq!((t.cl, t.rcd_rd, t.rcd_wr, t.rp, t.ras, t.rc), (30, 36, Some(36), 36, 76, Some(112)));
        assert_eq!((t.rrd_s, t.rrd_l, t.faw, t.wtr_s, t.wtr_l, t.wr), (Some(8), Some(12), Some(32), Some(8), Some(24), Some(48)));
        assert_eq!((t.rtp, t.cwl, t.rdrd_scl, t.wrwr_scl, t.cke, t.refi), (Some(12), Some(28), Some(5), Some(6), Some(1), Some(11700)));
        assert_eq!((t.rfc, t.rfc2, t.rfc4, t.rfc_sb), (Some(884), Some(480), None, Some(500)));
        assert_eq!((t.gdm, t.cmd_2t, t.power_down), (Some(true), Some(false), Some(false)));
        assert_eq!(t.bank_group_swap, Some(true));
    }

    #[test]
    fn ddr5_rfc_skips_placeholder() {
        let mut m = ddr5_regs();
        m.insert(0x50260, 0x00C0_0138);
        m.insert(0x50264, 0);
        put(&mut m, 0x50268, &[(15, 0, 900), (31, 16, 450)]);
        let t = dec(Ddr::Ddr5, &m).unwrap();
        assert_eq!((t.rfc, t.rfc2), (Some(900), Some(450)));
    }

    #[test]
    fn sanity_rejects() {
        let mut m = ddr4_regs();
        put(&mut m, 0x50204, &[(5, 0, 0)]);
        m.insert(0x50204, (m[&0x50204] & !0x3F) | 4);
        assert!(dec(Ddr::Ddr4, &m).is_none());
        let mut m = ddr4_regs();
        m.insert(0x50204, (m[&0x50204] & !(0x7F << 8)) | (10 << 8)); // ras < cl
        assert!(dec(Ddr::Ddr4, &m).is_none());
        let mut m = ddr4_regs();
        m.insert(0x50208, (m[&0x50208] & !0xFF) | 20); // rc < ras
        assert!(dec(Ddr::Ddr4, &m).is_none());
        assert!(decode(Ddr::Ddr4, &|_| None).is_none());
        assert!(decode(Ddr::Ddr4, &|_| Some(0)).is_none());
    }
}
