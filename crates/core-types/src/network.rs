use serde::{Deserialize, Serialize};
use specta::Type;

/// Network adapters, addresses and link state. Read-only snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NetworkStatus {
    /// Adapters sorted: primary first, then connected hardware, connected virtual, disconnected; ties by name (case-insensitive).
    pub adapters: Vec<NetAdapter>,
    /// IfIndex of the adapter Windows would route internet traffic through (GetBestInterface, a route lookup only). None when there is no route.
    pub primary_if_index: Option<u32>,
    pub connectivity: Connectivity,
    /// From the connectivity hint's cost: true = metered (Fixed/Variable), false = Unrestricted, None = unknown/hint failed.
    pub metered: Option<bool>,
    /// IfIndex of the physical adapter that carries traffic (never a VPN/tunnel adapter). None when none qualifies.
    pub uplink_if_index: Option<u32>,
    /// The VPN / accelerator in use, if any.
    pub vpn: Option<VpnInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum VpnScope {
    /// Internet traffic is routed through the VPN adapter (it is the primary adapter).
    Full,
    /// A known VPN/mesh adapter is connected but internet traffic does not go through it (split tunnel, Tailscale/ZeroTier mesh).
    Partial,
    /// Only a known accelerator/VPN process is running; no tunnel adapter seen.
    Running,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VpnInfo {
    /// Product name, or the adapter FriendlyName when the product is unknown.
    pub name: String,
    /// None = unknown.
    pub protocol: Option<String>,
    pub scope: VpnScope,
    /// The VPN adapter; None for scope Running.
    pub if_index: Option<u32>,
}

/// Offline = hint level None (named to avoid clashing with `Option::None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Connectivity {
    Unknown,
    Offline,
    LocalAccess,
    InternetAccess,
    ConstrainedInternetAccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AdapterKind {
    Ethernet,
    Wifi,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NetAdapter {
    /// Stable within a boot; the UI keys rates by it. (Not the LUID: LUID values exceed 2^53 and lose precision in JS.)
    pub if_index: u32,
    /// FriendlyName, e.g. "Ethernet".
    pub name: String,
    /// Description, e.g. "Realtek Gaming 2.5GbE Family Controller".
    pub description: String,
    pub kind: AdapterKind,
    /// Hardware-interface flag of the interface row. False if the row wasn't found.
    pub hardware: bool,
    /// OperStatus is Up.
    pub connected: bool,
    /// bits/s; None when 0, unknown or not connected.
    pub receive_bps: Option<u64>,
    pub transmit_bps: Option<u64>,
    /// "AA-BB-CC-DD-EE-FF". None when the adapter has no hardware address.
    pub mac: Option<String>,
    /// None when unknown.
    pub mtu: Option<u32>,
    /// "192.168.2.10/24" (address/prefix length).
    pub ipv4: Vec<String>,
    /// "addr/prefix"; global addresses first, then link-local.
    pub ipv6: Vec<String>,
    /// Plain addresses, v4 first then v6.
    pub gateways: Vec<String>,
    /// Plain addresses, v4 first then v6.
    pub dns_servers: Vec<String>,
    /// Entries of `dns_servers` that Windows is set to query over DNS-over-HTTPS on this interface (an enable bit in the DoH flags).
    pub dns_doh: Vec<String>,
    pub dns_suffix: Option<String>,
    pub dhcp_enabled: bool,
    pub dhcp_server: Option<String>,
    pub metric: Option<u32>,
    pub bytes_received: u64,
    pub bytes_sent: u64,
    pub errors_in: u64,
    pub errors_out: u64,
    pub discards_in: u64,
    pub discards_out: u64,
    /// Only for Wi-Fi adapters that are connected, when the WLAN queries succeed.
    pub wifi: Option<WifiLink>,
    /// Why `wifi` is None for a Wi-Fi adapter; always None for other adapters.
    pub wifi_note: Option<WifiNote>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WifiNote {
    /// Windows 11 24H2+ gates SSID/BSSID behind Location permission for desktop apps.
    LocationDenied,
    /// The adapter is Wi-Fi but not connected.
    NotConnected,
    /// WLAN service not running, interface not found, or any other WLAN failure.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WifiLink {
    pub ssid: Option<String>,
    /// "aa:bb:cc:dd:ee:ff"
    pub bssid: Option<String>,
    pub signal_percent: Option<u32>,
    pub rssi_dbm: Option<i32>,
    /// "Wi-Fi 4" .. "Wi-Fi 7"; None for older or unknown PHYs.
    pub generation: Option<String>,
    /// "802.11ax" etc.
    pub standard: Option<String>,
    pub channel: Option<u32>,
    /// "2.4 GHz" | "5 GHz" | "6 GHz"
    pub band: Option<String>,
    pub rx_mbps: Option<f64>,
    pub tx_mbps: Option<f64>,
    pub security: Option<String>,
}

/// Current driver settings of the wired adapters, for the settings the Ethernet tweaks change. Read-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EthernetSettings {
    pub adapters: Vec<EthernetAdapterSettings>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EthernetAdapterSettings {
    /// DriverDesc.
    pub name: String,
    /// NetCfgInstanceId.
    pub guid: String,
    pub settings: Vec<EthernetSetting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EthernetSetting {
    /// Registry keyword, e.g. "*JumboPacket".
    pub keyword: String,
    /// The driver's own name for it (ParamDesc); the keyword without a leading '*' when the driver gives none.
    pub label: String,
    /// Display text of the current value.
    pub value: String,
    /// True when the registry value is absent or equals the driver's declared default.
    pub is_default: bool,
}
