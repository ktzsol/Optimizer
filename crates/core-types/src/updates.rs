use serde::{Deserialize, Serialize};
use specta::Type;

use crate::process::{Reason, Risk};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OsInfo {
    pub caption: Option<String>,
    pub version: Option<String>,
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BoardInfo {
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BiosInfo {
    pub manufacturer: Option<String>,
    /// SMBIOSBIOSVersion.
    pub version: Option<String>,
    /// `YYYY-MM-DD`.
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CpuInfo {
    pub name: Option<String>,
    pub manufacturer: Option<String>,
    pub cores: Option<u32>,
    pub logical_processors: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: Option<String>,
    /// AdapterCompatibility.
    pub vendor: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDriver {
    pub device_name: Option<String>,
    pub device_class: Option<String>,
    pub driver_version: Option<String>,
    pub driver_date: Option<String>,
    pub provider: Option<String>,
    pub manufacturer: Option<String>,
    pub is_signed: Option<bool>,
    /// 0-100. Higher means the driver needs more attention; never a malware verdict.
    pub score: u8,
    pub risk: Risk,
    pub reasons: Vec<Reason>,
    /// Device Manager problem code (ConfigManagerErrorCode); `None` when none or unknown.
    pub problem_code: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HardwareInventory {
    /// Unix seconds.
    pub collected_at: u64,
    pub os: OsInfo,
    pub system: SystemInfo,
    pub board: BoardInfo,
    pub bios: BiosInfo,
    pub cpus: Vec<CpuInfo>,
    pub gpus: Vec<GpuInfo>,
    /// Every installed PnP device driver (one row per device; identical rows are merged).
    pub drivers: Vec<DeviceDriver>,
    /// `YYYY-MM-DD HH:MM` (UTC) of the last successful Windows Update search.
    pub windows_update_last_search: Option<String>,
    /// Per-query failures or timeouts; never fatal.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum UpdateKind {
    Security,
    Critical,
    Driver,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RebootBehavior {
    Never,
    MayRequire,
    Always,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DriverUpdateInfo {
    pub class: Option<String>,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub version_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateItem {
    pub update_id: String,
    pub title: String,
    pub kind: UpdateKind,
    pub categories: Vec<String>,
    /// MsrcSeverity; `None` when empty.
    pub severity: Option<String>,
    /// Without the `KB` prefix, as Windows Update returns them.
    pub kb_articles: Vec<String>,
    pub max_download_bytes: Option<u64>,
    pub reboot: RebootBehavior,
    pub mandatory: bool,
    /// LastDeploymentChangeTime, `YYYY-MM-DD`.
    pub published: Option<String>,
    pub driver: Option<DriverUpdateInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CheckState {
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckProgress {
    pub check_id: u32,
    pub state: CheckState,
    pub elapsed_secs: u64,
    /// Empty unless `Done`.
    pub items: Vec<UpdateItem>,
    /// True when Windows Update offered more updates than `items` holds.
    pub truncated: bool,
    /// `Some` only when `Failed`.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HintComponent {
    Gpu,
    Firmware,
    Chipset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HintStatus {
    UpdateAvailable,
    UpToDate,
    CheckVendorPage,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VendorHint {
    /// Stable id such as `gpu:0` or `firmware`; passed to `open_vendor_link`.
    pub id: String,
    pub component: HintComponent,
    pub device: String,
    pub vendor: String,
    /// In the vendor's own format ("616.56", BIOS "F12b").
    pub installed: Option<String>,
    pub installed_date: Option<String>,
    pub latest: Option<String>,
    pub latest_date: Option<String>,
    pub status: HintStatus,
    /// `None` = no link.
    pub link_label: Option<String>,
    pub note: Option<String>,
    /// Unix seconds of the data behind `latest`; `None` if never looked up.
    pub checked_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VendorHints {
    pub hints: Vec<VendorHint>,
    /// This call used the network.
    pub online: bool,
}
