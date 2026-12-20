//! The checks every request passes before any JSON-RPC is read. Pure and unit-tested.

use serde_json::json;

use crate::{HttpRequest, HttpResponse, MAX_BODY};

/// The only path the server answers.
pub(crate) const PATH: &str = "/mcp";

fn reject(status: u16, message: &str) -> HttpResponse {
    HttpResponse::json(status, &json!({ "error": message }))
}

/// Compares two byte strings without stopping at the first difference. Different lengths are unequal at once (the
/// token's length is not a secret); equal lengths are folded over every byte.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The token of an `Authorization: Bearer <token>` header value.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, rest) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim())
}

/// The gate checks that need no body: path, method, Host, Origin and token, in that order. `Ok` lets the request on to
/// the body checks; `Err` is the response to send, without reading the body. `port` is the port the server is bound to;
/// `token` is the current token.
pub(crate) fn check_head(req: &HttpRequest, port: u16, token: &str) -> Result<(), HttpResponse> {
    if req.path != PATH {
        return Err(reject(404, "Not found."));
    }
    if req.method != "POST" {
        return Err(reject(405, "Only POST is supported.").with_header("Allow", "POST"));
    }
    let hosts: Vec<&str> = req.header_values("host").collect();
    let host_ok = match hosts.as_slice() {
        [host] => {
            let host = host.trim();
            host.eq_ignore_ascii_case(&format!("127.0.0.1:{port}")) || host.eq_ignore_ascii_case(&format!("localhost:{port}"))
        }
        _ => false,
    };
    if !host_ok {
        return Err(reject(403, "Forbidden host."));
    }
    // MCP clients are not browsers. Any Origin means a web page is talking to us (or DNS rebinding is under way).
    if req.header("origin").is_some() {
        return Err(reject(403, "Requests from web pages are not allowed."));
    }
    let given = req.header("authorization").and_then(bearer).unwrap_or("");
    // An empty token means none could be created: nothing is accepted.
    if token.is_empty() || !constant_time_eq(given.as_bytes(), token.as_bytes()) {
        return Err(reject(401, "Missing or wrong token.").with_header("WWW-Authenticate", "Bearer"));
    }
    Ok(())
}

/// The gate checks on the body and its type: size (413), then content type (415). Run after [`check_head`].
pub(crate) fn check_body(req: &HttpRequest) -> Result<(), HttpResponse> {
    if req.body.len() > MAX_BODY {
        return Err(reject(413, "The request is too large."));
    }
    let json_type = req.header("content-type").is_some_and(|v| {
        let v = v.trim();
        v.len() >= 16 && v.as_bytes()[..16].eq_ignore_ascii_case(b"application/json")
    });
    if !json_type {
        return Err(reject(415, "Content-Type must be application/json."));
    }
    Ok(())
}

/// Applies the whole gate in its fixed order (path, method, Host, Origin, token, size, type). `Ok` lets the request
/// through; `Err` is the response to send.
pub(crate) fn check(req: &HttpRequest, port: u16, token: &str) -> Result<(), HttpResponse> {
    check_head(req, port, token)?;
    check_body(req)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const PORT: u16 = 47391;

    fn good() -> HttpRequest {
        HttpRequest {
            method: "POST".to_owned(),
            path: "/mcp".to_owned(),
            headers: vec![
                ("Host".to_owned(), format!("127.0.0.1:{PORT}")),
                ("Authorization".to_owned(), format!("Bearer {TOKEN}")),
                ("Content-Type".to_owned(), "application/json".to_owned()),
            ],
            body: b"{}".to_vec(),
        }
    }

    fn without(mut req: HttpRequest, name: &str) -> HttpRequest {
        req.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        req
    }

    fn with(mut req: HttpRequest, name: &str, value: &str) -> HttpRequest {
        req = without(req, name);
        req.headers.push((name.to_owned(), value.to_owned()));
        req
    }

    fn status(req: &HttpRequest) -> u16 {
        match check(req, PORT, TOKEN) {
            Ok(()) => 0,
            Err(r) => r.status,
        }
    }

    #[test]
    fn a_good_request_passes() {
        assert_eq!(status(&good()), 0);
    }

    #[test]
    fn only_the_mcp_path_exists() {
        for path in ["/", "/mcp/", "/MCP", "/mcp/x", "/sse"] {
            let mut req = good();
            req.path = path.to_owned();
            assert_eq!(status(&req), 404, "{path}");
        }
    }

    #[test]
    fn other_methods_are_405_with_an_allow_header() {
        for method in ["GET", "DELETE", "OPTIONS", "PUT", "HEAD", "post"] {
            let mut req = good();
            req.method = method.to_owned();
            let res = check(&req, PORT, TOKEN).unwrap_err();
            assert_eq!(res.status, 405, "{method}");
            assert_eq!(res.header("allow"), Some("POST"));
        }
    }

    #[test]
    fn the_host_must_be_loopback_with_the_bound_port() {
        for host in ["127.0.0.1:47391", "localhost:47391", "LOCALHOST:47391", "127.0.0.1:47391 "] {
            assert_eq!(status(&with(good(), "host", host)), 0, "{host}");
        }
        for host in ["evil.example", "127.0.0.1", "127.0.0.1:1", "localhost", "evil.example:47391", "[::1]:47391", "127.0.0.1:47391.evil.example", ""] {
            assert_eq!(status(&with(good(), "host", host)), 403, "{host}");
        }
        assert_eq!(status(&without(good(), "host")), 403, "no Host");
        let mut twice = good();
        twice.headers.push(("host".to_owned(), "localhost:47391".to_owned()));
        assert_eq!(status(&twice), 403, "two Host headers");
    }

    #[test]
    fn header_names_are_case_insensitive() {
        let mut req = good();
        req.headers = req.headers.iter().map(|(k, v)| (k.to_uppercase(), v.clone())).collect();
        assert_eq!(status(&req), 0);
        assert_eq!(status(&with(req, "ORIGIN", "http://x")), 403);
    }

    #[test]
    fn any_origin_is_forbidden() {
        for origin in ["http://evil.example", "null", "", "http://127.0.0.1:47391"] {
            assert_eq!(status(&with(good(), "Origin", origin)), 403, "{origin:?}");
        }
    }

    #[test]
    fn the_token_must_match() {
        assert_eq!(status(&without(good(), "authorization")), 401);
        for value in [
            "Bearer wrong".to_owned(),
            format!("Bearer {}", TOKEN.to_uppercase()),
            format!("Bearer {}0", TOKEN),
            format!("Bearer {}", &TOKEN[..63]),
            TOKEN.to_owned(),
            format!("Basic {TOKEN}"),
            "Bearer".to_owned(),
            "Bearer ".to_owned(),
        ] {
            let res = check(&with(good(), "authorization", &value), PORT, TOKEN).unwrap_err();
            assert_eq!(res.status, 401, "{value}");
            assert_eq!(res.header("WWW-Authenticate"), Some("Bearer"));
            assert!(!String::from_utf8_lossy(&res.body).contains(TOKEN));
        }
        assert_eq!(status(&with(good(), "authorization", &format!("bearer {TOKEN}"))), 0, "the scheme is case-insensitive");
    }

    #[test]
    fn an_empty_token_accepts_nothing() {
        assert!(check(&with(good(), "authorization", "Bearer "), PORT, "").is_err());
    }

    #[test]
    fn oversized_bodies_are_413_but_only_after_authentication() {
        let mut big = good();
        big.body = vec![b'x'; MAX_BODY + 1];
        assert_eq!(status(&big), 413);
        let mut at_limit = good();
        at_limit.body = vec![b' '; MAX_BODY];
        assert_eq!(status(&at_limit), 0);
        assert_eq!(status(&without(big, "authorization")), 401, "no token: 401 first");
    }

    #[test]
    fn the_content_type_must_be_json() {
        assert_eq!(status(&with(good(), "content-type", "application/json; charset=utf-8")), 0);
        assert_eq!(status(&with(good(), "content-type", "Application/JSON")), 0);
        for value in ["text/plain", "application/x-www-form-urlencoded", "application/jso", ""] {
            assert_eq!(status(&with(good(), "content-type", value)), 415, "{value}");
        }
        assert_eq!(status(&without(good(), "content-type")), 415);
    }

    #[test]
    fn rejections_are_small_json_objects() {
        let res = check(&with(good(), "origin", "x"), PORT, TOKEN).unwrap_err();
        assert_eq!(res.header("content-type"), Some("application/json"));
        let body: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert!(body["error"].is_string());
    }

    #[test]
    fn the_order_is_path_method_host_origin_token_size_type() {
        let mut req = with(with(without(good(), "authorization"), "origin", "x"), "host", "evil");
        req.method = "GET".to_owned();
        req.path = "/nope".to_owned();
        assert_eq!(status(&req), 404);
        req.path = "/mcp".to_owned();
        assert_eq!(status(&req), 405);
        req.method = "POST".to_owned();
        assert_eq!(status(&req), 403);
        req = with(req, "host", "localhost:47391");
        assert_eq!(status(&req), 403, "origin");
        req = without(req, "origin");
        assert_eq!(status(&req), 401);
    }

    #[test]
    fn the_head_check_needs_no_body_and_no_content_type() {
        let mut head = without(good(), "content-type");
        head.body = Vec::new();
        assert!(check_head(&head, PORT, TOKEN).is_ok());
        let code = |req: &HttpRequest| check_head(req, PORT, TOKEN).unwrap_err().status;
        let mut req = head.clone();
        req.path = "/nope".to_owned();
        assert_eq!(code(&req), 404);
        let mut req = head.clone();
        req.method = "GET".to_owned();
        assert_eq!(code(&req), 405);
        assert_eq!(code(&with(head.clone(), "host", "evil")), 403);
        assert_eq!(code(&with(head.clone(), "origin", "x")), 403);
        assert_eq!(code(&without(head.clone(), "authorization")), 401);
    }

    #[test]
    fn the_body_check_is_413_then_415() {
        assert!(check_body(&good()).is_ok());
        let mut big = without(good(), "content-type");
        big.body = vec![b'x'; MAX_BODY + 1];
        assert_eq!(check_body(&big).unwrap_err().status, 413, "size first");
        big.body = Vec::new();
        assert_eq!(check_body(&big).unwrap_err().status, 415);
    }

    #[test]
    fn constant_time_compare_is_correct() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"abc", b"xbc"));
        assert!(!constant_time_eq(b"abc", b"abx"));
        assert!(!constant_time_eq(b"", b"a"));
    }
}
