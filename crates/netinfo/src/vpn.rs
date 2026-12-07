//! VPN / accelerator detection from adapter metadata and (as a last resort) the running process list.
//! Pure classification tables plus one read-only process snapshot; sends no traffic, needs no elevation.
//! For Cloudflare WARP it also reads WARP's own status files (%ProgramData%\Cloudflare: service log tail,
//! conf.json) read-only to learn the tunnel protocol.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use core_types::{VpnInfo, VpnScope};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};

/// Product name of Cloudflare WARP; `fill_warp_protocol` keys on it.
const WARP_PRODUCT: &str = "Cloudflare WARP";
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_TYPE_WWAN: u32 = 243;

/// Result of classifying one adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Excluded,
    Known { product: &'static str, protocol: Option<&'static str> },
    GenericTunnel { protocol: Option<&'static str> },
    /// Only evidence is the interface type (PPP / tunnel); resolved against the other adapters by `effective_classes`.
    IfTypeTunnel,
    Unknown,
}

impl Class {
    pub(crate) fn is_tunnel(&self) -> bool {
        matches!(self, Class::Known { .. } | Class::GenericTunnel { .. })
    }
}

/// Everything detection needs to know about one adapter.
pub(crate) struct Candidate<'a> {
    pub if_index: u32,
    pub name: &'a str,
    pub description: &'a str,
    pub guid: &'a str,
    pub if_type: u32,
    pub hardware: bool,
    pub connected: bool,
    pub ipv4: &'a [String],
}

impl Candidate<'_> {
    fn class(&self) -> Class {
        classify(self.name, self.description, self.guid, self.if_type)
    }
}

const EXCLUDED: &[&str] = &[
    "hyper-v virtual ethernet",
    "vmware virtual ethernet",
    "virtualbox host-only",
    "wi-fi direct virtual",
    "npcap loopback",
    "km-test loopback",
    "bluetooth",
    "kernel debug",
    "remote ndis",
    "network adapter multiplexor",
    "mac bridge",
];

/// "100.96.5.1/32" -> "100.96.5.1"
fn bare(addr: &str) -> &str {
    addr.split('/').next().unwrap_or(addr)
}

/// Classify an adapter. Case-insensitive; first matching rule wins.
pub(crate) fn classify(name: &str, description: &str, guid: &str, if_type: u32) -> Class {
    let n = name.to_lowercase();
    let d = description.to_lowercase();
    let g = guid.to_lowercase();
    // "bare token": substring of description OR name
    let any = |t: &str| d.contains(t) || n.contains(t);
    let known = |product: &'static str, protocol: Option<&'static str>| Class::Known { product, protocol };

    if EXCLUDED.iter().any(|t| d.contains(t)) || if_type == IF_TYPE_WWAN || if_type == IF_TYPE_LOOPBACK {
        return Class::Excluded;
    }

    if d.contains("cloudflare warp") || n == "cloudflarewarp" {
        return known(WARP_PRODUCT, None);
    }
    if any("nordlynx") {
        return known("NordVPN", Some("NordLynx (WireGuard)"));
    }
    if any("tap-nordvpn") {
        return known("NordVPN", Some("OpenVPN"));
    }
    if any("tap-protonvpn") {
        return known("Proton VPN", Some("OpenVPN"));
    }
    if any("protonvpn") {
        return known("Proton VPN", None);
    }
    if g == "{514a3988-9716-43d5-8b05-31da25a044a9}" || n == "mullvad" {
        return known("Mullvad VPN", Some("WireGuard"));
    }
    if any("expressvpn") {
        return known("ExpressVPN", None);
    }
    if any("data channel offload for surfshark") {
        return known("Surfshark", Some("OpenVPN"));
    }
    if any("surfshark") {
        return known("Surfshark", None);
    }
    if any("private internet access") {
        return known("Private Internet Access", None);
    }
    if any("windscribe") {
        return known("Windscribe", None);
    }
    if any("netease uu") {
        return known("UU加速器", None);
    }
    if n == "tailscale" || d.contains("tailscale") {
        return known("Tailscale", Some("WireGuard"));
    }
    if any("zerotier") {
        return known("ZeroTier", None);
    }
    if any("hamachi") {
        return known("Hamachi", None);
    }

    let tunnel = |protocol: Option<&'static str>| Class::GenericTunnel { protocol };
    if d.contains("wireguard") {
        return tunnel(Some("WireGuard"));
    }
    if d.contains("data channel offload") {
        return tunnel(Some("OpenVPN"));
    }
    if d.contains("tap-windows") || d.contains("tap-win32") {
        return tunnel(Some("OpenVPN (TAP)"));
    }
    if d.contains("wintun") {
        return tunnel(None);
    }
    if d.contains("wan miniport (ikev2)") {
        return tunnel(Some("IKEv2"));
    }
    if d.contains("wan miniport (sstp)") {
        return tunnel(Some("SSTP"));
    }
    if d.contains("wan miniport (l2tp)") {
        return tunnel(Some("L2TP"));
    }
    if d.contains("wan miniport (pptp)") {
        return tunnel(Some("PPTP"));
    }
    if if_type == IF_TYPE_PPP || if_type == IF_TYPE_TUNNEL {
        return Class::IfTypeTunnel;
    }
    Class::Unknown
}

/// True when the list has at least one IPv4 address that is not link-local (169.254.x.x).
pub(crate) fn has_usable_ipv4(ipv4: &[String]) -> bool {
    ipv4.iter().any(|a| !bare(a).starts_with("169.254."))
}

/// Classes with `IfTypeTunnel` resolved: it counts as a generic tunnel only when another connected, non-tunnel
/// hardware adapter has a usable IPv4 (a real VPN rides on a physical link; a PPPoE link has none underneath).
/// Otherwise it is Excluded.
fn effective_classes(c: &[Candidate<'_>]) -> Vec<Class> {
    let raw: Vec<Class> = c.iter().map(Candidate::class).collect();
    raw.iter()
        .enumerate()
        .map(|(i, &class)| {
            if class != Class::IfTypeTunnel {
                return class;
            }
            let underlay = c.iter().zip(&raw).enumerate().any(|(j, (o, rc))| {
                j != i && o.connected && o.hardware && !rc.is_tunnel() && *rc != Class::IfTypeTunnel && has_usable_ipv4(o.ipv4)
            });
            if underlay { Class::GenericTunnel { protocol: None } } else { Class::Excluded }
        })
        .collect()
}

/// IfIndexes of every adapter classified as a tunnel (Known or GenericTunnel).
pub(crate) fn tunnel_indexes(c: &[Candidate<'_>]) -> Vec<u32> {
    c.iter().zip(effective_classes(c)).filter(|(_, k)| k.is_tunnel()).map(|(a, _)| a.if_index).collect()
}

fn info_of(a: &Candidate<'_>, class: Class, scope: VpnScope) -> VpnInfo {
    let (product, protocol) = match class {
        Class::Known { product, protocol } => (Some(product), protocol),
        Class::GenericTunnel { protocol } => (None, protocol),
        _ => (None, None),
    };
    let name = match product {
        Some(p) => p.to_owned(),
        None if !a.name.is_empty() => a.name.to_owned(),
        None => a.description.to_owned(),
    };
    VpnInfo { name, protocol: protocol.map(str::to_owned), scope, if_index: Some(a.if_index) }
}

/// Entries must come from a verified source (lower-case exe names; the accelerator services were read off the user's PC, 2026-11-17).
const PROCESS: &[(&str, &str)] = &[
    ("uu.exe", "UU加速器"),
    ("uunetacc.exe", "UU加速器"),
    ("exitlagservice.exe", "ExitLag"),
    ("gearupservice.exe", "GearUP Booster"),
    ("gu_service.exe", "GearUP Booster"),
    ("leigod_service.exe", "雷神加速器"),
    ("leigodaccservice.exe", "雷神加速器"),
    ("xunyouservice.exe", "迅游加速器"),
    ("xy_service.exe", "迅游加速器"),
];

/// Full -> Partial -> Running -> None. `process_names` is only called when no adapter-based hit exists.
pub(crate) fn detect_vpn(adapters: &[Candidate<'_>], primary: Option<u32>, process_names: impl FnOnce() -> Vec<String>) -> Option<VpnInfo> {
    let classes = effective_classes(adapters);

    if let Some(p) = primary {
        for (a, &class) in adapters.iter().zip(&classes) {
            if a.if_index == p && a.connected && (class.is_tunnel() || (class == Class::Unknown && !a.hardware)) {
                return Some(info_of(a, class, VpnScope::Full));
            }
        }
    }

    let partial = |want_known: bool| {
        adapters.iter().zip(&classes).find(|(a, c)| {
            a.connected && has_usable_ipv4(a.ipv4) && if want_known { matches!(c, Class::Known { .. }) } else { matches!(c, Class::GenericTunnel { .. }) }
        })
    };
    if let Some((a, &class)) = partial(true).or_else(|| partial(false)) {
        return Some(info_of(a, class, VpnScope::Partial));
    }

    let names = process_names();
    PROCESS
        .iter()
        .find(|(exe, _)| names.iter().any(|n| n == exe))
        .map(|(_, product)| VpnInfo { name: (*product).to_owned(), protocol: None, scope: VpnScope::Running, if_index: None })
}

// ---- process snapshot ----

const TTL: Duration = Duration::from_secs(10);
static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

fn cache() -> MutexGuard<'static, Option<(Instant, Vec<String>)>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Closes the snapshot handle on every path.
struct Snapshot(HANDLE);

impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful CreateToolhelp32Snapshot and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn snapshot_names() -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: plain snapshot of the process list; no process is opened.
    let Ok(handle) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return out };
    let snap = Snapshot(handle);
    let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: `entry` is a local with dwSize set, as the API requires; `snap` holds a valid snapshot handle.
    let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok();
    while ok {
        let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
        out.push(String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase());
        // SAFETY: same as above.
        ok = unsafe { Process32NextW(snap.0, &mut entry) }.is_ok();
    }
    out
}

/// Lower-cased exe names of running processes; cached for 10 s. Empty on any failure.
pub(crate) fn process_names() -> Vec<String> {
    if let Some((at, names)) = cache().as_ref()
        && at.elapsed() < TTL
    {
        return names.clone();
    }
    let names = snapshot_names();
    *cache() = Some((Instant::now(), names.clone()));
    names
}

// ---- Cloudflare WARP protocol (read from WARP's own files) ----

/// Maps WARP's protocol token. The "wireguard" token is UNVERIFIED (no WireGuard session in the logs seen so far).
fn warp_protocol_name(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "masque" => Some("MASQUE"),
        "h2" => Some("MASQUE (HTTP/2)"),
        "wireguard" => Some("WireGuard"),
        _ => None,
    }
}

/// `protocol="..."` inside a `tunnel_loop{` / `start_tunnel_processing{` span; other spans are ignored.
/// The newest tunnel span decides; an unknown token yields None so the caller falls back to conf.json.
pub(crate) fn parse_warp_log(text: &str) -> Option<&'static str> {
    text.lines()
        .rev()
        .find_map(|line| {
            ["tunnel_loop{", "start_tunnel_processing{"].iter().find_map(|span| {
                let rest = &line[line.find(span)? + span.len()..];
                let body = &rest[..rest.find('}')?];
                let v = body.split_once("protocol=\"")?.1;
                Some(warp_protocol_name(&v[..v.find('"')?]))
            })
        })
        .flatten()
}

/// Value of the first `"tunnel_protocol"` key in WARP's conf.json (hand-parsed; no JSON dependency).
pub(crate) fn parse_warp_conf(text: &str) -> Option<&'static str> {
    const KEY: &str = "\"tunnel_protocol\"";
    let rest = &text[text.find(KEY)? + KEY.len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    warp_protocol_name(&rest[..rest.find('"')?])
}

/// Fills the protocol of a WARP adapter that has none. `read` runs at most once, and never for other VPNs.
pub(crate) fn fill_warp_protocol(mut info: VpnInfo, read: impl FnOnce() -> Option<&'static str>) -> VpnInfo {
    if info.name == WARP_PRODUCT && info.protocol.is_none() {
        info.protocol = read().map(str::to_owned);
    }
    info
}

const WARP_LOG_TAIL: u64 = 256 * 1024;
const WARP_CONF_MAX: u64 = 1024 * 1024;
type WarpCache = Option<(Instant, Option<&'static str>)>;
static WARP_CACHE: Mutex<WarpCache> = Mutex::new(None);

fn warp_dir() -> std::path::PathBuf {
    let base = std::env::var_os("ProgramData").map_or_else(|| std::path::PathBuf::from(r"C:\ProgramData"), std::path::PathBuf::from);
    base.join("Cloudflare")
}

fn read_warp_log() -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(warp_dir().join("cfwarp_service_log.txt")).ok()?;
    let len = f.metadata().ok()?.len();
    if len > WARP_LOG_TAIL {
        f.seek(SeekFrom::Start(len - WARP_LOG_TAIL)).ok()?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn read_warp_conf() -> Option<String> {
    let path = warp_dir().join("conf.json");
    if std::fs::metadata(&path).ok()?.len() > WARP_CONF_MAX {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Uncached (log, conf) parse results, for the probe test.
pub(crate) fn warp_protocol_sources() -> (Option<&'static str>, Option<&'static str>) {
    (read_warp_log().and_then(|t| parse_warp_log(&t)), read_warp_conf().and_then(|t| parse_warp_conf(&t)))
}

/// Log tail first, then conf.json; cached 10 s. Log-over-conf precedence is a judgement call (log = live connection
/// incl. the H2 fallback; conf = policy). If a future reading is wrong, check this precedence first.
pub(crate) fn warp_protocol_from_files() -> Option<&'static str> {
    let mut cache = WARP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, p)) = cache.as_ref()
        && at.elapsed() < TTL
    {
        return *p;
    }
    let (log, conf) = warp_protocol_sources();
    let p = log.or(conf);
    *cache = Some((Instant::now(), p));
    p
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn cls(name: &str, desc: &str) -> Class {
        classify(name, desc, "", 6)
    }

    #[test]
    fn warp_classifies_without_protocol() {
        let k = Class::Known { product: "Cloudflare WARP", protocol: None };
        assert_eq!(cls("WARP", "Cloudflare WARP Interface Tunnel"), k);
        assert_eq!(cls("CloudflareWARP", "x"), k);
    }

    #[test]
    fn warp_log_parsing() {
        let l = |span: &str, p: &str| format!("2026-11-17T03:11:45.177Z DEBUG {span}{{protocol=\"{p}\"}}: warp_edge::x: msg\n");
        let t = |p: &str| l("tunnel_loop", p);
        assert_eq!(parse_warp_log(&format!("{}{}", t("wireguard"), t("masque"))), Some("MASQUE"));
        assert_eq!(parse_warp_log(&format!("{}{}", t("masque"), l("start_tunnel_processing", "H2"))), Some("MASQUE (HTTP/2)"));
        let noise = format!("{}{}{}", t("masque"), l("do_trace_inner", "https://connectivity.cloudflareclient.com"), l("happy_eyeballs_barebones_with_retry", "H2"));
        assert_eq!(parse_warp_log(&noise), Some("MASQUE"));
        assert_eq!(parse_warp_log(&format!("{}{}", t("masque"), t("foo"))), None);
        assert_eq!(parse_warp_log("nothing here\nDEBUG other{protocol=\"masque\"}: x\n"), None);
        assert_eq!(parse_warp_log("DEBUG tunnel_loop{protocol=\"masque}: x\n"), None);
    }

    #[test]
    fn warp_conf_parsing() {
        let c = r#"{"a":1,"tunnel_type":"masque","policy":{"x":true,"tunnel_protocol":"wireguard","y":2}}"#;
        assert_eq!(parse_warp_conf(c), Some("WireGuard"));
        assert_eq!(parse_warp_conf(r#"{"tunnel_protocol" : "MASQUE"}"#), Some("MASQUE"));
        assert_eq!(parse_warp_conf(r#"{"tunnel_type":"masque"}"#), None);
    }

    #[test]
    fn warp_fill() {
        let info = |name: &str, protocol: Option<&str>| VpnInfo { name: name.to_owned(), protocol: protocol.map(str::to_owned), scope: VpnScope::Full, if_index: Some(3) };
        let called = Cell::new(false);
        let read = || {
            called.set(true);
            Some("MASQUE")
        };
        assert_eq!(fill_warp_protocol(info("Cloudflare WARP", None), read).protocol.as_deref(), Some("MASQUE"));
        assert!(called.get());
        called.set(false);
        assert_eq!(fill_warp_protocol(info("Cloudflare WARP", Some("X")), read).protocol.as_deref(), Some("X"));
        assert!(!called.get());
        assert_eq!(fill_warp_protocol(info("NordVPN", None), read).protocol, None);
        assert!(!called.get());
    }

    #[test]
    fn known_products() {
        assert_eq!(cls("NordLynx", "NordLynx Tunnel"), Class::Known { product: "NordVPN", protocol: Some("NordLynx (WireGuard)") });
        assert_eq!(cls("Ethernet 2", "TAP-NordVPN Windows Adapter V9"), Class::Known { product: "NordVPN", protocol: Some("OpenVPN") });
        let m = Class::Known { product: "Mullvad VPN", protocol: Some("WireGuard") };
        assert_eq!(classify("x", "y", "{514a3988-9716-43d5-8b05-31da25a044a9}", 6), m);
        assert_eq!(cls("Mullvad", "Wintun Userspace Tunnel"), m);
        assert_eq!(cls("Tailscale", "Wintun Userspace Tunnel"), Class::Known { product: "Tailscale", protocol: Some("WireGuard") });
    }

    #[test]
    fn excluded_and_generic() {
        assert_eq!(cls("vEthernet (Default Switch)", "Hyper-V Virtual Ethernet Adapter"), Class::Excluded);
        assert_eq!(cls("Ethernet", "Microsoft Network Adapter Multiplexor Driver"), Class::Excluded);
        assert_eq!(cls("Ethernet 3", "TAP-Windows Adapter V9"), Class::GenericTunnel { protocol: Some("OpenVPN (TAP)") });
        assert_eq!(cls("Foo", "Wintun Userspace Tunnel"), Class::GenericTunnel { protocol: None });
        assert_eq!(cls("Corp", "WAN Miniport (IKEv2)"), Class::GenericTunnel { protocol: Some("IKEv2") });
        assert_eq!(classify("Corp VPN", "Whatever", "", 131), Class::IfTypeTunnel);
        assert_eq!(cls("Foo", "Foo Adapter"), Class::Unknown);
    }

    fn cand<'a>(if_index: u32, name: &'a str, description: &'a str, hardware: bool, connected: bool, ipv4: &'a [String]) -> Candidate<'a> {
        Candidate { if_index, name, description, guid: "", if_type: 6, hardware, connected, ipv4 }
    }

    /// Runs detect_vpn and reports whether the process closure was called.
    fn run(c: &[Candidate<'_>], primary: Option<u32>, procs: &[&str]) -> (Option<VpnInfo>, bool) {
        let called = Cell::new(false);
        let names = v(procs);
        let r = detect_vpn(c, primary, || {
            called.set(true);
            names
        });
        (r, called.get())
    }

    #[test]
    fn process_table_invariants() {
        let mut seen = std::collections::HashSet::new();
        for &(exe, product) in PROCESS {
            assert_eq!(exe, exe.to_lowercase(), "{exe} must be lower-case");
            assert!(exe.ends_with(".exe"), "{exe} must end with .exe");
            assert!(!exe.contains('\\') && !exe.contains('/'), "{exe} must be a bare file name");
            assert!(!product.is_empty(), "{exe} needs a product name");
            assert!(seen.insert(exe), "{exe} listed twice");
            let (r, _) = run(&[], None, &["explorer.exe", exe]);
            let r = r.unwrap_or_else(|| panic!("{exe} not detected"));
            assert_eq!((r.name.as_str(), r.scope, r.if_index), (product, VpnScope::Running, None));
        }
    }

    #[test]
    fn full_known_and_unknown_virtual() {
        let ip = v(&["10.0.0.2/24"]);
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip), cand(9, "NordLynx", "NordLynx Tunnel", false, true, &ip)];
        let (r, called) = run(&c, Some(9), &[]);
        let r = r.unwrap();
        assert_eq!((r.name.as_str(), r.scope, r.if_index), ("NordVPN", VpnScope::Full, Some(9)));
        assert_eq!(r.protocol.as_deref(), Some("NordLynx (WireGuard)"));
        assert!(!called);

        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip), cand(8, "Acme Link", "Acme Virtual Thing", false, true, &ip)];
        let r = run(&c, Some(8), &[]).0.unwrap();
        assert_eq!((r.name.as_str(), r.scope, r.protocol), ("Acme Link", VpnScope::Full, None));
    }

    #[test]
    fn hardware_flagged_tap_is_still_full() {
        let ip = v(&["10.8.0.2/24"]);
        let c = [cand(4, "Ethernet 2", "TAP-NordVPN Windows Adapter V9", true, true, &ip)];
        let r = run(&c, Some(4), &[]).0.unwrap();
        assert_eq!((r.name.as_str(), r.scope, r.protocol.as_deref()), ("NordVPN", VpnScope::Full, Some("OpenVPN")));
    }

    #[test]
    fn non_vpn_primaries() {
        let ip = v(&["172.20.0.1/20"]);
        let c = [cand(3, "vEthernet (Default Switch)", "Hyper-V Virtual Ethernet Adapter", false, true, &ip)];
        assert_eq!(run(&c, Some(3), &[]).0, None);
        let ip = v(&["192.168.1.5/24"]);
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip)];
        let (r, called) = run(&c, Some(1), &[]);
        assert_eq!(r, None);
        assert!(called);
    }

    #[test]
    fn partial_cases() {
        let ip = v(&["192.168.1.5/24"]);
        let ts_ip = v(&["100.64.0.2/32"]);
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip), cand(6, "Tailscale", "Tailscale Tunnel", false, true, &ts_ip)];
        let (r, called) = run(&c, Some(1), &[]);
        let r = r.unwrap();
        assert_eq!((r.name.as_str(), r.scope, r.if_index), ("Tailscale", VpnScope::Partial, Some(6)));
        assert!(!called);

        // unknown virtual adapters are not reported
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip), cand(7, "Acme", "Acme Virtual", false, true, &ip)];
        assert_eq!(run(&c, Some(1), &[]).0, None);

        // disconnected known VPN
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip), cand(6, "Tailscale", "Tailscale Tunnel", false, false, &ts_ip)];
        assert_eq!(run(&c, Some(1), &[]).0, None);

        // APIPA-only Tailscale
        let apipa = v(&["169.254.1.2/16"]);
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip), cand(6, "Tailscale", "Tailscale Tunnel", false, true, &apipa)];
        assert_eq!(run(&c, Some(1), &[]).0, None);
    }

    #[test]
    fn running_process() {
        let ip = v(&["192.168.1.5/24"]);
        let c = [cand(1, "Ethernet", "Realtek", true, true, &ip)];
        let (r, called) = run(&c, Some(1), &["explorer.exe", "uu.exe"]);
        assert!(called);
        let r = r.unwrap();
        assert_eq!((r.name.as_str(), r.scope, r.if_index, r.protocol), ("UU加速器", VpnScope::Running, None, None));
        assert_eq!(run(&c, Some(1), &["explorer.exe"]).0, None);
    }

    #[test]
    fn pppoe_primary_needs_underlay() {
        let ppp_ip = v(&["100.70.1.2"]);
        let mk = |eth: &'static [String]| {
            vec![
                Candidate { if_index: 5, name: "Broadband Connection", description: "PPP adapter", guid: "", if_type: 23, hardware: false, connected: true, ipv4: &ppp_ip },
                Candidate { if_index: 1, name: "Ethernet", description: "Realtek", guid: "", if_type: 6, hardware: true, connected: true, ipv4: eth },
            ]
        };
        let apipa: &'static [String] = Box::leak(vec!["169.254.1.2/16".to_owned()].into_boxed_slice());
        let lan: &'static [String] = Box::leak(vec!["192.168.1.5/24".to_owned()].into_boxed_slice());
        for eth in [apipa, &[][..]] {
            let c = mk(eth);
            assert_eq!(run(&c, Some(5), &[]).0, None);
            assert!(!tunnel_indexes(&c).contains(&5));
        }
        let c = mk(lan);
        let r = run(&c, Some(5), &[]).0.unwrap();
        assert_eq!((r.name.as_str(), r.scope, r.protocol), ("Broadband Connection", VpnScope::Full, None));
        assert!(tunnel_indexes(&c).contains(&5));
    }

    #[test]
    fn usable_ipv4() {
        assert!(has_usable_ipv4(&v(&["10.0.0.5"])));
        assert!(!has_usable_ipv4(&v(&["169.254.1.2/16"])));
        assert!(!has_usable_ipv4(&[]));
    }
}
