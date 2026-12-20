import type { JSX, ReactNode } from "react";
import type { NetAdapter } from "../../bindings";
import { Card, KeyValue, LineChart } from "../../components/ui";
import { formatBytes } from "../../lib/format";
import { rateChartMax, type NetSeries } from "../../lib/hardwareModel";
import { formatBitRate, kindLabel, linkSpeedText, wifiNoteText, type NetRates } from "../../lib/networkModel";
import { HwView, Readings } from "./HwParts";

type Row = { label: string; value: ReactNode };

function Lines({ items }: { items: string[] }) {
  return (
    <>
      {items.map((x) => (
        <div key={x}>{x}</div>
      ))}
    </>
  );
}

function dhcpText(a: NetAdapter): string {
  if (!a.dhcpEnabled) return "Off (static)";
  return a.dhcpServer ? `On · server ${a.dhcpServer}` : "On";
}

function wifiRows(a: NetAdapter): Row[] {
  const w = a.wifi;
  if (!w) return [];
  const rows: Row[] = [];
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

type Props = {
  adapter: NetAdapter;
  rates: NetRates | undefined;
  series: NetSeries | undefined;
};

export default function NetView({ adapter: a, rates, series }: Props): JSX.Element {
  const status: Row[] = [
    { label: "Status", value: a.connected ? "Connected" : "Disconnected" },
    { label: "Type", value: kindLabel(a.kind) },
  ];
  if (a.description) status.push({ label: "Description", value: a.description });
  if (a.connected) status.push({ label: "Link speed", value: linkSpeedText(a) });
  if (a.mac) status.push({ label: "MAC", value: a.mac });
  if (a.mtu !== null) status.push({ label: "MTU", value: String(a.mtu) });

  const addresses: Row[] = [];
  if (a.ipv4.length) addresses.push({ label: "IPv4", value: <Lines items={a.ipv4} /> });
  if (a.ipv6.length) addresses.push({ label: "IPv6", value: <Lines items={a.ipv6} /> });
  if (a.gateways.length) addresses.push({ label: "Gateway", value: <Lines items={a.gateways} /> });
  if (a.dnsServers.length) addresses.push({ label: "DNS servers", value: <Lines items={a.dnsServers} /> });
  if (a.dnsSuffix) addresses.push({ label: "DNS suffix", value: a.dnsSuffix });
  addresses.push({ label: "DHCP", value: dhcpText(a) });
  if (a.metric !== null) addresses.push({ label: "Metric", value: String(a.metric) });

  const now = [
    { label: "Download", value: rates === undefined ? "…" : formatBitRate(rates.down) },
    { label: "Upload", value: rates === undefined ? "…" : formatBitRate(rates.up) },
    { label: "Received", value: formatBytes(a.bytesReceived) },
    { label: "Sent", value: formatBytes(a.bytesSent) },
    { label: "Errors", value: `in ${a.errorsIn} · out ${a.errorsOut}` },
    { label: "Discards", value: `in ${a.discardsIn} · out ${a.discardsOut}` },
  ];

  const wifi = wifiRows(a);
  const down = series?.down ?? [];
  const up = series?.up ?? [];
  return (
    <HwView
      now={<Readings items={now} />}
      charts={
        <>
          <LineChart label="Download" series={down} max={rateChartMax(down)} format={formatBitRate} empty="—" />
          <LineChart label="Upload" series={up} max={rateChartMax(up)} format={formatBitRate} empty="—" />
        </>
      }
      info={
        <>
          <Card title="Adapter" headingLevel={3}>
            <KeyValue rows={status} />
          </Card>
          <Card title="Addresses" headingLevel={3}>
            <KeyValue rows={addresses} />
          </Card>
          {(wifi.length > 0 || a.wifiNote) && (
            <Card title="Wi-Fi" headingLevel={3}>
              <div className="hw-stack">
                {wifi.length > 0 && <KeyValue rows={wifi} />}
                {a.wifiNote && <p className="muted">{wifiNoteText(a.wifiNote)}</p>}
              </div>
            </Card>
          )}
        </>
      }
    />
  );
}
