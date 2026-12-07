//! System-wide GPU usage from the "GPU Engine" performance counters (the same source as
//! Task Manager). Instances look like
//! `pid_1234_luid_0x00000000_0x0000ABCD_phys_0_eng_3_engtype_Copy`; the busiest engine
//! (summed across processes) across all adapters is reported.

use std::collections::HashMap;

/// One GPU engine: adapter (`luid_..` text), physical adapter index, engine index.
type NodeKey = (String, u32, u32);

fn parse_node_key(name: &str) -> Option<NodeKey> {
    let after_luid = &name[name.find("luid_")? + "luid_".len()..];
    let luid_end = after_luid.find("_phys_")?;
    let luid = &after_luid[..luid_end];
    if luid.is_empty() {
        return None;
    }
    let after_phys = &after_luid[luid_end + "_phys_".len()..];
    let eng_at = after_phys.find("_eng_")?;
    let phys: u32 = after_phys[..eng_at].parse().ok()?;
    let after_eng = &after_phys[eng_at + "_eng_".len()..];
    let eng_end = after_eng.find('_').unwrap_or(after_eng.len());
    let eng: u32 = after_eng[..eng_end].parse().ok()?;
    Some((luid.to_owned(), phys, eng))
}

/// Pure: items are (PDH instance name, value). Returns None if no item parses.
/// Items whose adapter LUID is in `skip` (software adapters) are ignored.
pub(crate) fn gpu_percent_from(items: &[(String, f64)], skip: &[i64]) -> Option<f32> {
    let mut nodes: HashMap<NodeKey, f64> = HashMap::new();
    for (name, value) in items {
        if !value.is_finite() {
            continue;
        }
        let Some(key) = parse_node_key(name) else { continue };
        if parse_luid(name).is_some_and(|l| skip.contains(&l)) {
            continue;
        }
        *nodes.entry(key).or_insert(0.0) += value;
    }
    let busiest = nodes.values().copied().fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))))?;
    Some(busiest.clamp(0.0, 100.0) as f32)
}

/// Parses the adapter LUID out of a PDH instance name such as
/// `…luid_0x00000000_0x00015381_phys_0…` into `(high << 32) | low` (hex, case-insensitive).
pub(crate) fn parse_luid(name: &str) -> Option<i64> {
    let after = &name[name.find("luid_")? + "luid_".len()..];
    let end = after.find("_phys_").unwrap_or(after.len());
    let mut parts = after[..end].split('_');
    let high = parse_hex32(parts.next()?)?;
    let low = parse_hex32(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((i64::from(high as i32) << 32) | i64::from(low))
}

fn parse_hex32(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))?;
    u32::from_str_radix(digits, 16).ok()
}

/// What one GPU PDH collection yields.
pub(crate) struct GpuReading {
    pub percent: Option<f32>,
    /// Distinct adapter LUIDs seen in the engine counter, sorted.
    pub engine_luids: Vec<i64>,
    /// Distinct (luid, engine index) pairs with physical adapter 0.
    pub engines: Vec<(i64, u32)>,
    /// Dedicated memory in use, summed per LUID.
    pub dedicated_used: Vec<(i64, u64)>,
}

/// Pure: items are (PDH instance name, value) for the engine and adapter-memory counters.
/// Items of adapters in `skip` are dropped before any aggregation.
pub(crate) fn reading_from(engine_items: &[(String, f64)], memory_items: &[(String, f64)], skip: &[i64]) -> GpuReading {
    let skipped = |name: &str| parse_luid(name).is_some_and(|l| skip.contains(&l));
    let mut engines: Vec<(i64, u32)> = Vec::new();
    for (name, _) in engine_items {
        let Some((_, phys, eng)) = parse_node_key(name) else { continue };
        if phys != 0 || skipped(name) {
            continue;
        }
        let Some(luid) = parse_luid(name) else { continue };
        engines.push((luid, eng));
    }
    engines.sort_unstable();
    engines.dedup();
    let mut engine_luids: Vec<i64> = engines.iter().map(|&(luid, _)| luid).collect();
    engine_luids.dedup();

    let mut used: HashMap<i64, u64> = HashMap::new();
    for (name, value) in memory_items {
        if !value.is_finite() || *value < 0.0 {
            continue;
        }
        let Some(luid) = parse_luid(name) else { continue };
        if skip.contains(&luid) {
            continue;
        }
        let slot = used.entry(luid).or_insert(0);
        *slot = slot.saturating_add(*value as u64);
    }
    let mut dedicated_used: Vec<(i64, u64)> = used.into_iter().collect();
    dedicated_used.sort_unstable();

    GpuReading { percent: gpu_percent_from(engine_items, skip), engine_luids, engines, dedicated_used }
}

#[cfg(windows)]
mod probe {
    use super::{GpuReading, reading_from};
    use windows::Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
        PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW,
    };
    use windows::core::{PCWSTR, w};

    pub(crate) struct GpuProbe {
        query: PDH_HQUERY,
        engine: PDH_HCOUNTER,
        /// None when the adapter-memory counter couldn't be added; VRAM is then simply unavailable.
        memory: Option<PDH_HCOUNTER>,
        /// u64 elements so the buffer is aligned for `PDH_FMT_COUNTERVALUE_ITEM_W`.
        buf: Vec<u64>,
        /// LUIDs of software adapters (Microsoft Basic Render Driver), excluded from every reading.
        skip: Vec<i64>,
    }

    // PDH handles are plain tokens with no thread affinity; the probe is only ever used by one thread at a time.
    unsafe impl Send for GpuProbe {}

    impl GpuProbe {
        pub(crate) fn open() -> Option<Self> {
            let mut query = PDH_HQUERY::default();
            // SAFETY: out-pointer is valid; a null data source means real-time data.
            if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
                return None;
            }
            let mut engine = PDH_HCOUNTER::default();
            // SAFETY: `query` was opened above; the path is a static NUL-terminated string.
            let added =
                unsafe { PdhAddEnglishCounterW(query, w!(r"\GPU Engine(*)\Utilization Percentage"), 0, &mut engine) };
            if added != 0 {
                // SAFETY: closing the query we opened.
                unsafe { PdhCloseQuery(query) };
                return None;
            }
            let mut memory_counter = PDH_HCOUNTER::default();
            // SAFETY: `query` is open; the path is a static NUL-terminated string.
            let memory_added = unsafe {
                PdhAddEnglishCounterW(query, w!(r"\GPU Adapter Memory(*)\Dedicated Usage"), 0, &mut memory_counter)
            };
            let memory = (memory_added == 0).then_some(memory_counter);
            // SAFETY: `query` is open. Priming sample: rate counters need two collections.
            if unsafe { PdhCollectQueryData(query) } != 0 {
                // SAFETY: closing the query we opened.
                unsafe { PdhCloseQuery(query) };
                return None;
            }
            Some(Self { query, engine, memory, buf: Vec::new(), skip: crate::gpu_kmt::software_luids() })
        }

        /// One collection, then a formatted array per counter. The engine counter failing gives None;
        /// the memory counter failing only empties `dedicated_used`.
        pub(crate) fn read(&mut self) -> Option<GpuReading> {
            // SAFETY: `query` is open for the life of `self`.
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return None;
            }
            let engine_items = read_counter(self.engine, &mut self.buf)?;
            let memory_items = self.memory.and_then(|c| read_counter(c, &mut self.buf)).unwrap_or_default();
            Some(reading_from(&engine_items, &memory_items, &self.skip))
        }
    }

    /// Returns every valid (instance name, value) pair of an already-collected counter.
    fn read_counter(counter: PDH_HCOUNTER, buf: &mut Vec<u64>) -> Option<Vec<(String, f64)>> {
        for _ in 0..2 {
            let mut size = 0u32;
            let mut count = 0u32;
            // SAFETY: a null buffer with size 0 asks PDH for the required size.
            let status = unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None) };
            if status != PDH_MORE_DATA {
                return None;
            }
            buf.clear();
            buf.resize((size as usize).div_ceil(8).max(1), 0);
            // SAFETY: `buf` holds at least `size` bytes and is 8-aligned.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    Some(buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>()),
                )
            };
            if status == PDH_MORE_DATA {
                continue;
            }
            if status != 0 {
                return None;
            }
            return parse(buf, size, count);
        }
        None
    }

    fn parse(buf: &[u64], size: u32, count: u32) -> Option<Vec<(String, f64)>> {
        let count = count as usize;
        let needed = count.checked_mul(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>())?;
        if needed > size as usize || size as usize > buf.len() * 8 {
            return None;
        }
        let base = buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let mut items = Vec::with_capacity(count);
        for i in 0..count {
            // SAFETY: `i < count` and the bounds check above keep the item inside `buf`.
            let item = unsafe { &*base.add(i) };
            if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA && item.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA {
                continue;
            }
            if item.szName.is_null() {
                continue;
            }
            // SAFETY: PDH wrote a NUL-terminated name into the same buffer.
            let Ok(name) = (unsafe { item.szName.to_string() }) else { continue };
            // SAFETY: the format was PDH_FMT_DOUBLE, so `doubleValue` is the active field.
            let value = unsafe { item.FmtValue.Anonymous.doubleValue };
            items.push((name, value));
        }
        Some(items)
    }

    impl Drop for GpuProbe {
        fn drop(&mut self) {
            // SAFETY: closing the query we opened; counters are freed with it.
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

#[cfg(windows)]
pub(crate) use probe::GpuProbe;

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, v: f64) -> (String, f64) {
        (name.to_owned(), v)
    }

    fn name(pid: u32, luid_lo: &str, eng: u32, ty: &str) -> String {
        format!("pid_{pid}_luid_0x00000000_{luid_lo}_phys_0_eng_{eng}_engtype_{ty}")
    }

    #[test]
    fn sums_per_node_and_takes_max_over_nodes() {
        let a = "0x0000AAAA";
        let b = "0x0000BBBB";
        let items = vec![
            // adapter A: two Copy engines (NOT summed together), 3D summed over pids = 30
            item(&name(1, a, 1, "Copy"), 10.0),
            item(&name(2, a, 1, "Copy"), 5.0),
            item(&name(1, a, 2, "Copy"), 12.0),
            item(&name(1, a, 0, "3D"), 20.0),
            item(&name(2, a, 0, "3D"), 10.0),
            item(&name(3, a, 3, "Video Decode"), 8.0),
            item(&name(3, a, 4, "Video Codec"), 7.0),
            // adapter B
            item(&name(1, b, 0, "3D"), 25.0),
        ];
        assert_eq!(gpu_percent_from(&items, &[]), Some(30.0));

        let mut with_busy_b = items.clone();
        with_busy_b.push(item(&name(9, b, 0, "3D"), 40.0));
        assert_eq!(gpu_percent_from(&with_busy_b, &[]), Some(65.0));

        let copies_only = vec![item(&name(1, a, 1, "Copy"), 10.0), item(&name(1, a, 2, "Copy"), 12.0)];
        assert_eq!(gpu_percent_from(&copies_only, &[]), Some(12.0));
    }

    #[test]
    fn same_engine_index_on_different_adapters_is_separate() {
        let items = vec![item(&name(1, "0x0000AAAA", 0, "3D"), 20.0), item(&name(1, "0x0000BBBB", 0, "3D"), 25.0)];
        assert_eq!(gpu_percent_from(&items, &[]), Some(25.0));
    }

    #[test]
    fn clamps_to_100() {
        let items = vec![item(&name(1, "0x1", 0, "3D"), 80.0), item(&name(2, "0x1", 0, "3D"), 70.0)];
        assert_eq!(gpu_percent_from(&items, &[]), Some(100.0));
    }

    #[test]
    fn ignores_unparseable_and_nan() {
        let items = vec![
            item("garbage", 50.0),
            item("pid_1_luid_0x0_0x1_phys_x_eng_1_engtype_3D", 50.0),
            item(&name(1, "0x1", 0, "3D"), f64::NAN),
            item(&name(1, "0x1", 1, "3D"), 12.5),
        ];
        assert_eq!(gpu_percent_from(&items, &[]), Some(12.5));
    }

    #[test]
    fn parse_luid_packs_high_and_low() {
        assert_eq!(parse_luid("luid_0x00000000_0x00015381_phys_0"), Some(0x15381));
        assert_eq!(parse_luid("pid_4_luid_0x00000001_0x0000ABcd_phys_0_eng_0_engtype_3D"), Some((1i64 << 32) | 0xABCD));
        assert_eq!(parse_luid("luid_0xFFFFFFFF_0xFFFFFFFF_phys_0"), Some((-1i64 << 32) | 0xFFFF_FFFF));
        assert_eq!(parse_luid("luid_0x00000000_0x00015381"), Some(0x15381));
        assert_eq!(parse_luid("luid_zz_0x1_phys_0"), None);
        assert_eq!(parse_luid("luid_0x1_phys_0"), None);
        assert_eq!(parse_luid("nothing"), None);
    }

    #[test]
    fn reading_collects_engines_luids_and_memory() {
        let engines = vec![
            item(&name(1, "0x0000AAAA", 0, "3D"), 20.0),
            item(&name(2, "0x0000AAAA", 0, "3D"), 5.0),
            item(&name(1, "0x0000AAAA", 3, "Copy"), 1.0),
            item(&name(1, "0x0000BBBB", 0, "3D"), 25.0),
            item("pid_1_luid_0x00000000_0x0000CCCC_phys_1_eng_0_engtype_3D", 1.0),
            item("garbage", 1.0),
        ];
        let memory = vec![
            item("luid_0x00000000_0x0000AAAA_phys_0", 1000.0),
            item("luid_0x00000000_0x0000AAAA_phys_1", 500.0),
            item("luid_0x00000000_0x0000BBBB_phys_0", f64::NAN),
            item("junk", 5.0),
        ];
        let r = reading_from(&engines, &memory, &[]);
        assert_eq!(r.percent, Some(25.0));
        assert_eq!(r.engine_luids, vec![0xAAAA, 0xBBBB]);
        assert_eq!(r.engines, vec![(0xAAAA, 0), (0xAAAA, 3), (0xBBBB, 0)]);
        assert_eq!(r.dedicated_used, vec![(0xAAAA, 1500)]);
    }

    #[test]
    fn empty_or_all_invalid_is_none() {
        assert_eq!(gpu_percent_from(&[], &[]), None);
        assert_eq!(gpu_percent_from(&[item("nope", 1.0)], &[]), None);
        assert_eq!(gpu_percent_from(&[item(&name(1, "0x1", 0, "3D"), f64::NAN)], &[]), None);
    }

    #[test]
    fn skipped_adapter_is_excluded() {
        let brd = 0xBBBB_i64;
        let items = vec![item(&name(1, "0x0000BBBB", 0, "3D"), 90.0), item(&name(1, "0x0000AAAA", 0, "3D"), 10.0)];
        assert_eq!(gpu_percent_from(&items, &[brd]), Some(10.0));
        assert_eq!(gpu_percent_from(&items, &[]), Some(90.0));

        let only = vec![item(&name(1, "0x0000BBBB", 0, "3D"), 90.0)];
        let memory = vec![item("luid_0x00000000_0x0000BBBB_phys_0", 100.0)];
        let r = reading_from(&only, &memory, &[brd]);
        assert_eq!(r.percent, None);
        assert!(!r.engine_luids.contains(&brd));
        assert!(r.engines.is_empty());
        assert!(r.dedicated_used.is_empty());
    }
}
