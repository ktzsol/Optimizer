//! A local-only MCP (Model Context Protocol) server inside the app process, so a user's own AI agent can read what
//! Optimizer shows and, behind a second switch, make the same changes the app makes under the same rules.
//!
//! Nothing listens until the user turns the connect switch on, and then only on 127.0.0.1 at one fixed port. Every
//! request passes the [`gate`] (path, method, Host, Origin, bearer token, size, content type) before the JSON-RPC
//! layer in [`protocol`] sees it. The tools in [`tools`] reach the PC only through the [`Backend`] trait, which the
//! app implements over the same services its own pages use.

mod controller;
mod gate;
mod protocol;
mod server;
mod settings;
mod tools;

#[cfg(test)]
mod testutil;

pub use controller::McpController;
pub use settings::ensure_token;

use core_types::{ServiceAction, StartTypeChoice, TweakAction};

/// The only port the server ever uses.
pub const DEFAULT_PORT: u16 = 47391;

/// Largest request body accepted.
pub const MAX_BODY: usize = 1024 * 1024;

/// A tool's result: `Err` is the message shown to the agent with `isError: true`.
pub type ToolResult = Result<serde_json::Value, String>;

/// What the tools may do on this PC. The app implements it over its own services; every method applies the same rules
/// as the matching page does.
pub trait Backend: Send + Sync + 'static {
    fn system_overview(&self) -> ToolResult;
    fn list_tweaks(&self, category: Option<&str>, status: Option<&str>) -> ToolResult;
    fn list_presets(&self) -> ToolResult;
    fn list_services(&self, name_contains: Option<&str>) -> ToolResult;
    fn list_startup_items(&self) -> ToolResult;
    fn drive_health(&self) -> ToolResult;
    fn change_tweaks(&self, ids: &[String], action: TweakAction, restore_point: bool) -> ToolResult;
    fn apply_preset(&self, preset: &str, restore_point: bool) -> ToolResult;
    fn control_service(&self, name: &str, action: ServiceAction) -> ToolResult;
    fn set_service_start_type(&self, name: &str, start_type: StartTypeChoice) -> ToolResult;
    fn set_startup_item_enabled(&self, id: &str, enabled: bool) -> ToolResult;
}

/// One HTTP request, already read off the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    /// Every value of the header `name` (ASCII case-insensitive), in order.
    pub(crate) fn header_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The first value of the header `name`.
    pub(crate) fn header<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        self.header_values(name).next()
    }
}

/// One HTTP response to write back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub(crate) fn json(status: u16, value: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }

    pub(crate) fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// The value of the header `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}
