import type { JSX } from "react";
import type { CpuDetails, CpuTopology, SystemLoad, SystemSpecs } from "../../bindings";
import { Card, Chip, KeyValue, LineChart, Notice } from "../../components/ui";
import {
  formatGhz,
  formatTempC,
  formatUptime,
  formatWatts,
  heatFill,
  heatGridColumns,
  heatText,
  heatmapHeight,
  HEATMAP_COLUMNS,
  latestThreads,
  threadGroups,
  usageText,
} from "../../lib/dashboardModel";
import { chunk, kvRows, threadBlocks, threadPeaks, type LoadSeries } from "../../lib/hardwareModel";
import { niceMax } from "../../lib/history";
import { coreTable, smuGroups, type LiveRead } from "../../lib/hwDetailsModel";
import { cpuRows, hex } from "../../lib/specsText";
import { HwTable, HwView, Readings, SensorNote, readStatus } from "./HwParts";

const percent = (v: number) => `${Math.round(v)}%`;
const celsius = (v: number) => `${Math.round(v)} °C`;
const watts = (v: number) => `${Math.round(v)} W`;

/** Per-thread CPU use for the newest sample: one cell per logical processor (labelled with its index), grouped by CCD or P/E cores. */
function ThreadGrid({ threads, topology }: { threads: number[] | null; topology: CpuTopology | null }) {
  const n = threads?.length ?? (navigator.hardwareConcurrency || 0);
  const cols = heatGridColumns(n);
  const dense = n > 32;
  const groups = threadGroups(topology, n);
  return (
    <div className="mon-cpu-cells">
      <div
        className={dense ? "heat-groups dense" : "heat-groups"}
        role="img"
        aria-label={
          threads
            ? `CPU use per thread, ${n} threads${groups.length > 1 ? `, ${groups.map((g) => `${g.label} ${g.threads.length}`).join(", ")}` : ""}`
            : "CPU use per thread, waiting for data"
        }
      >
        {groups.map((g) => (
          <div key={g.label || "all"} className="heat-group">
            {g.label && <span className="heat-group-label">{g.label}</span>}
            <div className="heat-grid" style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}>
              {g.threads.map((i) =>
                threads ? (
                  <div
                    key={i}
                    className="heat-cell"
                    title={`Thread ${i}: ${Math.round(threads[i])}%`}
                    style={{ background: heatFill(threads[i]), color: heatText(threads[i]) }}
                  >
                    {dense ? null : i}
                  </div>
                ) : (
                  <div key={i} className="heat-cell" title={`Thread ${i}`}>
                    {dense ? null : i}
                  </div>
                ),
              )}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

function ThreadHistory({ history }: { history: (number | null)[][] }) {
  const n = history.length > 0 ? history[history.length - 1].length : 0;
  const seconds = HEATMAP_COLUMNS * 2;
  const shown = history.length > HEATMAP_COLUMNS ? history.slice(history.length - HEATMAP_COLUMNS) : history;
  const offset = HEATMAP_COLUMNS - shown.length;
  return (
    <div className="mon-heat">
      {n > 0 && (
        <svg
          className="heatmap"
          role="img"
          aria-label={`CPU use per thread, ${n} threads, last ${seconds} seconds`}
          viewBox={`0 0 ${HEATMAP_COLUMNS} ${n}`}
          preserveAspectRatio="none"
          shapeRendering="crispEdges"
          style={{ height: `${heatmapHeight(n)}px` }}
        >
          {shown.map((sample, i) =>
            sample.length !== n
              ? null
              : sample.map((raw, t) => {
                  const v = raw ?? 0;
                  return (
                    <rect key={`${i}-${t}`} x={offset + i} y={t} width={1} height={1} fill={heatFill(v)}>
                      {i === shown.length - 1 && <title>{`Thread ${t}: ${Math.round(v)}%`}</title>}
                    </rect>
                  );
                }),
          )}
        </svg>
      )}
      <span className="mon-heat-detail">{n === 0 ? "…" : `${n} threads · last ${seconds} s`}</span>
    </div>
  );
}

/** Thread, Usage and Peak (60 s) for every logical processor, cut into 2 to 4 side-by-side blocks. */
function ThreadTable({ threads, history }: { threads: number[]; history: (number | null)[][] }) {
  const n = threads.length;
  const peaks = threadPeaks(history, n);
  return (
    <div className="hw-blocks">
      {threadBlocks(n).map((block) => (
        <table key={block[0]} className="hw-thread-table">
          <thead>
            <tr>
              <th scope="col">Thread</th>
              <th scope="col" className="num">
                Usage
              </th>
              <th scope="col" className="num">
                Peak (60 s)
              </th>
            </tr>
          </thead>
          <tbody>
            {block.map((t) => (
              <tr key={t}>
                <td className="nw">{t}</td>
                <td className="num">{Math.round(threads[t])}%</td>
                <td className="num">{peaks[t] === null ? "—" : `${Math.round(peaks[t]!)}%`}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ))}
    </div>
  );
}

type Props = {
  specs: SystemSpecs | null;
  load: SystemLoad | null;
  topology: CpuTopology | null;
  /** The topology request finished (with data or an error): until then the thread grid shows empty cells. */
  topologySettled: boolean;
  series: LoadSeries;
  /** false: temperature and power cannot be read, so say why instead of showing a dash. */
  elevated: boolean | null;
  /** The on-demand processor readings (microcode, internal sensors, per-core table). */
  details: LiveRead<CpuDetails>;
};

function InternalSensors({ details }: { details: LiveRead<CpuDetails> }) {
  const d = details.data;
  const groups = d === null ? [] : smuGroups(d);
  return (
    <Card title="Internal sensors" status={readStatus(details)} headingLevel={3} data-card="cpu-sensors">
      {details.error !== null ? (
        <Notice tone="error" role="alert">
          {details.error}
        </Notice>
      ) : d === null ? null : (
        <div className="hw-stack">
          {groups.length > 0 && (
            <div className="hw-groups">
              {groups.map((g) => (
                <div key={g.title}>
                  <h4 className="hw-group-title">{g.title}</h4>
                  <Readings items={g.items} />
                </div>
              ))}
            </div>
          )}
          <SensorNote status={d.sensorStatus} what="cpu" />
          {groups.length === 0 && d.sensorStatus === "ok" && <p className="muted">This processor reports no internal sensors.</p>}
        </div>
      )}
    </Card>
  );
}

function Cores({ details }: { details: LiveRead<CpuDetails> }) {
  if (details.error !== null) return null;
  const d = details.data;
  const table = d === null ? null : coreTable(d);
  return (
    <Card title="Cores" status={readStatus(details)} headingLevel={3} data-card="cpu-cores">
      {table === null ? null : table.rows.length === 0 ? <p className="muted">No core readings.</p> : <HwTable columns={table.columns} rows={table.rows} />}
    </Card>
  );
}

export default function CpuView({ specs, load, topology, topologySettled, series, elevated, details }: Props): JSX.Element {
  const processor =
    specs === null
      ? null
      : [
          ...cpuRows(specs).filter(([label]) => label !== "Instructions"),
          ...(details.data?.microcodeRevision == null ? [] : [["Microcode", `0x${hex(details.data.microcodeRevision, 8)}`] as [string, string]]),
        ];
  const instructions = specs?.cpu.instructions ?? [];
  const latest = load === null ? null : latestThreads(load.cpuThreadHistory);
  const warn = load !== null && load.cpuPercent !== null && Math.round(load.cpuPercent) >= 90;
  const needsAdmin = elevated === false;
  const unavailable = needsAdmin ? "Needs administrator" : "—";
  const wait = (f: (l: SystemLoad) => string) => (load === null ? "…" : f(load));
  const now = [
    { label: "Usage", value: wait((l) => usageText(l.cpuPercent)), warn },
    { label: "Clock", value: wait((l) => formatGhz(l.cpuMhz)) },
    { label: "Temperature", value: wait((l) => (l.cpuTempC === null ? unavailable : formatTempC(l.cpuTempC))) },
    { label: "Power", value: wait((l) => (l.cpuPowerW === null ? unavailable : formatWatts(l.cpuPowerW))) },
    { label: "Uptime", value: wait((l) => formatUptime(l.uptimeSecs)) },
  ];
  return (
    <HwView
      now={<Readings items={now} />}
      charts={
        <>
          <LineChart label="CPU usage" series={series.cpu} max={100} format={percent} />
          <LineChart label="CPU temperature" series={series.cpuTemp} max={niceMax(series.cpuTemp, 100)} format={celsius} empty={unavailable} />
          <LineChart label="CPU power" series={series.cpuPower} max={niceMax(series.cpuPower, 100)} format={watts} empty={unavailable} />
        </>
      }
      sensors={
        <>
          <Card title="Threads" headingLevel={3}>
            <div className="hw-stack">
              <div className="hw-pair">
                <ThreadGrid threads={topologySettled ? latest : null} topology={topology} />
                <ThreadHistory history={load?.cpuThreadHistory ?? []} />
              </div>
              {latest !== null && <ThreadTable threads={latest} history={load?.cpuThreadHistory ?? []} />}
            </div>
          </Card>
          <InternalSensors details={details} />
          <Cores details={details} />
        </>
      }
      info={
        <>
          <Card title="Processor" headingLevel={3}>
            {processor === null ? (
              <p className="muted">…</p>
            ) : (
              <div className="hw-blocks hw-blocks-roomy">
                {chunk(processor, Math.ceil(processor.length / 2)).map((block, i) => (
                  <KeyValue key={i} rows={kvRows(block)} />
                ))}
              </div>
            )}
          </Card>
          <Card title="Instruction sets" headingLevel={3}>
            {specs === null ? (
              <p className="muted">…</p>
            ) : instructions.length === 0 ? (
              <p className="muted">Nothing reported.</p>
            ) : (
              <div className="hw-chips">
                {instructions.map((x) => (
                  <Chip key={x}>{x}</Chip>
                ))}
              </div>
            )}
          </Card>
        </>
      }
    />
  );
}
