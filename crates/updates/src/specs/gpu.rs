//! Graphics adapters: PCI ids and memory from DXGI, driver and mode from WMI.

use std::time::Instant;

use core_types::GpuSpecs;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIFactory1};

use crate::parse::cim_date;
use crate::wmi::Wmi;

/// One Win32_VideoController row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct VideoRow {
    pub name: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub pnp_id: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub refresh: Option<u32>,
}

/// One DXGI adapter reduced to what is reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Adapter {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub subsys_id: u32,
    pub revision: u32,
    pub dedicated: u64,
    pub shared: u64,
}

/// Parses `VEN_xxxx&DEV_xxxx` (case-insensitive) out of a PNP device id.
pub(crate) fn parse_ven_dev(pnp: &str) -> Option<(u32, u32)> {
    let up = pnp.to_ascii_uppercase();
    let hex4 = |tag: &str| -> Option<u32> {
        let at = up.find(tag)? + tag.len();
        let digits = up.get(at..at + 4)?;
        u32::from_str_radix(digits, 16).ok()
    };
    Some((hex4("VEN_")?, hex4("DEV_")?))
}

pub(crate) fn vendor_name(id: u32) -> Option<&'static str> {
    match id {
        0x10DE => Some("NVIDIA"),
        0x1002 => Some("AMD"),
        0x8086 => Some("Intel"),
        _ => None,
    }
}

fn apply_row(spec: &mut GpuSpecs, row: &VideoRow) {
    spec.driver_version = row.driver_version.clone();
    spec.driver_date = row.driver_date.clone();
    if let (Some(w), Some(h)) = (row.width, row.height)
        && w > 0
        && h > 0
    {
        spec.resolution = Some(format!("{w}x{h}"));
    }
    spec.refresh_hz = row.refresh.filter(|r| *r > 1);
}

/// Pairs each adapter with at most one row: by VEN/DEV first, then by exact name.
pub(crate) fn merge(adapters: &[Adapter], rows: &[VideoRow]) -> Vec<GpuSpecs> {
    let mut used = vec![false; rows.len()];
    adapters
        .iter()
        .map(|a| {
            let by_ids = rows.iter().enumerate().position(|(i, r)| {
                !used[i] && r.pnp_id.as_deref().and_then(parse_ven_dev) == Some((a.vendor_id, a.device_id))
            });
            let found = by_ids.or_else(|| {
                rows.iter().enumerate().position(|(i, r)| !used[i] && r.name.as_deref() == Some(a.name.as_str()))
            });
            let mut spec = GpuSpecs {
                name: (!a.name.is_empty()).then(|| a.name.clone()),
                vendor: vendor_name(a.vendor_id).map(str::to_owned),
                vendor_id: Some(a.vendor_id),
                device_id: Some(a.device_id),
                subsys_id: Some(a.subsys_id),
                revision: Some(a.revision),
                dedicated_vram_bytes: Some(a.dedicated),
                shared_memory_bytes: Some(a.shared),
                driver_version: None,
                driver_date: None,
                resolution: None,
                refresh_hz: None,
            };
            if let Some(i) = found {
                used[i] = true;
                apply_row(&mut spec, &rows[i]);
            }
            spec
        })
        .collect()
}

/// DXGI can list one physical GPU more than once (virtual/indirect display drivers add a second
/// adapter with its own LUID but identical ids). Adapters identical in (vendor, device, subsys,
/// revision) are capped at the number of PCI Win32_VideoController rows with that VEN/DEV;
/// with no matching PCI row (WMI failed or unmatched) the group is kept whole.
pub(crate) fn drop_phantom_adapters(adapters: Vec<Adapter>, rows: &[VideoRow]) -> Vec<Adapter> {
    let pci: Vec<(u32, u32)> = rows
        .iter()
        .filter(|r| r.pnp_id.as_deref().is_some_and(|p| p.to_ascii_uppercase().starts_with("PCI\\")))
        .filter_map(|r| r.pnp_id.as_deref().and_then(parse_ven_dev))
        .collect();
    let mut kept: Vec<Adapter> = Vec::new();
    for a in adapters {
        let cap = pci.iter().filter(|&&ids| ids == (a.vendor_id, a.device_id)).count();
        let same = kept
            .iter()
            .filter(|k| (k.vendor_id, k.device_id, k.subsys_id, k.revision) == (a.vendor_id, a.device_id, a.subsys_id, a.revision))
            .count();
        if cap == 0 || same < cap {
            kept.push(a);
        }
    }
    kept
}

/// WMI-only fallback when DXGI is unavailable.
fn from_rows(rows: &[VideoRow]) -> Vec<GpuSpecs> {
    rows.iter()
        .map(|r| {
            let ids = r.pnp_id.as_deref().and_then(parse_ven_dev);
            let mut spec = GpuSpecs {
                name: r.name.clone(),
                vendor: ids.and_then(|(v, _)| vendor_name(v)).map(str::to_owned),
                vendor_id: ids.map(|(v, _)| v),
                device_id: ids.map(|(_, d)| d),
                subsys_id: None,
                revision: None,
                dedicated_vram_bytes: None,
                shared_memory_bytes: None,
                driver_version: None,
                driver_date: None,
                resolution: None,
                refresh_hz: None,
            };
            apply_row(&mut spec, r);
            spec
        })
        .collect()
}

fn dxgi_adapters() -> Result<Vec<Adapter>, String> {
    // SAFETY: plain COM factory creation; every returned interface is dropped before returning.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| format!("{:?}", e.code()))?;
        let mut out = Vec::new();
        let mut i = 0u32;
        loop {
            let adapter = match factory.EnumAdapters1(i) {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(format!("{:?}", e.code())),
            };
            i += 1;
            let desc = adapter.GetDesc1().map_err(|e| format!("{:?}", e.code()))?;
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 || desc.VendorId == 0x1414 {
                continue;
            }
            let end = desc.Description.iter().position(|c| *c == 0).unwrap_or(desc.Description.len());
            out.push(Adapter {
                name: String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned(),
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                subsys_id: desc.SubSysId,
                revision: desc.Revision,
                dedicated: desc.DedicatedVideoMemory as u64,
                shared: desc.SharedSystemMemory as u64,
            });
        }
        Ok(out)
    }
}

fn video_rows(wmi: &Wmi, deadline: Instant) -> Result<Vec<VideoRow>, String> {
    let props = [
        "Name",
        "DriverVersion",
        "DriverDate",
        "PNPDeviceID",
        "CurrentHorizontalResolution",
        "CurrentVerticalResolution",
        "CurrentRefreshRate",
    ];
    let wql = format!("SELECT {} FROM Win32_VideoController", props.join(", "));
    let rows = wmi.query(&wql, &props, deadline)?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut c = r.into_iter();
            let mut next = || c.next().unwrap_or(crate::wmi::Val::Null);
            VideoRow {
                name: next().string(),
                driver_version: next().string(),
                driver_date: next().string().and_then(|d| cim_date(&d)),
                pnp_id: next().string(),
                width: next().u32(),
                height: next().u32(),
                refresh: next().u32(),
            }
        })
        .collect())
}

pub(crate) fn collect(wmi: Option<&Wmi>, deadline: Instant, warnings: &mut Vec<String>) -> Vec<GpuSpecs> {
    let rows = match wmi.map(|w| video_rows(w, deadline)) {
        Some(Ok(r)) => r,
        Some(Err(e)) => {
            warnings.push(format!("Win32_VideoController: {e}"));
            Vec::new()
        }
        None => Vec::new(),
    };
    match dxgi_adapters() {
        Ok(adapters) => merge(&drop_phantom_adapters(adapters, &rows), &rows),
        Err(e) => {
            warnings.push(format!("DXGI: {e}"));
            from_rows(&rows)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ven_dev() {
        assert_eq!(parse_ven_dev("PCI\\VEN_10DE&DEV_2684&SUBSYS_1"), Some((0x10DE, 0x2684)));
        assert_eq!(parse_ven_dev("pci\\ven_1002&dev_744c&subsys_2"), Some((0x1002, 0x744C)));
        assert_eq!(parse_ven_dev("ROOT\\BASIC"), None);
        assert_eq!(parse_ven_dev("PCI\\VEN_10DE&DEV_26"), None);
    }

    fn adapter(name: &str, ven: u32, dev: u32) -> Adapter {
        Adapter { name: name.into(), vendor_id: ven, device_id: dev, subsys_id: 7, revision: 0xA1, dedicated: 1, shared: 2 }
    }

    #[test]
    fn merges_by_ids_then_name_once() {
        let rows = [
            VideoRow { name: Some("AMD Radeon(TM) Graphics".into()), pnp_id: Some("PCI\\VEN_1002&DEV_164E".into()), refresh: Some(1), ..VideoRow::default() },
            VideoRow {
                name: Some("NVIDIA GeForce RTX 4090".into()),
                pnp_id: Some("PCI\\VEN_10DE&DEV_2684".into()),
                driver_version: Some("31.0.15.5222".into()),
                width: Some(2560),
                height: Some(1440),
                refresh: Some(165),
                ..VideoRow::default()
            },
        ];
        let adapters = [adapter("NVIDIA GeForce RTX 4090", 0x10DE, 0x2684), adapter("AMD Radeon(TM) Graphics", 0x1002, 0x9999)];
        let g = merge(&adapters, &rows);
        assert_eq!(g[0].vendor.as_deref(), Some("NVIDIA"));
        assert_eq!(g[0].resolution.as_deref(), Some("2560x1440"));
        assert_eq!(g[0].refresh_hz, Some(165));
        // IDs differ, so the second adapter falls back to the name match; refresh 1 -> None.
        assert_eq!(g[1].vendor.as_deref(), Some("AMD"));
        assert_eq!(g[1].refresh_hz, None);
        assert_eq!(g[1].resolution, None);
        // A row is consumed at most once.
        let again = merge(&[adapter("X", 0x10DE, 0x2684), adapter("X", 0x10DE, 0x2684)], &rows[1..]);
        assert!(again[0].driver_version.is_some());
        assert!(again[1].driver_version.is_none());
    }

    fn pci_row(pnp: &str) -> VideoRow {
        VideoRow { name: Some("GPU".into()), pnp_id: Some(pnp.into()), driver_version: Some("1.2".into()), ..VideoRow::default() }
    }

    fn meta_row() -> VideoRow {
        VideoRow { name: Some("Meta Virtual Monitor".into()), pnp_id: Some("ROOT\\DISPLAY\\0000".into()), ..VideoRow::default() }
    }

    #[test]
    fn phantom_duplicate_dropped() {
        let rows = [meta_row(), pci_row("PCI\\VEN_10DE&DEV_2C02&SUBSYS_1&REV_A1\\4&1")];
        let a = vec![adapter("RTX", 0x10DE, 0x2C02), adapter("RTX", 0x10DE, 0x2C02)];
        let kept = drop_phantom_adapters(a, &rows);
        assert_eq!(kept.len(), 1);
        let g = merge(&kept, &rows);
        assert_eq!(g.len(), 1);
        assert!(g[0].driver_version.is_some());
    }

    #[test]
    fn twin_gpus_kept() {
        let rows = [pci_row("PCI\\VEN_10DE&DEV_2C02\\4&1"), pci_row("PCI\\VEN_10DE&DEV_2C02\\4&2")];
        let a = vec![adapter("RTX", 0x10DE, 0x2C02), adapter("RTX", 0x10DE, 0x2C02)];
        assert_eq!(drop_phantom_adapters(a, &rows).len(), 2);
    }

    #[test]
    fn no_rows_keeps_all() {
        let a = vec![adapter("RTX", 0x10DE, 0x2C02), adapter("RTX", 0x10DE, 0x2C02)];
        assert_eq!(drop_phantom_adapters(a, &[]).len(), 2);
    }

    #[test]
    fn mixed_keeps_order() {
        let rows = [pci_row("PCI\\VEN_10DE&DEV_2C02\\4&1"), pci_row("PCI\\VEN_1002&DEV_164E\\4&2")];
        let a = vec![adapter("N", 0x10DE, 0x2C02), adapter("N", 0x10DE, 0x2C02), adapter("A", 0x1002, 0x164E)];
        let kept = drop_phantom_adapters(a, &rows);
        let names: Vec<&str> = kept.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["N", "A"]);
    }

    #[test]
    fn different_subsys_both_kept() {
        let rows = [pci_row("PCI\\VEN_10DE&DEV_2C02\\4&1")];
        let mut b = adapter("RTX", 0x10DE, 0x2C02);
        b.subsys_id = 8;
        let a = vec![adapter("RTX", 0x10DE, 0x2C02), b];
        assert_eq!(drop_phantom_adapters(a, &rows).len(), 2);
    }
}
