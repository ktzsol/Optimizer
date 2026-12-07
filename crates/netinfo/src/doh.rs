//! Which of an adapter's DNS servers Windows is set to query over DNS-over-HTTPS (read-only, no traffic).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::NetworkManagement::IpHelper::{
    DNS_DOH_SERVER_SETTINGS_ENABLE, DNS_DOH_SERVER_SETTINGS_ENABLE_AUTO, DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS3,
    DNS_INTERFACE_SETTINGS_VERSION3, DNS_SETTING_IPV6, DnsServerDohProperty, FreeInterfaceDnsSettings, GetInterfaceDnsSettings,
};
use windows::core::GUID;

const TTL: Duration = Duration::from_secs(10);

type Cache = HashMap<String, (Instant, Vec<IpAddr>)>;

static DOH_CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// An enable bit (manual or automatic template) is set. FALLBACK_TO_UDP (4) and ENABLE_DDR (16) alone don't count:
/// DDR only asks Windows to discover an encrypted resolver.
fn enabled(flags: u64) -> bool {
    flags & u64::from(DNS_DOH_SERVER_SETTINGS_ENABLE | DNS_DOH_SERVER_SETTINGS_ENABLE_AUTO) != 0
}

fn parse_braced_guid(s: &str) -> Option<GUID> {
    let hex: String = s.trim_matches(['{', '}']).split('-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(GUID::from_u128(u128::from_str_radix(&hex, 16).ok()?))
}

/// Servers with a DoH enable bit for one IP version; `None` when Windows can't tell.
fn read_family(guid: GUID, v6: bool) -> Option<Vec<IpAddr>> {
    let mut s3 = DNS_INTERFACE_SETTINGS3 {
        Version: DNS_INTERFACE_SETTINGS_VERSION3,
        Flags: if v6 { u64::from(DNS_SETTING_IPV6) } else { 0 },
        ..Default::default()
    };
    // SAFETY: `s3` is a zeroed, versioned struct (Windows dispatches on `Version`). On success Windows fills it;
    // the strings and the `cServerProperties` property array are only read before the single
    // FreeInterfaceDnsSettings call below.
    unsafe {
        if GetInterfaceDnsSettings(guid, std::ptr::from_mut(&mut s3).cast::<DNS_INTERFACE_SETTINGS>()) != ERROR_SUCCESS {
            return None;
        }
        let names = if s3.NameServer.is_null() { String::new() } else { s3.NameServer.to_string().unwrap_or_default() };
        let servers: Vec<&str> = names.split([',', ' ', ';']).map(str::trim).filter(|s| !s.is_empty()).collect();
        let mut out = Vec::new();
        if !s3.ServerProperties.is_null() {
            for i in 0..s3.cServerProperties as usize {
                let prop = &*s3.ServerProperties.add(i);
                if prop.Type != DnsServerDohProperty || (prop.ServerIndex as usize) >= servers.len() {
                    continue;
                }
                let settings = prop.Property.DohSettings;
                if settings.is_null() || !enabled((*settings).Flags) {
                    continue;
                }
                if let Ok(ip) = servers[prop.ServerIndex as usize].parse::<IpAddr>() {
                    out.push(ip);
                }
            }
        }
        FreeInterfaceDnsSettings(std::ptr::from_mut(&mut s3).cast::<DNS_INTERFACE_SETTINGS>());
        Some(out)
    }
}

fn read(adapter_guid: &str) -> Vec<IpAddr> {
    let Some(guid) = parse_braced_guid(adapter_guid) else { return Vec::new() };
    let mut out: Vec<IpAddr> = Vec::new();
    for v6 in [false, true] {
        for ip in read_family(guid, v6).unwrap_or_default() {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

/// DNS servers of the adapter (`adapter_guid` = AdapterName, "{XXXXXXXX-...}") that have DoH enabled, both IP versions.
/// Empty on any failure. Cached for a few seconds because the network page polls.
pub(crate) fn doh_enabled_servers(adapter_guid: &str) -> Vec<IpAddr> {
    if let Ok(mut cache) = DOH_CACHE.lock()
        && let Some((at, v)) = cache.get_or_insert_with(HashMap::new).get(adapter_guid)
        && at.elapsed() < TTL
    {
        return v.clone();
    }
    let v = read(adapter_guid);
    if let Ok(mut cache) = DOH_CACHE.lock() {
        cache.get_or_insert_with(HashMap::new).insert(adapter_guid.to_owned(), (Instant::now(), v.clone()));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enable_bits() {
        for f in [1, 2, 5, 6, 0x13] {
            assert!(enabled(f), "{f}");
        }
        for f in [0, 4, 16, 20] {
            assert!(!enabled(f), "{f}");
        }
    }

    #[test]
    fn guid_parsing() {
        assert!(parse_braced_guid("{514a3988-9716-43d5-8b05-31da25a044a9}").is_some());
        assert!(parse_braced_guid("nope").is_none());
    }
}
