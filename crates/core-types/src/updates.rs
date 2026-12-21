use serde::{Deserialize, Serialize};
use specta::Type;

use crate::process::{Reason, Risk};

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
    /// Every installed PnP device driver (one row per device; identical rows are merged).
    pub drivers: Vec<DeviceDriver>,
    /// Per-query failures or timeouts; never fatal.
    pub warnings: Vec<String>,
}
