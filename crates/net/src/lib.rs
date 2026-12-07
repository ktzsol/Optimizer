//! The only network code in the app. One function, `get`, performs an HTTPS GET against a
//! fixed allow-list of hosts. Redirects are followed only by `get_following_redirects`, only to
//! allow-listed https hosts, at most 3 hops (`get` never follows them). Cookies are never sent (the
//! only credentials sent are headers a caller adds explicitly, and only to the first host), and the
//! response size is capped.

use std::time::Duration;

/// The complete list of hosts this app may contact. Adding a host here is the only way to reach it.
pub const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "release-assets.githubusercontent.com",
    "gfwsl.geforce.com",
    "www.nvidia.com",
];

/// Most redirect hops `get_following_redirects` will follow.
pub const MAX_REDIRECTS: usize = 3;

const MAX_URL_LEN: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// The address is malformed or its host isn't on the allow-list.
    NotAllowed(String),
    /// No connection to the named host.
    Offline(String),
    Timeout,
    /// The server answered with a status other than 200 (redirects included).
    Http(u16),
    TooLarge,
    Os(String),
    Unsupported,
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAllowed(why) => write!(f, "address not allowed: {why}"),
            Self::Offline(host) => write!(f, "no connection to {host}"),
            Self::Timeout => write!(f, "the server took too long to answer"),
            Self::Http(code) => write!(f, "the server answered with status {code}"),
            Self::TooLarge => write!(f, "the response was larger than expected"),
            Self::Os(m) => write!(f, "network error: {m}"),
            Self::Unsupported => write!(f, "network access isn't supported on this system"),
        }
    }
}

impl std::error::Error for NetError {}

pub struct Request<'a> {
    pub url: &'a str,
    pub max_bytes: usize,
    pub timeout: Duration,
    /// Extra request headers (name, value). Validated before any network contact.
    pub headers: &'a [(&'a str, &'a str)],
}

const MAX_HEADERS: usize = 8;
const MAX_HEADER_VALUE: usize = 256;
const FORBIDDEN_HEADERS: &[&str] = &["host", "cookie", "content-length", "transfer-encoding"];

fn validate_headers(headers: &[(&str, &str)]) -> Result<(), NetError> {
    if headers.len() > MAX_HEADERS {
        return Err(NetError::NotAllowed("header count exceeds the limit".to_owned()));
    }
    for (name, value) in headers {
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(NetError::NotAllowed("header name is not valid".to_owned()));
        }
        if FORBIDDEN_HEADERS.iter().any(|f| f.eq_ignore_ascii_case(name)) {
            return Err(NetError::NotAllowed("header name is not permitted".to_owned()));
        }
        if value.len() > MAX_HEADER_VALUE || !value.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
            return Err(NetError::NotAllowed("header value is not valid".to_owned()));
        }
    }
    Ok(())
}

/// Parses "https://host[/path][?query][#frag]" strictly; `Ok(host)` (as written) or `Err(reason)`.
pub fn https_host(url: &str) -> Result<&str, String> {
    if url.len() > MAX_URL_LEN {
        return Err("address is too long".to_owned());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '<' | '>')) {
        return Err("address contains forbidden characters".to_owned());
    }
    let rest = url.strip_prefix("https://").ok_or_else(|| "address must start with https://".to_owned())?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    if host.is_empty() {
        return Err("address has no host".to_owned());
    }
    if host.contains('@') || host.contains(':') {
        return Err("user names and ports aren't allowed".to_owned());
    }
    if !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err("host contains forbidden characters".to_owned());
    }
    Ok(host)
}

/// Validated host (lowercased) and the request target (path + query, fragment removed).
fn validate(url: &str) -> Result<(String, String), NetError> {
    let host = https_host(url).map_err(NetError::NotAllowed)?;
    let host_lc = host.to_ascii_lowercase();
    if !ALLOWED_HOSTS.contains(&host_lc.as_str()) {
        return Err(NetError::NotAllowed(format!("{host_lc} isn't on the list of permitted sites")));
    }
    let after_host = &url["https://".len() + host.len()..];
    let no_frag = after_host.split('#').next().unwrap_or("");
    let target = if no_frag.starts_with('/') {
        no_frag.to_owned()
    } else if no_frag.is_empty() {
        "/".to_owned()
    } else {
        format!("/{no_frag}") // starts with '?'
    };
    Ok((host_lc, target))
}

/// Outcome of one request: a 200 body, or a redirect that was not followed.
enum Fetched {
    Body(Vec<u8>),
    Redirect { status: u16, location: Option<String> },
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_redirect(status: u32) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// HTTPS GET of an allow-listed address. Returns the body of a 200 response.
pub fn get(req: &Request) -> Result<Vec<u8>, NetError> {
    let (host, target) = validate(req.url)?;
    validate_headers(req.headers)?;
    match imp::fetch(&host, &target, req, true)? {
        Fetched::Body(b) => Ok(b),
        Fetched::Redirect { status, .. } => Err(NetError::Http(status)),
    }
}

/// Validates a redirect's Location: it must be present, absolute https and allow-listed.
/// Returns the (host, target) of the next hop.
fn next_hop(location: Option<&str>, status: u16) -> Result<(String, String), NetError> {
    let location = location.ok_or(NetError::Http(status))?;
    validate(location)
}

/// Like `get`, but follows up to `max_redirects` (clamped to `MAX_REDIRECTS`) redirects. Every hop
/// must be an absolute https URL on the allow-list. The request headers go to the first host only.
pub fn get_following_redirects(req: &Request, max_redirects: usize) -> Result<Vec<u8>, NetError> {
    let limit = max_redirects.min(MAX_REDIRECTS);
    let (mut host, mut target) = validate(req.url)?;
    validate_headers(req.headers)?;
    for hop in 0..=limit {
        match imp::fetch(&host, &target, req, hop == 0)? {
            Fetched::Body(b) => return Ok(b),
            Fetched::Redirect { status, location } => {
                if hop == limit {
                    return Err(NetError::Http(status));
                }
                (host, target) = next_hop(location.as_deref(), status)?;
            }
        }
    }
    Err(NetError::Unsupported) // unreachable: the loop always returns
}

#[cfg(not(windows))]
mod imp {
    use super::{Fetched, NetError, Request};

    pub fn fetch(_host: &str, _target: &str, _req: &Request, _send_headers: bool) -> Result<Fetched, NetError> {
        Err(NetError::Unsupported)
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr;

    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Networking::WinHttp::{
        ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_CONNECTION_ERROR, ERROR_WINHTTP_NAME_NOT_RESOLVED,
        ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_TIMEOUT, INTERNET_DEFAULT_HTTPS_PORT,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle,
        WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::{PCWSTR, w};

    use super::{Fetched, NetError, Request, is_redirect};

    /// Owns one WinHTTP handle and closes it on drop.
    struct Handle(*mut c_void);

    impl Handle {
        fn new(raw: *mut c_void) -> Result<Self, u32> {
            if raw.is_null() {
                // SAFETY: GetLastError has no preconditions.
                Err(unsafe { GetLastError() }.0)
            } else {
                Ok(Self(raw))
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful WinHTTP call and is closed exactly once.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    /// Win32 code behind a failed WinHTTP call (`HRESULT_FROM_WIN32` unwrapped).
    fn win32_code(e: &windows::core::Error) -> u32 {
        (e.code().0 as u32) & 0xFFFF
    }

    fn map_code(code: u32, host: &str) -> NetError {
        match code {
            ERROR_WINHTTP_TIMEOUT => NetError::Timeout,
            ERROR_WINHTTP_NAME_NOT_RESOLVED | ERROR_WINHTTP_CANNOT_CONNECT | ERROR_WINHTTP_CONNECTION_ERROR => {
                NetError::Offline(host.to_owned())
            }
            ERROR_WINHTTP_SECURE_FAILURE => NetError::Os("secure connection failed".to_owned()),
            other => NetError::Os(format!("code {other}")),
        }
    }

    pub fn fetch(host: &str, target: &str, req: &Request, send_headers: bool) -> Result<Fetched, NetError> {
        let io = |e: windows::core::Error| map_code(win32_code(&e), host);
        let ms = i32::try_from(req.timeout.as_millis()).unwrap_or(i32::MAX);
        let agent = core_types::wide(format!("Optimizer/{}", env!("CARGO_PKG_VERSION")));
        let host_w = core_types::wide(host);
        let target_w = core_types::wide(target);

        // SAFETY: every pointer passed below is either null (where the API allows it) or points
        // into a NUL-terminated buffer / local variable that outlives the call. Handles are owned
        // by `Handle` guards, declared so that the request closes before the connection and the
        // session.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))
            .map_err(|c| map_code(c, host))?;
            WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(io)?;

            let connect = Handle::new(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0))
                .map_err(|c| map_code(c, host))?;
            let request = Handle::new(WinHttpOpenRequest(
                connect.0,
                w!("GET"),
                PCWSTR(target_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))
            .map_err(|c| map_code(c, host))?;

            // Redirects are never followed and no cookies are kept. Both settings are applied;
            // a 3xx then surfaces as an HTTP error below.
            let disable = (WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS).to_ne_bytes();
            WinHttpSetOption(Some(request.0.cast_const()), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable)).map_err(io)?;
            let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
            WinHttpSetOption(Some(request.0.cast_const()), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never)).map_err(io)?;

            let headers: &[(&str, &str)] = if send_headers { req.headers } else { &[] };
            let header_block: Vec<u16> = headers
                .iter()
                .map(|(n, v)| format!("{n}: {v}"))
                .collect::<Vec<_>>()
                .join("\r\n")
                .encode_utf16()
                .collect();
            let header_arg = if header_block.is_empty() { None } else { Some(header_block.as_slice()) };
            WinHttpSendRequest(request.0, header_arg, None, 0, 0, 0).map_err(io)?;
            WinHttpReceiveResponse(request.0, ptr::null_mut()).map_err(io)?;

            let mut status: u32 = 0;
            let mut len = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(ptr::from_mut(&mut status).cast()),
                &mut len,
                ptr::null_mut(),
            )
            .map_err(io)?;
            let code = u16::try_from(status).unwrap_or(u16::MAX);
            if is_redirect(status) {
                return Ok(Fetched::Redirect { status: code, location: query_location(request.0) });
            }
            if status != 200 {
                return Err(NetError::Http(code));
            }

            let mut body = Vec::new();
            let mut chunk = vec![0u8; 16 * 1024];
            loop {
                let mut available: u32 = 0;
                WinHttpQueryDataAvailable(request.0, &mut available).map_err(io)?;
                if available == 0 {
                    break;
                }
                let want = available.min(chunk.len() as u32);
                let mut read: u32 = 0;
                WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), want, &mut read).map_err(io)?;
                if read == 0 {
                    break;
                }
                if body.len() + read as usize > req.max_bytes {
                    return Err(NetError::TooLarge);
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
            Ok(Fetched::Body(body))
        }
    }

    /// The Location header (at most 4096 UTF-16 units), if present.
    ///
    /// # Safety
    /// `request` must be a valid WinHTTP request handle whose response headers have been received.
    unsafe fn query_location(request: *mut c_void) -> Option<String> {
        let mut bytes: u32 = 0;
        // SAFETY: the size-probe call passes no buffer; `bytes` is a valid out pointer.
        let _ = unsafe {
            WinHttpQueryHeaders(request, WINHTTP_QUERY_LOCATION, PCWSTR::null(), None, &mut bytes, ptr::null_mut())
        };
        let units = (bytes as usize / 2).min(4096);
        if units == 0 {
            return None;
        }
        let mut buf = vec![0u16; units + 1];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` is writable for `len` bytes.
        unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(buf.as_mut_ptr().cast()),
                &mut len,
                ptr::null_mut(),
            )
        }
        .ok()?;
        let n = (len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]);
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_host_accepts() {
        assert_eq!(https_host("https://www.nvidia.com"), Ok("www.nvidia.com"));
        assert_eq!(https_host("https://www.nvidia.com/"), Ok("www.nvidia.com"));
        assert_eq!(https_host("https://www.nvidia.com/a/b?c=d#e"), Ok("www.nvidia.com"));
        assert_eq!(https_host("https://www.nvidia.com?x=1"), Ok("www.nvidia.com"));
        assert_eq!(https_host("https://www.nvidia.com#frag"), Ok("www.nvidia.com"));
        assert_eq!(https_host("https://WWW.NVIDIA.COM/x"), Ok("WWW.NVIDIA.COM"));
        assert_eq!(https_host("https://pcsupport.lenovo.com/"), Ok("pcsupport.lenovo.com"));
    }

    #[test]
    fn https_host_rejects() {
        let bad = [
            "http://www.nvidia.com/",
            "HTTPS://www.nvidia.com/",
            "https://",
            "https:///path",
            "https://www.nvidia.com:443/",
            "https://user@www.nvidia.com/",
            "https://user:pw@www.nvidia.com/",
            "https://www.nvidia.com/a b",
            "https://www.nvidia.com/\"x",
            "https://www.nvidia.com/<x>",
            "https://www.nvidia.com\\evil",
            "https://www.nvidia.com/a\\b",
            "https://www.nvidia.com/\n",
            "https://www.nv idia.com/",
            "https://www.nvidia.com@evil.example/",
            "https://exämple.com/",
            "https://[::1]/",
            "ftp://www.nvidia.com/",
            "",
        ];
        for u in bad {
            assert!(https_host(u).is_err(), "should reject {u:?}");
        }
        let long = format!("https://www.nvidia.com/{}", "a".repeat(2100));
        assert!(https_host(&long).is_err());
    }

    #[test]
    fn disallowed_hosts_never_touch_the_network() {
        let r = Request { url: "https://example.com/", max_bytes: 10, timeout: Duration::from_secs(1), headers: &[] };
        assert!(matches!(get(&r), Err(NetError::NotAllowed(_))));
        let r = Request { url: "https://www.nvidia.com.evil.example/", max_bytes: 10, timeout: Duration::from_secs(1), headers: &[] };
        assert!(matches!(get(&r), Err(NetError::NotAllowed(_))));
        let r = Request { url: "http://www.nvidia.com/", max_bytes: 10, timeout: Duration::from_secs(1), headers: &[] };
        assert!(matches!(get(&r), Err(NetError::NotAllowed(_))));
    }

    #[test]
    fn header_validation_accepts_good_headers() {
        assert!(validate_headers(&[("x-test", &"ab12".repeat(16))]).is_ok());
        assert!(validate_headers(&[]).is_ok());
    }

    #[test]
    fn bad_headers_are_rejected_before_the_network() {
        let long = "a".repeat(257);
        let many = [("x-a", "1"); 9];
        let cases: Vec<Vec<(&str, &str)>> = vec![
            vec![("x-test", "a\r\nHost: evil")],
            vec![("x-test", "a
b")],
            vec![("x-test", "caf\u{e9}")],
            vec![("", "v")],
            vec![("x api", "v")],
            vec![("x:api", "v")],
            vec![("Host", "evil.example")],
            vec![("COOKIE", "a=b")],
            vec![("Content-Length", "0")],
            vec![("transfer-encoding", "chunked")],
            vec![("x-test", long.as_str())],
            many.to_vec(),
        ];
        for h in cases {
            let r = Request { url: "https://www.nvidia.com/x", max_bytes: 10, timeout: Duration::from_secs(1), headers: &h };
            assert!(matches!(get(&r), Err(NetError::NotAllowed(_))), "should reject {h:?}");
        }
    }

    #[test]
    fn target_strips_fragment_and_defaults_path() {
        assert_eq!(validate("https://www.nvidia.com").unwrap().1, "/");
        assert_eq!(validate("https://www.nvidia.com/a?b=1#f").unwrap().1, "/a?b=1");
        assert_eq!(validate("https://www.NVIDIA.com?b=1").unwrap(), ("www.nvidia.com".to_owned(), "/?b=1".to_owned()));
        assert_eq!(validate("https://www.nvidia.com#f").unwrap().1, "/");
    }

    #[test]
    fn next_hop_accepts_only_absolute_allow_listed_https() {
        let ok = next_hop(Some("https://release-assets.githubusercontent.com/github-production/x?sig=a%3D&b=1"), 302).unwrap();
        assert_eq!(ok.0, "release-assets.githubusercontent.com");
        assert_eq!(ok.1, "/github-production/x?sig=a%3D&b=1");
        assert!(matches!(next_hop(Some("/x"), 302), Err(NetError::NotAllowed(_))));
        assert!(matches!(next_hop(Some("http://github.com/x"), 302), Err(NetError::NotAllowed(_))));
        assert!(matches!(next_hop(Some("https://example.com/x"), 302), Err(NetError::NotAllowed(_))));
        assert_eq!(next_hop(None, 301), Err(NetError::Http(301)));
    }

    #[test]
    fn redirect_statuses() {
        for s in [301, 302, 303, 307, 308] {
            assert!(is_redirect(s));
        }
        assert!(!is_redirect(200) && !is_redirect(304) && !is_redirect(404));
    }

    #[test]
    fn following_redirects_still_validates_first_url() {
        let r = Request { url: "https://example.com/", max_bytes: 10, timeout: Duration::from_secs(1), headers: &[] };
        assert!(matches!(get_following_redirects(&r, 3), Err(NetError::NotAllowed(_))));
    }

    #[test]
    #[ignore = "contacts the network"]
    fn live_nvidia_home() {
        let r = Request { url: "https://www.nvidia.com/", max_bytes: 8 * 1024 * 1024, timeout: Duration::from_secs(10), headers: &[] };
        match get(&r) {
            Ok(b) => println!("fetched {} bytes", b.len()),
            Err(NetError::Http(c)) => println!("status {c}"),
            Err(e) => panic!("{e}"),
        }
    }
}
