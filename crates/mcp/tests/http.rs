//! Socket-level tests: a real listener on 127.0.0.1 with a fake backend, spoken to over raw HTTP/1.1.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use core_types::{ServiceAction, StartTypeChoice, TweakAction};
use mcp::{Backend, McpController, ToolResult};
use serde_json::{Value, json};
use store::{SharedStore, Store};

#[derive(Default)]
struct Fake {
    calls: AtomicUsize,
}

impl Fake {
    fn hit(&self, what: &str) -> ToolResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "did": what }))
    }
}

impl Backend for Fake {
    fn system_overview(&self) -> ToolResult {
        self.hit("system_overview")
    }
    fn list_tweaks(&self, _: Option<&str>, _: Option<&str>) -> ToolResult {
        self.hit("list_tweaks")
    }
    fn list_presets(&self) -> ToolResult {
        self.hit("list_presets")
    }
    fn list_services(&self, _: Option<&str>) -> ToolResult {
        self.hit("list_services")
    }
    fn list_startup_items(&self) -> ToolResult {
        self.hit("list_startup_items")
    }
    fn drive_health(&self) -> ToolResult {
        self.hit("drive_health")
    }
    fn change_tweaks(&self, _: &[String], _: TweakAction, _: bool) -> ToolResult {
        self.hit("change_tweaks")
    }
    fn apply_preset(&self, _: &str, _: bool) -> ToolResult {
        self.hit("apply_preset")
    }
    fn control_service(&self, _: &str, _: ServiceAction) -> ToolResult {
        self.hit("control_service")
    }
    fn set_service_start_type(&self, _: &str, _: StartTypeChoice) -> ToolResult {
        self.hit("set_service_start_type")
    }
    fn set_startup_item_enabled(&self, _: &str, _: bool) -> ToolResult {
        self.hit("set_startup_item_enabled")
    }
}

/// A port that is free right now: bind port 0, read it, let go.
fn reserve_port() -> u16 {
    let probe = TcpListener::bind(("127.0.0.1", 0)).expect("bind a free port");
    probe.local_addr().unwrap().port()
}

fn can_bind(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn store() -> SharedStore {
    Arc::new(Mutex::new(Store::open_in_memory().expect("in-memory store")))
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Sends one HTTP/1.1 request with `Connection: close` and reads the whole reply.
fn send(port: u16, method: &str, path: &str, headers: &[(&str, String)], body: &str) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()));
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read the reply");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("a header block");
    let mut lines = head.lines();
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect();
    Reply { status, headers, body: body.to_owned() }
}

fn good_headers(port: u16, token: &str) -> Vec<(&'static str, String)> {
    vec![("Host", format!("127.0.0.1:{port}")), ("Authorization", format!("Bearer {token}")), ("Content-Type", "application/json".to_owned())]
}

fn rpc(port: u16, token: &str, message: &Value) -> Reply {
    send(port, "POST", "/mcp", &good_headers(port, token), &message.to_string())
}

#[test]
fn nothing_listens_until_the_switch_is_turned_on_and_the_port_is_freed_when_it_is_turned_off() {
    let port = reserve_port();
    let backend = Arc::new(Fake::default());
    let ctl = McpController::new(store(), backend.clone(), port, true);

    // Off: no listener, and the port is free for anyone.
    ctl.start_if_enabled();
    assert!(!ctl.status().running);
    assert!(can_bind(port), "nothing may listen while the switch is off");

    // On: the port is taken and the protocol works end to end.
    let status = ctl.set_enabled(true);
    assert!(status.running && status.enabled && status.error.is_none(), "{status:?}");
    assert_eq!(status.port, port);
    assert_eq!(status.endpoint, format!("http://127.0.0.1:{port}/mcp"));
    assert!(!can_bind(port), "the server holds the port");
    let token = status.token;

    let init = rpc(port, &token, &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }));
    assert_eq!(init.status, 200, "{}", init.body);
    assert_eq!(init.header("content-type"), Some("application/json"));
    assert_eq!(init.json()["result"]["protocolVersion"], "2025-11-25");

    let note = rpc(port, &token, &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    assert_eq!((note.status, note.body.as_str()), (202, ""));

    let list = rpc(port, &token, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    assert_eq!(list.json()["result"]["tools"].as_array().map(Vec::len), Some(13));

    let call = rpc(port, &token, &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "get_drive_health", "arguments": {} } }));
    assert_eq!(call.json()["result"]["structuredContent"]["did"], "drive_health");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

    // A change tool is refused while the changes switch is off.
    let refused = rpc(port, &token, &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "control_service", "arguments": { "name": "lmhosts", "action": "stop" } } }));
    assert_eq!(refused.json()["result"]["isError"], json!(true));
    assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

    // Turning it off closes the listener and frees the port.
    let status = ctl.set_enabled(false);
    assert!(!status.running && !status.enabled);
    assert!(can_bind(port), "the port is free again");
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[test]
fn the_gate_works_on_the_wire() {
    let port = reserve_port();
    let ctl = McpController::new(store(), Arc::new(Fake::default()), port, true);
    let token = ctl.set_enabled(true).token;
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();

    let wrong = send(port, "POST", "/mcp", &good_headers(port, &"0".repeat(64)), &ping);
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.header("www-authenticate"), Some("Bearer"));
    assert!(!wrong.body.contains(&token));

    let mut with_origin = good_headers(port, &token);
    with_origin.push(("Origin", "http://evil.example".to_owned()));
    assert_eq!(send(port, "POST", "/mcp", &with_origin, &ping).status, 403);

    let mut bad_host = good_headers(port, &token);
    bad_host[0] = ("Host", "evil.example".to_owned());
    assert_eq!(send(port, "POST", "/mcp", &bad_host, &ping).status, 403);

    let mut localhost = good_headers(port, &token);
    localhost[0] = ("Host", format!("localhost:{port}"));
    assert_eq!(send(port, "POST", "/mcp", &localhost, &ping).status, 200);

    let get = send(port, "GET", "/mcp", &good_headers(port, &token), "");
    assert_eq!(get.status, 405);
    assert_eq!(get.header("allow"), Some("POST"));
    assert_eq!(send(port, "POST", "/other", &good_headers(port, &token), &ping).status, 404);

    // An oversized body without a token is a 401, with the token a 413.
    let big = "x".repeat(mcp::MAX_BODY + 10);
    assert_eq!(send(port, "POST", "/mcp", &good_headers(port, &"0".repeat(64)), &big).status, 401);
    assert_eq!(send(port, "POST", "/mcp", &good_headers(port, &token), &big).status, 413);

    // A new token locks the old one out at once.
    let new = ctl.regenerate_token().token;
    assert_eq!(send(port, "POST", "/mcp", &good_headers(port, &token), &ping).status, 401);
    assert_eq!(send(port, "POST", "/mcp", &good_headers(port, &new), &ping).status, 200);

    ctl.stop();
    assert!(can_bind(port));
}

/// Sends only a request head announcing a 1 MiB body and never the body, then returns the start of the reply. A server
/// that reads the body before checking the caller leaves this waiting until the read times out.
fn reply_to_head_only(port: u16, extra: &[(&str, String)]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut head = format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 1048576\r\n");
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 256];
    while raw.len() < 12 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) => panic!("no reply to a request head without a body (the server is waiting for the body?): {e}"),
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

#[test]
fn an_unauthenticated_request_is_refused_before_its_body_is_read() {
    let port = reserve_port();
    let ctl = McpController::new(store(), Arc::new(Fake::default()), port, true);
    let token = ctl.set_enabled(true).token;

    let no_token = reply_to_head_only(port, &[]);
    assert!(no_token.starts_with("HTTP/1.1 401"), "{no_token}");

    let web_page = reply_to_head_only(port, &[("Authorization", format!("Bearer {token}")), ("Origin", "x".to_owned())]);
    assert!(web_page.starts_with("HTTP/1.1 403"), "{web_page}");

    ctl.stop();
}

#[test]
fn a_taken_port_leaves_the_server_off_with_an_explanation() {
    let blocker = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = blocker.local_addr().unwrap().port();
    let ctl = McpController::new(store(), Arc::new(Fake::default()), port, true);
    let status = ctl.set_enabled(true);
    assert!(status.enabled && !status.running);
    assert_eq!(
        status.error.as_deref(),
        Some(format!("Port {port} is already in use by another program, so the MCP server is off. Close that program and turn the switch off and on again.").as_str())
    );
    assert_eq!(status.port, port, "no other port is tried");
    // Turning the switch off clears the error.
    assert_eq!(ctl.set_enabled(false).error, None);
    drop(blocker);
}

#[test]
fn start_if_enabled_listens_only_when_the_saved_switch_is_on() {
    let port = reserve_port();
    let shared = store();
    let first = McpController::new(shared.clone(), Arc::new(Fake::default()), port, true);
    first.set_enabled(true);
    first.stop();
    assert!(can_bind(port), "stop() closes the listener");
    assert!(first.status().enabled, "stop() keeps the saved switch");

    let second = McpController::new(shared, Arc::new(Fake::default()), port, true);
    assert!(!second.status().running, "new() never starts anything");
    assert!(can_bind(port));
    second.start_if_enabled();
    assert!(second.status().running);
    assert!(!can_bind(port));
    second.stop();
    assert!(can_bind(port));
}

/// On current Windows a second SO_REUSEADDR or plain bind to the bound port is refused. Whether SO_EXCLUSIVEADDRUSE
/// itself is set is checked by the unit test in `server.rs`.
#[cfg(windows)]
#[test]
fn another_socket_cannot_share_the_port_even_with_address_reuse() {
    use socket2::{Domain, Protocol, Socket, Type};

    let port = reserve_port();
    let ctl = McpController::new(store(), Arc::new(Fake::default()), port, true);
    assert!(ctl.set_enabled(true).running);
    let addr: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).unwrap();
    socket.set_reuse_address(true).unwrap();
    assert!(socket.bind(&addr.into()).is_err(), "a SO_REUSEADDR socket must not be able to take over the port");
    drop(socket);
    // The same goes for a second exclusive-or-plain listener.
    assert!(TcpListener::bind(addr).is_err());
    ctl.stop();
    assert!(can_bind(port));
}
