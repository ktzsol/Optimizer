import type { ReactNode } from "react";
import type { EthernetAdapterSettings, NetAdapter } from "../bindings";
import { formatBytes } from "../lib/format";
import {
  connectivityText,
  dnsAdapter,
  dnsEncryption,
  dnsProvider,
  dnsProviderLabel,
  formatBitRate,
  kindLabel,
  linkSpeedText,
  primaryAdapter,
  ratesText,
  uplinkAdapter,
  vpnText,
  wifiNoteText,
  type NetRates,
} from "../lib/networkModel";
import { useEthernetSettings } from "../lib/useEthernetSettings";
import { useNetworkStatus } from "../lib/useNetworkStatus";

/** `key` overrides the label as the React key, for rows whose labels can repeat. */
type Row = [label: string, value: ReactNode, key?: string];

function Lines({ items }: { items: string[] }) {
  return (
    <>
      {items.map((x) => (
        <div key={x}>{x}</div>
      ))}
    </>
  );
}

function Grid({ rows }: { rows: Row[] }) {
  return (
    <dl className="spec-grid net-grid">
      {rows.map(([label, value, key]) => (
        <div key={key ?? label} className="spec-row">
          <dt>{label}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

function Pill({ tone, children }: { tone: "good" | "neutral"; children: ReactNode }) {
  return (
    <span className={`dash-pill ${tone}`}>
      <span className="dash-pill-dot" aria-hidden="true" />
      {children}
    </span>
  );
}

function joined(list: string[]): string {
  return list.length ? list.join(", ") : "—";
}

function dhcpText(a: NetAdapter): string {
  if (!a.dhcpEnabled) return "Off (static)";
  return a.dhcpServer ? `On · server ${a.dhcpServer}` : "On";
}

function wifiRows(a: NetAdapter): Row[] {
  const w = a.wifi;
  if (!w) return [];
  const rows: Row[] = [];
  if (w.ssid) rows.push(["Network", w.ssid]);
  if (w.bssid) rows.push(["BSSID", w.bssid]);
  if (w.signalPercent !== null) rows.push(["Signal", `${w.signalPercent}%${w.rssiDbm !== null ? ` · ${w.rssiDbm.toString().replace("-", "−")} dBm` : ""}`]);
  const standard = [w.generation, w.standard].filter((x): x is string => !!x).join(" · ");
  if (standard) rows.push(["Standard", standard]);
  const band = [w.band, w.channel !== null ? `channel ${w.channel}` : null].filter((x): x is string => !!x).join(" · ");
  if (band) rows.push(["Band / channel", band]);
  if (w.rxMbps !== null || w.txMbps !== null) {
    const fmt = (v: number | null) => (v === null ? "—" : Math.round(v).toString());
    rows.push(["Rx / Tx rate", `${fmt(w.rxMbps)} / ${fmt(w.txMbps)} Mbps`]);
  }
  if (w.security) rows.push(["Security", w.security]);
  return rows;
}

function AdapterCard({ a, primary, vpn, rates }: { a: NetAdapter; primary: boolean; vpn: boolean; rates: Map<number, NetRates> }) {
  const rows: Row[] = [["Type", kindLabel(a.kind)]];
  if (a.connected) rows.push(["Link speed", linkSpeedText(a)], ["Live", ratesText(rates.get(a.ifIndex))]);
  if (a.mac) rows.push(["MAC", a.mac]);
  if (a.mtu !== null) rows.push(["MTU", String(a.mtu)]);
  if (a.ipv4.length) rows.push(["IPv4", <Lines key="v4" items={a.ipv4} />]);
  if (a.ipv6.length) rows.push(["IPv6", <Lines key="v6" items={a.ipv6} />]);
  if (a.gateways.length) rows.push(["Gateway", <Lines key="gw" items={a.gateways} />]);
  if (a.dnsServers.length) rows.push(["DNS servers", <Lines key="dns" items={a.dnsServers} />]);
  if (a.dnsSuffix) rows.push(["DNS suffix", a.dnsSuffix]);
  rows.push(["DHCP", dhcpText(a)]);
  if (a.metric !== null) rows.push(["Metric", String(a.metric)]);
  rows.push(
    ["Received", formatBytes(a.bytesReceived)],
    ["Sent", formatBytes(a.bytesSent)],
    ["Errors", `in ${a.errorsIn} · out ${a.errorsOut}`],
    ["Discards", `in ${a.discardsIn} · out ${a.discardsOut}`],
    ...wifiRows(a),
  );
  return (
    <article className="spec-card net-card">
      <div className="net-card-head">
        <h3>{a.name}</h3>
        {primary && <Pill tone="neutral">Primary</Pill>}
        {vpn && <Pill tone="neutral">VPN</Pill>}
        {a.connected ? <Pill tone="good">Connected</Pill> : <Pill tone="neutral">Disconnected</Pill>}
      </div>
      {a.description && <p className="muted net-desc">{a.description}</p>}
      <Grid rows={rows} />
      {a.wifiNote && <p className="muted net-note">{wifiNoteText(a.wifiNote)}</p>}
    </article>
  );
}

function EthernetAdapterCard({ a }: { a: EthernetAdapterSettings }) {
  const rows: Row[] = a.settings.map((x) => [
    x.label,
    x.isDefault ? (
      <>
        {x.value} <span className="muted">(driver default)</span>
      </>
    ) : (
      x.value
    ),
    x.keyword,
  ]);
  return (
    <article className="spec-card net-card">
      <div className="net-card-head"><h3>{a.name}</h3></div>
      {rows.length > 0 ? <Grid rows={rows} /> : <p className="muted">This driver offers none of these settings.</p>}
    </article>
  );
}

export default function Network() {
  const { data, error, rates, refresh: refreshStatus } = useNetworkStatus(true);
  const eth = useEthernetSettings();
  const refresh = () => {
    refreshStatus();
    eth.refresh();
  };
  const primary = data ? primaryAdapter(data) : null;
  const hardware = data ? data.adapters.filter((a) => a.hardware) : [];
  const virtual = data ? data.adapters.filter((a) => !a.hardware) : [];
  const metered = data?.metered == null ? "Unknown" : data.metered ? "Yes" : "No";

  const uplink = data ? uplinkAdapter(data) : null;
  const connection: Row[] = [];
  if (data && primary && uplink) {
    const r = rates.get(uplink.ifIndex);
    const dns = dnsAdapter(data) ?? primary;
    connection.push(["Internet", connectivityText(data.connectivity)], ["Metered", metered], ["VPN", vpnText(data.vpn)]);
    if (data.vpn) connection.push(["Protocol", data.vpn.protocol ?? "Unknown"]);
    connection.push(
      ["Adapter", `${uplink.name} · ${uplink.description}`],
      ["Link speed", linkSpeedText(uplink)],
      ["Download", r ? formatBitRate(r.down) : "…"],
      ["Upload", r ? formatBitRate(r.up) : "…"],
      ["IPv4", primary.ipv4.length ? <Lines key="v4" items={primary.ipv4} /> : "—"],
      ["Gateway", joined(primary.gateways)],
      ["DNS provider", dnsProviderLabel(dnsProvider(dns.dnsServers, dns.gateways, dns === primary ? data.vpn : null), dnsEncryption(dns.dnsServers, dns.dnsDoh), false)],
      ["DNS servers", joined(dns.dnsServers)],
    );
    if (uplink.kind === "wifi" && uplink.wifi) {
      if (uplink.wifi.ssid) connection.push(["Wi-Fi network", uplink.wifi.ssid]);
      if (uplink.wifi.signalPercent !== null) connection.push(["Signal", `${uplink.wifi.signalPercent}%`]);
    }
  }

  return (
    <section className="net-page">
      <div className="title-row">
        <h1>Network</h1>
        <button type="button" className="button" onClick={refresh}>
          Refresh
        </button>
      </div>
      <p className="muted">Adapters, addresses and live traffic. Read-only.</p>
      {error && data === null && (
        <div className="notice error" role="alert">
          <p>{error}</p>
          <button type="button" className="button" onClick={refresh}>
            Retry
          </button>
        </div>
      )}
      {error && data !== null && <p className="muted">Last refresh failed: {error}</p>}
      {data === null && !error && <p className="muted">Reading network adapters…</p>}
      {data && (
        <>
          <h2 className="net-heading">Connection</h2>
          {primary || uplink ? (
            <div className="spec-card">
              <Grid rows={connection} />
            </div>
          ) : (
            <p className="muted">No active connection.</p>
          )}
          <h2 className="net-heading">Adapters</h2>
          {data.adapters.length === 0 && <p className="muted">No network adapters found.</p>}
          {hardware.length > 0 && (
            <div className="net-cards">
              {hardware.map((a) => (
                <AdapterCard key={a.ifIndex} a={a} primary={a.ifIndex === primary?.ifIndex} vpn={a.ifIndex === data.vpn?.ifIndex} rates={rates} />
              ))}
            </div>
          )}
          {virtual.length > 0 && (
            <details className="net-virtual">
              <summary>Virtual adapters ({virtual.length})</summary>
              <div className="net-cards">
                {virtual.map((a) => (
                  <AdapterCard key={a.ifIndex} a={a} primary={a.ifIndex === primary?.ifIndex} vpn={a.ifIndex === data.vpn?.ifIndex} rates={rates} />
                ))}
              </div>
            </details>
          )}
        </>
      )}
      <h2 className="net-heading">Ethernet adapter settings</h2>
      {eth.data === null && !eth.error && <p className="muted">Reading adapter settings…</p>}
      {eth.error && <p className="muted">Couldn't read adapter settings: {eth.error}</p>}
      {eth.data && eth.data.adapters.length === 0 && <p className="muted">No wired adapters found.</p>}
      {eth.data && eth.data.adapters.length > 0 && (
        <div className="net-cards">
          {eth.data.adapters.map((a) => (
            <EthernetAdapterCard key={a.guid} a={a} />
          ))}
        </div>
      )}
    </section>
  );
}
