//! Read-only USB topology: host controllers, hubs, every port (including empty ones), the device on
//! each, negotiated speed and USB2/USB3 companion pairing. Uses only requests the hub driver answers
//! from its own state, so suspended devices are never woken and no elevation is needed. The topology
//! walk never wakes devices; `device_details` sends one descriptor request to the device and is
//! user-triggered only.

mod classify;
mod devnode;
mod ioctl;
mod model;
mod watch;
mod win;

pub use watch::{Watcher, watch};

/// Snapshot of the whole USB topology. Infallible: partial failures become warnings or a
/// controller `error`.
#[must_use]
pub fn collect() -> core_types::UsbTopology {
    win::collect()
}

/// Reads extra details of the device on `port` of hub `hub_id` (a `UsbHub.id`). Sends one
/// GET_DESCRIPTOR(configuration) request to the device, which may briefly wake it, so call it only
/// on user demand, never from the topology poll. `Err` is a short user-readable reason.
///
/// # Errors
/// A short reason when the hub id or port is invalid, the hub cannot be opened, or no device is present.
pub fn device_details(hub_id: &str, port: u32) -> Result<core_types::UsbDeviceDetails, String> {
    win::device_details(hub_id, port)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use windows::Win32::Devices::Usb as u;

    use super::*;
    use crate::model::ctl_code;

    /// Every IOCTL used is provided by the windows crate; this pins the numbers against the
    /// usbioctl.h function codes (FILE_DEVICE_USB, METHOD_BUFFERED, FILE_ANY_ACCESS).
    #[test]
    fn ioctl_constants_match_usbioctl_h() {
        let usb = |f| ctl_code(0x22, f, 0, 0);
        assert_eq!(u::IOCTL_USB_GET_ROOT_HUB_NAME, usb(258));
        assert_eq!(u::IOCTL_USB_GET_NODE_INFORMATION, usb(258));
        assert_eq!(u::IOCTL_USB_GET_NODE_CONNECTION_NAME, usb(261));
        assert_eq!(u::IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, usb(260));
        assert_eq!(u::IOCTL_USB_GET_NODE_CONNECTION_DRIVERKEY_NAME, usb(264));
        assert_eq!(u::IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, usb(274));
        assert_eq!(u::IOCTL_USB_GET_HUB_INFORMATION_EX, usb(277));
        assert_eq!(u::IOCTL_USB_GET_PORT_CONNECTOR_PROPERTIES, usb(278));
        assert_eq!(u::IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, usb(279));
    }

    #[test]
    fn struct_layouts_match_usbioctl_h() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<u::USB_NODE_CONNECTION_INFORMATION_EX_V2>(), 16);
        assert_eq!(offset_of!(u::USB_NODE_CONNECTION_INFORMATION_EX, DeviceDescriptor), 4);
        assert_eq!(offset_of!(u::USB_NODE_CONNECTION_INFORMATION_EX, ConnectionStatus), 4 + 18 + 1 + 1 + 1 + 2 + 4);
        assert_eq!(offset_of!(u::USB_PORT_CONNECTOR_PROPERTIES, CompanionHubSymbolicLinkName), 16);
        assert_eq!(offset_of!(u::USB_NODE_CONNECTION_NAME, NodeName), 8);
        assert_eq!(offset_of!(u::USB_ROOT_HUB_NAME, RootHubName), 4);
        assert_eq!(offset_of!(u::USB_DESCRIPTOR_REQUEST, Data), 12);
        assert_eq!(offset_of!(u::USB_DEVICE_DESCRIPTOR, bcdUSB), 2);
    }

    /// Real-hardware probe: `cargo test -p usb real_device_details -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads this machine's USB devices"]
    fn real_device_details() {
        let t = collect();
        let mut with_power = 0;
        for hub in &t.hubs {
            assert!(crate::model::valid_hub_id(&hub.id), "hub id rejected: {}", hub.id);
            for p in &hub.ports {
                let Some(d) = &p.device else { continue };
                match device_details(&hub.id, p.number) {
                    Ok(x) => {
                        if x.max_power_ma.is_some() {
                            with_power += 1;
                        }
                        eprintln!(
                            "usb-probe: {:?} | hub={} port={} speed={:?} hub_dev={} ver={:?} max_ma={:?} self_powered={:?} ss={} ssp={} poll_us={:?} vidpid={:04X}:{:04X}",
                            d.name, if hub.is_root { "root" } else { "ext" }, p.number, d.speed, d.is_hub,
                            x.usb_version, x.max_power_ma, x.self_powered, x.superspeed_capable,
                            x.superspeed_plus_capable, x.poll_interval_us, x.vendor_id, x.product_id
                        );
                        assert_eq!((x.vendor_id, x.product_id), (d.vendor_id, d.product_id));
                        eprintln!(
                            "usb-probe-ep: {:04X}:{:04X} {:?} endpoints={} max_packet0={}",
                            x.vendor_id, x.product_id, d.name, x.endpoints.len(), x.max_packet0
                        );
                        for e in &x.endpoints {
                            eprintln!(
                                "usb-probe-ep:   if{} addr=0x{:02X} attr=0x{:02X} bytes={} b_interval={} interval_us={:?} open={} alt={:?} alts={:?}",
                                e.interface, e.address, e.attributes, e.packet_bytes, e.b_interval, e.interval_us, e.open,
                                e.alt_setting, e.alt_settings
                            );
                        }
                        assert!(x.endpoints.len() <= 64);
                    }
                    Err(e) => eprintln!("usb-probe: {:?} port={} ERR {e}", d.name, p.number),
                }
            }
        }
        assert!(with_power >= 1, "no device returned max_power_ma");
    }

    #[test]
    fn collect_does_not_panic() {
        let t = collect();
        let hub_ids: HashSet<&str> = t.hubs.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(hub_ids.len(), t.hubs.len(), "hub ids are unique");
        for hub in &t.hubs {
            for (i, p) in hub.ports.iter().enumerate() {
                assert_eq!(p.number as usize, i + 1, "ports numbered 1..=len");
                if let Some(d) = p.device.as_ref().and_then(|d| d.hub_id.as_deref()) {
                    assert!(hub_ids.contains(d), "device.hub_id resolves");
                }
            }
        }
        for c in &t.controllers {
            if let Some(r) = &c.root_hub_id {
                assert!(hub_ids.contains(r.as_str()), "controller.root_hub_id resolves");
            }
        }
        assert!(t.hubs.len() <= 128);

        let ports: usize = t.hubs.iter().map(|h| h.ports.len()).sum();
        let used = t.hubs.iter().flat_map(|h| &h.ports).filter(|p| p.device.is_some()).count();
        let pairs: HashSet<&str> = t
            .hubs
            .iter()
            .flat_map(|h| &h.ports)
            .filter(|p| p.companion.is_some())
            .map(|p| p.connector_id.as_str())
            .collect();
        eprintln!(
            "usb: controllers={} hubs={} ports={ports} in_use={used} merged_pairs={} warnings={:?} write_fallback={}",
            t.controllers.len(),
            t.hubs.len(),
            pairs.len(),
            t.warnings,
            crate::ioctl::WRITE_FALLBACK_USED.load(std::sync::atomic::Ordering::Relaxed),
        );
        for c in &t.controllers {
            if let Some(e) = &c.error {
                eprintln!("usb: controller {} error: {e}", c.name);
            }
            if c.attachment != core_types::UsbAttachment::Unknown {
                assert!(c.pci_id.is_some(), "classified controller has a pci id");
            }
        }
    }
}
