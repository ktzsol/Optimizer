//! JSON-RPC 2.0 over one HTTP POST per message (MCP "streamable HTTP", JSON responses only, no sessions, no SSE).
//! Supports the modern 2026-07-28 protocol (header-checked, stateless) and the three legacy versions.

use serde_json::{Value, json};

use crate::controller::McpController;
use crate::{HttpRequest, HttpResponse, tools};

pub(crate) const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

const NAME: &str = "optimizer";
const VERSION: &str = env!("CARGO_PKG_VERSION");

const INSTRUCTIONS: &str = "Optimizer is a Windows tuning app. Read tools show what Optimizer sees on this PC. Change tools only work while the user has turned on 'Allow agents to make changes' in Optimizer's Settings, and they follow the same rules as the app. Ask the user before making changes.";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

fn supported() -> Vec<&'static str> {
    std::iter::once(MODERN).chain(LEGACY).collect()
}

fn error(status: u16, id: &Value, code: i64, message: &str, data: Option<Value>) -> HttpResponse {
    let mut err = json!({ "code": code, "message": message });
    if let Some(data) = data {
        err["data"] = data;
    }
    HttpResponse::json(status, &json!({ "jsonrpc": "2.0", "id": id, "error": err }))
}

fn result(id: &Value, mut value: Value) -> HttpResponse {
    if let Some(map) = value.as_object_mut() {
        map.insert("resultType".to_owned(), json!("complete"));
    }
    HttpResponse::json(200, &json!({ "jsonrpc": "2.0", "id": id, "result": value }))
}

/// Checks the headers a modern (2026-07-28) request must carry against the body. Err = the mismatch response.
fn check_modern(req: &HttpRequest, id: &Value, method: &str, params: &Value) -> Result<(), HttpResponse> {
    let mismatch = |what: &str| error(400, id, HEADER_MISMATCH, "Header mismatch", Some(json!({ "detail": what })));
    if params.pointer(&format!("/_meta/{}", META_VERSION.replace('/', "~1"))).and_then(Value::as_str) != Some(MODERN) {
        return Err(mismatch("_meta protocol version"));
    }
    if req.header("mcp-method") != Some(method) {
        return Err(mismatch("Mcp-Method"));
    }
    if method == "tools/call" && req.header("mcp-name") != params.get("name").and_then(Value::as_str) {
        return Err(mismatch("Mcp-Name"));
    }
    Ok(())
}

/// Runs one gated request. `req.body` is the JSON-RPC message.
pub(crate) fn process(ctl: &McpController, req: &HttpRequest) -> HttpResponse {
    let message: Value = match serde_json::from_slice(&req.body) {
        Ok(value) => value,
        Err(_) => return error(400, &Value::Null, PARSE_ERROR, "Parse error", None),
    };
    if message.is_array() {
        return error(400, &Value::Null, INVALID_REQUEST, "Batches are not supported", None);
    }
    let Some(object) = message.as_object() else {
        return error(400, &Value::Null, INVALID_REQUEST, "Invalid request", None);
    };
    // No id: a notification (or a response from the client). Nothing to answer.
    let Some(id) = object.get("id") else {
        return HttpResponse { status: 202, headers: Vec::new(), body: Vec::new() };
    };
    if !(id.is_string() || id.is_number()) {
        return error(400, &Value::Null, INVALID_REQUEST, "Invalid request", None);
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return error(400, id, INVALID_REQUEST, "Invalid request", None);
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);

    let mut modern = false;
    if let Some(version) = req.header("mcp-protocol-version") {
        if !supported().contains(&version) {
            return error(400, id, UNSUPPORTED_VERSION, "Unsupported protocol version", Some(json!({ "supported": supported(), "requested": version })));
        }
        modern = version == MODERN;
    }
    if modern && let Err(mismatch) = check_modern(req, id, method, &params) {
        return mismatch;
    }

    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked.filter(|v| LEGACY.contains(v)).unwrap_or(LEGACY[0]);
            result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": NAME, "version": VERSION },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "server/discover" => result(
            id,
            json!({
                "supportedVersions": supported(),
                "capabilities": { "tools": {} },
                "_meta": { META_SERVER_INFO: { "name": NAME, "version": VERSION } },
                "instructions": INSTRUCTIONS,
                "ttlMs": 0,
                "cacheScope": "private",
            }),
        ),
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({ "tools": tools::definitions(), "ttlMs": 0, "cacheScope": "private" })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return error(200, id, INVALID_PARAMS, "Invalid params: the tool name is missing", None);
            };
            let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
            match tools::call(ctl, name, &arguments) {
                Some(outcome) => result(id, outcome),
                None => error(200, id, INVALID_PARAMS, &format!("Unknown tool: {name}"), None),
            }
        }
        _ => error(if modern { 404 } else { 200 }, id, METHOD_NOT_FOUND, &format!("Method not found: {method}"), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{call_msg, controller, json_body, request, rpc, with_header};

    fn modern_request(token: &str, body: &Value) -> HttpRequest {
        let method = body["method"].as_str().unwrap().to_owned();
        let mut req = with_header(request(token, body), "MCP-Protocol-Version", MODERN);
        req = with_header(req, "Mcp-Method", &method);
        if method == "tools/call" {
            req = with_header(req, "Mcp-Name", body["params"]["name"].as_str().unwrap());
        }
        req
    }

    fn modern_msg(method: &str, extra: &Value) -> Value {
        let mut params = json!({ "_meta": { META_VERSION: MODERN } });
        for (k, v) in extra.as_object().into_iter().flatten() {
            params[k] = v.clone();
        }
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
    }

    #[test]
    fn initialize_echoes_a_supported_legacy_version() {
        let (ctl, _) = controller();
        for version in LEGACY {
            let (status, body) = rpc(&ctl, &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": version } }));
            assert_eq!(status, 200);
            assert_eq!(body["result"]["protocolVersion"], version);
            assert_eq!(body["result"]["serverInfo"]["name"], "optimizer");
            assert_eq!(body["result"]["capabilities"]["tools"]["listChanged"], json!(false));
            assert_eq!(body["result"]["resultType"], "complete");
            assert!(body["result"]["instructions"].as_str().unwrap().contains("Ask the user before making changes."));
            assert_eq!(body["id"], 1);
        }
    }

    #[test]
    fn initialize_falls_back_to_2025_11_25() {
        let (ctl, _) = controller();
        for params in [json!({ "protocolVersion": "1999-01-01" }), json!({ "protocolVersion": MODERN }), json!({}), Value::Null] {
            let (_, body) = rpc(&ctl, &json!({ "jsonrpc": "2.0", "id": "a", "method": "initialize", "params": params }));
            assert_eq!(body["result"]["protocolVersion"], "2025-11-25", "{params}");
            assert_eq!(body["id"], "a");
        }
    }

    #[test]
    fn notifications_get_202_and_an_empty_body() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        let res = ctl.handle(request(&token, &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })));
        assert_eq!((res.status, res.body.len()), (202, 0));
        let res = ctl.handle(request(&token, &json!({ "jsonrpc": "2.0", "id": 3, "result": {} })));
        assert_eq!(res.status, 400, "an id means a request, which needs a method");
    }

    #[test]
    fn ping_and_session_ids() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        let req = with_header(request(&token, &json!({ "jsonrpc": "2.0", "id": 7, "method": "ping" })), "Mcp-Session-Id", "abc");
        let res = ctl.handle(req);
        assert_eq!(res.status, 200);
        assert_eq!(json_body(&res)["result"], json!({ "resultType": "complete" }));
        assert_eq!(res.header("content-type"), Some("application/json"));
        assert_eq!(res.header("mcp-session-id"), None, "no session is ever started");
    }

    #[test]
    fn discover_lists_the_versions() {
        let (ctl, _) = controller();
        let (status, body) = rpc(&ctl, &json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover" }));
        assert_eq!(status, 200);
        let r = &body["result"];
        assert_eq!(r["supportedVersions"], json!(["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26"]));
        assert_eq!(r["capabilities"], json!({ "tools": {} }));
        assert_eq!(r["_meta"][META_SERVER_INFO]["name"], "optimizer");
        assert_eq!((r["ttlMs"].as_u64(), r["cacheScope"].as_str()), (Some(0), Some("private")));
        assert_eq!(r["resultType"], "complete");
    }

    #[test]
    fn tools_list_has_thirteen_tools_and_cache_hints() {
        let (ctl, _) = controller();
        let (_, body) = rpc(&ctl, &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
        assert_eq!(body["result"]["tools"].as_array().unwrap().len(), 13);
        assert_eq!(body["result"]["ttlMs"], 0);
        assert_eq!(body["result"]["cacheScope"], "private");
    }

    #[test]
    fn a_modern_request_must_match_its_headers() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        let ok = modern_msg("tools/list", &json!({}));
        let res = ctl.handle(modern_request(&token, &ok));
        assert_eq!(res.status, 200);
        assert_eq!(json_body(&res)["result"]["tools"].as_array().unwrap().len(), 13);

        let wrong_method = with_header(request(&token, &ok), "MCP-Protocol-Version", MODERN);
        let wrong_method = with_header(wrong_method, "Mcp-Method", "ping");
        let call = modern_msg("tools/call", &json!({ "name": "get_drive_health", "arguments": {} }));
        let wrong_name = with_header(with_header(with_header(request(&token, &call), "MCP-Protocol-Version", MODERN), "Mcp-Method", "tools/call"), "Mcp-Name", "list_tweaks");
        let no_headers = with_header(request(&token, &ok), "MCP-Protocol-Version", MODERN);
        let no_meta = modern_request(&token, &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
        let wrong_meta = modern_request(&token, &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": { META_VERSION: "2025-11-25" } } }));
        for (label, req) in [("method header", wrong_method), ("name header", wrong_name), ("no headers", no_headers), ("no _meta", no_meta), ("wrong _meta", wrong_meta)] {
            let res = ctl.handle(req);
            assert_eq!(res.status, 400, "{label}");
            let body = json_body(&res);
            assert_eq!(body["error"]["code"], -32020, "{label}");
            assert_eq!(body["error"]["message"], "Header mismatch", "{label}");
        }
        assert_eq!(ctl.handle(modern_request(&token, &call)).status, 200);
    }

    #[test]
    fn an_unsupported_version_header_is_32022_with_the_supported_list() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        let req = with_header(request(&token, &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })), "MCP-Protocol-Version", "2024-11-05");
        let res = ctl.handle(req);
        assert_eq!(res.status, 400);
        let body = json_body(&res);
        assert_eq!(body["error"]["code"], -32022);
        assert_eq!(body["error"]["data"]["requested"], "2024-11-05");
        assert_eq!(body["error"]["data"]["supported"], json!(["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26"]));
    }

    #[test]
    fn a_legacy_version_header_needs_no_modern_fields() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        for version in LEGACY {
            let req = with_header(request(&token, &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })), "mcp-protocol-version", version);
            assert_eq!(ctl.handle(req).status, 200, "{version}");
        }
    }

    #[test]
    fn unknown_methods_are_32601() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        let (status, body) = rpc(&ctl, &json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }));
        assert_eq!((status, body["error"]["code"].as_i64()), (200, Some(-32601)));
        let res = ctl.handle(modern_request(&token, &modern_msg("resources/list", &json!({}))));
        assert_eq!((res.status, json_body(&res)["error"]["code"].as_i64()), (404, Some(-32601)));
    }

    #[test]
    fn malformed_bodies_are_400() {
        let (ctl, _) = controller();
        let token = ctl.status().token;
        let mut req = request(&token, &json!({}));
        req.body = b"{not json".to_vec();
        let res = ctl.handle(req);
        assert_eq!((res.status, json_body(&res)["error"]["code"].as_i64()), (400, Some(-32700)));
        let res = ctl.handle(request(&token, &json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }])));
        let body = json_body(&res);
        assert_eq!((res.status, body["error"]["code"].as_i64()), (400, Some(-32600)));
        assert_eq!(body["error"]["message"], "Batches are not supported");
        for message in [json!(5), json!("x"), json!({ "jsonrpc": "2.0", "id": 1 }), json!({ "jsonrpc": "2.0", "id": null, "method": "ping" })] {
            let res = ctl.handle(request(&token, &message));
            assert_eq!((res.status, json_body(&res)["error"]["code"].as_i64()), (400, Some(-32600)), "{message}");
        }
    }

    #[test]
    fn calling_an_unknown_tool_is_a_protocol_error() {
        let (ctl, backend) = controller();
        let (status, body) = rpc(&ctl, &call_msg(1, "format_disk", &json!({})));
        assert_eq!(status, 200);
        assert_eq!(body["error"]["code"], -32602);
        assert_eq!(body["error"]["message"], "Unknown tool: format_disk");
        assert_eq!(backend.count(), 0);
        let (_, body) = rpc(&ctl, &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {} }));
        assert_eq!(body["error"]["code"], -32602);
    }
}
