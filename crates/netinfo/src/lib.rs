//! Read-only network status: adapters, addresses, gateways, DNS, link speed, counters, connectivity
//! and the Wi-Fi link. Uses IP Helper and WLAN queries only (no DNS lookups, pings or HTTP), so it
//! sends no traffic and needs no elevation.

mod doh;
mod vpn;
mod wifi;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use core_types::{AdapterKind, Connectivity, NetAdapter, NetworkStatus, WifiNote};
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetBestInterface,
    GetIfTable2, GetNetworkConnectivityHint, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DHCP_ENABLED, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::NetworkManagement::WiFi::{
    DOT11_AUTH_ALGO_80211_OPEN, DOT11_AUTH_ALGO_80211_SHARED_KEY, DOT11_AUTH_ALGO_OWE, DOT11_AUTH_ALGO_RSNA, DOT11_AUTH_ALGO_RSNA_PSK,
    DOT11_AUTH_ALGO_WPA, DOT11_AUTH_ALGO_WPA_PSK, DOT11_AUTH_ALGO_WPA3_ENT, DOT11_AUTH_ALGO_WPA3_ENT_192, DOT11_AUTH_ALGO_WPA3_SAE,
    dot11_phy_type_dmg, dot11_phy_type_eht, dot11_phy_type_erp, dot11_phy_type_he, dot11_phy_type_hrdsss, dot11_phy_type_ht,
    dot11_phy_type_ofdm, dot11_phy_type_vht,
};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityCostHintFixed, NetworkConnectivityCostHintUnrestricted,
    NetworkConnectivityCostHintVariable, NetworkConnectivityLevelHintConstrainedInternetAccess, NetworkConnectivityLevelHintInternetAccess,
    NetworkConnectivityLevelHintLocalAccess, NetworkConnectivityLevelHintNone, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
};
use windows::core::GUID;

const IF_TYPE_ETHERNET: u32 = 6;
const IF_TYPE_WIFI: u32 = 71;
const IF_TYPE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;

/// An adapter plus the GUID string used to match it to its WLAN interface.
struct Found {
    adapter: NetAdapter,
    guid: String,
    if_type: u32,
}

/// Snapshot of every network adapter plus connectivity. Never panics; partial data on partial failure.
#[must_use]
pub fn collect() -> NetworkStatus {
    let rows = if_rows();
    let mut found = adapters(&rows);

    let any_wifi_up = found.iter().any(|f| f.adapter.kind == AdapterKind::Wifi && f.adapter.connected);
    let wlan = if any_wifi_up { Some(wifi::wifi_links()) } else { None };
    for f in &mut found {
        let a = &mut f.adapter;
        if a.kind != AdapterKind::Wifi {
            continue;
        }
        if !a.connected {
            a.wifi_note = Some(WifiNote::NotConnected);
            continue;
        }
        match &wlan {
            Some(Ok(map)) => match map.get(&f.guid.to_uppercase()) {
                Some(Ok(link)) => a.wifi = Some(link.clone()),
                Some(Err(note)) => a.wifi_note = Some(*note),
                None => a.wifi_note = Some(WifiNote::Unavailable),
            },
            Some(Err(note)) => a.wifi_note = Some(*note),
            None => a.wifi_note = Some(WifiNote::Unavailable),
        }
    }

    let primary = best_interface();
    let (connectivity, metered) = connectivity();
    let candidates = candidates(&found);
    let tunnels = vpn::tunnel_indexes(&candidates);
    let vpn = vpn::detect_vpn(&candidates, primary, vpn::process_names).map(|v| vpn::fill_warp_protocol(v, vpn::warp_protocol_from_files));
    drop(candidates);
    let mut out: Vec<NetAdapter> = found.into_iter().map(|f| f.adapter).collect();
    let uplink_if_index = uplink(&out, primary, &tunnels);
    sort_adapters(&mut out, primary);
    NetworkStatus { adapters: out, primary_if_index: primary, connectivity, metered, uplink_if_index, vpn }
}

fn candidates(found: &[Found]) -> Vec<vpn::Candidate<'_>> {
    found
        .iter()
        .map(|f| vpn::Candidate {
            if_index: f.adapter.if_index,
            name: &f.adapter.name,
            description: &f.adapter.description,
            guid: &f.guid,
            if_type: f.if_type,
            hardware: f.adapter.hardware,
            connected: f.adapter.connected,
            ipv4: &f.adapter.ipv4,
        })
        .collect()
}

/// The physical adapter carrying traffic: the primary when it is hardware and not a tunnel, else the
/// connected hardware non-tunnel adapter with a gateway and the lowest metric (None last), then name.
pub(crate) fn uplink(adapters: &[NetAdapter], primary: Option<u32>, tunnels: &[u32]) -> Option<u32> {
    if let Some(p) = adapters.iter().find(|a| Some(a.if_index) == primary)
        && p.hardware
        && !tunnels.contains(&p.if_index)
    {
        return Some(p.if_index);
    }
    adapters
        .iter()
        .filter(|a| a.connected && a.hardware && !tunnels.contains(&a.if_index) && !a.gateways.is_empty())
        .min_by_key(|a| (a.metric.unwrap_or(u32::MAX), a.name.to_lowercase()))
        .map(|a| a.if_index)
}

/// Whether an IF_TYPE_TUNNEL adapter is kept: Up with at least one non-APIPA IPv4 address
/// (Teredo/ISATAP/6to4 are IPv6-only and stay hidden; built-in IKEv2 VPNs may report this type).
pub(crate) fn keep_tunnel(connected: bool, ipv4: &[String]) -> bool {
    connected && vpn::has_usable_ipv4(ipv4)
}

/// "{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}" in upper case, the form GetAdaptersAddresses uses for `AdapterName`.
pub(crate) fn fmt_guid(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7]
    )
}

// ---- pure helpers ----

/// "AA-BB-CC-DD-EE-FF"; `None` for empty or all-zero.
pub(crate) fn format_mac(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.iter().all(|b| *b == 0) {
        return None;
    }
    Some(bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-"))
}

/// "aa:bb:cc:dd:ee:ff"
pub(crate) fn format_bssid(bytes: &[u8; 6]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

/// `None` for 0 or `u64::MAX` (Windows' "unknown").
pub(crate) fn link_speed(bps: u64) -> Option<u64> {
    (bps != 0 && bps != u64::MAX).then_some(bps)
}

/// Band from a channel centre frequency in kHz.
pub(crate) fn band_from_khz(khz: u32) -> Option<&'static str> {
    match khz {
        0 => None,
        1..3_000_000 => Some("2.4 GHz"),
        3_000_000..5_925_000 => Some("5 GHz"),
        _ => Some("6 GHz"),
    }
}

/// (generation, standard) for a DOT11_PHY_TYPE value; HE on 6 GHz is Wi-Fi 6E.
pub(crate) fn phy_labels(phy: i32, band: Option<&str>) -> (Option<&'static str>, Option<&'static str>) {
    if phy == dot11_phy_type_ofdm.0 {
        (None, Some("802.11a"))
    } else if phy == dot11_phy_type_hrdsss.0 {
        (None, Some("802.11b"))
    } else if phy == dot11_phy_type_erp.0 {
        (None, Some("802.11g"))
    } else if phy == dot11_phy_type_ht.0 {
        (Some("Wi-Fi 4"), Some("802.11n"))
    } else if phy == dot11_phy_type_vht.0 {
        (Some("Wi-Fi 5"), Some("802.11ac"))
    } else if phy == dot11_phy_type_dmg.0 {
        (None, Some("802.11ad"))
    } else if phy == dot11_phy_type_he.0 {
        (Some(if band == Some("6 GHz") { "Wi-Fi 6E" } else { "Wi-Fi 6" }), Some("802.11ax"))
    } else if phy == dot11_phy_type_eht.0 {
        (Some("Wi-Fi 7"), Some("802.11be"))
    } else {
        (None, None)
    }
}

/// Label for a DOT11_AUTH_ALGORITHM value.
pub(crate) fn auth_label(algo: i32) -> Option<&'static str> {
    // DOT11_AUTH_ALGO_WPA3 and WPA3_ENT_192 share the value 8.
    if algo == DOT11_AUTH_ALGO_80211_OPEN.0 {
        Some("Open")
    } else if algo == DOT11_AUTH_ALGO_80211_SHARED_KEY.0 {
        Some("WEP (shared key)")
    } else if algo == DOT11_AUTH_ALGO_WPA.0 {
        Some("WPA-Enterprise")
    } else if algo == DOT11_AUTH_ALGO_WPA_PSK.0 {
        Some("WPA-Personal")
    } else if algo == DOT11_AUTH_ALGO_RSNA.0 {
        Some("WPA2-Enterprise")
    } else if algo == DOT11_AUTH_ALGO_RSNA_PSK.0 {
        Some("WPA2-Personal")
    } else if algo == DOT11_AUTH_ALGO_WPA3_ENT_192.0 {
        Some("WPA3-Enterprise 192-bit")
    } else if algo == DOT11_AUTH_ALGO_WPA3_ENT.0 {
        Some("WPA3-Enterprise")
    } else if algo == DOT11_AUTH_ALGO_WPA3_SAE.0 {
        Some("WPA3-Personal")
    } else if algo == DOT11_AUTH_ALGO_OWE.0 {
        Some("Enhanced Open (OWE)")
    } else {
        None
    }
}

pub(crate) fn adapter_kind(if_type: u32) -> AdapterKind {
    match if_type {
        IF_TYPE_ETHERNET => AdapterKind::Ethernet,
        IF_TYPE_WIFI => AdapterKind::Wifi,
        _ => AdapterKind::Other,
    }
}

pub(crate) fn is_link_local_v6(addr: &Ipv6Addr) -> bool {
    (addr.segments()[0] & 0xffc0) == 0xfe80
}

/// Primary first, then connected hardware, connected virtual, disconnected; ties by name (case-insensitive).
pub(crate) fn sort_adapters(adapters: &mut [NetAdapter], primary: Option<u32>) {
    adapters.sort_by_cached_key(|a| (Some(a.if_index) != primary, !a.connected, !a.hardware, a.name.to_lowercase()));
}

// ---- Windows queries ----

/// Counters and flags of one interface row.
#[derive(Clone, Copy, Default)]
struct IfRow {
    hardware: bool,
    filter: bool,
    in_octets: u64,
    out_octets: u64,
    in_errors: u64,
    out_errors: u64,
    in_discards: u64,
    out_discards: u64,
}

/// Frees a GetIfTable2 table on every path.
struct Table(*mut MIB_IF_TABLE2);

impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a successful GetIfTable2 and is freed exactly once.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

/// One row per InterfaceIndex; when several share an index the non-filter row wins.
fn if_rows() -> HashMap<u32, IfRow> {
    let mut out: HashMap<u32, IfRow> = HashMap::new();
    let mut raw: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: the out-pointer is to a local; on success Windows allocates a table that `Table` frees.
    let code = unsafe { GetIfTable2(&mut raw) };
    if code != ERROR_SUCCESS {
        return out;
    }
    let table = Table(raw);
    if table.0.is_null() {
        return out;
    }
    // SAFETY: the table holds `NumEntries` contiguous rows starting at `Table`, valid until freed.
    let rows = unsafe { std::slice::from_raw_parts((*table.0).Table.as_ptr(), (*table.0).NumEntries as usize) };
    for r in rows {
        let flags = r.InterfaceAndOperStatusFlags._bitfield;
        let row = IfRow {
            hardware: flags & 1 != 0,
            filter: flags & 2 != 0,
            in_octets: r.InOctets,
            out_octets: r.OutOctets,
            in_errors: r.InErrors,
            out_errors: r.OutErrors,
            in_discards: r.InDiscards,
            out_discards: r.OutDiscards,
        };
        match out.get(&r.InterfaceIndex) {
            Some(existing) if !existing.filter || row.filter => {}
            _ => {
                out.insert(r.InterfaceIndex, row);
            }
        }
    }
    out
}

/// Null-checked conversion of a socket address to an IP.
fn sockaddr_to_ip(sa: &SOCKET_ADDRESS) -> Option<IpAddr> {
    if sa.lpSockaddr.is_null() {
        return None;
    }
    let len = usize::try_from(sa.iSockaddrLength).unwrap_or(0);
    // SAFETY: the pointer is non-null and points at a sockaddr whose length Windows reports in `iSockaddrLength`;
    // each cast is only read after the family and the length confirm the concrete type.
    unsafe {
        let family = (*sa.lpSockaddr).sa_family;
        if family == AF_INET && len >= std::mem::size_of::<SOCKADDR_IN>() {
            let v4 = &*sa.lpSockaddr.cast::<SOCKADDR_IN>();
            Some(IpAddr::V4(Ipv4Addr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes())))
        } else if family == AF_INET6 && len >= std::mem::size_of::<SOCKADDR_IN6>() {
            let v6 = &*sa.lpSockaddr.cast::<SOCKADDR_IN6>();
            Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.u.Byte)))
        } else {
            None
        }
    }
}

fn wide(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a non-null PWSTR from GetAdaptersAddresses is a NUL-terminated UTF-16 string valid while the buffer lives.
    unsafe { p.to_string().unwrap_or_default() }
}

/// The adapter buffer, 8-byte aligned, or `None` after repeated failure.
fn adapter_buffer() -> Option<Vec<u64>> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut len: u32 = 16 * 1024;
    for _ in 0..4 {
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let mut size = len;
        // SAFETY: `buf` is at least `size` bytes and 8-byte aligned, as the API requires for IP_ADAPTER_ADDRESSES.
        let code = unsafe { GetAdaptersAddresses(0, flags, None, Some(buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()), &mut size) };
        if code == ERROR_SUCCESS.0 {
            return Some(buf);
        }
        if code != ERROR_BUFFER_OVERFLOW.0 {
            return None;
        }
        len = size.max(len);
    }
    None
}

fn adapters(rows: &HashMap<u32, IfRow>) -> Vec<Found> {
    let Some(buf) = adapter_buffer() else { return Vec::new() };
    let mut out: Vec<Found> = Vec::new();
    let mut cur = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY (whole walk): `buf` outlives the loop; each `Next` is null or points inside the same buffer.
    while !cur.is_null() {
        let a = unsafe { &*cur };
        cur = a.Next;
        if a.IfType == IF_TYPE_LOOPBACK {
            continue;
        }
        let mut if_index = unsafe { a.Anonymous1.Anonymous.IfIndex };
        if if_index == 0 {
            if_index = a.Ipv6IfIndex;
        }
        let row = rows.get(&if_index).copied();
        let connected = a.OperStatus == IfOperStatusUp;

        let mut ipv4 = Vec::new();
        let mut ipv6_global = Vec::new();
        let mut ipv6_local = Vec::new();
        let mut uni = a.FirstUnicastAddress;
        while !uni.is_null() {
            let u = unsafe { &*uni };
            uni = u.Next;
            match sockaddr_to_ip(&u.Address) {
                Some(IpAddr::V4(v4)) => ipv4.push(format!("{v4}/{}", u.OnLinkPrefixLength)),
                Some(IpAddr::V6(v6)) => {
                    let text = format!("{v6}/{}", u.OnLinkPrefixLength);
                    if is_link_local_v6(&v6) {
                        ipv6_local.push(text);
                    } else {
                        ipv6_global.push(text);
                    }
                }
                None => {}
            }
        }
        ipv6_global.extend(ipv6_local);
        if a.IfType == IF_TYPE_TUNNEL && !keep_tunnel(connected, &ipv4) {
            continue;
        }

        let mut gateways: Vec<IpAddr> = Vec::new();
        let mut gw = a.FirstGatewayAddress;
        while !gw.is_null() {
            let g = unsafe { &*gw };
            gw = g.Next;
            gateways.extend(sockaddr_to_ip(&g.Address));
        }
        let mut dns: Vec<IpAddr> = Vec::new();
        let mut d = a.FirstDnsServerAddress;
        while !d.is_null() {
            let s = unsafe { &*d };
            d = s.Next;
            dns.extend(sockaddr_to_ip(&s.Address));
        }
        // v4 first, then v6 (stable: list order kept inside each family)
        gateways.sort_by_key(IpAddr::is_ipv6);
        dns.sort_by_key(IpAddr::is_ipv6);

        let mac_len = (a.PhysicalAddressLength as usize).min(a.PhysicalAddress.len());
        let dns_suffix = wide(a.DnsSuffix);
        let dhcp_server = match sockaddr_to_ip(&a.Dhcpv4Server) {
            Some(ip) if !ip.is_unspecified() => Some(ip.to_string()),
            _ => None,
        };
        let r = row.unwrap_or_default();
        let guid = if a.AdapterName.is_null() { String::new() } else { unsafe { a.AdapterName.to_string().unwrap_or_default() } };
        let doh_set: Vec<IpAddr> = if dns.is_empty() {
            Vec::new()
        } else {
            let enabled = doh::doh_enabled_servers(&guid);
            dns.iter().filter(|ip| enabled.contains(ip)).copied().collect()
        };
        out.push(Found {
            guid,
            if_type: a.IfType,
            adapter: NetAdapter {
                if_index,
                name: wide(a.FriendlyName),
                description: wide(a.Description),
                kind: adapter_kind(a.IfType),
                hardware: row.is_some_and(|r| r.hardware),
                connected,
                receive_bps: if connected { link_speed(a.ReceiveLinkSpeed) } else { None },
                transmit_bps: if connected { link_speed(a.TransmitLinkSpeed) } else { None },
                mac: format_mac(&a.PhysicalAddress[..mac_len]),
                mtu: (a.Mtu != 0 && a.Mtu != u32::MAX).then_some(a.Mtu),
                ipv4,
                ipv6: ipv6_global,
                gateways: gateways.iter().map(IpAddr::to_string).collect(),
                dns_servers: dns.iter().map(IpAddr::to_string).collect(),
                dns_doh: doh_set.iter().map(IpAddr::to_string).collect(),
                dns_suffix: (!dns_suffix.is_empty()).then_some(dns_suffix),
                dhcp_enabled: unsafe { a.Anonymous2.Flags } & IP_ADAPTER_DHCP_ENABLED != 0,
                dhcp_server,
                metric: (a.Ipv4Metric != 0).then_some(a.Ipv4Metric),
                bytes_received: r.in_octets,
                bytes_sent: r.out_octets,
                errors_in: r.in_errors,
                errors_out: r.out_errors,
                discards_in: r.in_discards,
                discards_out: r.out_discards,
                wifi: None,
                wifi_note: None,
            },
        });
    }
    out
}

/// IfIndex Windows would route internet traffic through. A route lookup only; nothing is sent.
fn best_interface() -> Option<u32> {
    let mut idx = 0u32;
    // SAFETY: the out-pointer is a local.
    let code = unsafe { GetBestInterface(u32::from_ne_bytes([1, 1, 1, 1]), &mut idx) };
    (code == NO_ERROR.0).then_some(idx)
}

fn connectivity() -> (Connectivity, Option<bool>) {
    let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: the out-pointer is a local.
    let code = unsafe { GetNetworkConnectivityHint(&mut hint) };
    if code != ERROR_SUCCESS {
        return (Connectivity::Unknown, None);
    }
    let level = match hint.ConnectivityLevel {
        l if l == NetworkConnectivityLevelHintNone => Connectivity::Offline,
        l if l == NetworkConnectivityLevelHintLocalAccess => Connectivity::LocalAccess,
        l if l == NetworkConnectivityLevelHintInternetAccess => Connectivity::InternetAccess,
        l if l == NetworkConnectivityLevelHintConstrainedInternetAccess => Connectivity::ConstrainedInternetAccess,
        _ => Connectivity::Unknown,
    };
    let metered = match hint.ConnectivityCost {
        c if c == NetworkConnectivityCostHintUnrestricted => Some(false),
        c if c == NetworkConnectivityCostHintFixed || c == NetworkConnectivityCostHintVariable => Some(true),
        _ => None,
    };
    (level, metered)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn fixture(if_index: u32, name: &str, connected: bool, hardware: bool) -> NetAdapter {
        NetAdapter {
            if_index,
            name: name.to_owned(),
            description: String::new(),
            kind: AdapterKind::Ethernet,
            hardware,
            connected,
            receive_bps: None,
            transmit_bps: None,
            mac: None,
            mtu: None,
            ipv4: Vec::new(),
            ipv6: Vec::new(),
            gateways: Vec::new(),
            dns_servers: Vec::new(),
            dns_doh: Vec::new(),
            dns_suffix: None,
            dhcp_enabled: false,
            dhcp_server: None,
            metric: None,
            bytes_received: 0,
            bytes_sent: 0,
            errors_in: 0,
            errors_out: 0,
            discards_in: 0,
            discards_out: 0,
            wifi: None,
            wifi_note: None,
        }
    }

    #[test]
    fn mac_formats() {
        assert_eq!(format_mac(&[0xaa, 0xbb, 0x0c, 1, 2, 3]).as_deref(), Some("AA-BB-0C-01-02-03"));
        assert_eq!(format_mac(&[]), None);
        assert_eq!(format_mac(&[0; 6]), None);
    }

    #[test]
    fn bssid_formats() {
        assert_eq!(format_bssid(&[0xAA, 0xBB, 0x0C, 1, 2, 0xFF]), "aa:bb:0c:01:02:ff");
    }

    #[test]
    fn link_speed_unknowns() {
        assert_eq!(link_speed(0), None);
        assert_eq!(link_speed(u64::MAX), None);
        assert_eq!(link_speed(1_000_000_000), Some(1_000_000_000));
    }

    #[test]
    fn bands() {
        assert_eq!(band_from_khz(2_437_000), Some("2.4 GHz"));
        assert_eq!(band_from_khz(5_180_000), Some("5 GHz"));
        assert_eq!(band_from_khz(5_955_000), Some("6 GHz"));
        assert_eq!(band_from_khz(0), None);
    }

    #[test]
    fn phy_names() {
        assert_eq!(phy_labels(dot11_phy_type_he.0, Some("6 GHz")), (Some("Wi-Fi 6E"), Some("802.11ax")));
        assert_eq!(phy_labels(dot11_phy_type_he.0, Some("5 GHz")), (Some("Wi-Fi 6"), Some("802.11ax")));
        assert_eq!(phy_labels(dot11_phy_type_vht.0, None), (Some("Wi-Fi 5"), Some("802.11ac")));
        assert_eq!(phy_labels(dot11_phy_type_eht.0, None), (Some("Wi-Fi 7"), Some("802.11be")));
        assert_eq!(phy_labels(0, None), (None, None));
    }

    #[test]
    fn auth_names() {
        assert_eq!(auth_label(DOT11_AUTH_ALGO_RSNA_PSK.0), Some("WPA2-Personal"));
        assert_eq!(auth_label(DOT11_AUTH_ALGO_WPA3_SAE.0), Some("WPA3-Personal"));
        assert_eq!(auth_label(9999), None);
    }

    #[test]
    fn kinds() {
        assert_eq!(adapter_kind(6), AdapterKind::Ethernet);
        assert_eq!(adapter_kind(71), AdapterKind::Wifi);
        assert_eq!(adapter_kind(131), AdapterKind::Other);
    }

    #[test]
    fn link_local() {
        assert!(is_link_local_v6(&"fe80::1".parse().unwrap()));
        assert!(is_link_local_v6(&"febf::1".parse().unwrap()));
        assert!(!is_link_local_v6(&"2001:db8::1".parse().unwrap()));
        assert!(!is_link_local_v6(&"fec0::1".parse().unwrap()));
    }

    #[test]
    fn sorting() {
        let mut v = vec![
            fixture(1, "zeta", false, true),
            fixture(2, "Beta", true, false),
            fixture(3, "alpha", true, true),
            fixture(4, "Alpha2", true, true),
            fixture(5, "vEthernet", true, false),
        ];
        sort_adapters(&mut v, Some(5));
        let order: Vec<u32> = v.iter().map(|a| a.if_index).collect();
        assert_eq!(order, vec![5, 3, 4, 2, 1]);
    }

    #[test]
    fn collect_is_consistent() {
        let s = collect();
        let mut seen = HashSet::new();
        for a in &s.adapters {
            assert!(seen.insert(a.if_index), "duplicate if_index {}", a.if_index);
            if a.kind != AdapterKind::Wifi {
                assert!(a.wifi.is_none() && a.wifi_note.is_none());
            }
        }
    }

    fn with_gw(mut a: NetAdapter, metric: Option<u32>) -> NetAdapter {
        a.gateways = vec!["192.168.1.1".to_owned()];
        a.metric = metric;
        a
    }

    #[test]
    fn uplink_choices() {
        let eth = with_gw(fixture(1, "Ethernet", true, true), Some(25));
        let wifi = with_gw(fixture(2, "Wi-Fi", true, true), Some(40));
        let virt = fixture(9, "WARP", true, false);
        // primary hardware -> primary
        assert_eq!(uplink(&[eth.clone(), wifi.clone()], Some(2), &[]), Some(2));
        // primary virtual -> lowest-metric connected hardware with a gateway
        assert_eq!(uplink(&[eth.clone(), wifi.clone(), virt.clone()], Some(9), &[]), Some(1));
        // hardware-flagged TAP in `tunnels` is never the uplink
        let tap = with_gw(fixture(4, "Ethernet 2", true, true), Some(1));
        assert_eq!(uplink(&[tap, eth, wifi], Some(4), &[4]), Some(1));
        // nothing qualifies
        assert_eq!(uplink(&[virt], Some(9), &[]), None);
        assert_eq!(uplink(&[], None, &[]), None);
    }

    #[test]
    fn tunnel_filter() {
        let v4 = |s: &str| vec![s.to_owned()];
        assert!(keep_tunnel(true, &v4("10.0.0.5")));
        assert!(!keep_tunnel(true, &v4("169.254.3.4/16")));
        assert!(!keep_tunnel(true, &[]));
        assert!(!keep_tunnel(false, &v4("10.0.0.5")));
    }

    #[test]
    #[ignore = "prints the live network status"]
    fn probe_network_status() {
        let s = collect();
        println!("{:#?}", s);
        for f in adapters(&if_rows()) {
            let a = &f.adapter;
            let class = vpn::classify(&a.name, &a.description, &f.guid, f.if_type);
            println!("ADAPTER {} {:?} hardware={} connected={} -> {:?}", a.if_index, a.name, a.hardware, a.connected, class);
        }
        println!("PRIMARY {:?}", s.primary_if_index);
        println!("UPLINK {:?}", s.uplink_if_index);
        println!("VPN {:?}", s.vpn);
        let (log, conf) = vpn::warp_protocol_sources();
        println!("WARP log={log:?} conf={conf:?}");
    }
}
