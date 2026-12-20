import type { JSX } from "react";
import type { SystemLoad, SystemSpecs } from "../../bindings";
import { Card, KeyValue, LineChart } from "../../components/ui";
import { formatGhz, formatMhz, formatTempC, formatUsedOf, formatWatts, usageText } from "../../lib/dashboardModel";
import { kvRows, type LoadSeries } from "../../lib/hardwareModel";
import { niceMax } from "../../lib/history";
import { gpuRows } from "../../lib/specsText";

const GB = 1024 ** 3;
const percent = (v: number) => `${Math.round(v)}%`;
const celsius = (v: number) => `${Math.round(v)} °C`;
const gigabytes = (v: number) => `${v.toFixed(1)} GB`;

type Props = {
  specs: SystemSpecs | null;
  load: SystemLoad | null;
  series: LoadSeries;
};

export default function GpuView({ specs, load, series }: Props): JSX.Element {
  const warn = load !== null && load.gpuPercent !== null && Math.round(load.gpuPercent) >= 90;
  const dash = (f: (l: SystemLoad) => string) => (load === null ? "…" : f(load));
  const now = [
    { label: "Usage", value: <span className={warn ? "hw-warn" : undefined}>{dash((l) => (l.gpuSupported ? usageText(l.gpuPercent) : "—"))}</span> },
    { label: "Clock", value: dash((l) => formatGhz(l.gpuMhz)) },
    { label: "Temperature", value: dash((l) => formatTempC(l.gpuTempC)) },
    { label: "VRAM", value: dash((l) => formatUsedOf(l.gpuVramUsedBytes, l.gpuVramTotalBytes)) },
    { label: "VRAM clock", value: dash((l) => formatMhz(l.gpuMemMhz)) },
    { label: "Power", value: dash((l) => formatWatts(l.gpuPowerW)) },
  ];
  const vramMax = load !== null && load.gpuVramTotalBytes !== null && load.gpuVramTotalBytes > 0 ? load.gpuVramTotalBytes / GB : niceMax(series.gpuVram, 1);
  const cards =
    specs === null ? (
      <Card title="Graphics card" headingLevel={3}>
        <p className="muted">…</p>
      </Card>
    ) : specs.gpus.length === 0 ? (
      <Card title="Graphics card" headingLevel={3}>
        <p className="muted">No graphics adapters found.</p>
      </Card>
    ) : (
      specs.gpus.map((g, i) => (
        <Card key={i} title={specs.gpus.length > 1 ? `Graphics card ${i + 1}` : "Graphics card"} headingLevel={3}>
          <KeyValue rows={kvRows(gpuRows(g))} />
        </Card>
      ))
    );
  return (
    <>
      {cards}
      <Card title="Now" headingLevel={3}>
        <KeyValue rows={now} />
      </Card>
      <Card title="Last 60 seconds" headingLevel={3} className="hw-wide">
        <div className="hw-charts">
          <LineChart label="GPU usage" series={series.gpu} max={100} format={percent} empty="—" />
          <LineChart label="GPU temperature" series={series.gpuTemp} max={niceMax(series.gpuTemp, 100)} format={celsius} empty="—" />
          <LineChart label="VRAM used" series={series.gpuVram} max={vramMax} format={gigabytes} empty="—" />
        </div>
      </Card>
    </>
  );
}
