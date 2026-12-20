//! Shared helpers for the unit tests: a fake backend that counts its calls, and request builders.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use core_types::{ServiceAction, StartTypeChoice, TweakAction, lock};
use serde_json::{Value, json};
use store::{SharedStore, Store};

use crate::{Backend, DEFAULT_PORT, HttpRequest, HttpResponse, McpController, ToolResult};

#[derive(Default)]
pub(crate) struct FakeBackend {
    pub calls: AtomicUsize,
    pub fail: AtomicBool,
    pub log: Mutex<Vec<String>>,
}

impl FakeBackend {
    fn note(&self, what: impl Into<String>) -> ToolResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let what = what.into();
        lock(&self.log).push(what.clone());
        if self.fail.load(Ordering::SeqCst) { Err(format!("fake failure: {what}")) } else { Ok(json!({ "did": what })) }
    }

    pub fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Backend for FakeBackend {
    fn system_overview(&self) -> ToolResult {
        self.note("system_overview")
    }
    fn list_tweaks(&self, category: Option<&str>, status: Option<&str>) -> ToolResult {
        self.note(format!("list_tweaks {category:?} {status:?}"))
    }
    fn list_presets(&self) -> ToolResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!([{ "id": "normal" }]))
    }
    fn list_services(&self, name_contains: Option<&str>) -> ToolResult {
        self.note(format!("list_services {name_contains:?}"))
    }
    fn list_startup_items(&self) -> ToolResult {
        self.note("list_startup_items")
    }
    fn drive_health(&self) -> ToolResult {
        self.note("drive_health")
    }
    fn change_tweaks(&self, ids: &[String], action: TweakAction, restore_point: bool) -> ToolResult {
        self.note(format!("change_tweaks {ids:?} {action:?} {restore_point}"))
    }
    fn apply_preset(&self, preset: &str, restore_point: bool) -> ToolResult {
        self.note(format!("apply_preset {preset} {restore_point}"))
    }
    fn control_service(&self, name: &str, action: ServiceAction) -> ToolResult {
        self.note(format!("control_service {name} {action:?}"))
    }
    fn set_service_start_type(&self, name: &str, start_type: StartTypeChoice) -> ToolResult {
        self.note(format!("set_service_start_type {name} {start_type:?}"))
    }
    fn set_startup_item_enabled(&self, id: &str, enabled: bool) -> ToolResult {
        self.note(format!("set_startup_item_enabled {id} {enabled}"))
    }
}

pub(crate) fn memory_store() -> SharedStore {
    Arc::new(Mutex::new(Store::open_in_memory().expect("in-memory store")))
}

/// A controller over a fresh in-memory store; it never binds anything.
pub(crate) fn controller() -> (Arc<McpController>, Arc<FakeBackend>) {
    controller_on(memory_store())
}

pub(crate) fn controller_on(store: SharedStore) -> (Arc<McpController>, Arc<FakeBackend>) {
    let backend = Arc::new(FakeBackend::default());
    (McpController::new(store, backend.clone(), DEFAULT_PORT, true), backend)
}

/// A request that passes the gate for `token`, carrying `body`.
pub(crate) fn request(token: &str, body: &Value) -> HttpRequest {
    HttpRequest {
        method: "POST".to_owned(),
        path: "/mcp".to_owned(),
        headers: vec![
            ("Host".to_owned(), format!("127.0.0.1:{DEFAULT_PORT}")),
            ("Authorization".to_owned(), format!("Bearer {token}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ],
        body: serde_json::to_vec(body).unwrap(),
    }
}

pub(crate) fn with_header(mut req: HttpRequest, name: &str, value: &str) -> HttpRequest {
    req.headers.push((name.to_owned(), value.to_owned()));
    req
}

pub(crate) fn json_body(res: &HttpResponse) -> Value {
    serde_json::from_slice(&res.body).unwrap_or(Value::Null)
}

/// Calls the controller with a JSON-RPC message and returns the HTTP status and parsed body.
pub(crate) fn rpc(ctl: &McpController, message: &Value) -> (u16, Value) {
    let token = ctl.status().token;
    let res = ctl.handle(request(&token, message));
    (res.status, json_body(&res))
}

/// A `tools/call` message.
pub(crate) fn call_msg(id: u32, name: &str, arguments: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}
