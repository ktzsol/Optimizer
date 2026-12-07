//! Effective CPU clock (Task Manager's "Speed"): the processor base frequency times
//! `% Processor Performance`, both from the "Processor Information" performance counters.

/// Pure: base MHz × performance % / 100, rounded. None for non-finite or nonsensical input.
pub(crate) fn effective_mhz(base_mhz: f64, perf_pct: f64) -> Option<u32> {
    if !base_mhz.is_finite() || !perf_pct.is_finite() || base_mhz <= 0.0 || perf_pct < 0.0 {
        return None;
    }
    let mhz = (base_mhz * perf_pct / 100.0).round();
    if mhz > f64::from(u32::MAX) {
        return None;
    }
    (mhz >= 1.0).then_some(mhz as u32)
}

#[cfg(windows)]
mod probe {
    use super::effective_mhz;
    use windows::Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER,
        PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
        PdhOpenQueryW,
    };
    use windows::core::{PCWSTR, w};

    /// `PDH_FMT_NOCAP100`: without it PDH caps "% Processor Performance" at 100 while boosting.
    const FMT_NOCAP100: u32 = 0x0000_8000;

    pub(crate) struct CpuClockProbe {
        query: PDH_HQUERY,
        frequency: PDH_HCOUNTER,
        performance: PDH_HCOUNTER,
    }

    // PDH handles are plain tokens with no thread affinity; the probe is only ever used by one thread at a time.
    unsafe impl Send for CpuClockProbe {}

    impl CpuClockProbe {
        pub(crate) fn open() -> Option<Self> {
            let mut query = PDH_HQUERY::default();
            // SAFETY: out-pointer is valid; a null data source means real-time data.
            if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
                return None;
            }
            let mut frequency = PDH_HCOUNTER::default();
            let mut performance = PDH_HCOUNTER::default();
            // SAFETY: `query` was opened above; the paths are static NUL-terminated strings.
            let added = unsafe {
                PdhAddEnglishCounterW(query, w!(r"\Processor Information(_Total)\Processor Frequency"), 0, &mut frequency)
                    == 0
                    && PdhAddEnglishCounterW(
                        query,
                        w!(r"\Processor Information(_Total)\% Processor Performance"),
                        0,
                        &mut performance,
                    ) == 0
            };
            // SAFETY: `query` is open. Priming sample: rate counters need two collections.
            if !added || unsafe { PdhCollectQueryData(query) } != 0 {
                // SAFETY: closing the query we opened.
                unsafe { PdhCloseQuery(query) };
                return None;
            }
            Some(Self { query, frequency, performance })
        }

        pub(crate) fn read(&mut self) -> Option<u32> {
            // SAFETY: `query` is open for the life of `self`.
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return None;
            }
            let base = formatted(self.frequency, PDH_FMT_DOUBLE)?;
            let perf = formatted(self.performance, PDH_FMT(PDH_FMT_DOUBLE.0 | FMT_NOCAP100))?;
            effective_mhz(base, perf)
        }
    }

    fn formatted(counter: PDH_HCOUNTER, format: PDH_FMT) -> Option<f64> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: `counter` belongs to an open query; the out-pointer is valid.
        let status = unsafe { PdhGetFormattedCounterValue(counter, format, None, &mut value) };
        if status != 0 || (value.CStatus != PDH_CSTATUS_VALID_DATA && value.CStatus != PDH_CSTATUS_NEW_DATA) {
            return None;
        }
        // SAFETY: the format was PDH_FMT_DOUBLE, so `doubleValue` is the active field.
        Some(unsafe { value.Anonymous.doubleValue })
    }

    impl Drop for CpuClockProbe {
        fn drop(&mut self) {
            // SAFETY: closing the query we opened; counters are freed with it.
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

#[cfg(windows)]
pub(crate) use probe::CpuClockProbe;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_mhz_rules() {
        assert_eq!(effective_mhz(3600.0, 100.0), Some(3600));
        assert_eq!(effective_mhz(3600.0, 137.5), Some(4950));
        assert_eq!(effective_mhz(3600.0, 0.0), None);
        assert_eq!(effective_mhz(0.0, 100.0), None);
        assert_eq!(effective_mhz(-1.0, 100.0), None);
        assert_eq!(effective_mhz(3600.0, -1.0), None);
        assert_eq!(effective_mhz(f64::NAN, 100.0), None);
        assert_eq!(effective_mhz(3600.0, f64::INFINITY), None);
    }
}
