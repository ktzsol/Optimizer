//! Latest-driver lookup against NVIDIA's public driver-search service.
//!
//! Formats (captured under `fixtures/`):
//! * lookup lists are XML: `<LookupValue ...><Name>..</Name><Value>N</Value></LookupValue>`
//! * the driver reply is JSON whose string fields may be percent-encoded. Only `Version`,
//!   `ReleaseDateTime` and `DetailsURL` are read; the download address is never read or kept.

use core_types::HintStatus;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use store::SharedStore;

use super::Fetch;

const SERIES_URL: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=2&ParentID=1";
const SERIES_KEY: &str = "nvidia.series";
const LIST_TTL_SECS: u64 = 7 * 24 * 3600;
/// Fallback page when the reply has no details link.
pub const DRIVERS_PAGE: &str = "https://www.nvidia.com/en-us/drivers/";
const NOT_CHECKED: &str = "Not checked yet. Click Check vendor sites.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatestDriver {
    pub version: String,
    /// `YYYY-MM-DD`.
    pub release_date: Option<String>,
    pub details_url: Option<String>,
}

/// Result of one GPU lookup, ready for the service to turn into a hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub latest: Option<LatestDriver>,
    pub checked_at: Option<u64>,
    pub note: Option<String>,
}

impl Lookup {
    fn note(text: impl Into<String>) -> Self {
        Self { latest: None, checked_at: None, note: Some(text.into()) }
    }
}

// ---- pure parsing ----

/// Windows driver version ("32.0.16.1656") -> NVIDIA's public number ("616.56").
pub fn driver_public_version(windows_ver: &str) -> Option<String> {
    let parts: Vec<&str> = windows_ver.trim().split('.').collect();
    if parts.len() != 4 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let last_of_third = parts[2].chars().last()?;
    if parts[3].len() > 4 {
        return None;
    }
    let digits = format!("{last_of_third}{:0>4}", parts[3]);
    let (major, minor) = digits.split_at(digits.len() - 2);
    Some(format!("{major}.{minor}"))
}

/// "621.01" -> (621, 1).
pub fn parse_version(v: &str) -> Option<(u32, u32)> {
    let (a, b) = v.trim().split_once('.')?;
    let num = |s: &str| (!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse::<u32>().ok()).flatten();
    Some((num(a)?, num(b)?))
}

fn decode_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = s.find(open)? + open.len();
    let end = s[start..].find(close)? + start;
    Some(&s[start..end])
}

/// `(name, value)` pairs of a `lookupValueSearch` reply.
pub fn parse_lookup_xml(xml: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    for chunk in xml.split("<LookupValue").skip(1) {
        let chunk = chunk.split("</LookupValue>").next().unwrap_or("");
        let (Some(name), Some(value)) = (between(chunk, "<Name>", "</Name>"), between(chunk, "<Value>", "</Value>")) else {
            continue;
        };
        if let Ok(v) = value.trim().parse::<u32>() {
            out.push((decode_xml(name.trim()), v));
        }
    }
    out
}

/// Decodes %XX sequences; anything invalid is kept as written.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_success(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => s == "1",
        Some(Value::Number(n)) => n.as_u64() == Some(1),
        _ => false,
    }
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(percent_decode).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// "Wed Oct 21, 2026" -> "2026-10-21".
fn parse_release_date(s: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let parts: Vec<&str> = s.split_whitespace().collect();
    let [_, month, day, year] = parts.as_slice() else { return None };
    let m = MONTHS.iter().position(|m| month.to_ascii_lowercase().starts_with(m))? + 1;
    let d: u32 = day.trim_end_matches(',').parse().ok()?;
    let y: u32 = year.parse().ok()?;
    ((1..=31).contains(&d) && (1990..=2200).contains(&y)).then(|| format!("{y:04}-{m:02}-{d:02}"))
}

/// Parses a `DriverManualLookup` reply. `Ok(None)` = the service has no driver for that query.
pub fn parse_driver_json(body: &str) -> Result<Option<LatestDriver>, String> {
    let root: Value = serde_json::from_str(body).map_err(|e| format!("unreadable reply ({e})"))?;
    if !is_success(root.get("Success")) {
        return Ok(None);
    }
    let info = root
        .get("IDS")
        .and_then(|ids| ids.get(0))
        .and_then(|first| first.get("downloadInfo"))
        .ok_or_else(|| "reply has no driver entry".to_owned())?;
    if !is_success(info.get("Success")) {
        return Ok(None);
    }
    let version = text(info, "Version").ok_or_else(|| "reply has no version".to_owned())?;
    if parse_version(&version).is_none() {
        return Err(format!("unexpected version format \"{version}\""));
    }
    let release_date = text(info, "ReleaseDateTime").and_then(|d| parse_release_date(&d));
    let details_url = text(info, "DetailsURL").filter(|u| net::https_host(u).is_ok_and(|h| h.eq_ignore_ascii_case("www.nvidia.com")));
    Ok(Some(LatestDriver { version, release_date, details_url }))
}

/// Lowercase, without a leading "nvidia ", whitespace collapsed.
pub fn normalize(name: &str) -> String {
    let lower = name.to_lowercase();
    let collapsed = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.strip_prefix("nvidia ").map_or(collapsed.clone(), str::to_owned).trim().to_owned()
}

/// Generation token ("rtx 50") from a normalized GPU name; only four-digit model numbers qualify.
pub fn series_token(normalized: &str) -> Option<String> {
    let words: Vec<&str> = normalized.split_whitespace().collect();
    words.windows(2).find_map(|w| {
        if w[0] != "rtx" && w[0] != "gtx" {
            return None;
        }
        let digits: String = w[1].chars().take_while(char::is_ascii_digit).collect();
        (digits.len() == 4).then(|| format!("{} {}", w[0], &digits[..2]))
    })
}

fn series_matches(series: &str, token: &str, laptop: bool) -> bool {
    let s = normalize(series);
    let gen_digits = token.rsplit(' ').next().unwrap_or("");
    let family = s.contains(token) || s.contains(&format!("geforce {gen_digits} series"));
    family && (s.contains("notebook") || s.contains("laptop")) == laptop
}

/// Newer driver than installed -> UpdateAvailable, otherwise UpToDate; Unknown if either is missing.
pub fn compare(installed: Option<&str>, latest: Option<&str>) -> HintStatus {
    match (installed.and_then(parse_version), latest.and_then(parse_version)) {
        (Some(i), Some(l)) if l > i => HintStatus::UpdateAvailable,
        (Some(_), Some(_)) => HintStatus::UpToDate,
        _ => HintStatus::Unknown,
    }
}

// ---- date formatting ----

/// Unix seconds -> `YYYY-MM-DD` (UTC).
pub fn ymd(secs: u64) -> String {
    let z = i64::try_from(secs / 86_400).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

// ---- orchestration ----

enum Fail {
    NotCached,
    Net(String),
}

struct Ctx<'a> {
    fetch: &'a dyn Fetch,
    store: &'a SharedStore,
    now: u64,
    online: bool,
}

impl Ctx<'_> {
    // The store lock is held only for the duration of one statement, never across a fetch.
    fn cache_get(&self, key: &str) -> Option<(u64, String)> {
        self.store.lock().unwrap_or_else(|e| e.into_inner()).cache_get(key).ok().flatten()
    }

    fn cache_put(&self, key: &str, body: &str) {
        let _ = self.store.lock().unwrap_or_else(|e| e.into_inner()).cache_put(key, self.now, body);
    }

    /// A lookup list (series or products), cached for a week.
    fn list(&self, key: &str, url: &str) -> Result<Vec<(String, u32)>, Fail> {
        let cached = self.cache_get(key);
        let stale = cached.as_ref().and_then(|(_, b)| serde_json::from_str::<Vec<(String, u32)>>(b).ok());
        if let Some((at, _)) = &cached
            && let Some(list) = &stale
            && (!self.online || self.now.saturating_sub(*at) <= LIST_TTL_SECS)
        {
            return Ok(list.clone());
        }
        if !self.online {
            return Err(Fail::NotCached);
        }
        let fetched = self.fetch.get(url).map_err(|e| e.to_string()).and_then(|bytes| {
            let list = parse_lookup_xml(&String::from_utf8_lossy(&bytes));
            if list.is_empty() { Err("the list in NVIDIA's reply was empty".to_owned()) } else { Ok(list) }
        });
        match fetched {
            Ok(list) => {
                if let Ok(json) = serde_json::to_string(&list) {
                    self.cache_put(key, &json);
                }
                Ok(list)
            }
            Err(e) => stale.ok_or(Fail::Net(e)),
        }
    }
}

fn driver_url(psid: u32, pfid: u32, os_id: u32) -> String {
    format!(
        "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup&psid={psid}&pfid={pfid}&osID={os_id}&languageCode=1033&beta=0&isWHQL=0&dltype=-1&dch=1&upCRD=0&qnf=0&sort1=1&numberOfResults=1"
    )
}

fn cached_driver(cache: Option<(u64, String)>) -> Option<(u64, Option<LatestDriver>)> {
    let (at, body) = cache?;
    Some((at, serde_json::from_str::<Option<LatestDriver>>(&body).ok()?))
}

fn found(latest: Option<LatestDriver>, at: u64, note: Option<String>) -> Lookup {
    let note = note.or_else(|| {
        latest.is_none().then(|| "NVIDIA lists no driver for this card on your Windows version.".to_owned())
    });
    Lookup { latest, checked_at: Some(at), note }
}

/// Latest driver for `gpu_name`. With `online == false` nothing is fetched: only cached data is used.
pub fn lookup(
    fetch: &dyn Fetch,
    store: &SharedStore,
    now: u64,
    online: bool,
    gpu_name: &str,
    os_build: Option<u32>,
) -> Lookup {
    let ctx = Ctx { fetch, store, now, online };
    let wanted = normalize(gpu_name);
    let Some(token) = series_token(&wanted) else {
        return Lookup::note("Model not recognised for automatic lookup");
    };
    let laptop = wanted.contains("laptop");

    let net_note = |e: &str| Lookup::note(format!("Couldn't reach NVIDIA ({e}). Nothing cached yet."));
    let series = match ctx.list(SERIES_KEY, SERIES_URL) {
        Ok(s) => s,
        Err(Fail::NotCached) => return Lookup::note(NOT_CHECKED),
        Err(Fail::Net(e)) => return net_note(&e),
    };
    let candidates: Vec<u32> = series.iter().filter(|(n, _)| series_matches(n, &token, laptop)).map(|(_, v)| *v).take(3).collect();
    if candidates.is_empty() {
        return Lookup::note("Model not recognised for automatic lookup");
    }

    let mut ids = None;
    let mut missing_cache = false;
    let mut net_error = None;
    for psid in candidates {
        let url = format!("https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3&ParentID={psid}");
        match ctx.list(&format!("nvidia.products.{psid}"), &url) {
            Ok(products) => {
                if let Some((_, pfid)) = products.iter().find(|(n, _)| normalize(n) == wanted) {
                    ids = Some((psid, *pfid));
                    break;
                }
            }
            Err(Fail::NotCached) => missing_cache = true,
            Err(Fail::Net(e)) => net_error = Some(e),
        }
    }
    let Some((psid, pfid)) = ids else {
        return if let Some(e) = net_error {
            net_note(&e)
        } else if missing_cache {
            Lookup::note(NOT_CHECKED)
        } else {
            Lookup::note("Model not found in NVIDIA's driver list")
        };
    };

    let os_id = if os_build.is_some_and(|b| b >= 22_000) { 135 } else { 57 };
    let key = format!("nvidia.driver.{psid}.{pfid}.{os_id}");
    let cached = cached_driver(ctx.cache_get(&key));
    if !online {
        return match cached {
            Some((at, latest)) => found(latest, at, None),
            None => Lookup::note(NOT_CHECKED),
        };
    }

    let result = fetch
        .get(&driver_url(psid, pfid, os_id))
        .map_err(|e| e.to_string())
        .and_then(|bytes| parse_driver_json(&String::from_utf8_lossy(&bytes)));
    match result {
        Ok(latest) => {
            if let Ok(json) = serde_json::to_string(&latest) {
                ctx.cache_put(&key, &json);
            }
            found(latest, now, None)
        }
        Err(e) => match cached {
            Some((at, latest)) => {
                let note = format!("Couldn't reach NVIDIA ({e}); showing result from {}", ymd(at));
                found(latest, at, Some(note))
            }
            None => net_note(&e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERIES: &str = include_str!("../fixtures/nvidia_series.xml");
    const PRODUCTS: &str = include_str!("../fixtures/nvidia_products_131.xml");
    const DRIVER: &str = include_str!("../fixtures/nvidia_driver_1065.json");
    const NOT_FOUND: &str = include_str!("../fixtures/nvidia_driver_notfound.json");

    #[test]
    fn public_version_from_windows_version() {
        assert_eq!(driver_public_version("32.0.16.1656").as_deref(), Some("616.56"));
        assert_eq!(driver_public_version("31.0.15.4601").as_deref(), Some("546.01"));
        assert_eq!(driver_public_version("32.0.15.0742").as_deref(), Some("507.42"));
        assert_eq!(driver_public_version("32.0.15.742").as_deref(), Some("507.42"));
        for bad in ["", "1.2.3", "a.b.c.d", "32.0.16.", "32.0.16.12345", "32.0.16.1656.1"] {
            assert_eq!(driver_public_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(parse_version("621.01"), Some((621, 1)));
        assert_eq!(parse_version("x"), None);
        assert_eq!(parse_version("1.x"), None);
        assert_eq!(compare(Some("616.56"), Some("621.01")), HintStatus::UpdateAvailable);
        assert_eq!(compare(Some("621.01"), Some("621.01")), HintStatus::UpToDate);
        assert_eq!(compare(Some("700.00"), Some("621.01")), HintStatus::UpToDate);
        assert_eq!(compare(None, Some("621.01")), HintStatus::Unknown);
    }

    #[test]
    fn lookup_xml_fixtures() {
        let series = parse_lookup_xml(SERIES);
        assert!(series.contains(&("GeForce RTX 50 Series".to_owned(), 131)));
        assert!(series.contains(&("GeForce RTX 50 Series (Notebooks)".to_owned(), 133)));
        let products = parse_lookup_xml(PRODUCTS);
        assert!(products.contains(&("NVIDIA GeForce RTX 5080".to_owned(), 1065)));
        assert_eq!(parse_lookup_xml("<LookupValue><Name>A &amp; B &lt;c&gt;</Name><Value>7</Value></LookupValue>"), vec![("A & B <c>".to_owned(), 7)]);
        assert!(parse_lookup_xml("garbage").is_empty());
    }

    #[test]
    fn driver_json_fixtures() {
        let d = parse_driver_json(DRIVER).unwrap().unwrap();
        assert_eq!(d.version, "621.01");
        assert_eq!(d.release_date.as_deref(), Some("2026-10-21"));
        assert_eq!(d.details_url.as_deref(), Some("https://www.nvidia.com/en-us/drivers/details/282412/"));
        assert_eq!(parse_driver_json(NOT_FOUND), Ok(None));
        assert!(parse_driver_json("not json").is_err());
    }

    #[test]
    fn driver_json_handles_encoding_and_foreign_links() {
        let body = r#"{"Success":"1","IDS":[{"downloadInfo":{"Success":"1","Version":"5%34%36.01","ReleaseDateTime":"Mon%20Jan%2008,%202024","DetailsURL":"https%3A//evil.example/x","DownloadURL":"https://evil.example/a.exe"}}]}"#;
        let d = parse_driver_json(body).unwrap().unwrap();
        assert_eq!(d.version, "546.01");
        assert_eq!(d.release_date.as_deref(), Some("2024-01-08"));
        assert_eq!(d.details_url, None);
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(parse_release_date("garbage"), None);
    }

    #[test]
    fn names_and_series() {
        assert_eq!(normalize("NVIDIA  GeForce RTX 5080 "), "geforce rtx 5080");
        assert_eq!(series_token("geforce rtx 5080").as_deref(), Some("rtx 50"));
        assert_eq!(series_token("geforce gtx 1660 super").as_deref(), Some("gtx 16"));
        assert_eq!(series_token("geforce gtx 960"), None);
        assert_eq!(series_token("quadro p2000"), None);
        assert!(series_matches("GeForce RTX 50 Series", "rtx 50", false));
        assert!(!series_matches("GeForce RTX 50 Series (Notebooks)", "rtx 50", false));
        assert!(series_matches("GeForce RTX 50 Series (Notebooks)", "rtx 50", true));
        assert!(series_matches("GeForce 16 Series", "gtx 16", false));
        assert!(series_matches("GeForce GTX 16 Series (Notebooks)", "gtx 16", true));
        assert!(!series_matches("GeForce RTX 40 Series", "rtx 50", false));
    }

    #[test]
    fn date_formatting() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(1_792_540_800), "2026-10-21");
    }
}
