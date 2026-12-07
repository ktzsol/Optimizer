//! DNS servers on hardware Ethernet / Wi-Fi adapters, through the IP Helper API (no process spawning).

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    DNS_DOH_SERVER_SETTINGS, DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS3, DNS_INTERFACE_SETTINGS_VERSION1,
    DNS_INTERFACE_SETTINGS_VERSION3, DNS_SERVER_PROPERTY, DNS_SERVER_PROPERTY_TYPES, DNS_SERVER_PROPERTY_VERSION1, DNS_SETTING_DOH,
    DNS_SETTING_IPV6, DNS_SETTING_NAMESERVER, DnsServerDohProperty, FreeInterfaceDnsSettings, FreeMibTable, GetIfTable2,
    GetInterfaceDnsSettings, MIB_IF_TABLE2, SetInterfaceDnsSettings,
};
use windows::core::{GUID, PWSTR};

use crate::model::AdapterDns;

const IF_TYPE_ETHERNET: u32 = 6;
const IF_TYPE_WIFI: u32 = 71;
const ACCESS_DENIED: &str = "Run Optimizer as administrator to change DNS servers.";

/// Split on ',', ' ' and ';', trimmed, empties dropped, lowercased (IPv6 hex), order kept.
pub(crate) fn parse_servers(raw: &str) -> Vec<String> {
    raw.split([',', ' ', ';']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase).collect()
}

/// Comma-separated, no spaces; empty for an empty list.
pub(crate) fn join_servers(list: &[String]) -> String {
    list.join(",")
}

/// A real Ethernet or Wi-Fi adapter, not a filter or virtual one.
pub(crate) fn is_eligible(if_type: u32, hardware: bool, filter: bool) -> bool {
    (if_type == IF_TYPE_ETHERNET || if_type == IF_TYPE_WIFI) && hardware && !filter
}

fn fmt_guid(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7]
    )
}

/// Frees a GetIfTable2 table on every path.
struct Table(*mut MIB_IF_TABLE2);

impl Drop for Table {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a successful GetIfTable2 and is freed exactly once.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

fn win_err(code: u32) -> String {
    windows::core::Error::from(windows::Win32::Foundation::WIN32_ERROR(code).to_hresult()).message()
}

/// Every eligible adapter as (guid, alias), unsorted, deduplicated by guid.
fn adapters() -> Result<Vec<(GUID, String)>, String> {
    let mut raw: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: the out-pointer is to a local; on success Windows allocates a table that `Table` frees.
    let code = unsafe { GetIfTable2(&mut raw) };
    if code != ERROR_SUCCESS {
        return Err(format!("Couldn't list network adapters: {}", win_err(code.0)));
    }
    let table = Table(raw);
    if table.0.is_null() {
        return Ok(Vec::new());
    }
    let mut out: Vec<(GUID, String)> = Vec::new();
    // SAFETY: the table holds `NumEntries` contiguous rows starting at `Table`, valid until freed.
    let rows = unsafe { std::slice::from_raw_parts((*table.0).Table.as_ptr(), (*table.0).NumEntries as usize) };
    for row in rows {
        let flags = row.InterfaceAndOperStatusFlags._bitfield;
        if !is_eligible(row.Type, flags & 1 != 0, flags & 2 != 0) {
            continue;
        }
        if out.iter().any(|(g, _)| *g == row.InterfaceGuid) {
            continue;
        }
        let len = row.Alias.iter().position(|c| *c == 0).unwrap_or(row.Alias.len());
        out.push((row.InterfaceGuid, String::from_utf16_lossy(&row.Alias[..len])));
    }
    Ok(out)
}

/// Reads one adapter's servers for one IP version; `None` when Windows can't tell.
fn get_servers(guid: GUID, v6: bool) -> Option<Vec<String>> {
    let mut settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: if v6 { u64::from(DNS_SETTING_IPV6) } else { 0 },
        ..Default::default()
    };
    // SAFETY: `settings` is a zeroed, versioned struct; on success Windows fills it with strings
    // that are read once and then released with FreeInterfaceDnsSettings.
    unsafe {
        if GetInterfaceDnsSettings(guid, &mut settings) != ERROR_SUCCESS {
            return None;
        }
        let servers = if settings.NameServer.is_null() { Vec::new() } else { parse_servers(&settings.NameServer.to_string().unwrap_or_default()) };
        FreeInterfaceDnsSettings(&mut settings);
        Some(servers)
    }
}

/// Servers plus their non-zero DoH flags.
type Family = (Vec<String>, Vec<(String, u64)>);

/// Reads one adapter's servers and the non-zero DoH flags of each for one IP version (VERSION3 struct).
fn get_family(guid: GUID, v6: bool) -> Option<Family> {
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
        let servers = if s3.NameServer.is_null() { Vec::new() } else { parse_servers(&s3.NameServer.to_string().unwrap_or_default()) };
        let mut doh = Vec::new();
        if !s3.ServerProperties.is_null() {
            for i in 0..s3.cServerProperties as usize {
                let prop = &*s3.ServerProperties.add(i);
                if prop.Type != DnsServerDohProperty || (prop.ServerIndex as usize) >= servers.len() {
                    continue;
                }
                let settings = prop.Property.DohSettings;
                if settings.is_null() {
                    continue;
                }
                let flags = (*settings).Flags;
                if flags != 0 {
                    doh.push((servers[prop.ServerIndex as usize].clone(), flags));
                }
            }
        }
        FreeInterfaceDnsSettings(std::ptr::from_mut(&mut s3).cast::<DNS_INTERFACE_SETTINGS>());
        Some((servers, doh))
    }
}

pub fn read_dns() -> Result<Vec<AdapterDns>, String> {
    let mut out = Vec::new();
    for (guid, name) in adapters()? {
        let (v4, mut doh) = match get_family(guid, false) {
            Some(r) => r,
            None => match get_servers(guid, false) {
                Some(v4) => (v4, Vec::new()),
                None => continue,
            },
        };
        let v6 = get_family(guid, true).map(|(servers, d)| {
            doh.extend(d);
            servers
        });
        doh.sort();
        out.push(AdapterDns { guid: fmt_guid(&guid), name, v4, v6, doh });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.guid.cmp(&b.guid)));
    Ok(out)
}

fn parse_braced_guid(s: &str) -> Option<GUID> {
    let hex: String = s.trim_matches(['{', '}']).split('-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(GUID::from_u128(u128::from_str_radix(&hex, 16).ok()?))
}

/// Set when a write had to fall back to the VERSION1 call (read by the elevated test).
pub(crate) static DOH_FALLBACK_USED: AtomicBool = AtomicBool::new(false);

fn finish(code: WIN32_ERROR, name: &str) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else if code == ERROR_ACCESS_DENIED {
        Err(ACCESS_DENIED.to_owned())
    } else {
        Err(format!("{name}: Windows error {}", code.0))
    }
}

/// Sets (empty `servers` = automatic) one adapter's servers and DoH flags for one IP version.
/// `doh` entries whose server isn't in `servers` are ignored; no entries clears DoH for the interface.
fn set_one(guid: &str, name: &str, v6: bool, servers: &[String], doh: &[(String, u64)]) -> Result<(), String> {
    let id = parse_braced_guid(guid).ok_or_else(|| format!("{name}: bad adapter id"))?;
    let mut text: Vec<u16> = join_servers(servers).encode_utf16().collect();
    text.push(0);
    // Build both vectors completely before taking any pointer; neither is resized afterwards.
    let mut settings: Vec<DNS_DOH_SERVER_SETTINGS> = Vec::new();
    let mut indexes: Vec<u32> = Vec::new();
    for (i, s) in servers.iter().enumerate() {
        if let Some((_, f)) = doh.iter().find(|(d, f)| d == s && *f != 0) {
            settings.push(DNS_DOH_SERVER_SETTINGS { Template: PWSTR::null(), Flags: *f });
            indexes.push(i as u32);
        }
    }
    let mut props: Vec<DNS_SERVER_PROPERTY> = Vec::with_capacity(settings.len());
    for (k, index) in indexes.iter().enumerate() {
        props.push(DNS_SERVER_PROPERTY {
            Version: DNS_SERVER_PROPERTY_VERSION1,
            ServerIndex: *index,
            Type: DnsServerDohProperty,
            Property: DNS_SERVER_PROPERTY_TYPES { DohSettings: &raw mut settings[k] },
        });
    }
    let n = props.len();
    let s3 = DNS_INTERFACE_SETTINGS3 {
        Version: DNS_INTERFACE_SETTINGS_VERSION3,
        Flags: u64::from(DNS_SETTING_NAMESERVER | DNS_SETTING_DOH | if v6 { DNS_SETTING_IPV6 } else { 0 }),
        NameServer: PWSTR(text.as_mut_ptr()),
        cServerProperties: n as u32,
        ServerProperties: if n == 0 { std::ptr::null_mut() } else { props.as_mut_ptr() },
        ..Default::default()
    };
    // SAFETY: `text`, `settings` and `props` are fully built, never resized after the pointers were taken, and
    // outlive the call; every other field is zero/null. Windows dispatches on `Version` = 3.
    let code = unsafe { SetInterfaceDnsSettings(id, std::ptr::from_ref(&s3).cast::<DNS_INTERFACE_SETTINGS>()) };
    if code == ERROR_INVALID_PARAMETER && n == 0 {
        DOH_FALLBACK_USED.store(true, Ordering::Relaxed);
        let v1 = DNS_INTERFACE_SETTINGS {
            Version: DNS_INTERFACE_SETTINGS_VERSION1,
            Flags: u64::from(DNS_SETTING_NAMESERVER | if v6 { DNS_SETTING_IPV6 } else { 0 }),
            NameServer: PWSTR(text.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: `text` is NUL-terminated UTF-16 that outlives the call; every other field is zero/null.
        return finish(unsafe { SetInterfaceDnsSettings(id, &v1) }, name);
    }
    finish(code, name)
}

/// Sets v4, then v6 where the adapter has it. `doh` holds entries for both families; each call uses its own servers'.
fn set_adapter(a: &AdapterDns, v4: &[String], v6: Option<&[String]>, doh: &[(String, u64)]) -> Result<(), String> {
    set_one(&a.guid, &a.name, false, v4, doh)?;
    if let (Some(_), Some(v6)) = (&a.v6, v6) {
        set_one(&a.guid, &a.name, true, v6, doh)?;
    }
    Ok(())
}

pub fn write_dns_all(v4: &[String], v6: &[String], doh: u64) -> Result<(), String> {
    let snapshot = read_dns()?;
    let entries: Vec<(String, u64)> =
        if doh == 0 { Vec::new() } else { v4.iter().chain(v6.iter()).map(|s| (s.clone(), doh)).collect() };
    for (i, a) in snapshot.iter().enumerate() {
        if let Err(e) = set_adapter(a, v4, Some(v6), &entries) {
            // Best effort: put back this adapter and the ones already changed.
            for done in &snapshot[..=i] {
                let _ = set_adapter(done, &done.v4, done.v6.as_deref(), &done.doh);
            }
            return Err(e);
        }
    }
    Ok(())
}

pub fn write_dns_adapters(list: &[AdapterDns]) -> Result<(), String> {
    let current = read_dns()?;
    let mut failures = Vec::new();
    for want in list {
        let Some(have) = current.iter().find(|c| c.guid.eq_ignore_ascii_case(&want.guid)) else { continue };
        // Only the IP versions the adapter has now can be written.
        let v6 = if have.v6.is_some() { want.v6.as_deref() } else { None };
        if let Err(e) = set_adapter(have, &want.v4, v6, &want.doh) {
            failures.push(e);
        }
    }
    if failures.is_empty() { Ok(()) } else { Err(failures.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_servers_splits_trims_and_lowercases() {
        assert_eq!(parse_servers("1.1.1.1,1.0.0.1"), v(&["1.1.1.1", "1.0.0.1"]));
        assert_eq!(parse_servers("1.1.1.1 1.0.0.1"), v(&["1.1.1.1", "1.0.0.1"]));
        assert_eq!(parse_servers(" 8.8.8.8 ; 8.8.4.4 "), v(&["8.8.8.8", "8.8.4.4"]));
        assert!(parse_servers("").is_empty());
        assert_eq!(parse_servers("2606:4700:4700::1111"), v(&["2606:4700:4700::1111"]));
        assert_eq!(parse_servers("2606:4700:4700::ABCD"), v(&["2606:4700:4700::abcd"]));
    }

    #[test]
    fn join_servers_round_trips() {
        assert_eq!(join_servers(&v(&["1.1.1.1", "1.0.0.1"])), "1.1.1.1,1.0.0.1");
        assert_eq!(join_servers(&[]), "");
        let list = v(&["8.8.8.8", "2001:4860:4860::8888"]);
        assert_eq!(parse_servers(&join_servers(&list)), list);
    }

    #[test]
    fn eligibility_is_hardware_ethernet_or_wifi() {
        assert!(is_eligible(6, true, false));
        assert!(is_eligible(71, true, false));
        assert!(!is_eligible(6, false, false));
        assert!(!is_eligible(6, true, true));
        assert!(!is_eligible(24, true, false));
    }

    #[test]
    fn guids_format_braced_uppercase_and_parse_back() {
        let g = GUID::from_u128(0x8a1b2c3d_0102_0304_0506_0708090a0b0c);
        assert_eq!(fmt_guid(&g), "{8A1B2C3D-0102-0304-0506-0708090A0B0C}");
        assert_eq!(parse_braced_guid("{8A1B2C3D-0102-0304-0506-0708090A0B0C}"), Some(g));
        assert_eq!(parse_braced_guid("nope"), None);
    }
}
