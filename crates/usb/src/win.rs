//! Topology walk: host controllers -> root hubs -> ports -> devices (and downstream hubs).

use std::collections::HashSet;
use std::mem::{offset_of, size_of};
use std::panic::{AssertUnwindSafe, catch_unwind};

use core_types::{UsbCompanion, UsbController, UsbDevice, UsbDeviceDetails, UsbHub, UsbPort, UsbPortStatus, UsbTopology};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPKEY_Device_LocationInfo};
use windows::Win32::Devices::Usb::{
    GUID_DEVINTERFACE_USB_HOST_CONTROLLER, IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, IOCTL_USB_GET_HUB_INFORMATION_EX,
    IOCTL_USB_GET_NODE_CONNECTION_DRIVERKEY_NAME, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX,
    IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, IOCTL_USB_GET_NODE_CONNECTION_NAME, IOCTL_USB_GET_NODE_INFORMATION,
    IOCTL_USB_GET_PORT_CONNECTOR_PROPERTIES, IOCTL_USB_GET_ROOT_HUB_NAME, USB_DESCRIPTOR_REQUEST, USB_DESCRIPTOR_REQUEST_0,
    USB_DEVICE_DESCRIPTOR, USB_ENDPOINT_DESCRIPTOR, USB_HUB_DESCRIPTOR, USB_HUB_INFORMATION, USB_HUB_INFORMATION_EX,
    USB_NODE_CONNECTION_DRIVERKEY_NAME, USB_NODE_CONNECTION_INFORMATION_EX, USB_NODE_CONNECTION_INFORMATION_EX_V2,
    USB_NODE_CONNECTION_NAME, USB_NODE_INFORMATION, USB_NODE_INFORMATION_0, USB_PIPE_INFO, USB_PORT_CONNECTOR_PROPERTIES,
    USB_ROOT_HUB_NAME,
};
use windows::core::PCWSTR;

use crate::classify::{PciId, classify, parse_pci_id};
use crate::devnode::{self, DevIndex, DevInfoSet};
use crate::ioctl::{Dev, get_u8, get_u16, get_u32, put_u32};
use crate::model::{
    OpenPipe, assign_connector_ids, bcd_version, build_endpoints, ep0_packet_bytes, hid_interrupt_in_endpoints, max_power_ma, normalize_hub_id,
    parse_config_endpoints, poll_interval_us, speed_from, status_from, utf16_tail, valid_hub_id,
};

const MAX_HUBS: usize = 128;
const MAX_DEPTH: u32 = 7;
const MAX_CONTROLLERS: u32 = 64;
const MAX_PORTS: u32 = 255;
const EX_PIPES: usize = 30;

// Layouts come from the windows crate structs (usbioctl.h, packed(1)); replies are decoded by offset
// from byte buffers so no reference to a packed field is ever formed.
const EX_DESC: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, DeviceDescriptor);
const EX_VID: usize = EX_DESC + offset_of!(USB_DEVICE_DESCRIPTOR, idVendor);
const EX_PID: usize = EX_DESC + offset_of!(USB_DEVICE_DESCRIPTOR, idProduct);
const EX_BCD: usize = EX_DESC + offset_of!(USB_DEVICE_DESCRIPTOR, bcdUSB);
const EX_MAX_PACKET0: usize = EX_DESC + offset_of!(USB_DEVICE_DESCRIPTOR, bMaxPacketSize0);
const EX_NUM_CONFIGS: usize = EX_DESC + offset_of!(USB_DEVICE_DESCRIPTOR, bNumConfigurations);
const EX_CUR_CONFIG: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, CurrentConfigurationValue);
const EX_OPEN_PIPES: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, NumberOfOpenPipes);
const EX_PIPE_LIST: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, PipeList);
const PIPE_STRIDE: usize = size_of::<USB_PIPE_INFO>();
const PIPE_EP: usize = offset_of!(USB_PIPE_INFO, EndpointDescriptor);
const EP_ADDRESS: usize = offset_of!(USB_ENDPOINT_DESCRIPTOR, bEndpointAddress);
const EP_ATTRIBUTES: usize = offset_of!(USB_ENDPOINT_DESCRIPTOR, bmAttributes);
const EP_INTERVAL: usize = offset_of!(USB_ENDPOINT_DESCRIPTOR, bInterval);
const EP_MAX_PACKET: usize = offset_of!(USB_ENDPOINT_DESCRIPTOR, wMaxPacketSize);

const DR_INDEX: usize = offset_of!(USB_DESCRIPTOR_REQUEST, ConnectionIndex);
const DR_SETUP: usize = offset_of!(USB_DESCRIPTOR_REQUEST, SetupPacket);
const DR_REQUEST: usize = DR_SETUP + offset_of!(USB_DESCRIPTOR_REQUEST_0, bRequest);
const DR_BM_REQUEST: usize = DR_SETUP + offset_of!(USB_DESCRIPTOR_REQUEST_0, bmRequest);
const DR_VALUE: usize = DR_SETUP + offset_of!(USB_DESCRIPTOR_REQUEST_0, wValue);
const DR_W_INDEX: usize = DR_SETUP + offset_of!(USB_DESCRIPTOR_REQUEST_0, wIndex);
const DR_LENGTH: usize = DR_SETUP + offset_of!(USB_DESCRIPTOR_REQUEST_0, wLength);
const DR_DATA: usize = offset_of!(USB_DESCRIPTOR_REQUEST, Data);
/// Length of a configuration descriptor header (the part that carries bmAttributes and bMaxPower).
const CONFIG_HDR: usize = 9;

const EX_SPEED: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, Speed);
const EX_IS_HUB: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, DeviceIsHub);
const EX_STATUS: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, ConnectionStatus);
const EX_BUF: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX, PipeList) + EX_PIPES * size_of::<USB_PIPE_INFO>();

const V2_LEN: usize = size_of::<USB_NODE_CONNECTION_INFORMATION_EX_V2>();
const V2_LENGTH: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX_V2, Length);
const V2_PROTOCOLS: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX_V2, SupportedUsbProtocols);
const V2_FLAGS: usize = offset_of!(USB_NODE_CONNECTION_INFORMATION_EX_V2, Flags);

const CP_ACTUAL: usize = offset_of!(USB_PORT_CONNECTOR_PROPERTIES, ActualLength);
const CP_PROPS: usize = offset_of!(USB_PORT_CONNECTOR_PROPERTIES, UsbPortProperties);
const CP_COMPANION_PORT: usize = offset_of!(USB_PORT_CONNECTOR_PROPERTIES, CompanionPortNumber);
const CP_NAME: usize = offset_of!(USB_PORT_CONNECTOR_PROPERTIES, CompanionHubSymbolicLinkName);

const NODE_PORTS: usize = offset_of!(USB_NODE_INFORMATION, u)
    + offset_of!(USB_NODE_INFORMATION_0, HubInformation)
    + offset_of!(USB_HUB_INFORMATION, HubDescriptor)
    + offset_of!(USB_HUB_DESCRIPTOR, bNumberOfPorts);
const HUB_EX_PORTS: usize = offset_of!(USB_HUB_INFORMATION_EX, HighestPortNumber);

const ROOT_NAME_ACTUAL: usize = offset_of!(USB_ROOT_HUB_NAME, ActualLength);
const ROOT_NAME: usize = offset_of!(USB_ROOT_HUB_NAME, RootHubName);
const CONN_NAME_ACTUAL: usize = offset_of!(USB_NODE_CONNECTION_NAME, ActualLength);
const CONN_NAME: usize = offset_of!(USB_NODE_CONNECTION_NAME, NodeName);
const DRVKEY_ACTUAL: usize = offset_of!(USB_NODE_CONNECTION_DRIVERKEY_NAME, ActualLength);
const DRVKEY_NAME: usize = offset_of!(USB_NODE_CONNECTION_DRIVERKEY_NAME, DriverKeyName);

struct Walk<'a> {
    devs: &'a DevIndex,
    hubs: Vec<UsbHub>,
    visited: HashSet<String>,
    warnings: Vec<String>,
}

impl Walk<'_> {
    fn warn(&mut self, msg: &str) {
        if !self.warnings.iter().any(|w| w == msg) {
            self.warnings.push(msg.to_owned());
        }
    }

    /// Enumerates one hub and everything below it. `Ok` carries the hub id, which is then present in
    /// `self.hubs`; `Err` is a short user-readable reason.
    fn enumerate_hub(&mut self, name: &str, controller_id: &str, is_root: bool, depth: u32) -> Result<String, String> {
        let id = normalize_hub_id(name);
        if id.is_empty() {
            return Err("The hub reported an empty name.".to_owned());
        }
        if self.visited.contains(&id) {
            return Err("The hub was already enumerated.".to_owned());
        }
        if self.hubs.len() >= MAX_HUBS {
            self.warn("Too many USB hubs; some were not listed.");
            return Err("Hub limit reached.".to_owned());
        }
        let mut dev = Dev::open(&id).map_err(|c| format!("Could not open the USB hub (error {c})."))?;
        self.visited.insert(id.clone());
        let idx = self.hubs.len();
        self.hubs.push(UsbHub { id: id.clone(), controller_id: controller_id.to_owned(), is_root, ports: Vec::new() });

        let count = port_count(&mut dev);
        if count.is_none() {
            self.warn("Could not read the port count of some USB hubs.");
        }
        let mut ports = Vec::new();
        for number in 1..=count.unwrap_or(0) {
            ports.push(self.read_port(&mut dev, &id, number, depth, controller_id));
        }
        if let Some(h) = self.hubs.get_mut(idx) {
            h.ports = ports;
        }
        Ok(id)
    }

    fn read_port(&mut self, dev: &mut Dev, hub_id: &str, number: u32, depth: u32, controller_id: &str) -> UsbPort {
        let mut port = UsbPort {
            number,
            connector_id: format!("{hub_id}#{number}"),
            status: UsbPortStatus::Unknown,
            supports_usb2: true,
            supports_usb3: false,
            user_connectable: true,
            type_c: false,
            debug_capable: false,
            companion: None,
            device: None,
        };

        if let Ok(buf) = dev.query_var(IOCTL_USB_GET_PORT_CONNECTOR_PROPERTIES, Some(number), CP_ACTUAL, CP_NAME) {
            let flags = get_u32(&buf, CP_PROPS).unwrap_or(1);
            port.user_connectable = flags & 1 != 0;
            port.debug_capable = flags & 2 != 0;
            port.type_c = flags & 8 != 0;
            let companion_port = get_u16(&buf, CP_COMPANION_PORT).unwrap_or(0);
            if companion_port != 0 {
                let link = utf16_tail(&buf, CP_NAME).map(|l| normalize_hub_id(&l)).filter(|l| !l.is_empty());
                port.companion =
                    Some(UsbCompanion { hub_id: link.unwrap_or_else(|| hub_id.to_owned()), port: u32::from(companion_port) });
            }
        }

        let (mut at_super, mut at_super_plus) = (false, false);
        let mut v2 = vec![0u8; V2_LEN];
        put_u32(&mut v2, 0, number);
        put_u32(&mut v2, V2_LENGTH, V2_LEN as u32);
        put_u32(&mut v2, V2_PROTOCOLS, 0b100); // Usb300 requested, like usbview
        if dev.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, &mut v2).is_ok() {
            let protocols = get_u32(&v2, V2_PROTOCOLS).unwrap_or(0b10);
            let flags = get_u32(&v2, V2_FLAGS).unwrap_or(0);
            port.supports_usb2 = protocols & 0b11 != 0;
            port.supports_usb3 = protocols & 0b100 != 0;
            at_super = flags & 0b1 != 0;
            at_super_plus = flags & 0b100 != 0;
        }

        let mut ex = vec![0u8; EX_BUF];
        put_u32(&mut ex, 0, number);
        if dev.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, &mut ex).is_err() {
            self.warn("Could not read the state of some USB ports.");
            return port;
        }
        port.status = status_from(get_u32(&ex, EX_STATUS).unwrap_or(u32::MAX) as i32);
        if port.status == UsbPortStatus::NoDevice {
            return port;
        }
        let is_hub = get_u8(&ex, EX_IS_HUB).unwrap_or(0) != 0;
        let speed = speed_from(get_u8(&ex, EX_SPEED).unwrap_or(u8::MAX), at_super, at_super_plus);

        let driver_key = dev
            .query_var(IOCTL_USB_GET_NODE_CONNECTION_DRIVERKEY_NAME, Some(number), DRVKEY_ACTUAL, DRVKEY_NAME)
            .ok()
            .and_then(|b| utf16_tail(&b, DRVKEY_NAME));
        let info = driver_key.and_then(|k| self.devs.lookup(&k)).unwrap_or_default();

        let mut device = UsbDevice {
            name: info.name.unwrap_or_else(|| "Unknown USB device".to_owned()),
            manufacturer: info.manufacturer,
            vendor_id: get_u16(&ex, EX_VID).unwrap_or(0),
            product_id: get_u16(&ex, EX_PID).unwrap_or(0),
            speed,
            is_hub,
            hub_id: None,
            instance_id: info.instance_id,
            service: info.service,
            problem_code: info.problem_code,
            power_state: info.power_state,
            functions: info.functions,
        };

        if is_hub && depth < MAX_DEPTH {
            let child = dev
                .query_var(IOCTL_USB_GET_NODE_CONNECTION_NAME, Some(number), CONN_NAME_ACTUAL, CONN_NAME)
                .ok()
                .and_then(|b| utf16_tail(&b, CONN_NAME));
            match child {
                Some(name) => match self.enumerate_hub(&name, controller_id, false, depth + 1) {
                    Ok(id) => device.hub_id = Some(id),
                    Err(_) => self.warn("Some USB hubs could not be opened."),
                },
                None => self.warn("Some USB hubs could not be opened."),
            }
        }
        port.device = Some(device);
        port
    }
}

/// Port count of an open hub; prefers `HighestPortNumber` from the extended hub information.
fn port_count(dev: &mut Dev) -> Option<u32> {
    let mut ex = vec![0u8; size_of::<USB_HUB_INFORMATION_EX>()];
    if dev.ioctl(IOCTL_USB_GET_HUB_INFORMATION_EX, &mut ex).is_ok()
        && let Some(n) = get_u16(&ex, HUB_EX_PORTS).filter(|n| *n > 0)
    {
        return Some(u32::from(n).min(MAX_PORTS));
    }
    let mut node = vec![0u8; size_of::<USB_NODE_INFORMATION>()];
    dev.ioctl(IOCTL_USB_GET_NODE_INFORMATION, &mut node).ok()?;
    get_u8(&node, NODE_PORTS).map(u32::from)
}

struct RawController {
    id: String,
    name: String,
    location: Option<String>,
    path: String,
    pci: Option<PciId>,
    ancestors: Vec<PciId>,
}

/// Present host controllers via their device interfaces, sorted by instance id.
fn controllers() -> Result<Vec<RawController>, String> {
    let guid = GUID_DEVINTERFACE_USB_HOST_CONTROLLER;
    // SAFETY: `guid` is a live local; the returned handle is owned by `DevInfoSet`.
    let set = unsafe {
        SetupDiGetClassDevsW(Some(&raw const guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)
    }
    .map_err(|e| format!("SetupDiGetClassDevsW failed: {e}"))?;
    let set = DevInfoSet(set);
    let mut out = Vec::new();
    for index in 0..MAX_CONTROLLERS {
        let mut iface = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        // SAFETY: `iface.cbSize` is set; all pointers refer to live locals.
        if unsafe { SetupDiEnumDeviceInterfaces(set.0, None, &raw const guid, index, &mut iface) }.is_err() {
            break;
        }
        let mut required = 0u32;
        // SAFETY: size query without a buffer; failure with ERROR_INSUFFICIENT_BUFFER is expected.
        unsafe {
            let _ = SetupDiGetDeviceInterfaceDetailW(set.0, &raw const iface, None, 0, Some(&mut required), None);
        }
        if required == 0 || required > 64 * 1024 {
            continue;
        }
        // u64 elements keep the buffer 8-byte aligned for the detail structure.
        let mut buf = vec![0u64; (required as usize).div_ceil(8)];
        let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        // SAFETY: `buf` is at least `required` bytes and aligned; cbSize is the fixed header size the
        // API demands; `detail` is only written by the call.
        unsafe { (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 };
        let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        // SAFETY: `detail` points to `required` writable bytes; `data.cbSize` is set.
        let ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(set.0, &raw const iface, Some(detail), required, None, Some(&mut data))
        };
        if ok.is_err() {
            continue;
        }
        // SAFETY: `buf` owns `required` initialised bytes (zeroed, then written by the API).
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), (required as usize).min(buf.len() * 8)) };
        let Some(path) = utf16_tail(bytes, offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath)) else { continue };
        let instance = devnode::string_prop(set.0, &data, &DEVPKEY_Device_InstanceId);
        let (pci, ancestors) = match &instance {
            Some(i) => (
                parse_pci_id(i),
                devnode::ancestor_ids(data.DevInst).iter().map_while(|a| parse_pci_id(a)).collect(),
            ),
            None => (None, Vec::new()),
        };
        let id = instance.unwrap_or_else(|| path.clone());
        out.push(RawController {
            pci,
            ancestors,
            name: devnode::controller_name(set.0, &data),
            location: devnode::string_prop(set.0, &data, &DEVPKEY_Device_LocationInfo),
            id,
            path,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

fn root_hub_name(path: &str) -> Result<String, String> {
    let mut dev = Dev::open(path).map_err(|c| format!("Could not open the host controller (error {c})."))?;
    let buf = dev
        .query_var(IOCTL_USB_GET_ROOT_HUB_NAME, None, ROOT_NAME_ACTUAL, ROOT_NAME)
        .map_err(|c| format!("Could not read the root hub name (error {c})."))?;
    utf16_tail(&buf, ROOT_NAME).ok_or_else(|| "The root hub name was empty.".to_owned())
}

fn collect_inner() -> UsbTopology {
    let mut warnings: Vec<String> = Vec::new();
    let devs = DevIndex::build().unwrap_or_else(|_| {
        warnings.push("Device names are unavailable; USB devices are listed without names.".to_owned());
        DevIndex::empty()
    });
    let raw = controllers().unwrap_or_else(|_| {
        warnings.push("Could not enumerate USB host controllers.".to_owned());
        Vec::new()
    });
    let mut walk = Walk { devs: &devs, hubs: Vec::new(), visited: HashSet::new(), warnings };
    let mut controllers_out = Vec::new();
    for c in raw {
        let class = classify(c.pci, &c.ancestors);        let mut ctl = UsbController {
            id: c.id,
            name: c.name,
            location: c.location,
            root_hub_id: None,
            error: None,
            attachment: class.attachment,
            attachment_note: class.note,
            pci_id: c.pci.map(|p| format!("{:04X}:{:04X}", p.vendor, p.device)),
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            let name = root_hub_name(&c.path)?;
            walk.enumerate_hub(&name, &ctl.id, true, 0)
        }));
        match result {
            Ok(Ok(id)) => ctl.root_hub_id = Some(id),
            Ok(Err(e)) => ctl.error = Some(e),
            Err(_) => ctl.error = Some("Unexpected error while reading this controller.".to_owned()),
        }
        controllers_out.push(ctl);
    }
    assign_connector_ids(&mut walk.hubs);
    UsbTopology { controllers: controllers_out, hubs: walk.hubs, warnings: walk.warnings }
}

/// GET_DESCRIPTOR(CONFIGURATION, index) with wLength = `len`; returns the bytes actually returned
/// (>= 9, bDescriptorType == 2), else `None`.
fn config_descriptor(dev: &mut Dev, port: u32, index: u8, len: u16) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; DR_DATA + usize::from(len)];
    put_u32(&mut buf, DR_INDEX, port);
    if let Some(b) = buf.get_mut(DR_BM_REQUEST) {
        *b = 0x80; // device-to-host, standard, device
    }
    if let Some(b) = buf.get_mut(DR_REQUEST) {
        *b = 6; // GET_DESCRIPTOR
    }
    let value = (2u16 << 8) | u16::from(index);
    if let Some(d) = buf.get_mut(DR_VALUE..DR_VALUE + 2) {
        d.copy_from_slice(&value.to_le_bytes());
    }
    if let Some(d) = buf.get_mut(DR_W_INDEX..DR_W_INDEX + 2) {
        d.copy_from_slice(&0u16.to_le_bytes());
    }
    if let Some(d) = buf.get_mut(DR_LENGTH..DR_LENGTH + 2) {
        d.copy_from_slice(&len.to_le_bytes());
    }
    let returned = (dev.ioctl(IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION, &mut buf).ok()? as usize).min(buf.len());
    if returned < DR_DATA + CONFIG_HDR || get_u8(&buf, DR_DATA + 1)? != 2 {
        return None;
    }
    Some(buf[DR_DATA..returned].to_vec())
}

/// Reads the 9-byte header of configuration descriptor `index` of the device on `port`.
/// `None` on any failure or a reply that is not a configuration descriptor.
fn config_header(dev: &mut Dev, port: u32, index: u8) -> Option<[u8; CONFIG_HDR]> {
    config_descriptor(dev, port, index, CONFIG_HDR as u16)?.get(..CONFIG_HDR)?.try_into().ok()
}

fn device_details_inner(hub_id: &str, port: u32) -> Result<UsbDeviceDetails, String> {
    const NOT_A_PORT: &str = "Not a USB hub port.";
    if !valid_hub_id(hub_id) || !(1..=MAX_PORTS).contains(&port) {
        return Err(NOT_A_PORT.to_owned());
    }
    let mut dev = Dev::open(hub_id).map_err(|c| format!("Could not open the USB hub (error {c})."))?;

    let (mut at_super, mut at_super_plus, mut ss_capable, mut ssp_capable) = (false, false, false, false);
    let mut v2 = vec![0u8; V2_LEN];
    put_u32(&mut v2, 0, port);
    put_u32(&mut v2, V2_LENGTH, V2_LEN as u32);
    put_u32(&mut v2, V2_PROTOCOLS, 0b100);
    if dev.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, &mut v2).is_ok() {
        let flags = get_u32(&v2, V2_FLAGS).unwrap_or(0);
        at_super = flags & 0b1 != 0;
        ss_capable = flags & 0b10 != 0;
        at_super_plus = flags & 0b100 != 0;
        ssp_capable = flags & 0b1000 != 0;
    }

    let mut ex = vec![0u8; EX_BUF];
    put_u32(&mut ex, 0, port);
    if dev.ioctl(IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, &mut ex).is_err() {
        return Err("Could not read the USB port.".to_owned());
    }
    if status_from(get_u32(&ex, EX_STATUS).unwrap_or(u32::MAX) as i32) == UsbPortStatus::NoDevice {
        return Err("No device on this port.".to_owned());
    }
    let speed = speed_from(get_u8(&ex, EX_SPEED).unwrap_or(u8::MAX), at_super, at_super_plus);
    let num_configs = get_u8(&ex, EX_NUM_CONFIGS).unwrap_or(0);
    let current = get_u8(&ex, EX_CUR_CONFIG).unwrap_or(0);
    let open_pipes = (get_u32(&ex, EX_OPEN_PIPES).unwrap_or(0) as usize).min(EX_PIPES);

    // Config descriptor: pick the active one when several exist, else the first.
    let mut found: Option<([u8; CONFIG_HDR], u8)> = None;
    if current != 0 && num_configs > 1 {
        for index in 0..num_configs.min(8) {
            if let Some(h) = config_header(&mut dev, port, index)
                && h[5] == current
            {
                found = Some((h, index));
                break;
            }
        }
    }
    let found = found.or_else(|| config_header(&mut dev, port, 0).map(|h| (h, 0)));
    let header = found.map(|(h, _)| h);

    // The full descriptor tells which endpoints are HID and feeds the endpoint list.
    let full: Option<Vec<u8>> = found.and_then(|(h, index)| {
        let total = u16::from_le_bytes([h[2], h[3]]).max(CONFIG_HDR as u16);
        config_descriptor(&mut dev, port, index, total)
    });
    // Only HID interrupt-IN endpoints count for the poll rate.
    let hid = full.as_deref().map(hid_interrupt_in_endpoints).unwrap_or_default();
    let mut poll: Option<u32> = None;
    let mut open: Vec<OpenPipe> = Vec::new();
    for i in 0..open_pipes {
        let base = EX_PIPE_LIST + i * PIPE_STRIDE + PIPE_EP;
        let (Some(addr), Some(attrs), Some(interval)) =
            (get_u8(&ex, base + EP_ADDRESS), get_u8(&ex, base + EP_ATTRIBUTES), get_u8(&ex, base + EP_INTERVAL))
        else {
            continue;
        };
        if let Some(raw) = get_u16(&ex, base + EP_MAX_PACKET) {
            open.push(OpenPipe { address: addr, attributes: attrs, max_packet_raw: raw, b_interval: interval });
        }
        if attrs & 0x03 == 0x03
            && addr & 0x80 != 0
            && hid.contains(&addr)
            && let Some(us) = poll_interval_us(interval, speed)
        {
            poll = Some(poll.map_or(us, |p| p.min(us)));
        }
    }
    let (self_powered, max_power) = match header {
        Some(h) => (Some(h[7] & 0x40 != 0), Some(max_power_ma(h[8], at_super || at_super_plus))),
        None => (None, None),
    };

    Ok(UsbDeviceDetails {
        vendor_id: get_u16(&ex, EX_VID).unwrap_or(0),
        product_id: get_u16(&ex, EX_PID).unwrap_or(0),
        usb_version: get_u16(&ex, EX_BCD).and_then(bcd_version),
        max_power_ma: max_power,
        self_powered,
        superspeed_capable: ss_capable,
        superspeed_plus_capable: ssp_capable,
        poll_interval_us: poll,
        max_packet0: ep0_packet_bytes(get_u8(&ex, EX_MAX_PACKET0).unwrap_or(0), at_super || at_super_plus),
        endpoints: full.map(|f| build_endpoints(&parse_config_endpoints(&f), &open, speed)).unwrap_or_default(),
    })
}

pub(crate) fn device_details(hub_id: &str, port: u32) -> Result<UsbDeviceDetails, String> {
    catch_unwind(|| device_details_inner(hub_id, port))
        .unwrap_or_else(|_| Err("Unexpected error while reading the device.".to_owned()))
}

pub(crate) fn collect() -> UsbTopology {
    catch_unwind(collect_inner).unwrap_or_else(|_| UsbTopology {
        controllers: Vec::new(),
        hubs: Vec::new(),
        warnings: vec!["Reading the USB topology failed unexpectedly.".to_owned()],
    })
}
