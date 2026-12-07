use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

/// What kind of storage hardware backs a drive, as far as Windows can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DriveMedia {
    Hdd,
    Ssd,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DefragState {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DefragStatus {
    /// Drive designator such as `E:`.
    pub drive_id: String,
    pub state: DefragState,
    /// Last percentage seen in defrag's output for the current pass (0..=100).
    pub percent: Option<u8>,
    /// Failed only: a user-facing message.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DriveInfo {
    /// Drive designator such as `C:`. The only thing the UI may pass to start a scan.
    pub id: String,
    pub label: String,
    /// File system name (`NTFS`, `exFAT`, `ReFS`...); empty when the volume isn't ready.
    pub fs: String,
    pub kind: DriveKind,
    pub media: DriveMedia,
    pub total: u64,
    pub free: u64,
    pub used: u64,
    pub is_system: bool,
    pub scannable: bool,
    pub not_scannable_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ScanState {
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub scan_id: u32,
    pub drive_id: String,
    pub state: ScanState,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Directory a worker most recently entered (approximate; for the progress line).
    pub current_dir: String,
    /// Directories that couldn't be read (access denied, vanished, ...).
    pub skipped: u64,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum NodeKind {
    Directory,
    File,
    /// Everything in a folder that isn't listed individually (small files, or beyond the
    /// per-folder cap). Shares its id with the folder it belongs to.
    FilesLump,
    /// Junction, symlink or mount point; not followed, so it is counted as empty.
    Link,
    /// Cloud placeholder folder that isn't downloaded; not enumerated so nothing is fetched.
    CloudFolder,
    /// A folder that couldn't be listed (access denied, vanished, partial listing).
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub id: u32,
    pub name: String,
    pub kind: NodeKind,
    pub size: u64,
    /// Files contained (1 for a file).
    pub files: u64,
    /// Whether `scan_children` has anything to show for this node.
    pub has_children: bool,
    /// Moved to the Recycle Bin from this view; sizes are not recomputed until the next scan.
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NodeChildren {
    pub node: TreeNode,
    pub path: String,
    /// From the drive root down to `node`.
    pub breadcrumb: Vec<TreeNode>,
    /// Largest first, at most 60.
    pub children: Vec<TreeNode>,
    /// Children beyond the cut-off.
    pub hidden_count: u64,
    pub hidden_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LargeFile {
    pub name: String,
    pub folder: String,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: u64,
    /// Moved to the Recycle Bin from this view.
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionStat {
    /// Lower-case extension without the dot; empty for files without one.
    pub ext: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    pub scan_id: u32,
    pub drive_id: String,
    pub finished_at: u64,
    pub total_bytes: u64,
    pub total_files: u64,
    pub total_dirs: u64,
    /// Logical size of cloud-only files (not on disk, not counted in `total_bytes`).
    pub cloud_only_bytes: u64,
    /// What the volume reported as used when the scan started.
    pub drive_used: u64,
    pub skipped_count: u64,
    /// The first few directories that couldn't be read.
    pub skipped_paths: Vec<String>,
    pub largest_files: Vec<LargeFile>,
    pub extensions: Vec<ExtensionStat>,
    /// The scan stopped keeping detail because the in-memory tree hit its size cap.
    pub truncated: bool,
}

/// What `reveal_in_explorer` should select.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RevealTarget {
    /// A node of the scan tree.
    Node { id: u32 },
    /// An entry of `ScanSummary::largest_files` (by index).
    LargeFile { index: u32 },
}

/// What `recycle_scan_item` did. Only returned when the item really is in the Recycle Bin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RecycleOutcome {
    pub path: String,
    pub bytes: u64,
    /// Always true on success; present so the UI never has to infer it.
    pub recycled: bool,
}
