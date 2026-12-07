use serde::{Deserialize, Serialize};
use specta::Type;

/// App settings as shown to the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// The complete list of hosts the app may contact.
    pub allowed_hosts: Vec<String>,
}
