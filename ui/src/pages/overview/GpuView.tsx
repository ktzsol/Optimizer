import type { JSX } from "react";
import type { GpuSensors, SystemLoad, SystemSpecs } from "../../bindings";
import { Card, KeyValue, LineChart, Notice } from "../../components/ui";
import { formatGhz, formatMhz, formatTempC, formatUsedOf, formatWatts, usageText } from "../../lib/dashboardModel";
import { kvRows, type LoadSeries } from "../../lib/hardwareModel";
import { niceMax } from "../../lib/history";
import { gpuIdentityRows, gpuSensorReadings, type LiveRead } from "../../lib/hwDetailsModel";
import { gpuRows } from "../../lib/specsText";
import { HwView, Readings, liveStatus } from "./HwParts";

const GB = 1024 ** 3;
const percent = (v: number) => `${Math.round(v)}%`;
const celsius = (v: number) => `${Math.round(v)} °C`;
const gigabytes = (v: number) => `${v.toFixed(1)} GB`;

type Props = {
  specs: SystemSpecs | null;
  load: SystemLoad | null;
  series: LoadSeries;
  /** The on-demand graphics card sensors (one entry per card). */
  details: LiveRead<GpuSensors[]>;
  /** "Live" / "Read at …" of the live sample laid over `details`; null before the first one. */
  liveText: string | null;
};

/** One "Sensors" card per graphics card (the card's name is added when there are several). */
function SensorCards({ details, liveText }: { details: LiveRead<GpuSensors[]>; liveText: string | null }) {
  const status = liveStatus(details, liveText);
  if (details.error !== null || details.data === null || details.data.length === 0) {
    return (
      <Card title="Sensors" status={status} headingLevel={3} data-card="gpu-sensors">
        {details.error !== null ? (
          <Notice tone="error" role="alert">
            {details.error}
          </Notice>
        ) : details.data === null ? null : (
          <p className="muted">No graphics card sensors found.</p>
        )}
      </Card>
    );
  }
  const several = details.data.length > 1;
  return (
    <>
      {details.data.map((g, i) => (
        <Card key={i} title={several ? `Sensors: ${g.name ?? `Graphics card ${i + 1}`}` : "Sensors"} status={status} headingLevel={3} data-card="gpu-sensors">
          <Readings items={gpuSensorReadings(g)} />
        </Card>
      ))}
    </>
  );
}

export default function GpuView({ specs, load, series, details, liveText }: Props): JSX.Element {
  const warn = load !== null && load.gpuPercent !== null && Math.round(load.gpuPercent) >= 90;
  const dash = (f: (l: SystemLoad) => string) => (load === null ? "…" : f(load));
  const now = [
    { label: "Usage", value: dash((l) => (l.gpuSupported ? usageText(l.gpuPercent) : "—")), warn },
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
          <KeyValue rows={[...kvRows(gpuRows(g)), ...gpuIdentityRows(g.name, details.data)]} />
        </Card>
      ))
    );
  return (
    <HwView
      now={<Readings items={now} />}
      charts={
        <>
          <LineChart label="GPU usage" series={series.gpu} max={100} format={percent} empty="—" />
          <LineChart label="GPU temperature" series={series.gpuTemp} max={niceMax(series.gpuTemp, 100)} format={celsius} empty="—" />
          <LineChart label="VRAM used" series={series.gpuVram} max={vramMax} format={gigabytes} empty="—" />
        </>
      }
      sensors={<SensorCards details={details} liveText={liveText} />}
      info={cards}
    />
  );
}
