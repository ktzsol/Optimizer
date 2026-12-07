//! Core/thread/L3-group topology (GetLogicalProcessorInformationEx) and processor clocks.

use core_types::{CpuCache, CpuCacheKind, CpuCore, CpuTopology, L3Group};
use windows::Win32::Foundation::STATUS_SUCCESS;
use windows::Win32::System::Power::{CallNtPowerInformation, POWER_INFORMATION_LEVEL, PROCESSOR_POWER_INFORMATION};
use windows::Win32::System::SystemInformation::{
    CACHE_RELATIONSHIP, CacheData, CacheInstruction, CacheTrace, CacheUnified, GROUP_AFFINITY, GetLogicalProcessorInformationEx, LOGICAL_PROCESSOR_RELATIONSHIP,
    PROCESSOR_CACHE_TYPE, PROCESSOR_RELATIONSHIP, RelationAll, RelationCache, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{GetActiveProcessorCount, GetActiveProcessorGroupCount};

/// One topology record reduced to what the summary needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RawRecord {
    Core { efficiency_class: u8, threads: u32, masks: Vec<(u16, u64)> },
    /// One cache instance: every `(group, mask)` of logical processors that share it.
    Cache { level: u8, kind: CpuCacheKind, size: u32, group_masks: Vec<(u16, u64)> },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Topology {
    pub cores: u32,
    pub threads: u32,
    pub performance_cores: Option<u32>,
    pub efficiency_cores: Option<u32>,
    pub l3_groups: Option<u32>,
    pub caches: Vec<CpuCache>,
}

/// One distinct cache instance: (level, kind, sorted group masks).
type SeenCache = (u8, CpuCacheKind, Vec<(u16, u64)>);

pub(crate) fn summarize(records: &[RawRecord]) -> Topology {
    let mut topo = Topology::default();
    let mut classes: Vec<u8> = Vec::new();
    // Distinct instances: (level, kind, sorted group masks) -> size.
    let mut seen: Vec<SeenCache> = Vec::new();
    let mut instances: Vec<(u8, CpuCacheKind, u32)> = Vec::new();
    for r in records {
        match r {
            RawRecord::Core { efficiency_class, threads, .. } => {
                topo.cores += 1;
                topo.threads += threads;
                classes.push(*efficiency_class);
            }
            RawRecord::Cache { level, kind, size, group_masks } => {
                let mut gm = group_masks.clone();
                gm.sort_unstable();
                gm.dedup();
                // Identical records describe the same cache; count each sharing group once.
                let key = (*level, *kind, gm);
                if !key.2.is_empty() && !seen.contains(&key) {
                    seen.push(key);
                    instances.push((*level, *kind, *size));
                }
            }
        }
    }
    let l3 = instances.iter().filter(|(l, k, _)| *l == 3 && *k == CpuCacheKind::Unified).count();
    topo.l3_groups = (l3 > 0).then_some(l3 as u32);
    let mut caches: Vec<CpuCache> = Vec::new();
    for (level, kind, size) in instances {
        // A size-0 record (not reported by the hardware) still counts as an instance above but has no row.
        if size == 0 {
            continue;
        }
        match caches.iter_mut().find(|c| c.level == level && c.kind == kind && c.size_bytes == size) {
            Some(c) => c.count += 1,
            None => caches.push(CpuCache { level, kind, size_bytes: size, count: 1 }),
        }
    }
    caches.sort_by_key(|a| (a.level, a.kind, std::cmp::Reverse(a.size_bytes)));
    topo.caches = caches;
    // The output type only has performance/efficiency counts, so with 3+ classes the highest class is
    // "performance" and every other class counts as "efficiency".
    if let Some(max) = classes.iter().copied().max()
        && classes.iter().any(|c| *c != max)
    {
        let p = classes.iter().filter(|c| **c == max).count() as u32;
        topo.performance_cores = Some(p);
        topo.efficiency_cores = Some(topo.cores - p);
    }
    topo
}

/// Reads a `T` at `off` if it lies fully inside `buf`; never forms a reference into the buffer.
fn read_at<T: Copy>(buf: &[u8], off: usize) -> Option<T> {
    let end = off.checked_add(std::mem::size_of::<T>())?;
    if end > buf.len() {
        return None;
    }
    // SAFETY: `off..end` is in bounds and `T` is plain old data; the read is unaligned-safe.
    Some(unsafe { buf.as_ptr().add(off).cast::<T>().read_unaligned() })
}

fn read_masks(rec: &[u8], first: usize, count: usize) -> Option<Vec<(u16, u64)>> {
    let gsz = std::mem::size_of::<GROUP_AFFINITY>();
    let mask_off = std::mem::offset_of!(GROUP_AFFINITY, Mask);
    let group_off = std::mem::offset_of!(GROUP_AFFINITY, Group);
    let mut out = Vec::with_capacity(count.min(64));
    for i in 0..count {
        let at = first.checked_add(i.checked_mul(gsz)?)?;
        let mask: usize = read_at(rec, at.checked_add(mask_off)?)?;
        let group: u16 = read_at(rec, at.checked_add(group_off)?)?;
        out.push((group, mask as u64));
    }
    Some(out)
}

/// Walks a GetLogicalProcessorInformationEx buffer. Every record is bounds-checked; malformed or
/// truncated records stop the walk (or are skipped) instead of reading out of range.
pub(crate) fn parse_buffer(buf: &[u8]) -> Vec<RawRecord> {
    let header = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);
    let rel_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Relationship);
    let size_off = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Size);
    let gsz = std::mem::size_of::<GROUP_AFFINITY>();
    let mut records = Vec::new();
    let mut off = 0usize;
    while off.checked_add(header).is_some_and(|e| e <= buf.len()) {
        let (Some(rel), Some(size)) =
            (read_at::<LOGICAL_PROCESSOR_RELATIONSHIP>(buf, off + rel_off), read_at::<u32>(buf, off + size_off))
        else {
            break;
        };
        let size = size as usize;
        if size < header || off.checked_add(size).is_none_or(|e| e > buf.len()) {
            break;
        }
        let rec = &buf[off..off + size];
        if rel == RelationProcessorCore {
            let class_off = header + std::mem::offset_of!(PROCESSOR_RELATIONSHIP, EfficiencyClass);
            let count_off = header + std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupCount);
            let masks_off = header + std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupMask);
            if let (Some(class), Some(count)) = (read_at::<u8>(rec, class_off), read_at::<u16>(rec, count_off)) {
                let count = usize::from(count);
                if masks_off + count * gsz <= size
                    && let Some(masks) = read_masks(rec, masks_off, count)
                {
                    let threads = masks.iter().map(|(_, m)| m.count_ones()).sum();
                    records.push(RawRecord::Core { efficiency_class: class, threads, masks });
                }
            }
        } else if rel == RelationCache {
            let level_off = header + std::mem::offset_of!(CACHE_RELATIONSHIP, Level);
            let type_off = header + std::mem::offset_of!(CACHE_RELATIONSHIP, Type);
            let count_off = header + std::mem::offset_of!(CACHE_RELATIONSHIP, GroupCount);
            // `GroupMask` and `GroupMasks` share an offset (a union).
            let masks_off = header + std::mem::offset_of!(CACHE_RELATIONSHIP, Anonymous);
            let size_field_off = header + std::mem::offset_of!(CACHE_RELATIONSHIP, CacheSize);
            if let (Some(level), Some(ty), Some(cache_size)) = (
                read_at::<u8>(rec, level_off),
                read_at::<PROCESSOR_CACHE_TYPE>(rec, type_off),
                read_at::<u32>(rec, size_field_off),
            ) && level != 0
                && let Some(kind) = if ty == CacheData {
                    Some(CpuCacheKind::Data)
                } else if ty == CacheInstruction {
                    Some(CpuCacheKind::Instruction)
                } else if ty == CacheUnified {
                    Some(CpuCacheKind::Unified)
                } else if ty == CacheTrace {
                    Some(CpuCacheKind::Trace)
                } else {
                    None
                }
            {
                // Older Windows leaves GroupCount zero and fills the single GroupMask.
                let count = read_at::<u16>(rec, count_off).map_or(1, |c| usize::from(c).max(1));
                if masks_off + count * gsz <= size
                    && let Some(group_masks) = read_masks(rec, masks_off, count)
                {
                    records.push(RawRecord::Cache { level, kind, size: cache_size, group_masks });
                }
            }
        }
        off += size;
    }
    records
}

/// Reads and parses the whole topology buffer.
fn read_records() -> Result<Vec<RawRecord>, String> {
    let mut len = 0u32;
    // SAFETY: a null buffer with a zero length is the documented size query.
    let first = unsafe { GetLogicalProcessorInformationEx(RelationAll, None, &mut len) };
    if len == 0 {
        return Err(match first {
            Err(e) => format!("{:?}", e.code()),
            Ok(()) => "empty result".to_owned(),
        });
    }
    // u64 backing keeps the buffer 8-byte aligned for the API.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let ptr = buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
    // SAFETY: `buf` holds at least `len` bytes and `len` is a valid in/out length.
    unsafe { GetLogicalProcessorInformationEx(RelationAll, Some(ptr), &mut len) }.map_err(|e| format!("{:?}", e.code()))?;

    let total = (len as usize).min(buf.len() * 8);
    // SAFETY: `buf` owns `buf.len() * 8` initialized bytes and `total` does not exceed that.
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), total) };
    let records = parse_buffer(bytes);
    if records.is_empty() {
        return Err("no records".to_owned());
    }
    Ok(records)
}

pub(crate) fn read_topology() -> Result<Topology, String> {
    Ok(summarize(&read_records()?))
}

/// Lowest CPU index of a mask (sort key); an empty mask sorts last.
fn low_bit(mask: u64) -> u32 {
    mask.trailing_zeros()
}

/// Group-0 view of the topology for interrupt affinity. Pure.
pub(crate) fn build_cpu_topology(records: &[RawRecord], logical_count: u32, group_count: u16) -> CpuTopology {
    let mut cores: Vec<CpuCore> = Vec::new();
    let mut l3: Vec<(u64, u32)> = Vec::new();
    for r in records {
        match r {
            RawRecord::Core { efficiency_class, masks, .. } => {
                let mask = masks.iter().filter(|(g, _)| *g == 0).fold(0u64, |a, (_, m)| a | m);
                if mask != 0 && !cores.iter().any(|c| c.mask == mask) {
                    cores.push(CpuCore { mask, efficiency_class: *efficiency_class });
                }
            }
            RawRecord::Cache { level: 3, kind: CpuCacheKind::Unified, size, group_masks } => {
                let mask = group_masks.iter().filter(|(g, _)| *g == 0).fold(0u64, |a, (_, m)| a | m);
                if mask != 0 && !l3.iter().any(|(m, _)| *m == mask) {
                    l3.push((mask, *size));
                }
            }
            RawRecord::Cache { .. } => {}
        }
    }
    cores.sort_by_key(|c| low_bit(c.mask));
    l3.sort_by_key(|(m, _)| low_bit(*m));
    let active_mask = cores.iter().fold(0u64, |a, c| a | c.mask);
    let max_size = l3.iter().map(|(_, s)| *s).max();
    let v_cache_size = if l3.len() >= 2 && l3.iter().all(|(_, s)| *s != 0) && l3.iter().filter(|(_, s)| Some(*s) == max_size).count() == 1 { max_size } else { None };
    let l3_groups = l3
        .into_iter()
        .map(|(mask, size_bytes)| L3Group { mask, size_bytes, v_cache: Some(size_bytes) == v_cache_size })
        .collect();
    let highest = 64 - active_mask.leading_zeros();
    CpuTopology {
        logical_count,
        group_count,
        active_mask,
        supported: group_count == 1 && highest <= 53,
        l3_groups,
        cores,
    }
}

/// L3 (CCD) groups and per-core masks of group 0, for interrupt affinity.
pub fn cpu_topology() -> Result<CpuTopology, String> {
    let records = read_records()?;
    const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;
    // SAFETY: plain FFI calls with no pointers.
    let (logical, groups) = unsafe { (GetActiveProcessorCount(ALL_PROCESSOR_GROUPS), GetActiveProcessorGroupCount()) };
    Ok(build_cpu_topology(&records, logical, groups))
}

/// `(base MHz, current MHz)` from the per-processor power information.
pub(crate) fn read_clocks() -> Result<(Option<u32>, Option<u32>), String> {
    const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;
    // SAFETY: plain FFI call with no pointers.
    let n = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
    if n == 0 {
        return Err("no processors".to_owned());
    }
    let mut out = vec![PROCESSOR_POWER_INFORMATION::default(); n];
    let bytes = (n * std::mem::size_of::<PROCESSOR_POWER_INFORMATION>()) as u32;
    // SAFETY: `out` is a writable buffer of exactly `bytes` bytes; no input buffer is used.
    let status =
        unsafe { CallNtPowerInformation(POWER_INFORMATION_LEVEL(11), None, 0, Some(out.as_mut_ptr().cast()), bytes) };
    if status != STATUS_SUCCESS {
        return Err(format!("CallNtPowerInformation 0x{:08X}", status.0 as u32));
    }
    let base = out.first().map(|p| p.MaxMhz).filter(|m| *m > 0);
    let current = out.iter().map(|p| p.CurrentMhz).max().filter(|m| *m > 0);
    Ok((base, current))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l3(gm: &[(u16, u64)]) -> RawRecord {
        cache(3, CpuCacheKind::Unified, 32 << 20, gm)
    }

    fn cache(level: u8, kind: CpuCacheKind, size: u32, gm: &[(u16, u64)]) -> RawRecord {
        RawRecord::Cache { level, kind, size, group_masks: gm.to_vec() }
    }

    #[test]
    fn cache_aggregation_and_order() {
        use CpuCacheKind::*;
        let mb = 1u32 << 20;
        let recs = vec![
            cache(3, Unified, 32 * mb, &[(0, 0xFF)]),
            cache(2, Unified, 2 * mb, &[(0, 0x3)]),
            cache(2, Unified, 2 * mb, &[(0, 0x3)]), // duplicate
            cache(2, Unified, 2 * mb, &[(0, 0xC)]),
            cache(2, Unified, 4 * mb, &[(0, 0xF0)]),
            cache(1, Instruction, 32 * 1024, &[(0, 0x1)]),
            cache(1, Data, 48 * 1024, &[(0, 0x1)]),
            cache(1, Data, 48 * 1024, &[(0, 0x2)]),
        ];
        let t = summarize(&recs);
        let got: Vec<_> = t.caches.iter().map(|c| (c.level, c.kind, c.size_bytes, c.count)).collect();
        assert_eq!(
            got,
            vec![
                (1, Data, 48 * 1024, 2),
                (1, Instruction, 32 * 1024, 1),
                (2, Unified, 4 * mb, 1),
                (2, Unified, 2 * mb, 2),
                (3, Unified, 32 * mb, 1),
            ]
        );
        assert_eq!(t.l3_groups, Some(1));
    }

    #[test]
    fn parses_cache_record_size_and_kind() {
        let mut body = vec![0u8; std::mem::offset_of!(CACHE_RELATIONSHIP, Anonymous)];
        body[std::mem::offset_of!(CACHE_RELATIONSHIP, Level)] = 2;
        let so = std::mem::offset_of!(CACHE_RELATIONSHIP, CacheSize);
        body[so..so + 4].copy_from_slice(&(1u32 << 20).to_le_bytes());
        let to = std::mem::offset_of!(CACHE_RELATIONSHIP, Type);
        body[to..to + 4].copy_from_slice(&CacheData.0.to_le_bytes());
        let mut g = vec![0u8; std::mem::size_of::<GROUP_AFFINITY>()];
        g[0] = 0x3;
        body.extend_from_slice(&g);
        let buf = record(RelationCache.0, HEADER + body.len(), &body);
        assert_eq!(
            parse_buffer(&buf),
            vec![RawRecord::Cache { level: 2, kind: CpuCacheKind::Data, size: 1 << 20, group_masks: vec![(0, 3)] }]
        );
    }

    #[test]
    fn non_hybrid() {
        let mut recs = Vec::new();
        for _ in 0..8 {
            recs.push(RawRecord::Core { efficiency_class: 0, threads: 2, masks: vec![] });
        }
        recs.push(l3(&[(0, 0x00FF)]));
        recs.push(l3(&[(0, 0xFF00)]));
        let t = summarize(&recs);
        assert_eq!((t.cores, t.threads), (8, 16));
        assert_eq!((t.performance_cores, t.efficiency_cores), (None, None));
        assert_eq!(t.l3_groups, Some(2));
    }

    #[test]
    fn l3_duplicates_counted_once() {
        let recs = vec![l3(&[(0, 0xFF)]), l3(&[(0, 0xFF)]), l3(&[(0, 0xF), (1, 0xF)]), l3(&[(1, 0xF), (0, 0xF)])];
        assert_eq!(summarize(&recs).l3_groups, Some(2));
    }

    #[test]
    fn size_zero_l3_records_still_form_groups_but_no_cache_row() {
        let z = |gm: &[(u16, u64)]| cache(3, CpuCacheKind::Unified, 0, gm);
        let recs = vec![z(&[(0, 0x0F)]), z(&[(0, 0xF0)]), cache(2, CpuCacheKind::Unified, 1 << 20, &[(0, 0xF)])];
        let t = summarize(&recs);
        assert_eq!(t.l3_groups, Some(2));
        assert!(t.caches.iter().all(|c| c.size_bytes != 0 && c.level != 3), "{:?}", t.caches);
        let topo = build_cpu_topology(&recs, 8, 1);
        assert_eq!(topo.l3_groups.len(), 2);
        assert!(topo.l3_groups.iter().all(|g| !g.v_cache));
        // One sized, one zero: no V-Cache is flagged.
        let mixed = vec![z(&[(0, 0x0F)]), cache(3, CpuCacheKind::Unified, 96 << 20, &[(0, 0xF0)])];
        let topo = build_cpu_topology(&mixed, 8, 1);
        assert_eq!(topo.l3_groups.len(), 2);
        assert!(topo.l3_groups.iter().all(|g| !g.v_cache));
    }

    #[test]
    fn hybrid() {
        let mut recs = Vec::new();
        for _ in 0..8 {
            recs.push(RawRecord::Core { efficiency_class: 1, threads: 2, masks: vec![] });
        }
        for _ in 0..16 {
            recs.push(RawRecord::Core { efficiency_class: 0, threads: 1, masks: vec![] });
        }
        let t = summarize(&recs);
        assert_eq!((t.cores, t.threads), (24, 32));
        assert_eq!((t.performance_cores, t.efficiency_cores), (Some(8), Some(16)));
        assert_eq!(t.l3_groups, None);
    }

    #[test]
    fn three_classes_highest_is_performance() {
        let mut recs = Vec::new();
        for c in [2u8, 2, 1, 1, 1, 0] {
            recs.push(RawRecord::Core { efficiency_class: c, threads: 1, masks: vec![] });
        }
        let t = summarize(&recs);
        assert_eq!((t.performance_cores, t.efficiency_cores), (Some(2), Some(4)));
    }

    const HEADER: usize = std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);

    /// Builds one record: header (Relationship, Size) then `body`, padded/truncated to `size`.
    fn record(rel: i32, size: usize, body: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; size.max(HEADER)];
        v[0..4].copy_from_slice(&rel.to_le_bytes());
        v[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        let n = body.len().min(v.len() - HEADER);
        v[HEADER..HEADER + n].copy_from_slice(&body[..n]);
        v
    }

    fn core_body(class: u8, masks: &[usize]) -> Vec<u8> {
        let mut b = vec![0u8; std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupMask)];
        b[std::mem::offset_of!(PROCESSOR_RELATIONSHIP, EfficiencyClass)] = class;
        let c = std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupCount);
        b[c..c + 2].copy_from_slice(&(masks.len() as u16).to_le_bytes());
        for m in masks {
            let mut g = vec![0u8; std::mem::size_of::<GROUP_AFFINITY>()];
            g[..std::mem::size_of::<usize>()].copy_from_slice(&m.to_le_bytes());
            b.extend_from_slice(&g);
        }
        b
    }

    #[test]
    fn parses_well_formed_core_record() {
        let body = core_body(1, &[0b11]);
        let buf = record(RelationProcessorCore.0, HEADER + body.len(), &body);
        assert_eq!(parse_buffer(&buf), vec![RawRecord::Core { efficiency_class: 1, threads: 2, masks: vec![(0, 3)] }]);
    }

    #[test]
    fn malformed_buffers_do_not_panic() {
        assert!(parse_buffer(&[]).is_empty());
        assert!(parse_buffer(&[1, 2, 3]).is_empty());
        // Size zero must terminate, not loop.
        assert!(parse_buffer(&record(RelationProcessorCore.0, 0, &[])).is_empty());
        // Size smaller than the header.
        let mut small = record(RelationCache.0, HEADER, &[]);
        small[4..8].copy_from_slice(&((HEADER - 1) as u32).to_le_bytes());
        assert!(parse_buffer(&small).is_empty());
        // Size larger than the buffer.
        let mut big = record(RelationProcessorCore.0, HEADER + 8, &[]);
        big[4..8].copy_from_slice(&1_000_000u32.to_le_bytes());
        assert!(parse_buffer(&big).is_empty());
        // Core record claiming more group masks than fit.
        let mut body = core_body(0, &[1]);
        let c = std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupCount);
        body[c..c + 2].copy_from_slice(&500u16.to_le_bytes());
        assert!(parse_buffer(&record(RelationProcessorCore.0, HEADER + body.len(), &body)).is_empty());
        // Truncated L3 cache record (too short for its group mask).
        let mut cache_body = vec![0u8; std::mem::offset_of!(CACHE_RELATIONSHIP, Type) + 4];
        cache_body[0] = 3;
        let short = record(RelationCache.0, HEADER + cache_body.len(), &cache_body);
        assert!(parse_buffer(&short).is_empty());
        // Every prefix of a valid buffer must be safe.
        let body = core_body(0, &[0xF]);
        let full = record(RelationProcessorCore.0, HEADER + body.len(), &body);
        for n in 0..=full.len() {
            let _ = parse_buffer(&full[..n]);
        }
    }

    fn cores(n: u32, class: u8, first: u32) -> Vec<RawRecord> {
        (0..n)
            .map(|i| {
                let mask = 0b11u64 << (first + 2 * i);
                RawRecord::Core { efficiency_class: class, threads: 2, masks: vec![(0, mask)] }
            })
            .collect()
    }

    fn l3_sized(size: u32, mask: u64) -> RawRecord {
        cache(3, CpuCacheKind::Unified, size, &[(0, mask)])
    }

    const MB: u32 = 1 << 20;

    #[test]
    fn dual_ccd_x3d_flags_the_big_cache() {
        let mut recs = cores(16, 0, 0);
        recs.push(l3_sized(32 * MB, 0xFFFF_0000));
        recs.push(l3_sized(96 * MB, 0x0000_FFFF));
        recs.push(l3_sized(96 * MB, 0x0000_FFFF)); // duplicate
        let t = build_cpu_topology(&recs, 32, 1);
        assert!(t.supported);
        assert_eq!(t.active_mask, 0xFFFF_FFFF);
        assert_eq!(t.cores.len(), 16);
        assert_eq!(t.cores[0].mask, 0b11);
        assert_eq!(
            t.l3_groups,
            vec![
                L3Group { mask: 0x0000_FFFF, size_bytes: 96 * MB, v_cache: true },
                L3Group { mask: 0xFFFF_0000, size_bytes: 32 * MB, v_cache: false },
            ]
        );
    }

    #[test]
    fn dual_ccd_equal_sizes_have_no_v_cache() {
        let mut recs = cores(16, 0, 0);
        recs.push(l3_sized(32 * MB, 0x0000_FFFF));
        recs.push(l3_sized(32 * MB, 0xFFFF_0000));
        let t = build_cpu_topology(&recs, 32, 1);
        assert_eq!(t.l3_groups.len(), 2);
        assert!(t.l3_groups.iter().all(|g| !g.v_cache));
    }

    #[test]
    fn single_ccd_has_no_v_cache() {
        let mut recs = cores(8, 0, 0);
        recs.push(l3_sized(96 * MB, 0xFFFF));
        let t = build_cpu_topology(&recs, 16, 1);
        assert_eq!(t.l3_groups, vec![L3Group { mask: 0xFFFF, size_bytes: 96 * MB, v_cache: false }]);
    }

    #[test]
    fn intel_hybrid_keeps_efficiency_classes() {
        let mut recs = cores(8, 1, 0);
        recs.extend(cores(0, 0, 16));
        for i in 0..16u32 {
            recs.push(RawRecord::Core { efficiency_class: 0, threads: 1, masks: vec![(0, 1u64 << (16 + i))] });
        }
        recs.push(l3_sized(36 * MB, 0xFFFF_FFFF));
        let t = build_cpu_topology(&recs, 32, 1);
        assert_eq!(t.cores.len(), 24);
        assert_eq!(t.cores[0].efficiency_class, 1);
        assert_eq!(t.cores[23].efficiency_class, 0);
        assert_eq!(t.cores[23].mask, 1 << 31);
        assert_eq!(t.l3_groups.len(), 1);
    }

    #[test]
    fn multiple_groups_or_high_cpus_are_unsupported() {
        let mut recs = cores(2, 0, 0);
        recs.push(RawRecord::Core { efficiency_class: 0, threads: 2, masks: vec![(1, 0b11)] });
        assert!(!build_cpu_topology(&recs, 6, 2).supported);
        assert_eq!(build_cpu_topology(&recs, 6, 2).cores.len(), 2);
        let high = vec![RawRecord::Core { efficiency_class: 0, threads: 1, masks: vec![(0, 1u64 << 53)] }];
        assert!(!build_cpu_topology(&high, 54, 1).supported);
    }
}
