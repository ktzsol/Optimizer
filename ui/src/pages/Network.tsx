import type { ReactNode } from "react";
import type { EthernetAdapterSettings, NetAdapter } from "../bindings";
import { Button, Card, KeyValue, Notice, PageHeader, Pill, Section } from "../components/ui";
import { formatBytes } from "../lib/format";
import {
  connectivityText,
  dhcpText,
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
  wifiRows,
  type NetRates,
} from "../lib/networkModel";
import { useEthernetSettings } from "../lib/useEthernetSettings";
import { useNetworkStatus } from "../lib/useNetworkStatus";
import { Lines } from "./overview/HwParts";

type Row = { label: string; value: ReactNode };

function joined(list: string[]): string {
  return list.length ? list.join(", ") : "—";
}

function AdapterCard({ a, primary, vpn, rates }: { a: NetAdapter; primary: boolean; vpn: boolean; rates: Map<number, NetRates> }) {
  const rows: Row[] = [{ label: "Type", value: kindLabel(a.kind) }];
  if (a.connected) rows.push({ label: "Link speed", value: linkSpeedText(a) }, { label: "Live", value: ratesText(rates.get(a.ifIndex)) });
  if (a.mac) rows.push({ label: "MAC", value: a.mac });
  if (a.mtu !== null) rows.push({ label: "MTU", value: String(a.mtu) });
  if (a.ipv4.length) rows.push({ label: "IPv4", value: <Lines items={a.ipv4} /> });
  if (a.ipv6.length) rows.push({ label: "IPv6", value: <Lines items={a.ipv6} /> });
  if (a.gateways.length) rows.push({ label: "Gateway", value: <Lines items={a.gateways} /> });
  if (a.dnsServers.length) rows.push({ label: "DNS servers", value: <Lines items={a.dnsServers} /> });
  if (a.dnsSuffix) rows.push({ label: "DNS suffix", value: a.dnsSuffix });
  rows.push({ label: "DHCP", value: dhcpText(a) });
  if (a.metric !== null) rows.push({ label: "Metric", value: String(a.metric) });
  rows.push(
    { label: "Received", value: formatBytes(a.bytesReceived) },
    { label: "Sent", value: formatBytes(a.bytesSent) },
    { label: "Errors", value: `in ${a.errorsIn} · out ${a.errorsOut}` },
    { label: "Discards", value: `in ${a.discardsIn} · out ${a.discardsOut}` },
    ...wifiRows(a),
  );
  return (
    <Card
      className="net-card"
      headingLevel={3}
      title={a.name}
      status={
        <span className="net-status">
          {primary && <Pill dot>Primary</Pill>}
          {vpn && <Pill dot>VPN</Pill>}
          {a.connected ? (
            <Pill dot tone="good">
              Connected
            </Pill>
          ) : (
            <Pill dot>Disconnected</Pill>
          )}
        </span>
      }
    >
      {a.description && <p className="muted net-desc">{a.description}</p>}
      <KeyValue rows={rows} />
      {a.wifiNote && <p className="muted net-note">{wifiNoteText(a.wifiNote)}</p>}
    </Card>
  );
}

function EthernetAdapterCard({ a }: { a: EthernetAdapterSettings }) {
  const rows: Row[] = a.settings.map((x) => ({
    label: x.label,
    value: x.isDefault ? (
      <>
        {x.value} <span className="muted-inline">(driver default)</span>
      </>
    ) : (
      x.value
    ),
  }));
  return (
    <Card className="net-card" headingLevel={3} title={a.name}>
      {rows.length > 0 ? <KeyValue rows={rows} /> : <p className="muted">This driver offers none of these settings.</p>}
    </Card>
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
    connection.push(
      { label: "Internet", value: connectivityText(data.connectivity) },
      { label: "Metered", value: metered },
      { label: "VPN", value: vpnText(data.vpn) },
    );
    if (data.vpn) connection.push({ label: "Protocol", value: data.vpn.protocol ?? "Unknown" });
    connection.push(
      { label: "Adapter", value: `${uplink.name} · ${uplink.description}` },
      { label: "Link speed", value: linkSpeedText(uplink) },
      { label: "Download", value: r ? formatBitRate(r.down) : "…" },
      { label: "Upload", value: r ? formatBitRate(r.up) : "…" },
      { label: "IPv4", value: primary.ipv4.length ? <Lines items={primary.ipv4} /> : "—" },
      { label: "Gateway", value: joined(primary.gateways) },
      { label: "DNS provider", value: dnsProviderLabel(dnsProvider(dns.dnsServers, dns.gateways, dns === primary ? data.vpn : null), dnsEncryption(dns.dnsServers, dns.dnsDoh), false) },
      { label: "DNS servers", value: joined(dns.dnsServers) },
    );
    if (uplink.kind === "wifi" && uplink.wifi) {
      if (uplink.wifi.ssid) connection.push({ label: "Wi-Fi network", value: uplink.wifi.ssid });
      if (uplink.wifi.signalPercent !== null) connection.push({ label: "Signal", value: `${uplink.wifi.signalPercent}%` });
    }
  }

  return (
    <section className="page">
      <PageHeader
        title="Network"
        actions={<Button onClick={refresh}>Refresh</Button>}
      >
        Adapters, addresses and live traffic. Read-only.
      </PageHeader>
      {error && data === null && (
        <Notice tone="error" role="alert" className="net-error">
          <p>{error}</p>
          <Button onClick={refresh}>Retry</Button>
        </Notice>
      )}
      {error && data !== null && <p className="muted">Last refresh failed: {error}</p>}
      {data === null && !error && <p className="muted">Reading network adapters…</p>}
      {data && (
        <>
          <Section title="Connection">
            {primary || uplink ? (
              <Card>
                <KeyValue rows={connection} />
              </Card>
            ) : (
              <p className="muted">No active connection.</p>
            )}
          </Section>
          <Section title="Adapters">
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
          </Section>
        </>
      )}
      <Section title="Ethernet adapter settings">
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
      </Section>
    </section>
  );
}
