//! GPU clock and temperature for the main adapter via D3DKMT perf data, plus DXGI to pick the
//! adapter and learn its dedicated VRAM size.

/// Pure: restrict to candidates whose LUID is in `active` if any is, then take the largest
/// dedicated memory; a tie goes to the earliest candidate.
pub(crate) fn choose_adapter(cands: &[(i64, u64)], active: &[i64]) -> Option<(i64, u64)> {
    let any_active = cands.iter().any(|(luid, _)| active.contains(luid));
    let mut best: Option<(i64, u64)> = None;
    for &(luid, dedicated) in cands {
        if any_active && !active.contains(&luid) {
            continue;
        }
        if best.is_none_or(|(_, b)| dedicated > b) {
            best = Some((luid, dedicated));
        }
    }
    best
}

/// One poll of the main adapter's perf data.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct KmtReading {
    pub core_mhz: Option<u32>,
    pub temp_c: Option<f32>,
    pub mem_mhz: Option<u32>,
}

/// Raw D3DKMT values for the GPU detail view; zeros mean "not reported" (decoded in `gpu_details`).
#[derive(Debug, Clone, Default)]
pub(crate) struct KmtDetailRaw {
    pub(crate) temp_deci_c: u32,
    pub(crate) fan_rpm: u32,
    /// `D3DKMT_NODE_PERFDATA.Voltage` (mV) of every node that answered.
    pub(crate) node_mv: Vec<u32>,
}

/// Pure: 0 → None; otherwise round(hz / 1e6) saturating to u32.
pub(crate) fn mhz_from_hz(hz: u64) -> Option<u32> {
    if hz == 0 {
        return None;
    }
    let mhz = hz.saturating_add(500_000) / 1_000_000;
    Some(u32::try_from(mhz).unwrap_or(u32::MAX))
}

#[cfg(windows)]
mod probe {
    use std::ffi::c_void;

    use windows::Wdk::Graphics::Direct3D::{
        D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTERADDRESS, D3DKMT_CLOSEADAPTER, D3DKMT_NODE_PERFDATA, D3DKMT_OPENADAPTERFROMLUID,
        D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
        KMTQAITYPE_ADAPTERADDRESS, KMTQAITYPE_ADAPTERADDRESS_RENDER, KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_NODEPERFDATA, KMTQUERYADAPTERINFOTYPE,
    };
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};

    /// Microsoft's software adapter ("Basic Render Driver").
    const VENDOR_MICROSOFT: u32 = 0x1414;

    /// Every DXGI adapter as (is software / Microsoft, packed LUID, dedicated VRAM bytes), in enumeration order.
    fn dxgi_adapters() -> Vec<(bool, i64, u64)> {
        let mut out = Vec::new();
        // SAFETY: plain COM factory creation; the interface is released when dropped.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return out };
        let mut index = 0u32;
        // SAFETY: `factory` is a live COM object; enumeration ends with an error at the end of the list.
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
            index += 1;
            // SAFETY: `adapter` is a live COM object.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
            let software = desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 || desc.VendorId == VENDOR_MICROSOFT;
            let luid = ((desc.AdapterLuid.HighPart as i64) << 32) | (desc.AdapterLuid.LowPart as i64);
            out.push((software, luid, desc.DedicatedVideoMemory as u64));
        }
        out
    }

    /// Hardware adapters in DXGI enumeration order as (packed LUID, dedicated VRAM bytes).
    pub(crate) fn dxgi_candidates() -> Vec<(i64, u64)> {
        dxgi_adapters().into_iter().filter(|&(software, ..)| !software).map(|(_, luid, vram)| (luid, vram)).collect()
    }

    /// Packed LUIDs of the software adapters (Microsoft Basic Render Driver and friends), the inverse of `dxgi_candidates`.
    pub(crate) fn software_luids() -> Vec<i64> {
        dxgi_adapters().into_iter().filter(|&(software, ..)| software).map(|(_, luid, _)| luid).collect()
    }

    /// One hardware DXGI adapter as the GPU detail view lists it.
    #[derive(Debug, Clone)]
    pub(crate) struct DxgiGpu {
        pub(crate) name: String,
        pub(crate) vendor_id: u32,
        pub(crate) device_id: u32,
        pub(crate) subsys_id: u32,
        /// Packed LUID (`high << 32 | low`).
        pub(crate) luid: i64,
    }

    /// Hardware adapters in DXGI enumeration order (software adapters and Microsoft's 0x1414 skipped, one entry per
    /// LUID), with the ids and description `GpuSpecs` carries.
    pub(crate) fn dxgi_gpus() -> Vec<DxgiGpu> {
        let mut out: Vec<DxgiGpu> = Vec::new();
        // SAFETY: plain COM factory creation; the interface is released when dropped.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return out };
        let mut index = 0u32;
        // SAFETY: `factory` is a live COM object; enumeration ends with an error at the end of the list.
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
            index += 1;
            // SAFETY: `adapter` is a live COM object.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 || desc.VendorId == VENDOR_MICROSOFT {
                continue;
            }
            let luid = ((desc.AdapterLuid.HighPart as i64) << 32) | (desc.AdapterLuid.LowPart as i64);
            if out.iter().any(|g| g.luid == luid) {
                continue;
            }
            let end = desc.Description.iter().position(|c| *c == 0).unwrap_or(desc.Description.len());
            out.push(DxgiGpu {
                name: String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned(),
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                subsys_id: desc.SubSysId,
                luid,
            });
        }
        out
    }

    /// Most node ordinals probed for voltage; ordinals past the adapter's real node count fail the query.
    const MAX_NODES: u32 = 64;

    pub(crate) struct KmtAdapter {
        handle: u32,
        nodes: Vec<u32>,
    }

    // The handle is a plain token with no thread affinity; the adapter is only used by one thread at a time.
    unsafe impl Send for KmtAdapter {}

    impl KmtAdapter {
        pub(crate) fn open(luid: i64, nodes: Vec<u32>) -> Option<Self> {
            let mut open = D3DKMT_OPENADAPTERFROMLUID {
                AdapterLuid: LUID { LowPart: luid as u32, HighPart: (luid >> 32) as i32 },
                hAdapter: 0,
            };
            // SAFETY: `open` is a valid, initialised in/out struct.
            let status = unsafe { D3DKMTOpenAdapterFromLuid(&mut open) };
            if !status.is_ok() || open.hAdapter == 0 {
                return None;
            }
            Some(Self { handle: open.hAdapter, nodes })
        }

        /// Core clock, temperature and VRAM clock; each is None when the driver doesn't report it.
        pub(crate) fn read(&self) -> super::KmtReading {
            let (temp_c, mem_mhz) = self.read_adapter();
            super::KmtReading { core_mhz: self.read_clock(), temp_c, mem_mhz }
        }

        /// PCI (bus, device, function) of the adapter: KMTQAITYPE_ADAPTERADDRESS, then the RENDER variant when the
        /// driver reports the all-ones "unknown" address. None when both fail or stay unknown.
        pub(crate) fn pci_address(&self) -> Option<(u32, u32, u32)> {
            [KMTQAITYPE_ADAPTERADDRESS, KMTQAITYPE_ADAPTERADDRESS_RENDER].into_iter().find_map(|kind| {
                let mut data = D3DKMT_ADAPTERADDRESS::default();
                let ok = self.query(kind, (&raw mut data).cast::<c_void>(), size_of::<D3DKMT_ADAPTERADDRESS>());
                (ok && data.BusNumber != u32::MAX).then_some((data.BusNumber, data.DeviceNumber, data.FunctionNumber))
            })
        }

        /// Raw temperature (deci-°C), fan RPM and per-node voltages (mV) for the GPU detail view: one adapter
        /// perf-data query plus node perf-data for ordinals 0.. until the first failure (at most 64). The caller
        /// treats 0 as "not reported". None when the adapter perf-data query itself fails.
        pub(crate) fn detail_raw(&self) -> Option<super::KmtDetailRaw> {
            let mut data = D3DKMT_ADAPTER_PERFDATA { PhysicalAdapterIndex: 0, ..Default::default() };
            if !self.query(
                KMTQAITYPE_ADAPTERPERFDATA,
                (&raw mut data).cast::<c_void>(),
                size_of::<D3DKMT_ADAPTER_PERFDATA>(),
            ) {
                return None;
            }
            let mut node_mv = Vec::new();
            for ordinal in 0..MAX_NODES {
                let Some(node) = self.query_node(ordinal) else { break };
                node_mv.push(node.Voltage);
            }
            Some(super::KmtDetailRaw { temp_deci_c: data.Temperature, fan_rpm: data.FanRPM, node_mv })
        }

        fn query(&self, kind: KMTQUERYADAPTERINFOTYPE, data: *mut c_void, size: usize) -> bool {
            let Ok(size) = u32::try_from(size) else { return false };
            let mut q = D3DKMT_QUERYADAPTERINFO {
                hAdapter: self.handle,
                Type: kind,
                pPrivateDriverData: data,
                PrivateDriverDataSize: size,
            };
            // SAFETY: `data` points at a live buffer of at least `size` bytes owned by the caller.
            unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok()
        }

        fn query_node(&self, ordinal: u32) -> Option<D3DKMT_NODE_PERFDATA> {
            let mut data = D3DKMT_NODE_PERFDATA { NodeOrdinal: ordinal, ..Default::default() };
            self.query(
                KMTQAITYPE_NODEPERFDATA,
                (&raw mut data).cast::<c_void>(),
                size_of::<D3DKMT_NODE_PERFDATA>(),
            )
            .then_some(data)
        }

        fn read_clock(&self) -> Option<u32> {
            let mut best: Option<u64> = None;
            for &node in &self.nodes {
                let Some(data) = self.query_node(node) else { continue };
                if data.Frequency > 0 {
                    best = Some(best.map_or(data.Frequency, |b| b.max(data.Frequency)));
                }
            }
            u32::try_from(best? / 1_000_000).ok()
        }

        /// (temperature °C, VRAM clock MHz) from one adapter perf-data query.
        fn read_adapter(&self) -> (Option<f32>, Option<u32>) {
            let mut data = D3DKMT_ADAPTER_PERFDATA { PhysicalAdapterIndex: 0, ..Default::default() };
            if !self.query(
                KMTQAITYPE_ADAPTERPERFDATA,
                (&raw mut data).cast::<c_void>(),
                size_of::<D3DKMT_ADAPTER_PERFDATA>(),
            ) {
                return (None, None);
            }
            let temp = (data.Temperature != 0).then(|| data.Temperature as f32 / 10.0);
            (temp, super::mhz_from_hz(data.MemoryFrequency))
        }
    }

    impl Drop for KmtAdapter {
        fn drop(&mut self) {
            let close = D3DKMT_CLOSEADAPTER { hAdapter: self.handle };
            // SAFETY: closing the handle opened in `open`.
            let _ = unsafe { D3DKMTCloseAdapter(&close) };
        }
    }
}

#[cfg(windows)]
pub(crate) use probe::{DxgiGpu, KmtAdapter, dxgi_candidates, dxgi_gpus, software_luids};
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mhz_from_hz_rounds() {
        assert_eq!(mhz_from_hz(0), None);
        assert_eq!(mhz_from_hz(18_001_000_000), Some(18001));
        assert_eq!(mhz_from_hz(405_499_999), Some(405));
        assert_eq!(mhz_from_hz(405_500_000), Some(406));
    }

    #[test]
    fn prefers_active_then_largest_then_earliest() {
        let cands = [(1, 100), (2, 400), (3, 400)];
        assert_eq!(choose_adapter(&cands, &[]), Some((2, 400)));
        assert_eq!(choose_adapter(&cands, &[1]), Some((1, 100)));
        assert_eq!(choose_adapter(&cands, &[1, 3]), Some((3, 400)));
        assert_eq!(choose_adapter(&cands, &[2, 3]), Some((2, 400)));
        assert_eq!(choose_adapter(&cands, &[99]), Some((2, 400)));
        assert_eq!(choose_adapter(&[], &[1]), None);
    }
}
