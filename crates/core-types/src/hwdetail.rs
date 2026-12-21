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

/// Readings for the CPU detail view. Absent readings are `None` / empty, never 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuDetails {
    /// Microcode revision from the registry (no driver needed).
    pub microcode_revision: Option<u32>,
    /// Whether the elevated PawnIO readings (temperature, power, voltage, effective clock, SMU, limits) could be taken.
    pub sensor_status: SensorAccess,
    /// One entry per physical core in topology order. Filled with the unelevated fields whenever the topology is readable.
    pub cores: Vec<CoreReading>,
    /// AMD per-CCD temperatures (only CCDs that report a valid reading).
    pub ccd_temps: Vec<CcdTemp>,
    /// AMD power-management table version, whenever it could be resolved (even if this version is not decoded).
    pub pm_table_version: Option<u32>,
    /// AMD SMU readings; only for documented power-management table versions.
    pub smu: Option<SmuReadings>,
    pub intel_limits: Option<IntelPowerLimits>,
}

/// One physical core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CoreReading {
    /// 0-based physical core index in topology order.
    pub core: u32,
    /// Logical processor numbers of the core (processor group 0).
    pub logical_cpus: Vec<u32>,
    /// AMD with a decoded power-management table: the table's core frequency. Otherwise the Windows performance
    /// counters (`Processor Frequency` x `% Processor Performance`), highest over the core's logical processors.
    pub clock_mhz: Option<u32>,
    /// Elevated: average clock since the previous reading (APERF delta over time, sleep included).
    pub effective_clock_mhz: Option<u32>,
    /// Mean of the core's logical processors' latest usage.
    pub active_pct: Option<f32>,
    /// Elevated. AMD: power-management table. Intel: digital thermal sensor.
    pub temp_c: Option<f32>,
    /// Elevated. AMD: core energy counter delta. Intel: none (no per-core energy counter).
    pub power_w: Option<f32>,
    /// Elevated. AMD: power-management table. Intel: IA32_PERF_STATUS.
    pub voltage_v: Option<f32>,
}

/// Temperature of one AMD core complex die.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CcdTemp {
    /// 0-based CCD index.
    pub ccd: u8,
    pub temp_c: f32,
}

/// AMD SMU power-management table readings. Non-finite or implausible values are `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SmuReadings {
    pub ppt_limit_w: Option<f32>,
    pub ppt_w: Option<f32>,
    pub tdc_limit_a: Option<f32>,
    pub tdc_a: Option<f32>,
    pub edc_limit_a: Option<f32>,
    pub edc_a: Option<f32>,
    pub thm_limit_c: Option<f32>,
    pub thm_c: Option<f32>,
    pub soc_power_w: Option<f32>,
    pub vdd_vid_v: Option<f32>,
    pub vddcr_vdd_v: Option<f32>,
    pub vddcr_soc_v: Option<f32>,
    pub vdd_misc_v: Option<f32>,
    pub cldo_vddp_v: Option<f32>,
    pub vddg_iod_v: Option<f32>,
    pub vddg_ccd_v: Option<f32>,
    pub fclk_mhz: Option<f32>,
    pub uclk_mhz: Option<f32>,
    pub mclk_mhz: Option<f32>,
    pub iod_hotspot_c: Option<f32>,
    /// Core-complex L3 temperatures (only the ones that report), CCD 1 first.
    pub ccd_l3_temps_c: Vec<f32>,
}

/// Intel package power limits (MSR_PKG_POWER_LIMIT).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IntelPowerLimits {
    pub pl1_w: Option<f32>,
    pub pl2_w: Option<f32>,
    pub pl1_enabled: bool,
    pub pl2_enabled: bool,
    pub pl1_window_s: Option<f32>,
    pub pl2_window_s: Option<f32>,
    /// The limits are locked until the next reset.
    pub locked: bool,
}

/// Readings for the Memory detail view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDetails {
    /// Every memory slot the firmware describes, in table order, empty ones included.
    pub slots: Vec<MemorySlot>,
    /// Whether the DDR5 module temperature sensors could be read.
    pub sensor_status: SensorAccess,
    pub module_temps: Vec<ModuleTemp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MemorySlot {
    pub locator: Option<String>,
    pub bank_locator: Option<String>,
    pub populated: bool,
    pub size_bytes: Option<u64>,
    pub total_width_bits: Option<u16>,
    pub data_width_bits: Option<u16>,
}

/// Temperature of one DDR5 module. There is no read-only link between a module's SMBus address and a slot,
/// so the address is reported as is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModuleTemp {
    pub smbus_address: u8,
    pub temp_c: f32,
}

/// Live sensor readings of one hardware GPU for the GPU detail view. Every value is `None` when the driver or the
/// vendor library doesn't report it, never 0 for "unknown". A fan at 0 RPM / 0 % is a real reading when the source
/// signals support (NVML success, ADL `supported`, IGCL `bSupported`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GpuSensors {
    /// DXGI adapter description.
    pub name: Option<String>,
    /// PCI ids as in `GpuSpecs`, for matching.
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub subsys_id: Option<u32>,
    pub pci_bus: Option<u32>,
    pub pci_device: Option<u32>,
    pub pci_function: Option<u32>,
    /// GPU (edge) temperature in °C: Windows kernel perf data, else the vendor library.
    pub temp_c: Option<f32>,
    /// Only a vendor-documented hot-spot / junction sensor, otherwise `None`; never the edge temperature.
    pub hotspot_c: Option<f32>,
    /// Board or package power in watts.
    pub power_w: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub fan_pct: Option<u32>,
    /// Core voltage in millivolts.
    pub voltage_mv: Option<u32>,
}

/// Runtime-varying CPU readings for repeated polling. Static values (microcode, limits, FCLK/UCLK/MCLK,
/// PM table version, Intel power limits) stay in `CpuDetails`. All measured rail voltages are live.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuLive {
    pub sensor_status: SensorAccess,
    /// Same type and semantics as `CpuDetails.cores`.
    pub cores: Vec<CoreReading>,
    pub ccd_temps: Vec<CcdTemp>,
    /// AMD, documented power-management table versions only.
    pub smu: Option<SmuLive>,
}

/// The live subset of `SmuReadings`: current values and measured rails, none of the limits or clocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SmuLive {
    pub ppt_w: Option<f32>,
    pub tdc_a: Option<f32>,
    pub edc_a: Option<f32>,
    pub thm_c: Option<f32>,
    pub soc_power_w: Option<f32>,
    pub vdd_vid_v: Option<f32>,
    pub vddcr_vdd_v: Option<f32>,
    pub vddcr_soc_v: Option<f32>,
    pub vdd_misc_v: Option<f32>,
    pub cldo_vddp_v: Option<f32>,
    pub vddg_iod_v: Option<f32>,
    pub vddg_ccd_v: Option<f32>,
    pub iod_hotspot_c: Option<f32>,
    /// Core-complex L3 temperatures (only the ones that report), CCD 1 first.
    pub ccd_l3_temps_c: Vec<f32>,
}

/// Runtime-varying memory readings for repeated polling: the DDR5 module temperatures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MemoryLive {
    pub sensor_status: SensorAccess,
    pub module_temps: Vec<ModuleTemp>,
}

/// Runtime-varying readings of one hardware GPU: same order and identity as `gpu_details`.
/// Every value is `None` when the driver or the vendor library doesn't report it, never 0 for "unknown".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GpuLive {
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub pci_bus: Option<u32>,
    pub pci_device: Option<u32>,
    pub pci_function: Option<u32>,
    pub temp_c: Option<f32>,
    pub hotspot_c: Option<f32>,
    pub power_w: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub fan_pct: Option<u32>,
    pub voltage_mv: Option<u32>,
}

/// Live NVMe health of one drive, joined to `DiskInfo` by `disk_number`. NVMe drives only (SATA stays a snapshot:
/// its temperature read goes through SMART, which can spin up a sleeping HDD). `health` is `None` when this sample
/// could not read the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskLive {
    pub disk_number: u32,
    pub health: Option<NvmeHealthLog>,
}
