//! DTOs for the New PC setup page.

use serde::{Deserialize, Serialize};
use specta::Type;

/// A built-in group of tweaks that can be pre-selected on the Tweaks page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetupProfile {
    pub id: String,
    pub name: String,
    /// Short (2-3 lines) summary shown on the preset card.
    pub description: String,
    /// Things to know before applying: what stops working, what is turned off or removed.
    pub notes: Vec<String>,
    pub tweak_ids: Vec<String>,
}

/// A third-party tool the user can open from its official web page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetupTool {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub url: String,
    pub group: SetupToolGroup,
}

/// Which Setup step a tool is listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SetupToolGroup {
    Apps,
    Chipset,
    Activation,
    /// Tools that make a Windows install USB.
    InstallMedia,
}

/// Everything the Setup page needs to render.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SetupOverview {
    pub profiles: Vec<SetupProfile>,
    pub tools: Vec<SetupTool>,
    pub activation_command: String,
}
