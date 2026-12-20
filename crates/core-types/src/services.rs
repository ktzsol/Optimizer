use serde::{Deserialize, Serialize};
use specta::Type;

/// `dwCurrentState` of a Win32 service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ServiceStatus {
    Stopped,
    StartPending,
    StopPending,
    Running,
    ContinuePending,
    PausePending,
    Paused,
    Unknown,
}

/// How a service starts, as the Service Control Manager reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ServiceStartType {
    Boot,
    System,
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
    /// The configuration could not be read.
    Unknown,
}

/// The four start types the Services page may set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StartTypeChoice {
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInfo {
    /// The key name, e.g. `cbdhsvc_8cf16`.
    pub name: String,
    pub display_name: String,
    /// None when the service has no description or it can't be read.
    pub description: Option<String>,
    pub status: ServiceStatus,
    /// Some only while the service has a process.
    pub pid: Option<u32>,
    pub start_type: ServiceStartType,
    /// The service accepts a stop control.
    pub can_stop: bool,
    /// A per-user instance of a user-service template.
    pub user_instance: bool,
    /// Title of the tweak that owns this service (whether or not it is applied).
    pub managed_by: Option<String>,
    /// Set while the owning tweak is applied: why the start type can't be changed here.
    pub start_type_blocked_reason: Option<String>,
    /// Set when Optimizer refuses every action on this service (Windows needs it). The UI should grey out Start/Stop/Restart and the startup-type menu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub actions_blocked_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ServicesList {
    pub services: Vec<ServiceInfo>,
    /// Whether the app runs with administrator rights (start, stop and changes need it).
    pub elevated: bool,
}
