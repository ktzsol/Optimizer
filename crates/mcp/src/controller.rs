//! The settings, the listener and the request entry point, behind one handle the app manages.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

use core_types::{McpActivityEntry, McpOutcome, McpStatus, lock, unix_now};
use store::SharedStore;

use crate::server::{self, ServerHandle};
use crate::settings::{self, ACTIVITY_CAP, KEY_ENABLED, KEY_TOKEN, KEY_WRITE};
use crate::{Backend, HttpRequest, HttpResponse, gate, protocol};

/// Whether something accepts connections on this port of the loopback address right now.
fn port_answers(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)).is_ok()
}

/// What the Settings page says when the listener could not start. Windows refuses a bind with "access denied" both for
/// a port in a reserved range (Hyper-V, WSL) and for a port another program holds exclusively; `answers` tells
/// those apart and is only asked in that case.
fn start_error_message(port: u16, err: &std::io::Error, answers: impl FnOnce() -> bool) -> String {
    use std::io::ErrorKind;
    let in_use = format!("Port {port} is already in use by another program, so the MCP server is off. Close that program and turn the switch off and on again.");
    match err.kind() {
        ErrorKind::AddrInUse => in_use,
        ErrorKind::PermissionDenied if answers() => in_use,
        ErrorKind::PermissionDenied => format!(
            "Windows has reserved port {port} for another use, so the MCP server is off. (You can see reserved ranges with: netsh interface ipv4 show excludedportrange protocol=tcp)"
        ),
        _ => format!("Couldn't start the MCP server: {err}"),
    }
}

/// The switches and the token, cached so a request never touches SQLite.
struct State {
    enabled: bool,
    write_enabled: bool,
    token: String,
}

/// The running listener, and why the last start failed.
#[derive(Default)]
struct Listener {
    handle: Option<ServerHandle>,
    error: Option<String>,
}

pub struct McpController {
    store: SharedStore,
    backend: Arc<dyn Backend>,
    configured_port: u16,
    persisted: bool,
    state: Mutex<State>,
    activity: Mutex<Vec<McpActivityEntry>>,
    listener: Mutex<Listener>,
    /// The bound port while a listener runs, else 0.
    bound_port: AtomicU16,
}

impl McpController {
    /// Loads the settings (making a token if there is none) but does not start anything.
    pub fn new(store: SharedStore, backend: Arc<dyn Backend>, port: u16, persisted: bool) -> Arc<Self> {
        let state = State {
            enabled: settings::read_flag(&store, KEY_ENABLED),
            write_enabled: settings::read_flag(&store, KEY_WRITE),
            token: settings::ensure_token(&store),
        };
        let activity = settings::load_activity(&store);
        Arc::new(Self {
            store,
            backend,
            configured_port: port,
            persisted,
            state: Mutex::new(state),
            activity: Mutex::new(activity),
            listener: Mutex::new(Listener::default()),
            bound_port: AtomicU16::new(0),
        })
    }

    /// Starts the listener when the connect switch is on. Called once at app start.
    pub fn start_if_enabled(self: &Arc<Self>) {
        if lock(&self.state).enabled {
            self.start();
        }
    }

    pub fn status(&self) -> McpStatus {
        let (enabled, write_enabled, token) = {
            let s = lock(&self.state);
            (s.enabled, s.write_enabled, s.token.clone())
        };
        let bound = self.bound_port.load(Ordering::SeqCst);
        let running = bound != 0;
        let port = if running { bound } else { self.configured_port };
        let error = if enabled && !running { lock(&self.listener).error.clone() } else { None };
        McpStatus { enabled, write_enabled, running, port, endpoint: format!("http://127.0.0.1:{port}/mcp"), token, error, persisted: self.persisted }
    }

    /// Persists the connect switch, then opens or closes the listener.
    pub fn set_enabled(self: &Arc<Self>, on: bool) -> McpStatus {
        settings::write_flag(&self.store, KEY_ENABLED, on);
        lock(&self.state).enabled = on;
        if on {
            self.start();
        } else {
            self.stop();
            lock(&self.listener).error = None;
        }
        self.status()
    }

    /// Persists the changes switch; it applies from the next call.
    pub fn set_write_enabled(&self, on: bool) -> McpStatus {
        settings::write_flag(&self.store, KEY_WRITE, on);
        lock(&self.state).write_enabled = on;
        self.status()
    }

    /// Makes a new token; the old one is rejected from the next request.
    pub fn regenerate_token(&self) -> McpStatus {
        match settings::new_token() {
            Some(token) => {
                settings::write(&self.store, KEY_TOKEN, &token);
                lock(&self.state).token = token;
            }
            None => eprintln!("no random source for a new MCP token; the old one stays"),
        }
        self.status()
    }

    /// The newest `limit` (clamped to 1..=100) changes agents made through MCP.
    pub fn activity(&self, limit: u32) -> Vec<McpActivityEntry> {
        let limit = limit.clamp(1, 100) as usize;
        lock(&self.activity).iter().take(limit).cloned().collect()
    }

    /// Closes the listener and waits for its thread. The switch setting is left as it is.
    pub fn stop(&self) {
        let handle = lock(&self.listener).handle.take();
        self.bound_port.store(0, Ordering::SeqCst);
        if let Some(handle) = handle {
            handle.stop();
        }
    }

    /// The token and port the gate compares against right now.
    fn gate_inputs(&self) -> (String, u16) {
        let token = lock(&self.state).token.clone();
        let bound = self.bound_port.load(Ordering::SeqCst);
        (token, if bound != 0 { bound } else { self.configured_port })
    }

    /// The gate checks that need no body. Err = the response to send without reading the body.
    pub(crate) fn check_head(&self, req: &HttpRequest) -> Result<(), HttpResponse> {
        let (token, port) = self.gate_inputs();
        gate::check_head(req, port, &token)
    }

    /// Handles one request: the gate first, then JSON-RPC. No sockets involved, so tests can call it directly.
    pub fn handle(&self, req: HttpRequest) -> HttpResponse {
        let (token, port) = self.gate_inputs();
        match gate::check(&req, port, &token) {
            Ok(()) => protocol::process(self, &req),
            Err(rejection) => rejection,
        }
    }

    fn start(self: &Arc<Self>) {
        let mut listener = lock(&self.listener);
        if listener.handle.is_some() {
            return;
        }
        if lock(&self.state).token.is_empty() {
            let token = settings::ensure_token(&self.store);
            if token.is_empty() {
                listener.error = Some("Couldn't create an access token, so the MCP server is off.".to_owned());
                return;
            }
            lock(&self.state).token = token;
        }
        match server::start(Arc::downgrade(self), self.configured_port) {
            Ok(handle) => {
                self.bound_port.store(handle.port, Ordering::SeqCst);
                listener.handle = Some(handle);
                listener.error = None;
            }
            Err(e) => listener.error = Some(start_error_message(self.configured_port, &e, || port_answers(self.configured_port))),
        }
    }

    pub(crate) fn backend(&self) -> &dyn Backend {
        self.backend.as_ref()
    }

    pub(crate) fn write_enabled(&self) -> bool {
        lock(&self.state).write_enabled
    }

    /// Adds one change to the activity list (newest first, capped) and saves it.
    pub(crate) fn record(&self, tool: &str, target: &str, outcome: McpOutcome, message: Option<&str>) {
        let entry = McpActivityEntry {
            at: unix_now(),
            tool: tool.to_owned(),
            target: target.to_owned(),
            outcome,
            message: message.map(str::to_owned),
        };
        let mut list = lock(&self.activity);
        list.insert(0, entry);
        list.truncate(ACTIVITY_CAP);
        settings::save_activity(&self.store, &list);
    }
}

#[cfg(test)]
mod tests {
    use core_types::McpOutcome;
    use serde_json::{Value, json};

    use super::*;
    use crate::testutil::{call_msg, controller, controller_on, memory_store, request, rpc};
    use crate::tools::WRITE_OFF;

    fn text_of(body: &Value) -> String {
        body["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned()
    }

    #[test]
    fn start_errors_are_worded_for_the_user() {
        use std::io::{Error, ErrorKind};
        let in_use = "Port 47391 is already in use by another program, so the MCP server is off. Close that program and turn the switch off and on again.";
        assert_eq!(start_error_message(47391, &Error::from(ErrorKind::AddrInUse), || panic!("not asked")), in_use);
        assert_eq!(start_error_message(47391, &Error::from(ErrorKind::PermissionDenied), || true), in_use, "held exclusively by another program");
        let reserved = start_error_message(47391, &Error::from(ErrorKind::PermissionDenied), || false);
        assert_eq!(
            reserved,
            "Windows has reserved port 47391 for another use, so the MCP server is off. (You can see reserved ranges with: netsh interface ipv4 show excludedportrange protocol=tcp)"
        );
        let other = start_error_message(47391, &Error::other("boom"), || panic!("not asked"));
        assert_eq!(other, "Couldn't start the MCP server: boom");
    }

    #[test]
    fn a_fresh_controller_is_off_with_a_token() {
        let (ctl, _) = controller();
        let s = ctl.status();
        assert!(!s.enabled && !s.write_enabled && !s.running);
        assert_eq!((s.port, s.error), (crate::DEFAULT_PORT, None));
        assert_eq!(s.endpoint, "http://127.0.0.1:47391/mcp");
        assert!(s.persisted);
        assert!(settings::is_valid_token(&s.token), "{}", s.token);
    }

    #[test]
    fn settings_and_token_survive_a_restart() {
        let store = memory_store();
        let (ctl, _) = controller_on(store.clone());
        let token = ctl.status().token;
        ctl.set_write_enabled(true);
        let (again, _) = controller_on(store.clone());
        let s = again.status();
        assert_eq!((s.token.as_str(), s.write_enabled, s.enabled), (token.as_str(), true, false));
        // A damaged token is replaced and saved.
        settings::write(&store, KEY_TOKEN, "not a token");
        let (healed, _) = controller_on(store.clone());
        assert!(settings::is_valid_token(&healed.status().token));
        assert_eq!(settings::ensure_token(&store), healed.status().token);
    }

    #[test]
    fn a_write_tool_is_refused_while_the_switch_is_off() {
        let (ctl, backend) = controller();
        let (status, body) = rpc(&ctl, &call_msg(1, "control_service", &json!({ "name": "lmhosts", "action": "restart" })));
        assert_eq!(status, 200);
        assert_eq!(body["result"]["isError"], json!(true));
        assert_eq!(text_of(&body), WRITE_OFF);
        assert_eq!(backend.count(), 0, "the backend was not called");
        let entries = ctl.activity(10);
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].tool.as_str(), entries[0].target.as_str(), entries[0].outcome), ("control_service", "lmhosts: restart", McpOutcome::Refused));
        assert_eq!(entries[0].message.as_deref(), Some(WRITE_OFF));
    }

    #[test]
    fn a_write_tool_runs_while_the_switch_is_on() {
        let (ctl, backend) = controller();
        ctl.set_write_enabled(true);
        let (_, body) = rpc(&ctl, &call_msg(1, "control_service", &json!({ "name": "lmhosts", "action": "restart" })));
        assert_eq!(body["result"]["isError"], json!(false));
        assert_eq!(backend.count(), 1);
        assert_eq!(lock(&backend.log)[0], "control_service lmhosts Restart");
        assert_eq!(body["result"]["structuredContent"]["did"], "control_service lmhosts Restart");
        assert_eq!(body["result"]["resultType"], "complete");
        let e = &ctl.activity(1)[0];
        assert_eq!((e.target.as_str(), e.outcome, e.message.clone()), ("lmhosts: restart", McpOutcome::Ok, None));
        ctl.set_write_enabled(false);
        let (_, body) = rpc(&ctl, &call_msg(2, "control_service", &json!({ "name": "lmhosts", "action": "stop" })));
        assert_eq!(body["result"]["isError"], json!(true), "switching off takes effect on the next call");
        assert_eq!(backend.count(), 1);
    }

    #[test]
    fn every_write_tool_passes_its_arguments_to_the_backend() {
        let (ctl, backend) = controller();
        ctl.set_write_enabled(true);
        for (name, args) in [
            ("apply_tweaks", json!({ "ids": ["a", "b"] })),
            ("undo_tweaks", json!({ "ids": ["a"], "restore_point": true })),
            ("apply_preset", json!({ "preset": "normal" })),
            ("set_service_start_type", json!({ "name": "lmhosts", "start_type": "manual" })),
            ("set_startup_item_enabled", json!({ "id": "x", "enabled": false })),
        ] {
            let (_, body) = rpc(&ctl, &call_msg(1, name, &args));
            assert_eq!(body["result"]["isError"], json!(false), "{name}");
        }
        assert_eq!(
            *lock(&backend.log),
            [
                "change_tweaks [\"a\", \"b\"] Apply false",
                "change_tweaks [\"a\"] Revert true",
                "apply_preset normal true",
                "set_service_start_type lmhosts Manual",
                "set_startup_item_enabled x false"
            ]
        );
        let targets: Vec<String> = ctl.activity(10).iter().map(|e| e.target.clone()).collect();
        assert_eq!(targets, ["x: off", "lmhosts: manual", "normal", "ids: a", "ids: a, b"]);
    }

    #[test]
    fn a_backend_error_is_shown_to_the_agent_and_recorded_as_failed() {
        let (ctl, backend) = controller();
        ctl.set_write_enabled(true);
        backend.fail.store(true, Ordering::SeqCst);
        let (_, body) = rpc(&ctl, &call_msg(1, "apply_tweaks", &json!({ "ids": ["a"] })));
        assert_eq!(body["result"]["isError"], json!(true));
        assert!(text_of(&body).starts_with("fake failure"));
        assert!(body["result"].get("structuredContent").is_none());
        let e = &ctl.activity(1)[0];
        assert_eq!(e.outcome, McpOutcome::Failed);
        assert!(e.message.as_deref().unwrap().starts_with("fake failure"));
    }

    #[test]
    fn read_tools_work_with_changes_off_and_are_not_recorded() {
        let (ctl, backend) = controller();
        let (_, body) = rpc(&ctl, &call_msg(1, "list_services", &json!({ "name_contains": "lm" })));
        assert_eq!(body["result"]["isError"], json!(false));
        assert_eq!(lock(&backend.log)[0], "list_services Some(\"lm\")");
        let (_, body) = rpc(&ctl, &call_msg(2, "list_presets", &json!({})));
        assert_eq!(body["result"]["structuredContent"], json!({ "result": [{ "id": "normal" }] }), "non-objects are wrapped");
        assert_eq!(text_of(&body), "[{\"id\":\"normal\"}]");
        assert!(ctl.activity(10).is_empty());
    }

    #[test]
    fn bad_arguments_are_a_tool_error_and_reach_neither_backend_nor_activity() {
        let (ctl, backend) = controller();
        ctl.set_write_enabled(true);
        for (name, args) in [
            ("control_service", json!({ "name": "lmhosts", "action": "kill" })),
            ("apply_tweaks", json!({ "ids": [] })),
            ("apply_tweaks", json!({ "ids": ["a"], "extra": 1 })),
            ("get_system_overview", json!({ "x": 1 })),
        ] {
            let (status, body) = rpc(&ctl, &call_msg(1, name, &args));
            assert_eq!((status, body["result"]["isError"].clone()), (200, json!(true)), "{name}");
        }
        assert_eq!(backend.count(), 0);
        assert!(ctl.activity(10).is_empty());
    }

    #[test]
    fn the_activity_list_is_newest_first_capped_and_saved() {
        let store = memory_store();
        let (ctl, _) = controller_on(store.clone());
        for i in 0..105 {
            ctl.record("control_service", &format!("svc{i}: stop"), McpOutcome::Ok, None);
        }
        let all = ctl.activity(1000);
        assert_eq!(all.len(), 100, "capped, and the limit is clamped to 100");
        assert_eq!(all[0].target, "svc104: stop");
        assert_eq!(all[99].target, "svc5: stop");
        assert_eq!(ctl.activity(0).len(), 1, "the limit is at least 1");
        assert_eq!(ctl.activity(3).len(), 3);
        let (again, _) = controller_on(store);
        assert_eq!(again.activity(100), all, "reloaded from the settings table");
    }

    #[test]
    fn get_mcp_activity_is_served_by_the_controller() {
        let (ctl, backend) = controller();
        ctl.set_write_enabled(true);
        rpc(&ctl, &call_msg(1, "apply_preset", &json!({ "preset": "advanced", "restore_point": false })));
        let (_, body) = rpc(&ctl, &call_msg(2, "get_mcp_activity", &json!({ "limit": 5 })));
        let entries = &body["result"]["structuredContent"]["entries"];
        assert_eq!(entries[0]["tool"], "apply_preset");
        assert_eq!(entries[0]["outcome"], "ok");
        assert_eq!(entries[0]["target"], "advanced");
        assert_eq!(backend.count(), 1, "reading the activity doesn't call the backend");
        let (_, body) = rpc(&ctl, &call_msg(3, "get_mcp_activity", &json!({ "limit": 0 })));
        assert_eq!(body["result"]["isError"], json!(true));
    }

    #[test]
    fn a_new_token_replaces_the_old_one_at_once() {
        let (ctl, _) = controller();
        let old = ctl.status().token;
        let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        assert_eq!(ctl.handle(request(&old, &ping)).status, 200);
        let new = ctl.regenerate_token().token;
        assert_ne!(old, new);
        assert!(settings::is_valid_token(&new));
        assert_eq!(ctl.handle(request(&old, &ping)).status, 401);
        assert_eq!(ctl.handle(request(&new, &ping)).status, 200);
        let (again, _) = controller_on(ctl.store.clone());
        assert_eq!(again.status().token, new, "saved");
    }
}
