use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{Reason, Risk, SignatureInfo};

/// Where an auto-start entry is registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StartupSource {
    /// `Run` registry keys (including the WOW6432Node view).
    Run,
    RunOnce,
    /// `Policies\Explorer\Run`, set by group policy.
    PolicyRun,
    StartupFolder,
    ScheduledTask,
    Service,
    /// Winlogon `Shell` / `Userinit` (and per-user Shell override).
    Winlogon,
    /// Store (MSIX) app `StartupTask`.
    PackagedApp,
    Driver,
    /// Image File Execution Options debugger hijack.
    Ifeo,
    AppInit,
    ActiveSetup,
    WmiSubscription,
    LogonScript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StartupScope {
    /// Applies to every user (HKLM, common Startup folder, system tasks, services).
    Machine,
    /// Applies to the current user only.
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StartupState {
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StartupEntry {
    /// Stable across scans and reboots (SHA-256 prefix of source, scope, location and name).
    pub id: String,
    pub name: String,
    pub source: StartupSource,
    pub scope: StartupScope,
    /// Registry key, folder, task path or service name the entry lives in.
    pub location: String,
    /// The raw command line (or equivalent) as registered.
    pub command: String,
    /// The launched executable. For script hosts (wscript, rundll32, powershell...) this is
    /// the host, not what actually runs; see `target_path`.
    pub exe_path: Option<String>,
    /// The script or DLL a host executes, when one could be determined. This is what gets
    /// signature-checked and scored in place of the host.
    pub target_path: Option<String>,
    pub state: StartupState,
    pub can_toggle: bool,
    pub toggle_blocked_reason: Option<String>,
    /// Signature of the file that was scored (`target_path` if present, else `exe_path`).
    pub signature: SignatureInfo,
    pub score: u8,
    pub risk: Risk,
    pub reasons: Vec<Reason>,
    /// A verified Microsoft component living in the Windows directory, launched directly.
    pub is_windows_component: bool,
    /// First appeared since the previous scan (never set on the very first, baseline scan).
    pub is_new: bool,
    /// An existing entry whose command changed since the previous scan.
    pub changed: bool,
    /// Seconds since the Unix epoch when this entry was first seen by this app.
    pub first_seen: u64,
    /// Plain-language tradeoff hint (allowlists, policy, etc.).
    pub note: Option<String>,
    /// Services only: display names of services that depend on this one.
    pub dependents: Vec<String>,
    /// The exe/target path resolved but does not exist on disk.
    pub file_missing: bool,
    /// Title of the catalog tweak that owns this service or task, if any. Static ownership, not applied state;
    /// never persisted, so it can't make an entry look new or changed.
    #[serde(default)]
    pub managed_by: Option<String>,
}

/// Outcome of one entry in a bulk enable/disable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BulkToggleResult {
    pub id: String,
    pub ok: bool,
    /// true only when this call wrote a new state (false when the entry was already in the wanted state).
    pub changed: bool,
    /// Why this entry wasn't changed, when `ok` is false.
    pub error: Option<String>,
    /// Entries whose state may have changed (the entry plus any sharing its switch).
    pub entries: Vec<StartupEntry>,
}

/// One row of the action journal: something the app changed (or tried to change).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub id: u64,
    /// Seconds since the Unix epoch when the action began.
    pub at: u64,
    /// What kind of action, e.g. `startup.enable` / `startup.disable` (older rows: `startup.toggle`).
    pub kind: String,
    /// Id of the entry the action applied to.
    pub target_id: String,
    /// Human-readable description including the previous value, for manual recovery.
    pub detail: String,
    /// `pending` (started, not finished), `ok` or `failed`.
    pub status: String,
    pub finished_at: Option<u64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StartupScan {
    pub entries: Vec<StartupEntry>,
    /// Seconds since the Unix epoch.
    pub scanned_at: u64,
    /// True when this was the first scan ever; nothing is flagged new in a baseline.
    pub is_baseline: bool,
    /// Entries present at the previous scan that are gone now.
    pub removed_since_last: u32,
    /// Whether the process could write HKLM-scoped entries.
    pub elevated: bool,
    /// Non-fatal problems met while enumerating (a source that couldn't be read, etc.).
    pub warnings: Vec<String>,
}
