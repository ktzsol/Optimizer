//! Physical disks (Storage Management WMI) and the OS (CIMV2).

use std::time::Instant;

use core_types::{DiskHealth, DiskHealthStatus, DiskSpecs, HealthSource, OsSpecs};

use super::nvme::{NvmeHealth, QueryError};
use crate::wmi::{Wmi, cell};

pub(crate) fn media_type(code: u32) -> Option<&'static str> {
    match code {
        3 => Some("HDD"),
        4 => Some("SSD"),
        5 => Some("SCM"),
        _ => None,
    }
}

pub(crate) fn bus_type(code: u32) -> Option<&'static str> {
    match code {
        1 => Some("SCSI"),
        3 => Some("ATA"),
        6 => Some("Fibre Channel"),
        7 => Some("USB"),
        8 => Some("RAID"),
        10 => Some("SAS"),
        11 => Some("SATA"),
        12 => Some("SD"),
        13 => Some("MMC"),
        15 => Some("Virtual"),
        17 => Some("NVMe"),
        _ => None,
    }
}

/// One MSFT_PhysicalDisk row with what the reliability association needs.
pub(crate) struct DiskRow {
    pub spec: DiskSpecs,
    /// The PhysicalDrive number.
    pub device_id: Option<String>,
    /// `__RELPATH` of the row, or a path built from the ObjectId key when WMI returns none.
    pub relpath: Option<String>,
}

/// Backslash and double quote escaped for use inside a double-quoted WQL/object-path string.
pub(crate) fn escape_path_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub(crate) fn physical_disk_path(object_id: &str) -> String {
    format!("MSFT_PhysicalDisk.ObjectId=\"{}\"", escape_path_value(object_id))
}

/// Same query as `read_disks` plus the DeviceId (the PhysicalDrive number) and the object path. Needs a
/// connection to `ROOT\Microsoft\Windows\Storage`.
pub(crate) fn read_disk_rows(wmi: &Wmi, deadline: Instant) -> Result<Vec<DiskRow>, String> {
    let select = ["FriendlyName", "MediaType", "BusType", "Size", "FirmwareVersion", "DeviceId", "ObjectId"];
    let wql = format!("SELECT {} FROM MSFT_PhysicalDisk", select.join(", "));
    // `__RELPATH` is a system property: not selectable, but readable by name.
    let props = ["FriendlyName", "MediaType", "BusType", "Size", "FirmwareVersion", "DeviceId", "ObjectId", "__RELPATH"];
    let rows = wmi.query(&wql, &props, deadline)?;
    Ok(rows
        .iter()
        .map(|r| DiskRow {
            spec: DiskSpecs {
                model: cell(r, 0).string(),
                media_type: cell(r, 1).u32().and_then(media_type).map(str::to_owned),
                bus_type: cell(r, 2).u32().and_then(bus_type).map(str::to_owned),
                size_bytes: cell(r, 3).u64(),
                firmware: cell(r, 4).string(),
            },
            device_id: cell(r, 5).string(),
            relpath: cell(r, 7).string().or_else(|| cell(r, 6).string().map(|o| physical_disk_path(&o))),
        })
        .collect())
}

/// Needs a connection to `ROOT\Microsoft\Windows\Storage`.
pub(crate) fn read_disks(wmi: &Wmi, deadline: Instant) -> Result<Vec<DiskSpecs>, String> {
    Ok(read_disk_rows(wmi, deadline)?.into_iter().map(|d| d.spec).collect())
}

/// One MSFT_StorageReliabilityCounter row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reliability {
    pub temperature_c: Option<i32>,
    pub wear: Option<u32>,
    pub power_on_hours: Option<u64>,
    pub read_errors: Option<u64>,
    pub write_errors: Option<u64>,
}

/// The reliability counter of one disk, through the association (plain enumeration of the class returns
/// nothing). Needs a connection to `ROOT\Microsoft\Windows\Storage`. Zero rows -> `Ok(None)`.
pub(crate) fn read_reliability_for(wmi: &Wmi, relpath: &str, deadline: Instant) -> Result<Option<Reliability>, String> {
    let props = ["Temperature", "Wear", "PowerOnHours", "ReadErrorsTotal", "WriteErrorsTotal"];
    let by_class = format!("ASSOCIATORS OF {{{relpath}}} WHERE ResultClass = MSFT_StorageReliabilityCounter");
    let rows = match wmi.query(&by_class, &props, deadline) {
        Ok(r) => r,
        Err(_) => {
            let by_assoc =
                format!("ASSOCIATORS OF {{{relpath}}} WHERE AssocClass = MSFT_PhysicalDiskToStorageReliabilityCounter");
            wmi.query(&by_assoc, &props, deadline)?
        }
    };
    Ok(rows.first().map(|r| Reliability {
        temperature_c: cell(r, 0).u32().filter(|t| *t != 0).and_then(|t| i32::try_from(t).ok()),
        wear: cell(r, 1).u32(),
        power_on_hours: cell(r, 2).u64(),
        read_errors: cell(r, 3).u64(),
        write_errors: cell(r, 4).u64(),
    }))
}

/// Combines the NVMe and WMI answers for one disk. Pure.
pub(crate) fn resolve_health(
    nvme: Option<&Result<NvmeHealth, QueryError>>,
    wmi_row: Option<&Reliability>,
    wmi_failed: bool,
    elevated: bool,
) -> (Option<DiskHealth>, DiskHealthStatus) {
    let blank = |source| DiskHealth {
        source,
        temperature_c: None,
        percentage_used: None,
        available_spare_pct: None,
        available_spare_threshold_pct: None,
        power_on_hours: None,
        data_read_bytes: None,
        data_written_bytes: None,
        media_errors: None,
        unsafe_shutdowns: None,
        critical_warning: None,
        read_errors: None,
        write_errors: None,
    };
    if let Some(Ok(n)) = nvme {
        let mut h = DiskHealth {
            temperature_c: n.temperature_c,
            percentage_used: n.percentage_used,
            available_spare_pct: n.available_spare_pct,
            available_spare_threshold_pct: n.available_spare_threshold_pct,
            power_on_hours: n.power_on_hours,
            data_read_bytes: n.data_read_bytes,
            data_written_bytes: n.data_written_bytes,
            media_errors: n.media_errors,
            unsafe_shutdowns: n.unsafe_shutdowns,
            critical_warning: n.critical_warning,
            ..blank(HealthSource::Nvme)
        };
        if let Some(w) = wmi_row {
            h.temperature_c = h.temperature_c.or(w.temperature_c);
            h.percentage_used = h.percentage_used.or(w.wear);
            h.power_on_hours = h.power_on_hours.or(w.power_on_hours);
            h.read_errors = h.read_errors.or(w.read_errors);
            h.write_errors = h.write_errors.or(w.write_errors);
        }
        return (Some(h), DiskHealthStatus::Ok);
    }
    if let Some(w) = wmi_row
        && (w.temperature_c.is_some()
            || w.wear.is_some()
            || w.power_on_hours.is_some()
            || w.read_errors.is_some()
            || w.write_errors.is_some())
    {
        let h = DiskHealth {
            temperature_c: w.temperature_c,
            percentage_used: w.wear,
            power_on_hours: w.power_on_hours,
            read_errors: w.read_errors,
            write_errors: w.write_errors,
            ..blank(HealthSource::Wmi)
        };
        return (Some(h), DiskHealthStatus::Ok);
    }
    // A drive that did not answer in time is a failure, not a permissions issue.
    if matches!(nvme, Some(Err(QueryError::TimedOut))) {
        return (None, DiskHealthStatus::Failed);
    }
    if !elevated {
        return (None, DiskHealthStatus::NeedsAdmin);
    }
    if matches!(nvme, Some(Err(_))) || wmi_failed {
        return (None, DiskHealthStatus::Failed);
    }
    (None, DiskHealthStatus::NotReported)
}

/// Needs a connection to `ROOT\CIMV2`.
pub(crate) fn read_os(wmi: &Wmi, deadline: Instant) -> Result<OsSpecs, String> {
    let props = ["Caption", "Version", "BuildNumber", "OSArchitecture"];
    let wql = format!("SELECT {} FROM Win32_OperatingSystem", props.join(", "));
    let rows = wmi.query(&wql, &props, deadline)?;
    let r = rows.first().ok_or_else(|| "no rows".to_owned())?;
    Ok(OsSpecs { name: cell(r, 0).string(), version: cell(r, 1).string(), build: cell(r, 2).string(), architecture: cell(r, 3).string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_tables() {
        assert_eq!(media_type(4), Some("SSD"));
        assert_eq!(media_type(0), None);
        assert_eq!(bus_type(17), Some("NVMe"));
        assert_eq!(bus_type(11), Some("SATA"));
        assert_eq!(bus_type(2), None);
    }

    fn nvme_health() -> NvmeHealth {
        NvmeHealth { temperature_c: Some(40), percentage_used: Some(3), ..NvmeHealth::default() }
    }

    fn rel() -> Reliability {
        Reliability {
            temperature_c: Some(35),
            wear: Some(9),
            power_on_hours: Some(100),
            read_errors: Some(1),
            write_errors: Some(2),
        }
    }

    #[test]
    fn path_escaping() {
        assert_eq!(escape_path_value("a\\b\"c"), "a\\\\b\\\"c");
        assert_eq!(physical_disk_path("{1}\\x"), "MSFT_PhysicalDisk.ObjectId=\"{1}\\\\x\"");
    }

    #[test]
    fn nvme_ok_with_wmi_fill() {
        let n = Ok(nvme_health());
        let (h, st) = resolve_health(Some(&n), Some(&rel()), false, false);
        let h = h.unwrap();
        assert_eq!(st, DiskHealthStatus::Ok);
        assert_eq!(h.source, HealthSource::Nvme);
        // NVMe values win; only the missing ones are filled from WMI.
        assert_eq!((h.temperature_c, h.percentage_used), (Some(40), Some(3)));
        assert_eq!(h.power_on_hours, Some(100));
        assert_eq!((h.read_errors, h.write_errors), (Some(1), Some(2)));
    }

    #[test]
    fn nvme_power_on_hours_not_overridden() {
        let n = Ok(NvmeHealth { power_on_hours: Some(7), ..nvme_health() });
        let h = resolve_health(Some(&n), Some(&rel()), false, true).0.unwrap();
        assert_eq!(h.power_on_hours, Some(7));
    }

    #[test]
    fn wmi_only() {
        let n = Err(QueryError::AccessDenied);
        let (h, st) = resolve_health(Some(&n), Some(&rel()), false, false);
        let h = h.unwrap();
        assert_eq!(st, DiskHealthStatus::Ok);
        assert_eq!(h.source, HealthSource::Wmi);
        assert_eq!((h.temperature_c, h.percentage_used, h.power_on_hours), (Some(35), Some(9), Some(100)));
        assert_eq!(h.critical_warning, None);
        let (h2, _) = resolve_health(None, Some(&rel()), false, true);
        assert_eq!(h2.unwrap().source, HealthSource::Wmi);
    }

    #[test]
    fn empty_wmi_row_is_nothing() {
        let empty = Reliability { temperature_c: None, wear: None, power_on_hours: None, read_errors: None, write_errors: None };
        assert_eq!(resolve_health(None, Some(&empty), false, true), (None, DiskHealthStatus::NotReported));
    }

    #[test]
    fn nothing_branches() {
        assert_eq!(resolve_health(None, None, false, false), (None, DiskHealthStatus::NeedsAdmin));
        let denied = Err(QueryError::AccessDenied);
        assert_eq!(resolve_health(Some(&denied), None, false, true), (None, DiskHealthStatus::Failed));
        let failed = Err(QueryError::Failed("x".into()));
        assert_eq!(resolve_health(Some(&failed), None, false, true), (None, DiskHealthStatus::Failed));
        assert_eq!(resolve_health(None, None, true, true), (None, DiskHealthStatus::Failed));
        assert_eq!(resolve_health(None, None, false, true), (None, DiskHealthStatus::NotReported));
    }

    #[test]
    fn hung_drive_is_a_failure_not_a_permission_issue() {
        let timed_out = Err(QueryError::TimedOut);
        assert_eq!(resolve_health(Some(&timed_out), None, true, false), (None, DiskHealthStatus::Failed));
        assert_eq!(resolve_health(Some(&timed_out), None, true, true), (None, DiskHealthStatus::Failed));
    }

    #[test]
    fn skipped_or_failed_wmi_read() {
        assert_eq!(resolve_health(None, None, true, true), (None, DiskHealthStatus::Failed));
        assert_eq!(resolve_health(None, None, true, false), (None, DiskHealthStatus::NeedsAdmin));
    }
}
