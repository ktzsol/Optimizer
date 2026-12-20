// Run with `node ui/src/lib/networkModel.check.ts` (Node strips the types).
import type { NetAdapter, NetworkStatus, VpnInfo, WifiLink } from "../bindings";
import {
  MIN_DT_MS,
  advanceSamples,
  bitRates,
  connectivityStatus,
  connectivityText,
  dhcpText,
  dnsEncryption,
  dnsProvider,
  dnsProviderLabel,
  formatBitRate,
  kindLabel,
  linkSpeedText,
  networkTileStats,
  primaryAdapter,
  ratesText,
  stripPrefix,
  uplinkAdapter,
  vpnText,
  wifiNoteText,
  wifiRows,
} from "./networkModel.ts";

// No @types/node in the UI project, so the checks use tiny local assertions instead of node:assert.
const assert = {
  equal(a: unknown, b: unknown) {
    if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
  },
  deepEqual(a: unknown, b: unknown) {
    const x = JSON.stringify(a);
    const y = JSON.stringify(b);
    if (x !== y) throw new Error(`expected ${y}, got ${x}`);
  },
  match(a: string, re: RegExp) {
    if (!re.test(a)) throw new Error(`expected ${a} to match ${String(re)}`);
  },
};

function adapter(o: Partial<NetAdapter> = {}): NetAdapter {
  return {
    ifIndex: 1,
    name: "Ethernet",
    description: "Test adapter",
    kind: "ethernet",
    hardware: true,
    connected: true,
    receiveBps: 1e9,
    transmitBps: 1e9,
    mac: null,
    mtu: 1500,
    ipv4: ["192.168.2.10/24"],
    ipv6: [],
    gateways: [],
    dnsServers: [],
    dnsDoh: [],
    dnsSuffix: null,
    dhcpEnabled: true,
    dhcpServer: null,
    metric: null,
    bytesReceived: 0,
    bytesSent: 0,
    errorsIn: 0,
    errorsOut: 0,
    discardsIn: 0,
    discardsOut: 0,
    wifi: null,
    wifiNote: null,
    ...o,
  };
}
function status(
  adapters: NetAdapter[],
  primaryIfIndex: number | null,
  o: { uplinkIfIndex?: number | null; vpn?: VpnInfo | null } = {},
): NetworkStatus {
  return {
    adapters,
    primaryIfIndex,
    connectivity: "internetAccess",
    metered: false,
    uplinkIfIndex: o.uplinkIfIndex === undefined ? primaryIfIndex : o.uplinkIfIndex,
    vpn: o.vpn ?? null,
  };
}
const vpnInfo = (o: Partial<VpnInfo> = {}): VpnInfo => ({ name: "Cloudflare WARP", protocol: "MASQUE", scope: "full", ifIndex: 20, ...o });
const link = (o: Partial<WifiLink> = {}): WifiLink => ({
  ssid: null,
  bssid: null,
  signalPercent: null,
  rssiDbm: null,
  generation: null,
  standard: null,
  channel: null,
  band: null,
  rxMbps: null,
  txMbps: null,
  security: null,
  ...o,
});

// bitRates
assert.equal(bitRates(null, { at: 1000, rx: 10, tx: 10 }), null);
assert.equal(bitRates({ at: 0, rx: 0, tx: 0 }, { at: 400, rx: 10, tx: 10 }), null);
assert.equal(bitRates({ at: 0, rx: 0, tx: 0 }, { at: 10_001, rx: 10, tx: 10 }), null);
assert.equal(bitRates({ at: 0, rx: 100, tx: 0 }, { at: 2000, rx: 50, tx: 10 }), null);
assert.equal(bitRates({ at: 0, rx: 0, tx: 100 }, { at: 2000, rx: 50, tx: 10 }), null);
assert.deepEqual(bitRates({ at: 1000, rx: 1000, tx: 500 }, { at: 3000, rx: 251_000, tx: 1500 }), { down: 1_000_000, up: 4000 });

// formatBitRate
assert.equal(formatBitRate(null), "—");
assert.equal(formatBitRate(Number.NaN), "—");
assert.equal(formatBitRate(-1), "—");
assert.equal(formatBitRate(0), "0 bps");
assert.equal(formatBitRate(999), "999 bps");
assert.equal(formatBitRate(1500), "1.5 Kbps");
assert.equal(formatBitRate(12_400_000), "12.4 Mbps");
assert.equal(formatBitRate(866_700_000), "866.7 Mbps");
assert.equal(formatBitRate(1e9), "1 Gbps");
assert.equal(formatBitRate(2.5e9), "2.5 Gbps");

// linkSpeedText
assert.equal(linkSpeedText(adapter({ receiveBps: null, transmitBps: null })), "—");
assert.equal(linkSpeedText(adapter({ receiveBps: 1e9, transmitBps: 1e9 })), "1 Gbps");
assert.equal(linkSpeedText(adapter({ receiveBps: null, transmitBps: 2.5e9 })), "2.5 Gbps");
assert.equal(linkSpeedText(adapter({ receiveBps: 866_700_000, transmitBps: 573_500_000 })), "↓ 866.7 Mbps · ↑ 573.5 Mbps");

// labels
assert.deepEqual([kindLabel("ethernet"), kindLabel("wifi"), kindLabel("other")], ["Ethernet", "Wi-Fi", "Other"]);
assert.equal(connectivityText("internetAccess"), "Online");
assert.equal(connectivityText("constrainedInternetAccess"), "Limited internet");
assert.equal(connectivityText("localAccess"), "Local network only");
assert.equal(connectivityText("offline"), "Offline");
assert.equal(connectivityText("unknown"), "Unknown");
assert.equal(connectivityStatus("internetAccess"), null);
assert.deepEqual(connectivityStatus("constrainedInternetAccess"), { tone: "warn", text: "Limited" });
assert.deepEqual(connectivityStatus("localAccess"), { tone: "warn", text: "No internet" });
assert.deepEqual(connectivityStatus("offline"), { tone: "bad", text: "Offline" });
assert.equal(connectivityStatus("unknown"), null);
assert.match(wifiNoteText("locationDenied"), /Location/);
assert.equal(wifiNoteText("notConnected"), "Not connected to a Wi-Fi network.");
assert.equal(wifiNoteText("unavailable"), "Wi-Fi details unavailable.");

// dhcpText
assert.equal(dhcpText(adapter({ dhcpEnabled: false, dhcpServer: "10.0.0.1" })), "Off (static)");
assert.equal(dhcpText(adapter({ dhcpEnabled: true, dhcpServer: null })), "On");
assert.equal(dhcpText(adapter({ dhcpEnabled: true, dhcpServer: "192.168.2.1" })), "On · server 192.168.2.1");

// wifiRows
assert.deepEqual(wifiRows(adapter()), []);
assert.deepEqual(wifiRows(adapter({ wifi: link() })), []);
assert.deepEqual(
  wifiRows(adapter({ wifi: link({ ssid: "Home", signalPercent: 82, rssiDbm: -54, rxMbps: 866.4, txMbps: null, generation: "Wi-Fi 6E", standard: "802.11ax", band: "5 GHz", channel: 36, security: "WPA3-Personal" }) })),
  [
    { label: "Network", value: "Home" },
    { label: "Signal", value: "82% · \u221254 dBm" },
    { label: "Standard", value: "Wi-Fi 6E · 802.11ax" },
    { label: "Band / channel", value: "5 GHz · channel 36" },
    { label: "Rx / Tx rate", value: "866 / \u2014 Mbps" },
    { label: "Security", value: "WPA3-Personal" },
  ],
);
assert.deepEqual(wifiRows(adapter({ wifi: link({ bssid: "aa:bb", signalPercent: 40, channel: 6 }) })), [
  { label: "BSSID", value: "aa:bb" },
  { label: "Signal", value: "40%" },
  { label: "Band / channel", value: "channel 6" },
]);

// primaryAdapter
const eth = adapter({ ifIndex: 5, name: "Eth" });
const off = adapter({ ifIndex: 6, name: "Off", connected: false });
const up = adapter({ ifIndex: 7, name: "Up" });
assert.equal(primaryAdapter(status([off, up, eth], 5)), eth);
assert.equal(primaryAdapter(status([off, up, eth], 99)), up);
assert.equal(primaryAdapter(status([off, up], null)), up);
assert.equal(primaryAdapter(status([off], null)), null);
assert.equal(primaryAdapter(status([], 5)), null);

// stripPrefix / ratesText
assert.equal(stripPrefix("192.168.2.10/24"), "192.168.2.10");
assert.equal(stripPrefix("192.168.2.10"), "192.168.2.10");
assert.equal(ratesText(null), "…");
assert.equal(ratesText(undefined), "…");
assert.equal(ratesText({ down: 12_400_000, up: 1500 }), "↓ 12.4 Mbps · ↑ 1.5 Kbps");

// networkTileStats
const rates = new Map([[5, { down: 12_400_000, up: 1500 }]]);
assert.deepEqual(networkTileStats(status([eth], 5), rates), [
  { label: "Link", value: "1 Gbps · Ethernet" },
  { label: "Traffic", value: "↓ 12.4 Mbps · ↑ 1.5 Kbps" },
  { label: "DNS", value: "—" },
  { label: "VPN", value: "N/A" },
]);
const wifi = adapter({
  ifIndex: 8,
  name: "Wi-Fi",
  kind: "wifi",
  receiveBps: 866_700_000,
  transmitBps: 866_700_000,
  ipv4: [],
  wifi: link({ ssid: "Home", signalPercent: 78, generation: "Wi-Fi 6" }),
});
assert.deepEqual(networkTileStats(status([wifi], 8), new Map()), [
  { label: "Link", value: "866.7 Mbps · Wi-Fi 6 · 78%" },
  { label: "Network", value: "Home" },
  { label: "Traffic", value: "…" },
  { label: "DNS", value: "—" },
  { label: "VPN", value: "N/A" },
]);
assert.deepEqual(networkTileStats(status([off], null), new Map()), [
  { label: "Connection", value: "Not connected" },
  { label: "VPN", value: "N/A" },
]);

// uplinkAdapter
assert.equal(uplinkAdapter(status([eth, up], 7, { uplinkIfIndex: 5 })), eth);
assert.equal(uplinkAdapter(status([eth, up], 7, { uplinkIfIndex: null })), up);

// dnsProvider
const warp = vpnInfo();
assert.equal(dnsProvider(["1.1.1.1"], [], null), "Cloudflare");
assert.equal(dnsProvider(["8.8.8.8"], [], null), "Google");
assert.equal(dnsProvider(["2620:FE::FE"], [], null), "Quad9");
assert.equal(dnsProvider(["45.90.28.10"], [], null), "NextDNS");
assert.equal(dnsProvider(["127.0.2.2"], [], warp), "Cloudflare (via WARP)");
assert.equal(dnsProvider(["127.0.0.1"], [], null), "Local DNS proxy");
assert.equal(dnsProvider(["10.64.0.1"], [], vpnInfo({ name: "Mullvad VPN", protocol: "WireGuard" })), "Mullvad VPN DNS");
assert.equal(dnsProvider(["10.64.0.1"], [], vpnInfo({ name: "Tailscale", scope: "partial" })), "Local network");
assert.equal(dnsProvider(["192.168.2.1"], ["192.168.2.1"], null), "Router");
assert.equal(dnsProvider(["192.168.2.50"], ["192.168.2.1"], null), "Local network");
assert.equal(dnsProvider(["203.0.113.5"], [], null), "203.0.113.5");
assert.equal(dnsProvider([], [], null), "—");
assert.equal(dnsProvider(["fec0:0:0:ffff::1", "FEC0:0:0:FFFF::2%1", "1.1.1.1"], [], null), "Cloudflare");
assert.equal(dnsProvider(["fec0:0:0:ffff::1", "fec0:0:0:ffff::2", "fec0:0:0:ffff::3"], [], null), "—");
assert.equal(dnsProvider(["100.64.0.53"], [], vpnInfo({ name: "Corp VPN" })), "Corp VPN DNS");
assert.equal(dnsProvider(["fe80::1"], ["fe80::1%12"], null), "Router");

// dnsEncryption / dnsProviderLabel
assert.equal(dnsEncryption(["1.1.1.1", "1.0.0.1"], ["1.1.1.1", "1.0.0.1"]), "all");
assert.equal(dnsEncryption(["1.1.1.1", "1.0.0.1"], ["1.1.1.1"]), "some");
assert.equal(dnsEncryption(["1.1.1.1"], []), "none");
assert.equal(dnsEncryption([], ["1.1.1.1"]), "none");
assert.equal(dnsEncryption(["fec0:0:0:ffff::1"], ["fec0:0:0:ffff::1"]), "none");
assert.equal(dnsEncryption(["fec0:0:0:ffff::1", "1.1.1.1"], ["1.1.1.1"]), "all");
assert.equal(dnsProviderLabel("Cloudflare", "all", false), "Cloudflare · encrypted (DoH)");
assert.equal(dnsProviderLabel("Cloudflare", "all", true), "Cloudflare · DoH");
assert.equal(dnsProviderLabel("Cloudflare", "some", false), "Cloudflare · partly encrypted (DoH)");
assert.equal(dnsProviderLabel("Cloudflare", "some", true), "Cloudflare · partly DoH");
assert.equal(dnsProviderLabel("Cloudflare", "none", false), "Cloudflare");
assert.equal(dnsProviderLabel("—", "all", true), "—");

// vpnText
assert.equal(vpnText(null), "N/A");
assert.equal(vpnText(vpnInfo()), "Cloudflare WARP");
assert.equal(vpnText(vpnInfo({ name: "Tailscale", scope: "partial" })), "Tailscale (partial)");
assert.equal(vpnText(vpnInfo({ name: "UU加速器", scope: "running", ifIndex: null })), "UU加速器 (running)");

// networkTileStats with a VPN
{
  const ethUp = adapter({ ifIndex: 30, name: "Ethernet", receiveBps: 2.5e9, transmitBps: 2.5e9, gateways: ["192.168.2.1"], dnsServers: ["192.168.2.1"] });
  const warpAd = adapter({ ifIndex: 20, name: "WARP", hardware: false, receiveBps: 1e9, transmitBps: 1e9, dnsServers: ["127.0.2.2"] });
  const rt = new Map([[30, { down: 1e6, up: 2e6 }]]);
  assert.deepEqual(networkTileStats(status([warpAd, ethUp], 20, { uplinkIfIndex: 30, vpn: warp }), rt), [
    { label: "Link", value: "2.5 Gbps · Ethernet" },
    { label: "Traffic", value: "↓ 1 Mbps · ↑ 2 Mbps" },
    { label: "DNS", value: "Cloudflare (via WARP)" },
    { label: "VPN", value: "Cloudflare WARP" },
    { label: "Protocol", value: "MASQUE" },
  ]);
  const wifiVpn = adapter({ ifIndex: 8, name: "Wi-Fi", kind: "wifi", wifi: link({ ssid: "Home", signalPercent: 78, generation: "Wi-Fi 6" }) });
  assert.deepEqual(
    networkTileStats(status([wifiVpn], 8, { vpn: vpnInfo({ name: "Mullvad VPN", protocol: "WireGuard" }) }), new Map()).map((x) => x.label),
    ["Link", "Network", "Traffic", "DNS", "VPN", "Protocol"],
  );
  assert.deepEqual(networkTileStats(status([ethUp], 30, { vpn: vpnInfo({ protocol: null }) }), new Map()).slice(-1), [
    { label: "Protocol", value: "Unknown" },
  ]);
  // full VPN adapter without DNS servers falls back to the uplink's
  const bareVpn = adapter({ ifIndex: 20, name: "VPN", hardware: false, dnsServers: [] });
  const fb = networkTileStats(status([bareVpn, ethUp], 20, { uplinkIfIndex: 30, vpn: warp }), new Map()).find((x) => x.label === "DNS");
  assert.deepEqual(fb, { label: "DNS", value: "Router" });
  // tunnel is the only route: no Link row
  const only = networkTileStats(status([warpAd], 20, { uplinkIfIndex: null, vpn: warp }), new Map());
  assert.equal(only.some((x) => x.label === "Link"), false);
  // DoH covering every server shows on the tile
  const dohEth = adapter({ ifIndex: 30, gateways: ["192.168.2.1"], dnsServers: ["1.1.1.1", "1.0.0.1"], dnsDoh: ["1.1.1.1", "1.0.0.1"] });
  const dohDns = networkTileStats(status([dohEth], 30), new Map()).find((x) => x.label === "DNS");
  assert.deepEqual(dohDns, { label: "DNS", value: "Cloudflare · DoH" });
}

// advanceSamples
{
  const ad = (ifIndex: number, rx: number, tx: number) => ({ ifIndex, bytesReceived: rx, bytesSent: tx });
  const old = new Map([[1, { at: 1000, rx: 1000, tx: 500 }]]);
  const oldRates = new Map([[1, { down: 7, up: 8 }]]);
  // (a) normal 2 s step
  const a = advanceSamples(old, oldRates, [ad(1, 251_000, 1500)], 3000);
  assert.deepEqual(a.samples.get(1), { at: 3000, rx: 251_000, tx: 1500 });
  assert.deepEqual(a.rates.get(1), { down: 1_000_000, up: 4000 });
  // (b) 100 ms after a poll: keep old sample and rate
  const b = advanceSamples(old, oldRates, [ad(1, 999_999, 999_999)], 1100);
  assert.deepEqual(b.samples.get(1), { at: 1000, rx: 1000, tx: 500 });
  assert.deepEqual(b.rates.get(1), { down: 7, up: 8 });
  // (c) first sample: no rate
  const c = advanceSamples(new Map(), new Map(), [ad(1, 10, 10)], 500);
  assert.deepEqual(c.samples.get(1), { at: 500, rx: 10, tx: 10 });
  assert.equal(c.rates.size, 0);
  // (d) vanished adapter dropped
  const d = advanceSamples(old, oldRates, [ad(2, 1, 1)], 3000);
  assert.equal(d.samples.has(1), false);
  assert.equal(d.rates.has(1), false);
  assert.equal(d.samples.has(2), true);
  // (e) stale: new sample stored, no rate
  const e = advanceSamples(old, oldRates, [ad(1, 251_000, 1500)], 20_000);
  assert.deepEqual(e.samples.get(1), { at: 20_000, rx: 251_000, tx: 1500 });
  assert.equal(e.rates.size, 0);
  assert.equal(MIN_DT_MS, 500);
}

console.log("networkModel.check: ok");
