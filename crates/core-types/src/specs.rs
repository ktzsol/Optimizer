use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SystemSpecs {
    /// Unix seconds.
    pub collected_at: u64,
    pub cpu: CpuSpecs,
    pub board: BoardSpecs,
    pub memory: MemorySpecs,
    pub gpus: Vec<GpuSpecs>,
    pub disks: Vec<DiskSpecs>,
    pub os: OsSpecs,
    /// Per-source failures; never fatal.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CpuCacheKind {
    Data,
    Instruction,
    Unified,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuCache {
    /// 1, 2, 3 (4 possible).
    pub level: u8,
    pub kind: CpuCacheKind,
    /// Size of one instance in bytes.
    pub size_bytes: u32,
    /// Number of distinct instances of this level/kind/size.
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuSpecs {
    pub name: Option<String>,
    /// "AMD", "Intel" or the raw vendor id.
    pub vendor: Option<String>,
    pub codename: Option<String>,
    pub microarchitecture: Option<String>,
    pub socket: Option<String>,
    /// Display family/model (extended fields already folded in).
    pub family: Option<u32>,
    pub model: Option<u32>,
    pub stepping: Option<u32>,
    pub ext_family: Option<u32>,
    pub ext_model: Option<u32>,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    /// Some only when cores have differing EfficiencyClass (hybrid).
    pub performance_cores: Option<u32>,
    pub efficiency_cores: Option<u32>,
    /// Distinct L3 sharing groups (CCX/CCD count on AMD).
    pub l3_groups: Option<u32>,
    /// Sorted by level, then kind (Data, Instruction, Unified, Trace), then size descending. Empty when unknown.
    pub caches: Vec<CpuCache>,
    pub base_mhz: Option<u32>,
    pub current_mhz: Option<u32>,
    pub bus_mhz: Option<u32>,
    pub instructions: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BoardSpecs {
    pub system_manufacturer: Option<String>,
    pub system_product: Option<String>,
    pub board_manufacturer: Option<String>,
    pub board_product: Option<String>,
    pub board_version: Option<String>,
    pub bios_vendor: Option<String>,
    pub bios_version: Option<String>,
    pub bios_date: Option<String>,
    pub smbios_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MemorySpecs {
    pub installed_bytes: Option<u64>,
    pub usable_bytes: Option<u64>,
    pub memory_type: Option<String>,
    pub rated_speed_mts: Option<u32>,
    pub configured_speed_mts: Option<u32>,
    pub slots_total: Option<u32>,
    pub slots_used: u32,
    pub modules: Vec<MemoryModule>,
}

/// No serial number on purpose: the copy-as-text output is meant to be shareable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MemoryModule {
    pub locator: Option<String>,
    pub bank_locator: Option<String>,
    pub manufacturer: Option<String>,
    pub part_number: Option<String>,
    pub size_bytes: u64,
    pub memory_type: Option<String>,
    pub form_factor: Option<String>,
    pub speed_mts: Option<u32>,
    pub configured_speed_mts: Option<u32>,
    pub rank: Option<u8>,
    pub data_width: Option<u16>,
    pub min_voltage_mv: Option<u16>,
    pub max_voltage_mv: Option<u16>,
    pub configured_voltage_mv: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GpuSpecs {
    pub name: Option<String>,
    pub vendor: Option<String>,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub subsys_id: Option<u32>,
    pub revision: Option<u32>,
    pub dedicated_vram_bytes: Option<u64>,
    pub shared_memory_bytes: Option<u64>,
    pub driver_version: Option<String>,
    /// `YYYY-MM-DD`.
    pub driver_date: Option<String>,
    /// e.g. "2560x1440".
    pub resolution: Option<String>,
    pub refresh_hz: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskSpecs {
    pub model: Option<String>,
    pub size_bytes: Option<u64>,
    /// SSD, HDD or SCM.
    pub media_type: Option<String>,
    /// NVMe, SATA, USB, SAS, RAID, SCSI, SD, MMC or Virtual.
    pub bus_type: Option<String>,
    pub firmware: Option<String>,
}

/// One physical disk with the details that need device I/O. Returned by the disk_health command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskDetail {
    pub disk: DiskSpecs,
    /// NVMe only. None when not NVMe or Identify Controller could not be read.
    pub dram: Option<DiskDram>,
    /// NVMe only: Identify Controller was refused (access denied) and the app is not elevated, so running as administrator may give a DRAM verdict.
    pub dram_needs_admin: bool,
    pub health: Option<DiskHealth>,
    pub health_status: DiskHealthStatus,
}

/// HMPRE/HMMIN converted from 4 KiB units to KiB (u64, so no overflow).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskDram {
    /// HMPRE != 0: the drive asks for host RAM, so it is almost certainly DRAM-less.
    pub uses_hmb: bool,
    pub hmb_preferred_kib: u64,
    pub hmb_min_kib: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HealthSource {
    Nvme,
    Wmi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DiskHealth {
    pub source: HealthSource,
    pub temperature_c: Option<i32>,
    /// NVMe Percentage Used or WMI Wear; may exceed 100.
    pub percentage_used: Option<u32>,
    pub available_spare_pct: Option<u32>,
    pub available_spare_threshold_pct: Option<u32>,
    pub power_on_hours: Option<u64>,
    pub data_read_bytes: Option<u64>,
    pub data_written_bytes: Option<u64>,
    pub media_errors: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    /// NVMe Critical Warning bitmask: bit0 spare low, bit1 temperature, bit2 reliability degraded, bit3 read-only, bit4 volatile backup failed.
    pub critical_warning: Option<u32>,
    /// WMI only.
    pub read_errors: Option<u64>,
    pub write_errors: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DiskHealthStatus {
    Ok,
    NeedsAdmin,
    NotReported,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OsSpecs {
    pub name: Option<String>,
    pub version: Option<String>,
    pub build: Option<String>,
    pub architecture: Option<String>,
}

/// Why DRAM timings could (not) be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TimingsStatus {
    Ok,
    PawnIoMissing,
    NotElevated,
    Unsupported,
    Busy,
    Failed,
}

/// Live DRAM timings of an AMD Zen memory controller (read-only, via the PawnIO driver).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DramTimings {
    pub status: TimingsStatus,
    /// Human-readable reason for non-Ok statuses.
    pub detail: Option<String>,
    pub pawnio_version: Option<String>,
    /// "DDR4" or "DDR5".
    pub ddr: Option<String>,
    pub data_rate_mts: Option<u32>,
    pub mclk_mhz: Option<u32>,
    pub channels_enabled: u32,
    /// True when another enabled channel's timings differ from the one shown.
    pub channels_differ: bool,
    /// First enabled channel.
    pub timings: Option<TimingSet>,
    /// e.g. "AMD Zen 4 UMC", "Intel Comet Lake IMC".
    pub controller: Option<String>,
    /// false = decoding not yet confirmed on real hardware for this generation.
    pub verified: bool,
    /// Filled only when !verified: raw MCHBAR dwords for verification. Empty otherwise.
    pub raw_registers: Vec<RawRegister>,
}

/// One raw memory-controller register dword.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RawRegister {
    pub offset: u32,
    pub value: u32,
}

/// Memory-controller clocks unless noted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TimingSet {
    pub cl: u32,
    pub rcd_rd: u32,
    pub rcd_wr: Option<u32>,
    pub rp: u32,
    pub ras: u32,
    pub rc: Option<u32>,
    pub rrd_s: Option<u32>,
    pub rrd_l: Option<u32>,
    pub faw: Option<u32>,
    pub wtr_s: Option<u32>,
    pub wtr_l: Option<u32>,
    pub wr: Option<u32>,
    pub rtp: Option<u32>,
    pub cwl: Option<u32>,
    pub rdrd_scl: Option<u32>,
    pub wrwr_scl: Option<u32>,
    pub cke: Option<u32>,
    pub refi: Option<u32>,
    pub rfc: Option<u32>,
    pub rfc2: Option<u32>,
    /// DDR4 only.
    pub rfc4: Option<u32>,
    /// DDR5 only.
    pub rfc_sb: Option<u32>,
    pub gdm: Option<bool>,
    pub cmd_2t: Option<bool>,
    pub power_down: Option<bool>,
    /// DDR5 BankGroupEn.
    pub bank_group_swap: Option<bool>,
}

/// One L3 cache instance (a CCD on AMD), group-0 CPU mask only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct L3Group {
    pub mask: u64,
    pub size_bytes: u32,
    /// True for the group whose L3 is strictly larger than every other group's (3D V-Cache).
    pub v_cache: bool,
}

/// One physical core: its SMT threads as a group-0 CPU mask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuCore {
    pub mask: u64,
    pub efficiency_class: u8,
}

/// CPU layout used for interrupt affinity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuTopology {
    pub logical_count: u32,
    pub group_count: u16,
    pub active_mask: u64,
    /// One processor group and every CPU index below 53.
    pub supported: bool,
    pub l3_groups: Vec<L3Group>,
    pub cores: Vec<CpuCore>,
}
