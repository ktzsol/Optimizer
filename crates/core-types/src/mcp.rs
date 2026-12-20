//! DTOs for the local MCP (Model Context Protocol) server settings page.

use serde::{Deserialize, Serialize};
use specta::Type;

/// What the Settings page shows about the MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    /// The connect switch (persisted user intent).
    pub enabled: bool,
    /// The "allow agents to make changes" switch.
    pub write_enabled: bool,
    /// A listener is bound right now.
    pub running: bool,
    /// The bound port when running, else the default port.
    pub port: u16,
    /// `http://127.0.0.1:{port}/mcp`.
    pub endpoint: String,
    /// The current token (the UI masks it by default).
    pub token: String,
    /// The last start error while enabled and not running.
    pub error: Option<String>,
    /// False when the store is memory-only: the switches won't survive a restart.
    pub persisted: bool,
}

/// How a change requested through MCP ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum McpOutcome {
    Ok,
    Refused,
    Failed,
}

/// One change an agent asked for through MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpActivityEntry {
    /// Unix seconds.
    pub at: u64,
    /// The tool, e.g. `control_service`.
    pub tool: String,
    /// A short human summary of the arguments, e.g. `lmhosts: restart`.
    pub target: String,
    pub outcome: McpOutcome,
    pub message: Option<String>,
}
