//! Source-level view of an auto-start entry, before parsing, signing and scoring.

use core_types::{StartupScope, StartupSource, StartupState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    Machine,
    User,
}

/// Which `StartupApproved` subkey records the enabled/disabled state of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovedKey {
    Run,
    /// 32-bit view of Run (`WOW6432Node`).
    Run32,
    StartupFolder,
}

impl ApprovedKey {
    pub fn subkey(self) -> &'static str {
        match self {
            Self::Run => "Run",
            Self::Run32 => "Run32",
            Self::StartupFolder => "StartupFolder",
        }
    }
}

/// How (and whether) an entry can be turned on or off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToggleTarget {
    /// Not toggleable, with the reason shown to the user.
    ReadOnly(String),
    /// A `StartupApproved` value under the given hive.
    Approved { hive: Hive, key: ApprovedKey, value_name: String },
    /// A Task Scheduler task, by full path.
    Task { path: String, user_owned: bool },
    /// A Windows service's start type, by service name.
    Service { name: String },
    /// A Store (MSIX) app's `StartupTask`, by package family name and task id.
    Packaged { family: String, task_id: String },
}

#[derive(Debug, Clone)]
pub struct RawEntry {
    pub name: String,
    pub source: StartupSource,
    pub scope: StartupScope,
    /// Registry key, folder, task folder or service key the entry lives in.
    pub location: String,
    /// The command line as registered (unexpanded).
    pub command: String,
    pub state: StartupState,
    pub toggle: ToggleTarget,
    /// A file known to be what really runs (e.g. a svchost service's `ServiceDll`).
    pub target_override: Option<String>,
    /// Set when a Winlogon value differs from the Windows default.
    pub winlogon_deviation: Option<String>,
    /// Entries sharing one switch (every action of a scheduled task) share a group, so a change
    /// to the whole group can be detected and reflected. `None` for independent entries.
    pub group: Option<String>,
    /// Plain-language tradeoff hint shown with the entry.
    pub note: Option<String>,
    /// Services only: display names of services that depend on this one.
    pub dependents: Vec<String>,
}

impl RawEntry {
    pub fn read_only(
        name: impl Into<String>,
        source: StartupSource,
        scope: StartupScope,
        location: impl Into<String>,
        command: impl Into<String>,
        reason: &str,
    ) -> Self {
        Self {
            name: name.into(),
            source,
            scope,
            location: location.into(),
            command: command.into(),
            state: StartupState::Enabled,
            toggle: ToggleTarget::ReadOnly(reason.to_owned()),
            target_override: None,
            winlogon_deviation: None,
            group: None,
            note: None,
            dependents: Vec::new(),
        }
    }
}
