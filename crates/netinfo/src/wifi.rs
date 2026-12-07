//! Wi-Fi link details through the WLAN API. Every call is a local query to the WLAN service; nothing is sent on the air.
//!
//! Two of the calls (`WlanQueryInterface` for the current connection and `WlanGetNetworkBssList`) are location-gated: each one
//! turns on the Windows location-in-use indicator. Microsoft advises throttling them so the icon doesn't show up frequently, so
//! results are cached: connection attributes every 10 s, BSS details (RSSI, band) every 60 s, a location denial is retried every 60 s.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_types::{WifiLink, WifiNote};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_STATE, ERROR_SUCCESS, HANDLE};
use windows::Win32::NetworkManagement::WiFi::{
    DOT11_SSID, WLAN_BSS_LIST, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
    WlanGetNetworkBssList, WlanOpenHandle, WlanQueryInterface, dot11_BSS_type_infrastructure, wlan_interface_state_connected,
    wlan_intf_opcode_channel_number, wlan_intf_opcode_current_connection,
};
use windows::core::GUID;

use crate::{auth_label, band_from_khz, format_bssid, fmt_guid, phy_labels};

/// Closes the WLAN client handle on every path.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful WlanOpenHandle and is closed exactly once.
        unsafe { WlanCloseHandle(self.0, None) };
    }
}

/// Frees WLAN-allocated memory on every path.
struct Mem<T>(*mut T);

impl<T> Drop for Mem<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer was allocated by the WLAN API and is freed exactly once.
            unsafe { WlanFreeMemory(self.0.cast::<c_void>()) };
        }
    }
}

fn ssid_text(s: &DOT11_SSID) -> Option<String> {
    let len = (s.uSSIDLength as usize).min(s.ucSSID.len());
    if len == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&s.ucSSID[..len]).into_owned())
}

/// Current channel number, `None` on any failure.
fn channel(handle: &Handle, guid: &GUID) -> Option<u32> {
    let mut size = 0u32;
    let mut data: *mut c_void = std::ptr::null_mut();
    // SAFETY: out-pointers are locals; on success `data` is WLAN-allocated and owned by `Mem`.
    let code = unsafe { WlanQueryInterface(handle.0, guid, wlan_intf_opcode_channel_number, None, &mut size, &mut data, None) };
    let mem = Mem(data.cast::<u32>());
    if code != ERROR_SUCCESS.0 || mem.0.is_null() || (size as usize) < std::mem::size_of::<u32>() {
        return None;
    }
    // SAFETY: the buffer holds at least a u32 (checked above).
    Some(unsafe { mem.0.read_unaligned() })
}

/// RSSI (dBm) and centre frequency (kHz) of the BSS we're associated with.
fn bss_details(handle: &Handle, guid: &GUID, ssid: &DOT11_SSID, bssid: &[u8; 6], secure: bool) -> Option<(i32, u32)> {
    let mut list: *mut WLAN_BSS_LIST = std::ptr::null_mut();
    // SAFETY: out-pointer is a local; on success the list is WLAN-allocated and owned by `Mem`.
    let code = unsafe { WlanGetNetworkBssList(handle.0, guid, Some(ssid), dot11_BSS_type_infrastructure, secure, None, &mut list) };
    let mem = Mem(list);
    if code != ERROR_SUCCESS.0 || mem.0.is_null() {
        return None;
    }
    // SAFETY: the list holds `dwNumberOfItems` contiguous entries starting at `wlanBssEntries`, valid until freed.
    let entries = unsafe { std::slice::from_raw_parts((*mem.0).wlanBssEntries.as_ptr(), (*mem.0).dwNumberOfItems as usize) };
    entries.iter().find(|e| e.dot11Bssid == *bssid).map(|e| (e.lRssi, e.ulChCenterFrequency))
}

const CONN_TTL: Duration = Duration::from_secs(10);
const BSS_TTL: Duration = Duration::from_secs(60);
const ERR_RETRY: Duration = Duration::from_secs(60);

struct Cached {
    link: Result<WifiLink, WifiNote>,
    /// Last current-connection query (also set for an `Err` result).
    conn_at: Instant,
    /// Last `WlanGetNetworkBssList` query.
    bss_at: Instant,
    /// (rssi_dbm, centre kHz) from that query.
    bss: Option<(i32, u32)>,
    /// BSSID the `bss` values belong to.
    bssid: Option<[u8; 6]>,
}

static WIFI_CACHE: Mutex<Option<HashMap<String, Cached>>> = Mutex::new(None);

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Reuse,
    Conn,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Last {
    Ok,
    Denied,
    Failed,
}

fn last_of(link: &Result<WifiLink, WifiNote>) -> Last {
    match link {
        Ok(_) => Last::Ok,
        Err(WifiNote::LocationDenied) => Last::Denied,
        Err(_) => Last::Failed,
    }
}

/// `cached`: `None` when there is no entry; `Some((last, conn_age, bss_age))`.
fn next_step(cached: Option<(Last, Duration, Duration)>) -> Step {
    match cached {
        None => Step::Full,
        Some((Last::Denied, conn_age, _)) => {
            if conn_age >= ERR_RETRY {
                Step::Full
            } else {
                Step::Reuse
            }
        }
        Some((Last::Failed, conn_age, _)) => {
            if conn_age >= CONN_TTL {
                Step::Full
            } else {
                Step::Reuse
            }
        }
        Some((Last::Ok, conn_age, bss_age)) => {
            if bss_age >= BSS_TTL {
                Step::Full
            } else if conn_age >= CONN_TTL {
                Step::Conn
            } else {
                Step::Reuse
            }
        }
    }
}

fn conn_attrs(handle: &Handle, guid: &GUID) -> Result<WLAN_CONNECTION_ATTRIBUTES, WifiNote> {
    let mut size = 0u32;
    let mut data: *mut c_void = std::ptr::null_mut();
    // SAFETY: out-pointers are locals; on success `data` is WLAN-allocated and owned by `Mem`.
    let code = unsafe { WlanQueryInterface(handle.0, guid, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) };
    let mem = Mem(data.cast::<WLAN_CONNECTION_ATTRIBUTES>());
    if code == ERROR_ACCESS_DENIED.0 {
        return Err(WifiNote::LocationDenied);
    }
    if code == ERROR_INVALID_STATE.0 {
        return Err(WifiNote::NotConnected);
    }
    if code != ERROR_SUCCESS.0 || mem.0.is_null() || (size as usize) < std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
        return Err(WifiNote::Unavailable);
    }
    // SAFETY: a successful query returns a WLAN_CONNECTION_ATTRIBUTES (size checked above).
    let attrs = unsafe { mem.0.read_unaligned() };
    if attrs.isState != wlan_interface_state_connected {
        return Err(WifiNote::NotConnected);
    }
    Ok(attrs)
}

fn build_link(attrs: &WLAN_CONNECTION_ATTRIBUTES, bss: Option<(i32, u32)>, channel: Option<u32>) -> WifiLink {
    let assoc = &attrs.wlanAssociationAttributes;
    let band = bss.and_then(|(_, khz)| band_from_khz(khz));
    let (generation, standard) = phy_labels(assoc.dot11PhyType.0, band);
    let mbps = |kbps: u32| (kbps != 0).then(|| f64::from(kbps) / 1000.0);
    WifiLink {
        ssid: ssid_text(&assoc.dot11Ssid),
        bssid: Some(format_bssid(&assoc.dot11Bssid)),
        signal_percent: Some(assoc.wlanSignalQuality.min(100)),
        rssi_dbm: bss.map(|(rssi, _)| rssi),
        generation: generation.map(str::to_owned),
        standard: standard.map(str::to_owned),
        channel,
        band: band.map(str::to_owned),
        rx_mbps: mbps(assoc.ulRxRate),
        tx_mbps: mbps(assoc.ulTxRate),
        security: auth_label(attrs.wlanSecurityAttributes.dot11AuthAlgorithm.0).map(str::to_owned),
    }
}

/// Fresh BSS query for already-fetched connection attributes, stored as a complete cache entry.
fn full_refresh(handle: &Handle, guid: &GUID, attrs: &WLAN_CONNECTION_ATTRIBUTES, now: Instant) -> Cached {
    let assoc = &attrs.wlanAssociationAttributes;
    let bss = bss_details(handle, guid, &assoc.dot11Ssid, &assoc.dot11Bssid, attrs.wlanSecurityAttributes.bSecurityEnabled.as_bool());
    Cached { link: Ok(build_link(attrs, bss, channel(handle, guid))), conn_at: now, bss_at: now, bss, bssid: Some(assoc.dot11Bssid) }
}

/// Per WLAN interface (keyed by its upper-case braced GUID) either the link or the reason there is none.
/// `Err` when the WLAN service can't be opened at all.
pub(crate) fn wifi_links() -> Result<HashMap<String, Result<WifiLink, WifiNote>>, WifiNote> {
    let mut negotiated = 0u32;
    let mut raw = HANDLE::default();
    // SAFETY: out-pointers are locals; the handle is closed by `Handle`.
    let code = unsafe { WlanOpenHandle(2, None, &mut negotiated, &mut raw) };
    if code != ERROR_SUCCESS.0 {
        return Err(WifiNote::Unavailable);
    }
    let handle = Handle(raw);
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    // SAFETY: out-pointer is a local; on success the list is WLAN-allocated and owned by `Mem`.
    let code = unsafe { WlanEnumInterfaces(handle.0, None, &mut list) };
    let mem = Mem(list);
    if code != ERROR_SUCCESS.0 || mem.0.is_null() {
        return Err(WifiNote::Unavailable);
    }
    // SAFETY: the list holds `dwNumberOfItems` contiguous entries starting at `InterfaceInfo`, valid until freed.
    let infos = unsafe { std::slice::from_raw_parts((*mem.0).InterfaceInfo.as_ptr(), (*mem.0).dwNumberOfItems as usize) };
    let mut guard = WIFI_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    let mut out = HashMap::new();
    for info in infos {
        let guid = &info.InterfaceGuid;
        let key = fmt_guid(guid);
        if info.isState != wlan_interface_state_connected {
            cache.remove(&key);
            out.insert(key, Err(WifiNote::NotConnected));
            continue;
        }
        let step = next_step(
            cache.get(&key).map(|c| (last_of(&c.link), now.saturating_duration_since(c.conn_at), now.saturating_duration_since(c.bss_at))),
        );
        let result = match step {
            Step::Reuse => cache.get(&key).map_or(Err(WifiNote::Unavailable), |c| c.link.clone()),
            Step::Conn => match conn_attrs(&handle, guid) {
                Err(note) => {
                    if let Some(c) = cache.get_mut(&key) {
                        c.link = Err(note);
                        c.conn_at = now;
                    }
                    Err(note)
                }
                Ok(attrs) => {
                    let new_bssid = attrs.wlanAssociationAttributes.dot11Bssid;
                    let prev = cache.get(&key).map(|c| (c.bssid, c.bss, c.bss_at));
                    let entry = match prev {
                        // Same access point: only the cheap fields are refreshed.
                        Some((bssid, bss, bss_at)) if bssid == Some(new_bssid) => {
                            Cached { link: Ok(build_link(&attrs, bss, channel(&handle, guid))), conn_at: now, bss_at, bss, bssid }
                        }
                        // Roamed: refresh the BSS details at once, reusing the attributes just fetched.
                        _ => full_refresh(&handle, guid, &attrs, now),
                    };
                    let link = entry.link.clone();
                    cache.insert(key.clone(), entry);
                    link
                }
            },
            Step::Full => {
                let entry = match conn_attrs(&handle, guid) {
                    Err(note) => Cached { link: Err(note), conn_at: now, bss_at: now, bss: None, bssid: None },
                    Ok(attrs) => full_refresh(&handle, guid, &attrs, now),
                };
                let link = entry.link.clone();
                cache.insert(key.clone(), entry);
                link
            }
        };
        out.insert(key, result);
    }
    cache.retain(|k, _| out.contains_key(k));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn next_step_rules() {
        assert_eq!(next_step(None), Step::Full);
        assert_eq!(next_step(Some((Last::Ok, s(0), s(0)))), Step::Reuse);
        assert_eq!(next_step(Some((Last::Ok, s(9), s(9)))), Step::Reuse);
        assert_eq!(next_step(Some((Last::Ok, s(10), s(10)))), Step::Conn);
        assert_eq!(next_step(Some((Last::Ok, s(10), s(60)))), Step::Full);
        assert_eq!(next_step(Some((Last::Ok, s(0), s(60)))), Step::Full);
        assert_eq!(next_step(Some((Last::Denied, s(59), s(59)))), Step::Reuse);
        assert_eq!(next_step(Some((Last::Denied, s(60), s(60)))), Step::Full);
        assert_eq!(next_step(Some((Last::Failed, s(9), s(9)))), Step::Reuse);
        assert_eq!(next_step(Some((Last::Failed, s(10), s(10)))), Step::Full);
    }
}
