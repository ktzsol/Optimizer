use serde::{Deserialize, Serialize};
use specta::Type;

/// One entry of the fixed, compiled-in cleanup catalog. The UI can only name these ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupCategoryInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub needs_admin: bool,
    /// False when this run can't clean the category (not elevated, different account).
    pub available: bool,
    pub unavailable_reason: Option<String>,
    /// False when the category is cleaned by a Windows component that reports only space, not files.
    pub reports_files: bool,
}

/// What a dry run found for one category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPreviewItem {
    pub id: String,
    pub files: u64,
    /// Space that would be freed (allocated size) by what is eligible now.
    pub bytes: u64,
    /// Space held by items too new to delete yet (age gate); not part of `bytes`.
    pub young_bytes: u64,
    pub blocked_reason: Option<String>,
    /// Something in the category was refused or unreadable although other parts can be cleaned.
    pub warning: Option<String>,
}

/// The consent record for a cleanup: which categories, and what the user was shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPlan {
    pub plan_id: String,
    pub items: Vec<CleanupPreviewItem>,
    pub total_bytes: u64,
    pub total_files: u64,
    /// Seconds since the Unix epoch; the plan can't be run after this.
    pub expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CleanupState {
    Idle,
    Running,
    Done,
    Cancelled,
    Failed,
}

/// What happened to one category during a run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupCategoryResult {
    pub id: String,
    pub files_deleted: u64,
    pub bytes_freed: u64,
    /// Open in another program.
    pub skipped_in_use: u64,
    pub skipped_denied: u64,
    /// Too new (age gate).
    pub skipped_young: u64,
    /// Hard-linked or special (cloud, dedup) files that are deliberately left alone.
    pub skipped_special: u64,
    pub skipped_other: u64,
    /// Why the category stopped early, if it did.
    pub stopped: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupProgress {
    pub state: CleanupState,
    pub plan_id: Option<String>,
    /// Category being cleaned right now.
    pub current: Option<String>,
    pub files_deleted: u64,
    pub bytes_freed: u64,
    /// Finished categories, in order.
    pub results: Vec<CleanupCategoryResult>,
    pub error: Option<String>,
}
