//! DTOs for the PCI interrupt inventory (Interrupts page).

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::TradeoffHint;

/// How a device is signalling interrupts right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum InterruptMode {
    /// Pin-based (line) interrupts, possibly shared.
    LineBased,
    /// Message-signaled interrupts (MSI or MSI-X).
    Msi,
    /// The device has no allocated interrupt resources.
    None,
    /// The allocated resources could not be read.
    Unknown,
}

/// Interrupt types a device reports it can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptSupport {
    /// Supports line-based interrupts.
    pub line_based: bool,
    /// Supports MSI.
    pub msi: bool,
    /// Supports MSI-X.
    pub msix: bool,
}

/// Interrupt-related registry values of one device (read-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptSettings {
    /// `HKLM\SYSTEM\CurrentControlSet\Enum\<id>\Device Parameters\Interrupt Management`.
    pub registry_path: String,
    /// False when the key exists but could not be read.
    pub readable: bool,
    /// `MessageSignaledInterruptProperties\MSISupported`; `None` = not set.
    pub msi_supported: Option<u32>,
    /// `MessageSignaledInterruptProperties\MessageNumberLimit`; `None` = not set.
    pub message_number_limit: Option<u32>,
    /// `Affinity Policy\DevicePolicy`; `None` = not set.
    pub device_policy: Option<u32>,
    /// `Affinity Policy\DevicePriority` (0 undefined, 1 low, 2 normal, 3 high); `None` = not set.
    pub device_priority: Option<u32>,
    /// `Affinity Policy\AssignmentSetOverride` as a CPU mask; `None` = not set.
    pub assignment_set_override: Option<u64>,
}

/// One present PCI device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PciDevice {
    /// PnP instance id, verbatim.
    pub id: String,
    /// Friendly name, else device description, else the id.
    pub name: String,
    /// Device setup class name.
    pub class: Option<String>,
    /// Driver service name.
    pub service: Option<String>,
    /// Manufacturer string.
    pub manufacturer: Option<String>,
    /// Location info (bus/device/function text).
    pub location: Option<String>,
    /// Device problem code, only when non-zero.
    pub problem_code: Option<u32>,
    /// Interrupt mode actually in use.
    pub mode_in_use: InterruptMode,
    /// Allocated interrupt numbers, signed (MSI ones are negative).
    pub irqs: Vec<i64>,
    /// Interrupt types the device reports; `None` = not reported.
    pub support: Option<InterruptSupport>,
    /// Maximum message count the device reports; `None` = not reported.
    pub max_messages: Option<u32>,
    /// Current registry values.
    pub settings: InterruptSettings,
    /// True for storage controllers (a wrong setting can stop boot).
    pub storage_controller: bool,
    /// Plain-language caveats.
    pub hints: Vec<TradeoffHint>,
    /// Fields this app changed on the device and still holds the original for (can be undone).
    pub saved_originals: Vec<InterruptField>,
}

/// Result of one interrupt scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptInventory {
    /// Devices sorted by class (none last), then name, then id.
    pub devices: Vec<PciDevice>,
    /// Non-fatal problems met while scanning.
    pub warnings: Vec<String>,
    /// Unix seconds when the scan finished.
    pub scanned_at: u64,
    /// Scan duration in milliseconds.
    pub duration_ms: u64,
    /// Whether the process was elevated.
    pub elevated: bool,
}

/// An interrupt setting the app can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum InterruptField {
    /// `MessageSignaledInterruptProperties\MSISupported`.
    MsiSupported,
    /// `MessageSignaledInterruptProperties\MessageNumberLimit`.
    MessageNumberLimit,
    /// `Affinity Policy\DevicePriority`.
    DevicePriority,
    /// `Affinity Policy\DevicePolicy` = 4 plus `AssignmentSetOverride` (CPU mask, group 0).
    Affinity,
}

/// One requested change. `value` `None` removes the value (the Windows default).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptChange {
    pub id: String,
    pub field: InterruptField,
    pub value: Option<u64>,
}

/// One line of a reviewed interrupt plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptPlanItem {
    pub id: String,
    pub name: String,
    pub field: InterruptField,
    pub current: Option<u64>,
    pub new: Option<u64>,
    /// `Some` = this item will not be written.
    pub skip_reason: Option<String>,
    pub hints: Vec<TradeoffHint>,
    /// True for items from "Undo all".
    pub undo: bool,
}

/// A reviewed, single-use interrupt plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptPlan {
    pub plan_id: String,
    pub items: Vec<InterruptPlanItem>,
    pub expires_at: u64,
    pub restore_point_available: bool,
    pub reboot_required: bool,
}

/// Outcome of one plan item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptRunItem {
    pub id: String,
    pub name: String,
    pub field: InterruptField,
    pub ok: bool,
    pub skipped: bool,
    pub message: String,
}

/// Outcome of running a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InterruptRunResult {
    pub items: Vec<InterruptRunItem>,
    pub reboot_required: bool,
    pub restore_point: Option<crate::RestorePointResult>,
    pub backup_file: Option<String>,
}
