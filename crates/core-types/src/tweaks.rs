//! DTOs for the reversible Windows tweaks catalog.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::hint::TradeoffHint;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TweakCategory {
    Privacy,
    Ui,
    Performance,
    Gaming,
    Apps,
    Updates,
    Features,
    Network,
    /// Switches shown on the Security page only: applying one turns a Windows protection off.
    Security,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TweakRisk {
    Safe,
    Moderate,
    Advanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RestartNeed {
    None,
    Explorer,
    SignOut,
    Reboot,
}

/// `Documented` means Microsoft documents the setting; `Community` means widely used but undocumented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TweakSource {
    Documented,
    Community,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TweakStatus {
    Applied,
    NotApplied,
    Partial,
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TweakOpKind {
    Registry,
    Service,
    Task,
    Power,
    PowerPlan,
    Hibernation,
    Feature,
    Capability,
    Dns,
    RegistryListItem,
    SystemParameter,
    AppPackage,
    NetworkAdapter,
    DisplayMode,
    MemoryAgent,
    UserRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum TweakAction {
    Apply,
    Revert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RevertSource {
    SavedOriginal,
    WindowsDefault,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakOpInfo {
    pub kind: TweakOpKind,
    pub target_label: String,
    pub current: String,
    pub applied: String,
    pub windows_default: String,
    /// Display of the baseline value, when this app saved one.
    pub saved_original: Option<String>,
    /// The current value equals the applied value.
    pub matches: bool,
    /// False for a missing service or task.
    pub present: bool,
    pub needs_admin: bool,
    pub per_user: bool,
    /// Set when the current value could not be read.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakInfo {
    pub id: String,
    pub category: TweakCategory,
    pub title: String,
    pub effect: String,
    pub risk: TweakRisk,
    pub tradeoff: Option<TradeoffHint>,
    pub note: Option<String>,
    pub restart: RestartNeed,
    pub source: TweakSource,
    pub status: TweakStatus,
    pub not_applicable_reason: Option<String>,
    /// Some op has a saved original.
    pub changed_by_app: bool,
    /// Some op has a saved original but no longer matches the applied value.
    pub drifted: bool,
    /// Some op matches the applied value without a saved original.
    pub set_outside: bool,
    /// `<label> = <value>` of the first override value present that this app didn't write.
    pub policy_override: Option<String>,
    pub apply_blocked: Option<String>,
    pub revert_blocked: Option<String>,
    /// Restoring the Windows default would change at least one present op.
    pub default_differs: bool,
    /// A "Restore Windows default" by this app replaced values set outside it; Apply puts them back.
    pub restored_default: bool,
    /// At least one op writes a Group Policy value, which locks the matching Settings toggle.
    pub sets_policy: bool,
    /// Ids of the tweaks that can't be applied together with this one; empty for most tweaks.
    pub conflicts_with: Vec<String>,
    pub ops: Vec<TweakOpInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DeviceManagement {
    pub domain_joined: bool,
    pub mdm_enrolled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakList {
    pub tweaks: Vec<TweakInfo>,
    pub build: u32,
    pub elevated: bool,
    pub other_account: bool,
    pub management: DeviceManagement,
}

/// Rough performance cost of keeping a protection feature on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PerfImpact {
    pub estimate: String,
    pub why: String,
}

/// One game anti-cheat that checks a protection setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AnticheatRequirement {
    pub name: String,
    pub wants_on: bool,
    pub note: Option<String>,
}

/// How much of the Meltdown / Spectre v2 fixes this CPU has in silicon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HardwareFixLevel {
    Full,
    Partial,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HardwareFix {
    pub level: HardwareFixLevel,
    pub summary: String,
}

/// Explanation of a Windows protection feature. Some have a switch: the tweak with id `security.<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SecurityGuideEntry {
    pub id: String,
    pub title: String,
    pub what_it_does: String,
    pub where_to_find: String,
    pub if_off_gain: String,
    pub if_off_cost: String,
    pub alternative: Option<String>,
    pub performance: Option<PerfImpact>,
    /// Anti-cheats that check this setting; empty when none do.
    pub anticheats: Vec<AnticheatRequirement>,
}

/// Whether a Windows protection feature is currently on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ProtectionState {
    On,
    Off,
    Unknown,
}

/// Live state of one `SecurityGuideEntry`, as read from Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SecurityStatus {
    /// Equals a `SecurityGuideEntry` id.
    pub id: String,
    pub state: ProtectionState,
    pub detail: Option<String>,
    /// Only set for `cpu_mitigations`.
    pub hardware_fix: Option<HardwareFix>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakChange {
    pub id: String,
    pub action: TweakAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PlannedOp {
    pub target_label: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakPlanItem {
    pub id: String,
    pub title: String,
    pub action: TweakAction,
    /// Only ops whose value will actually change.
    pub ops: Vec<PlannedOp>,
    pub tradeoff: Option<TradeoffHint>,
    pub restart: RestartNeed,
    /// Revert only.
    pub revert_source: Option<RevertSource>,
    /// Blocked, already applied, or nothing to revert.
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestartNeeds {
    pub explorer: bool,
    pub sign_out: bool,
    pub reboot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakPlan {
    pub plan_id: String,
    pub items: Vec<TweakPlanItem>,
    pub restart: RestartNeeds,
    pub expires_at: u64,
    /// A restore point can be created first: elevated, and at least one item will run.
    pub restore_point_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakRunItem {
    pub id: String,
    pub action: TweakAction,
    pub ok: bool,
    pub skipped: bool,
    pub message: Option<String>,
    /// Non-fatal follow-ups on a successful item (a leftover that couldn't be cleaned up, a live
    /// setting that needs a sign-out to show).
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestorePointResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TweakRunResult {
    pub items: Vec<TweakRunItem>,
    pub restart: RestartNeeds,
    /// Set when a restore point was requested for this run.
    pub restore_point: Option<RestorePointResult>,
    /// Display path of the .reg backup written before this run, if one was.
    pub backup_file: Option<String>,
    /// Explorer was restarted automatically at the end of this run.
    pub explorer_restarted: bool,
    /// Why the automatic Explorer restart failed, if it was tried and failed.
    pub explorer_restart_error: Option<String>,
    /// Set when this run changed a monitor's refresh rate and the user must confirm keeping it.
    pub display_confirm: Option<DisplayConfirm>,
}

/// A refresh-rate change waiting for the user's "keep it" answer before it is put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DisplayConfirm {
    pub token: u32,
    pub seconds: u32,
    pub tweak_id: String,
}
