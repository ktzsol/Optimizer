//! On-demand hardware detail readings for the per-component detail views. Kept out of the types that the
//! MCP tools serialise: these are only produced by their own commands.

use serde::{Deserialize, Serialize};
use specta::Type;

/// Whether an elevated-only reading could be taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SensorAccess {
    Ok,
    NotElevated,
    PawnIoMissing,
    Unsupported,
    Busy,
    Failed,
}

/// Extra readings of one physical disk, in the same order as `disk_health` / `system_specs` disks.
/// Absent readings are `None` / empty, never 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskInfo {
    /// MSFT_PhysicalDisk.DeviceId (the `\\.\PhysicalDriveN` number).
    pub disk_number: Option<u32>,
    /// Same string as `DiskSpecs.model`, for matching.
    pub model: Option<String>,
    /// Same as `DiskSpecs.size_bytes`.
    pub size_bytes: Option<u64>,
    /// Same as `DiskSpecs.firmware`.
    pub firmware: Option<String>,
    /// "NVMe" | "SATA" | another bus label, as `DiskSpecs.bus_type`.
    pub interface: Option<String>,
    /// Current PCIe generation 1..=6.
    pub pcie_gen: Option<u8>,
    /// Current PCIe lanes.
    pub pcie_width: Option<u8>,
    pub pcie_gen_max: Option<u8>,
    pub pcie_width_max: Option<u8>,
    /// Current negotiated SATA speed: 1.5, 3.0 or 6.0.
    pub sata_gbps: Option<f32>,
    /// Highest supported SATA speed.
    pub sata_gbps_max: Option<f32>,
    pub logical_sector_bytes: Option<u32>,
    pub physical_sector_bytes: Option<u32>,
    pub trim_enabled: Option<bool>,
    /// `None` when the driver reports Unknown.
    pub write_cache_enabled: Option<bool>,
    pub volumes: Vec<DiskVolume>,
    pub temp_warning_c: Option<i32>,
    pub temp_critical_c: Option<i32>,
    /// NVMe only.
    pub nvme_log: Option<NvmeHealthLog>,
    /// Status of the SATA SMART attribute table.
    pub smart_status: SmartStatus,
    pub smart_attributes: Vec<SmartAttribute>,
}

/// One volume that lives (at least partly) on a disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskVolume {
    /// Drive letters / folders such as `C:\`.
    pub mount_points: Vec<String>,
    pub label: Option<String>,
    pub file_system: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SmartStatus {
    Ok,
    NeedsAdmin,
    NotReported,
    /// NVMe and other buses: no ATA SMART table.
    NotApplicable,
    Failed,
}

/// The full NVMe SMART / Health Information log (log page 02h).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NvmeHealthLog {
    pub critical_warning: u8,
    /// Kelvin - 273; `None` when the raw value is 0.
    pub composite_temp_c: Option<i32>,
    pub available_spare_pct: u8,
    pub spare_threshold_pct: u8,
    pub percentage_used: u8,
    /// Raw units (1 unit = 512 000 bytes), saturating.
    pub data_units_read: u64,
    pub data_units_written: u64,
    pub host_read_commands: u64,
    pub host_write_commands: u64,
    pub controller_busy_minutes: u64,
    pub power_cycles: u64,
    pub power_on_hours: u64,
    pub unsafe_shutdowns: u64,
    pub media_errors: u64,
    pub error_log_entries: u64,
    pub warning_temp_minutes: u32,
    pub critical_temp_minutes: u32,
    /// Only sensors whose raw value is not 0.
    pub temp_sensors: Vec<NvmeTempSensor>,
    pub thermal_transitions_1: u32,
    pub thermal_transitions_2: u32,
    pub thermal_time_1_s: u32,
    pub thermal_time_2_s: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NvmeTempSensor {
    /// 1..=8.
    pub index: u8,
    pub temp_c: i32,
}

/// One ATA SMART attribute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SmartAttribute {
    pub id: u8,
    /// English name of a well-known id; `None` if unknown.
    pub name: Option<String>,
    /// Flags bit 0.
    pub pre_fail: bool,
    pub flags: u16,
    pub current: u8,
    pub worst: u8,
    /// `None` if thresholds are unavailable or the id is missing there.
    pub threshold: Option<u8>,
    /// 48-bit little-endian raw value.
    pub raw: u64,
}
