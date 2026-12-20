//! Shared DTOs that cross the Rust <-> TypeScript boundary.
//!
//! Keep these free of OS and Tauri dependencies so every feature crate can use them.
//!
//! `u64` fields (byte counts, timestamps) are exported to TypeScript as `number`
//! (see `dangerously_cast_bigints_to_number` in src-tauri); values stay exact below 2^53.

use std::sync::{Mutex, MutexGuard};

/// Locks `m`, recovering the guard if a previous holder panicked. A panic while holding the lock
/// must not disable the feature until restart; callers always leave the guarded data consistent.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod cleanup;
mod error;
mod hint;
mod hwdetail;
mod install_media;
mod interrupts;
mod mcp;
mod network;
mod process;
mod services;
mod settings;
mod setup;
mod specs;
mod startup;
mod storage;
mod tweaks;
mod updates;
mod usb;

pub use network::*;
pub use usb::{
    UsbAttachment, UsbCompanion, UsbController, UsbDevice, UsbDeviceDetails, UsbEndpoint, UsbHub, UsbPort, UsbPortStatus, UsbPowerState, UsbSpeed, UsbTopology,
};
pub use updates::{
    BiosInfo, BoardInfo, CheckState, CpuInfo, DeviceDriver, DriverUpdateInfo, GpuInfo, HardwareInventory, HintComponent, HintStatus, OsInfo,
    RebootBehavior, SystemInfo, UpdateCheckProgress, UpdateItem, UpdateKind, VendorHint, VendorHints,
};
pub use interrupts::{
    InterruptChange, InterruptField, InterruptInventory, InterruptMode, InterruptPlan, InterruptPlanItem, InterruptRunItem,
    InterruptRunResult, InterruptSettings, InterruptSupport, PciDevice,
};
pub use cleanup::{
    CleanupCategoryInfo, CleanupCategoryResult, CleanupPlan, CleanupPreviewItem, CleanupProgress, CleanupState,
};
pub use error::AppError;
pub use hint::TradeoffHint;
pub use hwdetail::*;
pub use install_media::{
    AnswerFileOptions, AnswerFileState, AnswerFileWritten, InstallDrive, InstallEdition, LocaleChoice, LocaleOptions, OwnInstaller, PrivacyLevel,
};
pub use tweaks::{
    AnticheatRequirement, DeviceManagement, DisplayConfirm, HardwareFix, HardwareFixLevel, PerfImpact, PlannedOp, ProtectionState, RestartNeed, RestartNeeds, RestorePointResult, RevertSource, SecurityGuideEntry, SecurityStatus, TweakAction, TweakCategory, TweakChange,
    TweakInfo, TweakList, TweakOpInfo, TweakOpKind, TweakPlan, TweakPlanItem, TweakRisk, TweakRunItem,
    TweakRunResult, TweakSource, TweakStatus,
};
pub use settings::AppSettings;
pub use mcp::{McpActivityEntry, McpOutcome, McpStatus};
pub use setup::{PresetPlan, SetupOverview, SetupProfile, SetupTool, SetupToolGroup};
pub use specs::{
    BoardSpecs, CpuCache, CpuCacheKind, CpuCore, CpuSpecs, CpuTopology, L3Group, DiskDetail, DiskDram, DiskHealth, DiskHealthStatus, DiskSpecs, DramTimings, GpuSpecs, HealthSource, MemoryModule, MemorySpecs, OsSpecs,
    RawRegister, SystemSpecs, TimingSet, TimingsStatus,
};
pub use process::{HIGH_RISK_SCORE, MEDIUM_RISK_SCORE, ProcessInfo, Reason, Risk, SignatureInfo, SignatureStatus, SystemLoad};
pub use storage::{
    DefragState, DefragStatus, DriveInfo, DriveKind, DriveMedia, ExtensionStat, LargeFile, NodeChildren, NodeKind, RecycleOutcome,
    RevealTarget, ScanProgress, ScanState, ScanSummary, TreeNode,
};
pub use services::{ServiceAction, ServiceInfo, ServiceStartType, ServiceStatus, ServicesList, StartTypeChoice};
pub use startup::{BulkToggleResult, JournalEntry, StartupEntry, StartupScan, StartupScope, StartupSource, StartupState};

use serde::{Deserialize, Serialize};
use specta::Type;

/// A legal document bundled with the app. The UI names one of these; it never supplies a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LegalDoc {
    License,
    Privacy,
    ThirdPartyLicenses,
    ThirdPartyNotices,
}

/// Seconds since the UNIX epoch; 0 if the clock is set before it.
#[must_use]
pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Lowercase hex, two characters per byte.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// UTF-16 with a trailing NUL, for Win32 wide-string parameters.
#[cfg(windows)]
#[must_use]
pub fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod util_tests {
    use super::*;

    #[test]
    fn hex_is_lowercase_two_chars_per_byte() {
        assert_eq!(hex(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(hex(&[]), "");
    }

    #[cfg(windows)]
    #[test]
    fn wide_appends_nul() {
        assert_eq!(wide("ab"), vec![97, 98, 0]);
    }

    #[test]
    fn unix_now_is_after_2020() {
        assert!(unix_now() > 1_577_836_800);
    }
}

/// Reply to the `ping` command; proves the IPC round trip and reports privilege level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PingResponse {
    pub message: String,
    pub app_version: String,
    pub is_elevated: bool,
}
