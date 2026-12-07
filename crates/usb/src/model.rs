//! Pure topology logic: no Win32 calls, so everything here is unit-testable.

use std::collections::BTreeMap;

use core_types::{UsbEndpoint, UsbHub, UsbPortStatus, UsbSpeed};

/// `CTL_CODE` from winioctl.h.
#[cfg(test)]
pub(crate) const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

/// Negotiated speed. The "operating at" flags come from `IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2`
/// and win over the raw `USB_DEVICE_SPEED` value, which tops out at SuperSpeed.
pub(crate) fn speed_from(raw_speed: u8, at_super_or_higher: bool, at_super_plus_or_higher: bool) -> UsbSpeed {
    if at_super_plus_or_higher {
        return UsbSpeed::SuperPlus;
    }
    if at_super_or_higher {
        return UsbSpeed::Super;
    }
    match raw_speed {
        0 => UsbSpeed::Low,
        1 => UsbSpeed::Full,
        2 => UsbSpeed::High,
        3 => UsbSpeed::Super,
        _ => UsbSpeed::Unknown,
    }
}

/// `USB_CONNECTION_STATUS` 0..=10; anything else is `Unknown`.
pub(crate) fn status_from(raw: i32) -> UsbPortStatus {
    match raw {
        0 => UsbPortStatus::NoDevice,
        1 => UsbPortStatus::Connected,
        2 => UsbPortStatus::FailedEnumeration,
        3 => UsbPortStatus::GeneralFailure,
        4 => UsbPortStatus::Overcurrent,
        5 => UsbPortStatus::NotEnoughPower,
        6 => UsbPortStatus::NotEnoughBandwidth,
        7 => UsbPortStatus::HubNestedTooDeeply,
        8 => UsbPortStatus::InLegacyHub,
        9 => UsbPortStatus::Enumerating,
        10 => UsbPortStatus::Reset,
        _ => UsbPortStatus::Unknown,
    }
}

/// Strips a `\??\`, `\\?\` or `\\.\` prefix and lowercases, so names from different IOCTLs compare equal.
pub(crate) fn normalize_hub_id(link: &str) -> String {
    let trimmed = link.trim();
    let stripped = ["\\??\\", "\\\\?\\", "\\\\.\\"].iter().find_map(|p| trimmed.strip_prefix(p)).unwrap_or(trimmed);
    stripped.to_lowercase()
}

const HUB_GUID_SUFFIX: &str = "#{f18a0e88-c30c-11d0-8815-00a0c906bed8}";

/// True only for an already-normalized USB hub interface path (what `UsbHub.id` holds). The details
/// command takes this path from the UI, so anything that is not a hub interface is refused.
pub(crate) fn valid_hub_id(id: &str) -> bool {
    id.len() <= 512
        && !id.is_empty()
        && normalize_hub_id(id) == id
        && id.ends_with(HUB_GUID_SUFFIX)
        && !id.contains(['\\', '/', '\0'])
}

/// bcdUSB as text: "2.0", "3.2", "2.0.1". `None` for 0.
pub(crate) fn bcd_version(bcd: u16) -> Option<String> {
    if bcd == 0 {
        return None;
    }
    let major = (bcd >> 12) * 10 + ((bcd >> 8) & 0xF);
    let minor = (bcd >> 4) & 0xF;
    let sub = bcd & 0xF;
    Some(if sub != 0 { format!("{major}.{minor}.{sub}") } else { format!("{major}.{minor}") })
}

/// Configuration `bMaxPower` in mA: units are 8 mA at SuperSpeed or faster, 2 mA otherwise.
pub(crate) fn max_power_ma(b_max_power: u8, superspeed: bool) -> u32 {
    u32::from(b_max_power) * if superspeed { 8 } else { 2 }
}

/// bMaxPacketSize0 in bytes: an exponent (2^n) at SuperSpeed or faster, a byte count otherwise.
pub(crate) fn ep0_packet_bytes(raw: u8, superspeed: bool) -> u16 {
    if superspeed { 1u16 << raw.min(15) } else { u16::from(raw) }
}

/// Largest power of two <= `n` (n >= 1).
fn pow2_floor(n: u32) -> u32 {
    1 << (31 - n.max(1).leading_zeros())
}

/// Polling period of an interrupt endpoint in microseconds from its declared bInterval. Low/full
/// speed: bInterval ms rounded down to a power of two (xHCI schedules in 2^n frames; 1..=128 ms;
/// 0 -> None). High/SuperSpeed(+): 2^(clamp(bInterval,1,16)-1) x 125 us (USB spec 9.6.6).
/// Unknown speed -> None. No Microsoft-table floors/caps.
pub(crate) fn poll_interval_us(b_interval: u8, speed: UsbSpeed) -> Option<u32> {
    match speed {
        UsbSpeed::Full | UsbSpeed::Low => (b_interval != 0).then(|| pow2_floor(u32::from(b_interval)) * 1000),
        UsbSpeed::High | UsbSpeed::Super | UsbSpeed::SuperPlus => Some(125u32 << (b_interval.clamp(1, 16) - 1)),
        UsbSpeed::Unknown => None,
    }
}

/// Endpoint addresses (bEndpointAddress, IN bit set) of interrupt-IN endpoints that belong to a HID
/// interface (bInterfaceClass 3) in a full configuration descriptor (all alt settings). Walks the
/// descriptors by bLength; stops at bLength < 2 or a descriptor that would run past the buffer.
pub(crate) fn hid_interrupt_in_endpoints(config: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in parse_config_endpoints(config) {
        if e.class == 3 && e.attributes & 0x03 == 0x03 && e.address & 0x80 != 0 && !out.contains(&e.address) {
            out.push(e.address);
        }
    }
    out
}

/// One endpoint descriptor of a configuration descriptor, tagged with its interface / alt setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DescEndpoint {
    pub interface: u8,
    pub alt: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub address: u8,
    pub attributes: u8,
    pub max_packet_raw: u16,
    pub b_interval: u8,
    pub ss_max_burst: Option<u8>,
    pub ss_bytes_per_interval: Option<u16>,
}

/// An open pipe as reported by the hub driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpenPipe {
    pub address: u8,
    pub attributes: u8,
    pub max_packet_raw: u16,
    pub b_interval: u8,
}

/// Every endpoint descriptor in a full configuration descriptor, tagged with its interface/alt.
/// Same bounds-safe walk as before: stops at bLength < 2 or a descriptor running past the buffer.
pub(crate) fn parse_config_endpoints(config: &[u8]) -> Vec<DescEndpoint> {
    let mut out: Vec<DescEndpoint> = Vec::new();
    // (number, alt, class, subclass, protocol)
    let mut cur: Option<(u8, u8, u8, u8, u8)> = None;
    let mut last_ep: Option<usize> = None;
    let mut i = 0usize;
    while let (Some(&len), Some(&kind)) = (config.get(i), config.get(i + 1)) {
        let len = usize::from(len);
        if len < 2 || i + len > config.len() {
            break;
        }
        let d = &config[i..i + len];
        let mut next_last = None;
        match kind {
            4 if len >= 9 => cur = Some((d[2], d[3], d[5], d[6], d[7])),
            5 if len >= 7 => {
                if let Some((interface, alt, class, subclass, protocol)) = cur {
                    out.push(DescEndpoint {
                        interface,
                        alt,
                        class,
                        subclass,
                        protocol,
                        address: d[2],
                        attributes: d[3],
                        max_packet_raw: u16::from_le_bytes([d[4], d[5]]),
                        b_interval: d[6],
                        ss_max_burst: None,
                        ss_bytes_per_interval: None,
                    });
                    next_last = Some(out.len() - 1);
                }
            }
            0x30 if len >= 6 => {
                if let Some(idx) = last_ep {
                    let e = &mut out[idx];
                    e.ss_max_burst = Some(d[2]);
                    if matches!(e.attributes & 3, 1 | 3) {
                        e.ss_bytes_per_interval = Some(u16::from_le_bytes([d[4], d[5]]));
                    }
                }
            }
            _ => {}
        }
        last_ep = next_last;
        i += len;
    }
    out
}

/// Isochronous period: 2^(clamp(bInterval,1,16)-1) frames (1 ms) at low/full, microframes (125 us) at
/// high/SuperSpeed(+). Unknown speed -> None.
pub(crate) fn iso_interval_us(b_interval: u8, speed: UsbSpeed) -> Option<u32> {
    let shift = b_interval.clamp(1, 16) - 1;
    match speed {
        UsbSpeed::Full | UsbSpeed::Low => Some(1000u32 << shift),
        UsbSpeed::High | UsbSpeed::Super | UsbSpeed::SuperPlus => Some(125u32 << shift),
        UsbSpeed::Unknown => None,
    }
}

/// Effective bytes per service interval: wMaxPacketSize & 0x7FF, x (1 + bits 11-12) only for High-speed
/// interrupt/isochronous; SuperSpeed periodic uses the companion wBytesPerInterval when present.
pub(crate) fn packet_bytes(ep_max_packet_raw: u16, attributes: u8, speed: UsbSpeed, ss_bytes_per_interval: Option<u16>) -> u16 {
    let base = u32::from(ep_max_packet_raw & 0x7FF);
    let periodic = matches!(attributes & 3, 1 | 3);
    let bytes = match speed {
        UsbSpeed::High if periodic => base * (1 + u32::from(((ep_max_packet_raw >> 11) & 3).min(2))),
        UsbSpeed::Super | UsbSpeed::SuperPlus if periodic => match ss_bytes_per_interval {
            Some(b) if b > 0 => u32::from(b),
            _ => base,
        },
        _ => base,
    };
    u16::try_from(bytes).unwrap_or(u16::MAX)
}

const MAX_ENDPOINTS: usize = 64;

/// Merges the endpoint descriptors of all alt settings into one row per (interface, address) and marks
/// the ones an open pipe uses. An alt setting is only reported when exactly one alt matches the pipe.
pub(crate) fn build_endpoints(desc: &[DescEndpoint], open: &[OpenPipe], speed: UsbSpeed) -> Vec<UsbEndpoint> {
    let mut groups: Vec<((u8, u8), Vec<&DescEndpoint>)> = Vec::new();
    for e in desc {
        let key = (e.interface, e.address);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(e),
            None => groups.push((key, vec![e])),
        }
    }
    let same = |e: &DescEndpoint, p: &OpenPipe| {
        e.attributes == p.attributes && e.max_packet_raw == p.max_packet_raw && e.b_interval == p.b_interval
    };
    let matches_of = |g: &[&DescEndpoint], addr: u8| -> Vec<usize> {
        open.iter()
            .find(|p| p.address == addr)
            .map(|p| g.iter().enumerate().filter(|(_, e)| same(e, p)).map(|(i, _)| i).collect())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for (gi, ((_, addr), g)) in groups.iter().enumerate() {
        let pipe = open.iter().find(|p| p.address == *addr);
        let matched = matches_of(g, *addr);
        let is_open = match pipe {
            None => false,
            Some(_) if !matched.is_empty() => true,
            Some(_) => {
                // No alt of this group matches: open only when no other group with this address matches
                // either, and this is the first group with that address.
                let others_match = groups.iter().any(|((_, a), og)| a == addr && !matches_of(og, *a).is_empty());
                !others_match && groups.iter().position(|((_, a), _)| a == addr) == Some(gi)
            }
        };
        let mut alts: Vec<u8> = g.iter().map(|e| e.alt).collect();
        alts.sort_unstable();
        alts.dedup();
        let eff = |e: &DescEndpoint| packet_bytes(e.max_packet_raw, e.attributes, speed, e.ss_bytes_per_interval);
        let pmin = g.iter().map(|e| eff(e)).min().unwrap_or(0);
        let pmax = g.iter().map(|e| eff(e)).max().unwrap_or(0);
        let mut matched_alts: Vec<u8> = matched.iter().map(|&i| g[i].alt).collect();
        matched_alts.sort_unstable();
        matched_alts.dedup();
        let alt_setting = if is_open && matched_alts.len() == 1 { Some(matched_alts[0]) } else { None };

        let first = g[0];
        let (attributes, max_packet_raw, b_interval, ss_burst, ss_bytes, shown_bytes) = if is_open && !matched.is_empty() {
            let e = g[matched[0]];
            (e.attributes, e.max_packet_raw, e.b_interval, e.ss_max_burst, e.ss_bytes_per_interval, eff(e))
        } else if is_open {
            let p = pipe.copied().unwrap_or(OpenPipe { address: *addr, attributes: 0, max_packet_raw: 0, b_interval: 0 });
            (p.attributes, p.max_packet_raw, p.b_interval, None, None, packet_bytes(p.max_packet_raw, p.attributes, speed, None))
        } else {
            let e = g.iter().copied().min_by_key(|e| e.alt).unwrap_or(first);
            (e.attributes, e.max_packet_raw, e.b_interval, e.ss_max_burst, e.ss_bytes_per_interval, eff(e))
        };
        let interval_us = match attributes & 3 {
            1 => iso_interval_us(b_interval, speed),
            3 => poll_interval_us(b_interval, speed),
            _ => None,
        };
        out.push(UsbEndpoint {
            interface: first.interface,
            class: first.class,
            subclass: first.subclass,
            protocol: first.protocol,
            address: *addr,
            attributes,
            max_packet_raw,
            packet_bytes: shown_bytes,
            b_interval,
            interval_us,
            open: is_open,
            alt_setting,
            alt_settings: alts,
            packet_bytes_min: pmin,
            packet_bytes_max: pmax,
            ss_max_burst: ss_burst,
            ss_bytes_per_interval: ss_bytes,
        });
        if out.len() >= MAX_ENDPOINTS {
            break;
        }
    }
    out
}

/// NUL-terminated UTF-16LE text starting at byte `offset`. Bounds-checked and alignment-agnostic;
/// a missing terminator takes the rest of the buffer, a trailing odd byte is ignored.
/// `None` when the offset is past the end or the text is empty.
pub(crate) fn utf16_tail(bytes: &[u8], offset: usize) -> Option<String> {
    let tail = bytes.get(offset..)?;
    let mut units = Vec::new();
    for pair in tail.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*pair);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

/// Gives a USB2 port and its USB3 companion the same `connector_id`: the smaller of the two default
/// ids `"{hub.id}#{number}"`, ordered by (hub id, port number). Companions that point at a missing
/// hub/port or at the port itself are ignored. Symmetric and independent of hub order.
pub(crate) fn assign_connector_ids(hubs: &mut [UsbHub]) {
    type Key = (String, u32);
    let mut exists: BTreeMap<Key, Vec<Key>> = BTreeMap::new();
    for hub in hubs.iter() {
        for port in &hub.ports {
            exists.insert((hub.id.clone(), port.number), Vec::new());
        }
    }
    let mut edges: Vec<(Key, Key)> = Vec::new();
    for hub in hubs.iter() {
        for port in &hub.ports {
            let Some(c) = &port.companion else { continue };
            let a = (hub.id.clone(), port.number);
            let b = (c.hub_id.clone(), c.port);
            if a != b && exists.contains_key(&b) {
                edges.push((a, b));
            }
        }
    }
    for (a, b) in edges {
        if let Some(v) = exists.get_mut(&a) {
            v.push(b.clone());
        }
        if let Some(v) = exists.get_mut(&b) {
            v.push(a);
        }
    }
    for hub in hubs.iter_mut() {
        for port in &mut hub.ports {
            let me = (hub.id.clone(), port.number);
            let best = exists.get(&me).and_then(|n| n.iter().min()).map_or(me.clone(), |m| m.min(&me).clone());
            port.connector_id = format!("{}#{}", best.0, best.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{UsbCompanion, UsbPort};

    #[test]
    fn hub_id_validation() {
        let root = "usb#root_hub30#4&1a2b3c4d&0&0#{f18a0e88-c30c-11d0-8815-00a0c906bed8}";
        let ext = "usb#vid_0bda&pid_5411#5&2d3c1e&0&2#{f18a0e88-c30c-11d0-8815-00a0c906bed8}";
        assert!(valid_hub_id(root));
        assert!(valid_hub_id(ext));
        assert!(!valid_hub_id("c:\\x"));
        assert!(!valid_hub_id("\\\\.\\physicaldrive0"));
        assert!(!valid_hub_id("usb#root_hub30#4&1a2b3c4d&0&0#{3abf6f2d-71c4-462a-8a92-1e6861e6af27}"));
        assert!(!valid_hub_id(&root.to_uppercase()));
        assert!(!valid_hub_id(&format!("\\\\.\\{root}")));
        assert!(!valid_hub_id(&format!("a/{root}")));
        assert!(!valid_hub_id(&format!("a\0{root}")));
        assert!(!valid_hub_id(&format!("{}{root}", "a".repeat(512))));
        assert!(!valid_hub_id(""));
    }

    #[test]
    fn bcd_versions() {
        assert_eq!(bcd_version(0x0110).as_deref(), Some("1.1"));
        assert_eq!(bcd_version(0x0200).as_deref(), Some("2.0"));
        assert_eq!(bcd_version(0x0201).as_deref(), Some("2.0.1"));
        assert_eq!(bcd_version(0x0210).as_deref(), Some("2.1"));
        assert_eq!(bcd_version(0x0300).as_deref(), Some("3.0"));
        assert_eq!(bcd_version(0x0320).as_deref(), Some("3.2"));
        assert_eq!(bcd_version(0), None);
    }

    #[test]
    fn ep0_packet_decoding() {
        assert_eq!(ep0_packet_bytes(9, true), 512);
        assert_eq!(ep0_packet_bytes(64, false), 64);
        assert_eq!(ep0_packet_bytes(8, false), 8);
        assert_eq!(ep0_packet_bytes(255, true), 32768);
    }

    #[test]
    fn max_power_units() {
        assert_eq!(max_power_ma(250, false), 500);
        assert_eq!(max_power_ma(112, true), 896);
        assert_eq!(max_power_ma(0, false), 0);
        assert_eq!(max_power_ma(0, true), 0);
    }

    #[test]
    fn poll_intervals() {
        for s in [UsbSpeed::Full, UsbSpeed::Low] {
            assert_eq!(poll_interval_us(1, s), Some(1000));
            assert_eq!(poll_interval_us(3, s), Some(2000));
            assert_eq!(poll_interval_us(10, s), Some(8000));
            assert_eq!(poll_interval_us(16, s), Some(16000));
            assert_eq!(poll_interval_us(255, s), Some(128000));
            assert_eq!(poll_interval_us(0, s), None);
        }
        assert_eq!(poll_interval_us(1, UsbSpeed::High), Some(125));
        assert_eq!(poll_interval_us(0, UsbSpeed::High), Some(125));
        assert_eq!(poll_interval_us(4, UsbSpeed::High), Some(1000));
        assert_eq!(poll_interval_us(8, UsbSpeed::High), Some(16000));
        assert_eq!(poll_interval_us(12, UsbSpeed::High), Some(256000));
        assert_eq!(poll_interval_us(16, UsbSpeed::High), Some(4096000));
        assert_eq!(poll_interval_us(255, UsbSpeed::High), Some(4096000));
        assert_eq!(poll_interval_us(1, UsbSpeed::Super), Some(125));
        assert_eq!(poll_interval_us(255, UsbSpeed::SuperPlus), Some(125 << 15));
        assert_eq!(poll_interval_us(5, UsbSpeed::Unknown), None);
    }

    fn iface(class: u8) -> Vec<u8> {
        vec![9, 4, 0, 0, 1, class, 0, 0, 0]
    }

    fn ep(addr: u8, attrs: u8) -> Vec<u8> {
        vec![7, 5, addr, attrs, 8, 0, 4]
    }

    #[test]
    fn hid_endpoints() {
        let mut cfg = vec![9, 2, 0, 0, 3, 1, 0, 0x80, 50];
        for part in [
            iface(3),
            ep(0x81, 0x03),
            ep(0x02, 0x03),
            iface(1),
            ep(0x83, 0x03),
            iface(3),
            ep(0x84, 0x02),
            ep(0x85, 0x03),
            ep(0x85, 0x03),
        ] {
            cfg.extend(part);
        }
        assert_eq!(hid_interrupt_in_endpoints(&cfg), vec![0x81, 0x85]);

        // Truncated: last endpoint cut short, earlier hit kept.
        let cut = &cfg[..cfg.len() - 3];
        assert_eq!(hid_interrupt_in_endpoints(cut), vec![0x81, 0x85]);
        let cut = &cfg[..cfg.len() - 7 - 7 - 1];
        assert_eq!(hid_interrupt_in_endpoints(cut), vec![0x81]);

        // bLength 0 stops the walk.
        let mut zero = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 50, 0, 4, 0, 0];
        zero.extend(iface(3));
        zero.extend(ep(0x81, 0x03));
        assert!(hid_interrupt_in_endpoints(&zero).is_empty());

        assert!(hid_interrupt_in_endpoints(&[]).is_empty());
    }

    fn iface_alt(num: u8, alt: u8, class: u8, sub: u8, proto: u8) -> Vec<u8> {
        vec![9, 4, num, alt, 1, class, sub, proto, 0]
    }

    fn ep_full(addr: u8, attrs: u8, raw: u16, interval: u8) -> Vec<u8> {
        let r = raw.to_le_bytes();
        vec![7, 5, addr, attrs, r[0], r[1], interval]
    }

    fn config(parts: Vec<Vec<u8>>) -> Vec<u8> {
        let mut cfg = vec![9, 2, 0, 0, 5, 1, 0, 0x80, 50];
        for p in parts {
            cfg.extend(p);
        }
        cfg
    }

    fn arctis() -> Vec<DescEndpoint> {
        parse_config_endpoints(&config(vec![
            iface_alt(0, 0, 1, 1, 0),
            ep_full(0x81, 0x03, 4, 8),
            iface_alt(1, 0, 1, 2, 0),
            iface_alt(1, 1, 1, 2, 0),
            ep_full(0x82, 0x05, 96, 1),
            iface_alt(2, 0, 1, 2, 0),
            iface_alt(2, 1, 1, 2, 0),
            ep_full(0x02, 0x05, 288, 1),
            iface_alt(2, 2, 1, 2, 0),
            ep_full(0x02, 0x05, 192, 1),
            iface_alt(2, 3, 1, 2, 0),
            ep_full(0x02, 0x05, 576, 1),
            iface_alt(2, 4, 1, 2, 0),
            ep_full(0x02, 0x05, 384, 1),
            iface_alt(3, 0, 3, 0, 0),
            ep_full(0x83, 0x03, 4, 16),
            iface_alt(4, 0, 3, 0, 0),
            ep_full(0x84, 0x03, 4, 16),
        ]))
    }

    fn pipe(address: u8, attributes: u8, max_packet_raw: u16, b_interval: u8) -> OpenPipe {
        OpenPipe { address, attributes, max_packet_raw, b_interval }
    }

    #[test]
    fn parse_endpoints_tags_interface_alt_and_companion() {
        let mut cfg = config(vec![
            ep_full(0x7F, 0x03, 8, 1), // before any interface: ignored
            iface_alt(1, 0, 3, 1, 2),
            ep_full(0x81, 0x03, 8, 4),
            vec![6, 0x30, 2, 0, 8, 0], // SS companion: burst 2, 8 bytes/interval
            iface_alt(2, 1, 1, 2, 0),
            ep_full(0x02, 0x05, 0x1400, 3),
            vec![6, 0x30, 1, 0, 0, 6],
            ep_full(0x03, 0x02, 1024, 0),
            vec![6, 0x30, 4, 0, 9, 9], // bulk: burst only
        ]);
        let eps = parse_config_endpoints(&cfg);
        assert_eq!(eps.len(), 3);
        assert_eq!((eps[0].interface, eps[0].alt, eps[0].class, eps[0].subclass, eps[0].protocol), (1, 0, 3, 1, 2));
        assert_eq!((eps[0].ss_max_burst, eps[0].ss_bytes_per_interval), (Some(2), Some(8)));
        assert_eq!((eps[1].interface, eps[1].alt, eps[1].address, eps[1].max_packet_raw), (2, 1, 0x02, 0x1400));
        assert_eq!((eps[1].ss_max_burst, eps[1].ss_bytes_per_interval), (Some(1), Some(0x600)));
        assert_eq!((eps[2].ss_max_burst, eps[2].ss_bytes_per_interval), (Some(4), None));
        // Truncated and garbage input never panics.
        for n in 0..cfg.len() {
            let _ = parse_config_endpoints(&cfg[..n]);
        }
        cfg.push(1);
        let _ = parse_config_endpoints(&cfg);
        assert!(parse_config_endpoints(&[]).is_empty());
    }

    #[test]
    fn iso_intervals() {
        assert_eq!(iso_interval_us(1, UsbSpeed::Full), Some(1000));
        assert_eq!(iso_interval_us(4, UsbSpeed::Full), Some(8000));
        assert_eq!(iso_interval_us(1, UsbSpeed::High), Some(125));
        assert_eq!(iso_interval_us(4, UsbSpeed::High), Some(1000));
        assert_eq!(iso_interval_us(0, UsbSpeed::High), Some(125));
        assert_eq!(iso_interval_us(1, UsbSpeed::Unknown), None);
    }

    #[test]
    fn packet_bytes_rules() {
        assert_eq!(packet_bytes(0x1400 | 1024, 0x05, UsbSpeed::High, None), 3072);
        assert_eq!(packet_bytes(0x1800 | 1024, 0x05, UsbSpeed::High, None), 3072); // reserved 3 clamps to 2
        assert_eq!(packet_bytes(0x0800 | 512, 0x02, UsbSpeed::High, None), 512); // bulk: no multiplier
        assert_eq!(packet_bytes(0x1400, 0x05, UsbSpeed::Full, None), 1024);
        assert_eq!(packet_bytes(1024, 0x05, UsbSpeed::Super, Some(3072)), 3072);
        assert_eq!(packet_bytes(1024, 0x05, UsbSpeed::Super, Some(0)), 1024);
        assert_eq!(packet_bytes(512, 0x02, UsbSpeed::Super, Some(3072)), 512);
    }

    #[test]
    fn arctis_like_endpoints() {
        let desc = arctis();
        let open = [pipe(0x81, 0x03, 4, 8), pipe(0x83, 0x03, 4, 16), pipe(0x84, 0x03, 4, 16), pipe(0x02, 0x05, 288, 1)];
        let eps = build_endpoints(&desc, &open, UsbSpeed::Full);
        let addrs: Vec<u8> = eps.iter().map(|e| e.address).collect();
        assert_eq!(addrs, vec![0x81, 0x82, 0x02, 0x83, 0x84]);
        let e02 = &eps[2];
        assert!(e02.open);
        assert_eq!(e02.alt_setting, Some(1));
        assert_eq!(e02.alt_settings, vec![1, 2, 3, 4]);
        assert_eq!((e02.packet_bytes_min, e02.packet_bytes_max, e02.packet_bytes), (192, 576, 288));
        assert_eq!(e02.interval_us, Some(1000));
        let e82 = &eps[1];
        assert!(!e82.open);
        assert_eq!((e82.alt_setting, e82.packet_bytes), (None, 96));
        assert_eq!(e82.alt_settings, vec![1]);
        assert_eq!(eps[0].interval_us, Some(8000));
        assert_eq!(eps[3].interval_us, Some(16000));
        assert_eq!((eps[3].class, eps[3].interface), (3, 3));
        assert!(eps[0].open && eps[3].open && eps[4].open);
        // Nothing open: all idle, shown values from the lowest alt (0x02 -> alt 1 = 288).
        let idle = build_endpoints(&desc, &[], UsbSpeed::Full);
        assert!(idle.iter().all(|e| !e.open && e.alt_setting.is_none()));
        assert_eq!(idle[2].packet_bytes, 288);
    }

    #[test]
    fn high_speed_multiplier_row() {
        let desc = parse_config_endpoints(&config(vec![iface_alt(0, 0, 1, 2, 0), ep_full(0x81, 0x05, 0x1400, 4)]));
        let eps = build_endpoints(&desc, &[], UsbSpeed::High);
        assert_eq!((eps[0].packet_bytes, eps[0].max_packet_raw, eps[0].interval_us), (3072, 0x1400, Some(1000)));
    }

    #[test]
    fn unmatched_open_pipe_uses_pipe_values() {
        let desc = parse_config_endpoints(&config(vec![iface_alt(0, 0, 1, 2, 0), ep_full(0x81, 0x05, 96, 1)]));
        let eps = build_endpoints(&desc, &[pipe(0x81, 0x05, 200, 2), pipe(0x55, 0x02, 64, 0)], UsbSpeed::Full);
        assert_eq!(eps.len(), 1, "pipe in no group is not invented");
        assert!(eps[0].open);
        assert_eq!((eps[0].alt_setting, eps[0].packet_bytes, eps[0].b_interval, eps[0].interval_us), (None, 200, 2, Some(2000)));
        assert_eq!(eps[0].alt_settings, vec![0]);
    }

    #[test]
    fn ambiguous_alts_stay_unset() {
        let desc = parse_config_endpoints(&config(vec![
            iface_alt(1, 1, 1, 2, 0),
            ep_full(0x01, 0x05, 192, 1),
            iface_alt(1, 2, 1, 2, 0),
            ep_full(0x01, 0x05, 192, 1),
        ]));
        let eps = build_endpoints(&desc, &[pipe(0x01, 0x05, 192, 1)], UsbSpeed::Full);
        assert_eq!(eps.len(), 1);
        assert!(eps[0].open);
        assert_eq!(eps[0].alt_setting, None);
        assert_eq!(eps[0].alt_settings, vec![1, 2]);
    }

    #[test]
    fn same_address_in_two_interfaces() {
        let desc = parse_config_endpoints(&config(vec![
            iface_alt(0, 0, 3, 0, 0),
            ep_full(0x81, 0x03, 8, 4),
            iface_alt(1, 0, 3, 0, 0),
            ep_full(0x81, 0x03, 16, 4),
        ]));
        let eps = build_endpoints(&desc, &[pipe(0x81, 0x03, 16, 4)], UsbSpeed::Full);
        assert_eq!((eps[0].open, eps[1].open), (false, true));
        let eps = build_endpoints(&desc, &[pipe(0x81, 0x03, 32, 4)], UsbSpeed::Full);
        assert_eq!((eps[0].open, eps[1].open), (true, false));
    }

    #[test]
    fn endpoints_capped_at_64() {
        let mut parts = vec![iface_alt(0, 0, 255, 0, 0)];
        for i in 0..100u8 {
            parts.push(vec![9, 4, i, 0, 1, 255, 0, 0, 0]);
            parts.push(ep_full(0x01, 0x02, 64, 0));
        }
        let eps = build_endpoints(&parse_config_endpoints(&config(parts)), &[], UsbSpeed::High);
        assert_eq!(eps.len(), 64);
    }

    fn port(n: u32, companion: Option<(&str, u32)>) -> UsbPort {
        UsbPort {
            number: n,
            connector_id: String::new(),
            status: UsbPortStatus::NoDevice,
            supports_usb2: true,
            supports_usb3: false,
            user_connectable: true,
            type_c: false,
            debug_capable: false,
            companion: companion.map(|(h, p)| UsbCompanion { hub_id: h.to_owned(), port: p }),
            device: None,
        }
    }

    fn hub(id: &str, ports: Vec<UsbPort>) -> UsbHub {
        UsbHub { id: id.to_owned(), controller_id: "c".to_owned(), is_root: true, ports }
    }

    fn ids(h: &[UsbHub]) -> Vec<Vec<String>> {
        h.iter().map(|h| h.ports.iter().map(|p| p.connector_id.clone()).collect()).collect()
    }

    #[test]
    fn status_from_covers_all_values() {
        use UsbPortStatus::*;
        let expected = [
            NoDevice, Connected, FailedEnumeration, GeneralFailure, Overcurrent, NotEnoughPower, NotEnoughBandwidth,
            HubNestedTooDeeply, InLegacyHub, Enumerating, Reset,
        ];
        for (i, e) in expected.iter().enumerate() {
            assert_eq!(status_from(i as i32), *e);
        }
        assert_eq!(status_from(11), Unknown);
        assert_eq!(status_from(-1), Unknown);
        assert_eq!(status_from(i32::MAX), Unknown);
    }

    #[test]
    fn speed_from_table() {
        assert_eq!(speed_from(0, false, false), UsbSpeed::Low);
        assert_eq!(speed_from(1, false, false), UsbSpeed::Full);
        assert_eq!(speed_from(2, false, false), UsbSpeed::High);
        assert_eq!(speed_from(3, false, false), UsbSpeed::Super);
        assert_eq!(speed_from(4, false, false), UsbSpeed::Unknown);
        assert_eq!(speed_from(2, true, false), UsbSpeed::Super);
        assert_eq!(speed_from(2, false, true), UsbSpeed::SuperPlus);
        assert_eq!(speed_from(0, true, true), UsbSpeed::SuperPlus);
    }

    #[test]
    fn ctl_code_pins() {
        assert_eq!(ctl_code(0x22, 258, 0, 0), 2_229_256);
        assert_eq!(ctl_code(0x22, 278, 0, 0), 2_229_336);
        assert_eq!(ctl_code(0x22, 0, 0, 0), 0x22_0000);
        assert_eq!(ctl_code(0x22, 1, 2, 3), 0x22_c006);
    }

    #[test]
    fn normalize_strips_prefixes_and_lowercases() {
        assert_eq!(normalize_hub_id(r"\??\USB#ROOT_HUB30#4&1"), "usb#root_hub30#4&1");
        assert_eq!(normalize_hub_id(r"\\?\USB#Root_Hub20#X"), "usb#root_hub20#x");
        assert_eq!(normalize_hub_id(r"\\.\USB#HUB"), "usb#hub");
        assert_eq!(normalize_hub_id("USB#HUB"), "usb#hub");
        assert_eq!(normalize_hub_id(""), "");
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn utf16_tail_cases() {
        let mut b = vec![9, 9, 9, 9];
        b.extend(utf16("Hub"));
        b.extend([0, 0]);
        b.extend(utf16("junk"));
        assert_eq!(utf16_tail(&b, 4).as_deref(), Some("Hub"));
        // Offset past the end, at the end, and empty text.
        assert_eq!(utf16_tail(&b, b.len() + 1), None);
        assert_eq!(utf16_tail(&b, b.len()), None);
        assert_eq!(utf16_tail(&[0, 0, 1, 1], 0), None);
        // Odd length: trailing byte ignored.
        let mut odd = utf16("ab");
        odd.push(0x41);
        assert_eq!(utf16_tail(&odd, 0).as_deref(), Some("ab"));
        // No terminator: rest of buffer.
        assert_eq!(utf16_tail(&utf16("xyz"), 0).as_deref(), Some("xyz"));
        // Odd (unaligned) offset in a shifted buffer.
        let mut shifted = vec![0xFF];
        shifted.extend(utf16("ok"));
        assert_eq!(utf16_tail(&shifted, 1).as_deref(), Some("ok"));
        assert_eq!(utf16_tail(&[], 0), None);
    }

    #[test]
    fn connector_same_hub_pair() {
        let mut hubs = vec![hub("h", vec![port(1, Some(("h", 2))), port(2, Some(("h", 1))), port(3, None)])];
        assign_connector_ids(&mut hubs);
        assert_eq!(ids(&hubs), vec![vec!["h#1", "h#1", "h#3"]]);
    }

    #[test]
    fn connector_cross_hub_pair_and_order_independent() {
        let a = hub("usb#a", vec![port(1, Some(("usb#b", 7)))]);
        let b = hub("usb#b", vec![port(7, Some(("usb#a", 1)))]);
        let mut fwd = vec![a.clone(), b.clone()];
        let mut rev = vec![b, a];
        assign_connector_ids(&mut fwd);
        assign_connector_ids(&mut rev);
        assert_eq!(ids(&fwd), vec![vec!["usb#a#1"], vec!["usb#a#1"]]);
        assert_eq!(ids(&rev), vec![vec!["usb#a#1"], vec!["usb#a#1"]]);
    }

    #[test]
    fn connector_one_sided_is_symmetric() {
        let mut hubs = vec![hub("a", vec![port(1, None)]), hub("b", vec![port(1, Some(("a", 1)))])];
        assign_connector_ids(&mut hubs);
        assert_eq!(ids(&hubs), vec![vec!["a#1"], vec!["a#1"]]);
    }

    #[test]
    fn connector_numeric_port_order() {
        let mut hubs = vec![hub("h", vec![port(10, Some(("h", 9))), port(9, None)])];
        assign_connector_ids(&mut hubs);
        assert_eq!(ids(&hubs), vec![vec!["h#9", "h#9"]]);
    }

    #[test]
    fn connector_dangling_and_self_keep_default() {
        let mut hubs = vec![hub("h", vec![port(1, Some(("missing", 1))), port(2, Some(("h", 99))), port(3, Some(("h", 3)))])];
        assign_connector_ids(&mut hubs);
        assert_eq!(ids(&hubs), vec![vec!["h#1", "h#2", "h#3"]]);
    }
}
