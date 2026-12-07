use serde::{Deserialize, Serialize};
use specta::Type;

/// USB host controllers and every hub/port below them. Read-only snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbTopology {
    pub controllers: Vec<UsbController>,
    /// Flat: root hubs and external hubs.
    pub hubs: Vec<UsbHub>,
    /// User-readable, de-duplicated notes about partial failures.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbController {
    /// Device instance id.
    pub id: String,
    pub name: String,
    pub location: Option<String>,
    /// `UsbHub.id` of the root hub; `None` if it could not be opened.
    pub root_hub_id: Option<String>,
    /// Why the root hub is missing.
    pub error: Option<String>,
    /// How the controller is wired; `Unknown` unless its PCI id is in the verified tables.
    pub attachment: UsbAttachment,
    /// Short basis for `attachment`, e.g. "AMD 600 Series chipset".
    pub attachment_note: Option<String>,
    /// "1022:43F7" (uppercase hex) when the controller is a PCI device.
    pub pci_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum UsbAttachment {
    Cpu,
    Chipset,
    AddOn,
    Virtual,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbHub {
    /// Normalised hub symbolic link name.
    pub id: String,
    pub controller_id: String,
    pub is_root: bool,
    /// Ordered by number, every port present.
    pub ports: Vec<UsbPort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbPort {
    pub number: u32,
    /// Same value on a USB2 port and its USB3 companion.
    pub connector_id: String,
    pub status: UsbPortStatus,
    pub supports_usb2: bool,
    pub supports_usb3: bool,
    pub user_connectable: bool,
    pub type_c: bool,
    pub debug_capable: bool,
    pub companion: Option<UsbCompanion>,
    pub device: Option<UsbDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbCompanion {
    pub hub_id: String,
    pub port: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum UsbPortStatus {
    NoDevice,
    Connected,
    FailedEnumeration,
    GeneralFailure,
    Overcurrent,
    NotEnoughPower,
    NotEnoughBandwidth,
    HubNestedTooDeeply,
    InLegacyHub,
    Enumerating,
    Reset,
    Unknown,
}

/// 20 Gbps links are indistinguishable from `SuperPlus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum UsbSpeed {
    Low,
    Full,
    High,
    Super,
    SuperPlus,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum UsbPowerState {
    D0,
    D1,
    D2,
    D3,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbDevice {
    pub name: String,
    pub manufacturer: Option<String>,
    pub vendor_id: u16,
    pub product_id: u16,
    pub speed: UsbSpeed,
    pub is_hub: bool,
    /// `UsbHub.id` of the downstream hub when `is_hub` and it could be opened.
    pub hub_id: Option<String>,
    pub instance_id: Option<String>,
    /// Driver service, e.g. `USBSTOR`.
    pub service: Option<String>,
    /// Some only when the devnode has a problem.
    pub problem_code: Option<u32>,
    pub power_state: Option<UsbPowerState>,
    /// Names of direct child devnodes (max 16).
    pub functions: Vec<String>,
}

/// Extra facts about one attached device, read on demand (not part of the topology poll).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbDeviceDetails {
    /// From the device descriptor at read time; the UI drops the result if these no longer match.
    pub vendor_id: u16,
    pub product_id: u16,
    /// bcdUSB, e.g. "2.0", "3.2"; None when 0.
    pub usb_version: Option<String>,
    /// Max current the active configuration asks the port for, in mA. None when unconfigured/unreadable.
    pub max_power_ma: Option<u32>,
    /// Config bmAttributes bit 6. None when unreadable.
    pub self_powered: Option<bool>,
    /// From IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2 Flags bit 1 / bit 3. false when V2 failed.
    pub superspeed_capable: bool,
    pub superspeed_plus_capable: bool,
    /// Shortest polling period declared by the open HID interrupt-IN pipes (USB spec; low/full speed rounded
    /// down to a power of two as xHCI does), in microseconds. None when there is none or the configuration
    /// descriptor is unreadable.
    pub poll_interval_us: Option<u32>,
    /// EP0 max packet size in bytes (decoded from bMaxPacketSize0; exponent at SuperSpeed); 0 when unreadable.
    pub max_packet0: u16,
    /// Every endpoint of the active configuration; empty when the config descriptor is unreadable (max 64).
    pub endpoints: Vec<UsbEndpoint>,
}

/// One endpoint of the active configuration, merged across the alternate settings of its interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsbEndpoint {
    /// bInterfaceNumber.
    pub interface: u8,
    /// bInterfaceClass / SubClass / Protocol of that interface.
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// bEndpointAddress (bit 7 = IN).
    pub address: u8,
    /// bmAttributes (raw) of the shown alt setting.
    pub attributes: u8,
    /// wMaxPacketSize (raw) of the shown alt setting.
    pub max_packet_raw: u16,
    /// Effective bytes per service interval of the shown alt setting.
    pub packet_bytes: u16,
    /// Raw bInterval of the shown alt setting.
    pub b_interval: u8,
    /// Interrupt: poll interval; isochronous: iso interval; bulk/control: None.
    pub interval_us: Option<u32>,
    /// An open pipe has this address.
    pub open: bool,
    /// Alt setting the open pipe matches; None when idle or ambiguous/unmatched.
    pub alt_setting: Option<u8>,
    /// Every alt setting that declares this endpoint, ascending.
    pub alt_settings: Vec<u8>,
    /// Min/max effective bytes across those alt settings.
    pub packet_bytes_min: u16,
    pub packet_bytes_max: u16,
    /// SuperSpeed companion bMaxBurst of the shown alt setting.
    pub ss_max_burst: Option<u8>,
    /// SuperSpeed companion wBytesPerInterval (periodic only).
    pub ss_bytes_per_interval: Option<u16>,
}
