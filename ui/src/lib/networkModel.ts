import type { AdapterKind, Connectivity, NetAdapter, NetworkStatus, VpnInfo, WifiNote } from "../bindings";
import type { CardStatus } from "./dashboardModel.ts";

export type NetRates = { down: number; up: number };
/** `at` = ms (performance.now()), `rx`/`tx` = byte counters. */
export type NetSample = { at: number; rx: number; tx: number };
export type NetStat = { label: string; value: string };

export const MIN_DT_MS = 500;
const MAX_DT_MS = 10_000;

/**
 * Next per-adapter samples and rates after a poll at time `at`. A poll landing less than MIN_DT_MS
 * after the stored sample keeps the old sample and its rate; vanished adapters are dropped.
 */
export function advanceSamples(
  prev: Map<number, NetSample>,
  prevRates: Map<number, NetRates>,
  adapters: { ifIndex: number; bytesReceived: number; bytesSent: number }[],
  at: number,
): { samples: Map<number, NetSample>; rates: Map<number, NetRates> } {
  const samples = new Map<number, NetSample>();
  const rates = new Map<number, NetRates>();
  for (const a of adapters) {
    const old = prev.get(a.ifIndex);
    if (old !== undefined && at - old.at < MIN_DT_MS) {
      samples.set(a.ifIndex, old);
      const r = prevRates.get(a.ifIndex);
      if (r !== undefined) rates.set(a.ifIndex, r);
      continue;
    }
    const sample: NetSample = { at, rx: a.bytesReceived, tx: a.bytesSent };
    samples.set(a.ifIndex, sample);
    const r = bitRates(old ?? null, sample);
    if (r !== null) rates.set(a.ifIndex, r);
  }
  return { samples, rates };
}

/** Bits per second between two counter samples; null for the first sample, a stale or too-close pair, or a counter reset. */
export function bitRates(prev: NetSample | null, next: NetSample): NetRates | null {
  if (prev === null) return null;
  const dt = next.at - prev.at;
  if (!(dt >= MIN_DT_MS && dt <= MAX_DT_MS)) return null;
  if (next.rx < prev.rx || next.tx < prev.tx) return null;
  return { down: ((next.rx - prev.rx) * 8000) / dt, up: ((next.tx - prev.tx) * 8000) / dt };
}

/** "866.7 Mbps", "1 Gbps", "—" for unknown. */
export function formatBitRate(bps: number | null): string {
  if (bps === null || Number.isNaN(bps) || bps < 0) return "—";
  if (bps < 1e3) return `${Math.round(bps)} bps`;
  const [div, unit] = bps >= 1e9 ? [1e9, "Gbps"] : bps >= 1e6 ? [1e6, "Mbps"] : [1e3, "Kbps"];
  return `${(bps / div).toFixed(1).replace(/\.0$/, "")} ${unit}`;
}

export function linkSpeedText(a: NetAdapter): string {
  const rx = a.receiveBps;
  const tx = a.transmitBps;
  if (rx === null && tx === null) return "—";
  if (rx === null || tx === null || rx === tx) return formatBitRate(rx ?? tx);
  return `↓ ${formatBitRate(rx)} · ↑ ${formatBitRate(tx)}`;
}

export function kindLabel(k: AdapterKind): string {
  return k === "ethernet" ? "Ethernet" : k === "wifi" ? "Wi-Fi" : "Other";
}

export function connectivityText(c: Connectivity): string {
  switch (c) {
    case "internetAccess":
      return "Online";
    case "constrainedInternetAccess":
      return "Limited internet";
    case "localAccess":
      return "Local network only";
    case "offline":
      return "Offline";
    case "unknown":
      return "Unknown";
  }
}

/** Tile pill: problems only, like the other Home cards. */
export function connectivityStatus(c: Connectivity): CardStatus {
  switch (c) {
    case "constrainedInternetAccess":
      return { tone: "warn", text: "Limited" };
    case "localAccess":
      return { tone: "warn", text: "No internet" };
    case "offline":
      return { tone: "bad", text: "Offline" };
    case "internetAccess":
    case "unknown":
      return null;
  }
}

export function primaryAdapter(s: NetworkStatus): NetAdapter | null {
  return s.adapters.find((a) => a.ifIndex === s.primaryIfIndex) ?? s.adapters.find((a) => a.connected) ?? null;
}

/** "192.168.2.10/24" -> "192.168.2.10" */
export function stripPrefix(cidr: string): string {
  const i = cidr.indexOf("/");
  return i < 0 ? cidr : cidr.slice(0, i);
}

export function ratesText(r: NetRates | null | undefined): string {
  if (r === null || r === undefined) return "…";
  return `↓ ${formatBitRate(r.down)} · ↑ ${formatBitRate(r.up)}`;
}

/** The physical adapter carrying traffic; falls back to the primary adapter. */
export function uplinkAdapter(s: NetworkStatus): NetAdapter | null {
  return s.adapters.find((a) => a.ifIndex === s.uplinkIfIndex) ?? primaryAdapter(s);
}

const DNS_EXACT: [string, string[]][] = [
  [
    "Cloudflare",
    [
      "1.1.1.1", "1.0.0.1", "1.1.1.2", "1.0.0.2", "1.1.1.3", "1.0.0.3",
      "2606:4700:4700::1111", "2606:4700:4700::1001", "2606:4700:4700::1112", "2606:4700:4700::1002", "2606:4700:4700::1113", "2606:4700:4700::1003",
    ],
  ],
  ["Google", ["8.8.8.8", "8.8.4.4", "2001:4860:4860::8888", "2001:4860:4860::8844"]],
  [
    "Quad9",
    [
      "9.9.9.9", "149.112.112.112", "9.9.9.10", "149.112.112.10", "9.9.9.11", "149.112.112.11",
      "2620:fe::fe", "2620:fe::9", "2620:fe::10", "2620:fe::fe:10", "2620:fe::11", "2620:fe::fe:11",
    ],
  ],
  ["OpenDNS", ["208.67.222.222", "208.67.220.220", "208.67.222.123", "208.67.220.123"]],
  ["AdGuard DNS", ["94.140.14.14", "94.140.15.15", "94.140.14.15", "94.140.15.16", "94.140.14.140", "94.140.14.141"]],
  ["Tailscale MagicDNS", ["100.100.100.100"]],
];

const DNS_PREFIX: [string, string[]][] = [
  ["NextDNS", ["45.90.28.", "45.90.30."]],
  ["Control D", ["76.76.2.", "76.76.10."]],
  ["CleanBrowsing", ["185.228.168.", "185.228.169."]],
  ["Mullvad DNS", ["194.242.2."]],
];

/** Strip "/prefix" and "%zone", lower-case (IPv6 is case-insensitive). */
function normAddr(a: string): string {
  return stripPrefix(a).split("%")[0].toLowerCase();
}

function v4Octets(a: string): number[] | null {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(a);
  return m ? [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])] : null;
}

function isPrivate(a: string): boolean {
  const o = v4Octets(a);
  if (o !== null) {
    return o[0] === 10 || (o[0] === 172 && o[1] >= 16 && o[1] <= 31) || (o[0] === 192 && o[1] === 168) || (o[0] === 169 && o[1] === 254);
  }
  return a.startsWith("fc") || a.startsWith("fd") || a.startsWith("fe80");
}

function isCgnat(a: string): boolean {
  const o = v4Octets(a);
  return o !== null && o[0] === 100 && o[1] >= 64 && o[1] <= 127;
}

/** Windows lists these site-local placeholders when no DNS server is configured. */
const DNS_PLACEHOLDERS = ["fec0:0:0:ffff::1", "fec0:0:0:ffff::2", "fec0:0:0:ffff::3"];

function realDnsServers(servers: string[]): string[] {
  return servers.filter((x) => !DNS_PLACEHOLDERS.includes(normAddr(x)));
}

/** Adapter whose DNS settings apply: the primary one, or the uplink when a full VPN adapter has none. */
export function dnsAdapter(s: NetworkStatus): NetAdapter | null {
  const p = primaryAdapter(s) ?? uplinkAdapter(s);
  if (p !== null && s.vpn?.scope === "full" && realDnsServers(p.dnsServers).length === 0) {
    return uplinkAdapter(s) ?? p;
  }
  return p;
}

/** Best-effort name of the DNS provider behind the first DNS server. */
export function dnsProvider(allServers: string[], gateways: string[], vpn: VpnInfo | null): string {
  const servers = realDnsServers(allServers);
  if (servers.length === 0) return "—";
  const raw = stripPrefix(servers[0]);
  const a = normAddr(raw);
  const o = v4Octets(a);
  if ((o !== null && o[0] === 127) || a === "::1") {
    return vpn?.name === "Cloudflare WARP" ? "Cloudflare (via WARP)" : "Local DNS proxy";
  }
  for (const [name, list] of DNS_EXACT) if (list.includes(a)) return name;
  for (const [name, prefixes] of DNS_PREFIX) if (prefixes.some((p) => a.startsWith(p))) return name;
  if (vpn?.scope === "full" && (isPrivate(a) || isCgnat(a))) return `${vpn.name} DNS`;
  if (gateways.some((g) => normAddr(g) === a)) return "Router";
  if (isPrivate(a)) return "Local network";
  return raw;
}

export type DnsEncryption = "all" | "some" | "none";

/** How many of the real DNS servers Windows queries over DNS-over-HTTPS. */
export function dnsEncryption(servers: string[], doh: string[]): DnsEncryption {
  const real = realDnsServers(servers);
  const secure = new Set(doh.map(normAddr));
  const n = real.filter((x) => secure.has(normAddr(x))).length;
  if (real.length === 0 || n === 0) return "none";
  return n === real.length ? "all" : "some";
}

export function dnsProviderLabel(provider: string, enc: DnsEncryption, short: boolean): string {
  if (provider === "—" || enc === "none") return provider;
  if (enc === "all") return short ? `${provider} · DoH` : `${provider} · encrypted (DoH)`;
  return short ? `${provider} · partly DoH` : `${provider} · partly encrypted (DoH)`;
}

export function vpnText(v: VpnInfo | null): string {
  if (v === null) return "N/A";
  if (v.scope === "partial") return `${v.name} (partial)`;
  if (v.scope === "running") return `${v.name} (running)`;
  return v.name;
}

export function networkTileStats(s: NetworkStatus, rates: Map<number, NetRates>): NetStat[] {
  const u = uplinkAdapter(s);
  const p = primaryAdapter(s) ?? u;
  const vpnRows: NetStat[] = [{ label: "VPN", value: vpnText(s.vpn) }];
  if (s.vpn !== null) vpnRows.push({ label: "Protocol", value: s.vpn.protocol ?? "Unknown" });
  if (u === null || p === null) return [{ label: "Connection", value: "Not connected" }, ...vpnRows];

  const stats: NetStat[] = [];
  // Never show a tunnel's nominal speed.
  const tunnelOnly = s.uplinkIfIndex === null && s.vpn?.ifIndex != null && p.ifIndex === s.vpn.ifIndex;
  if (!tunnelOnly) {
    const kind = u.kind === "wifi" && u.wifi?.generation ? u.wifi.generation : kindLabel(u.kind);
    const signal = u.wifi?.signalPercent != null ? ` · ${u.wifi.signalPercent}%` : "";
    stats.push({ label: "Link", value: `${linkSpeedText(u)} · ${kind}${signal}` });
  }
  if (u.wifi?.ssid) stats.push({ label: "Network", value: u.wifi.ssid });
  stats.push({ label: "Traffic", value: ratesText(rates.get(u.ifIndex)) });
  const d = dnsAdapter(s) ?? p;
  stats.push({ label: "DNS", value: dnsProviderLabel(dnsProvider(d.dnsServers, d.gateways, d === p ? s.vpn : null), dnsEncryption(d.dnsServers, d.dnsDoh), true) });
  stats.push(...vpnRows);
  return stats;
}

export function wifiNoteText(n: WifiNote): string {
  switch (n) {
    case "locationDenied":
      return "Wi-Fi name and signal need Location access: Settings › Privacy & security › Location › Let desktop apps access your location.";
    case "notConnected":
      return "Not connected to a Wi-Fi network.";
    case "unavailable":
      return "Wi-Fi details unavailable.";
  }
}

export type NetRow = { label: string; value: string };

/** "Off (static)", "On" or "On · server 192.168.2.1". */
export function dhcpText(a: NetAdapter): string {
  if (!a.dhcpEnabled) return "Off (static)";
  return a.dhcpServer ? `On · server ${a.dhcpServer}` : "On";
}

/** The Wi-Fi link as label/value rows; empty without a link. */
export function wifiRows(a: NetAdapter): NetRow[] {
  const w = a.wifi;
  if (!w) return [];
  const rows: NetRow[] = [];
  if (w.ssid) rows.push({ label: "Network", value: w.ssid });
  if (w.bssid) rows.push({ label: "BSSID", value: w.bssid });
  if (w.signalPercent !== null) rows.push({ label: "Signal", value: `${w.signalPercent}%${w.rssiDbm !== null ? ` · ${w.rssiDbm.toString().replace("-", "−")} dBm` : ""}` });
  const standard = [w.generation, w.standard].filter((x): x is string => !!x).join(" · ");
  if (standard) rows.push({ label: "Standard", value: standard });
  const band = [w.band, w.channel !== null ? `channel ${w.channel}` : null].filter((x): x is string => !!x).join(" · ");
  if (band) rows.push({ label: "Band / channel", value: band });
  if (w.rxMbps !== null || w.txMbps !== null) {
    const fmt = (v: number | null) => (v === null ? "—" : Math.round(v).toString());
    rows.push({ label: "Rx / Tx rate", value: `${fmt(w.rxMbps)} / ${fmt(w.txMbps)} Mbps` });
  }
  if (w.security) rows.push({ label: "Security", value: w.security });
  return rows;
}
