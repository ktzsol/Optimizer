import type { JSX } from "react";
import type { DramTimings, MemoryDetails, SystemLoad, SystemSpecs } from "../../bindings";
import { Badge, Button, Card, KeyValue, LineChart, Notice } from "../../components/ui";
import { formatUsedOf, gdmCmdText, percentOf, timingsText, usageText } from "../../lib/dashboardModel";
import { chunk, kvRows, moduleTable, type LoadSeries } from "../../lib/hardwareModel";
import { moduleTempReadings, slotTable, type LiveRead } from "../../lib/hwDetailsModel";
import { memorySummaryRows, rawRegisterLines, timingRows, timingsHeader, xmpReminder } from "../../lib/specsText";
import { HwTable, HwView, PawnIoHelp, Readings, SensorNote, liveStatus } from "./HwParts";

const percent = (v: number) => `${Math.round(v)}%`;

function RawRegisters({ lines }: { lines: string[] }) {
  return (
    <details>
      <summary>Raw registers (for verification)</summary>
      <pre>{lines.join("\n")}</pre>
    </details>
  );
}

/** The DRAM timings block with all its states: reading, error, ok, driver missing, not elevated, busy or otherwise unavailable. */
function Timings({ timings, error, onRetry }: { timings: DramTimings | null; error: string | null; onRetry: () => void }) {
  let body: JSX.Element;
  const rawLines = timings === null ? [] : rawRegisterLines(timings);
  if (error) {
    body = (
      <>
        <p className="muted">{error}</p>
        <div>
          <Button onClick={onRetry}>Retry</Button>
        </div>
      </>
    );
  } else if (timings === null) {
    body = <p className="muted">Reading timings…</p>;
  } else {
    switch (timings.status) {
      case "ok":
        body = (
          <>
            <p>{timingsHeader(timings)}</p>
            {timings.controller !== null && <p className="muted">Controller: {timings.controller}</p>}
            {!timings.verified && (
              <p>
                <Badge tone="medium">Unverified on this CPU generation — compare with BIOS/CPU-Z</Badge>
              </p>
            )}
            {timings.detail !== null && <p className="muted">{timings.detail}</p>}
            <div className="hw-blocks">
              {chunk(timingRows(timings), 10).map((block, i) => (
                <KeyValue key={i} rows={kvRows(block)} />
              ))}
            </div>
            {rawLines.length > 0 && <RawRegisters lines={rawLines} />}
          </>
        );
        break;
      case "pawnIoMissing":
        body = <PawnIoHelp />;
        break;
      case "notElevated":
        body = <p className="muted">Run Optimizer as administrator to read timings.</p>;
        break;
      default:
        body = (
          <>
            <p className="muted">{timings.detail ?? "Timings are not available."}</p>
            {rawLines.length > 0 && <RawRegisters lines={rawLines} />}
            {(timings.status === "busy" || timings.status === "failed") && (
              <div>
                <Button onClick={onRetry}>Retry</Button>
              </div>
            )}
          </>
        );
    }
  }
  return (
    <Card title="Timings" headingLevel={3} className="hw-wide">
      <div className="hw-stack">
        {body}
        <p className="muted">Read-only via PawnIO; SPD/XMP/EXPO tables, FCLK/UCLK and voltages are not read.</p>
      </div>
    </Card>
  );
}

type Props = {
  specs: SystemSpecs | null;
  load: SystemLoad | null;
  series: LoadSeries;
  timings: DramTimings | null;
  timingsError: string | null;
  onRetryTimings: () => void;
  /** The on-demand memory readings (slots, module temperatures). */
  details: LiveRead<MemoryDetails>;
  /** "Live" / "Read at …" of the live sample laid over `details`; null before the first one. */
  liveText: string | null;
};

function ModuleTemps({ details, liveText }: { details: LiveRead<MemoryDetails>; liveText: string | null }) {
  const d = details.data;
  const temps = d === null ? [] : moduleTempReadings(d.moduleTemps);
  return (
    <Card title="Module temperatures" status={liveStatus(details, details.data?.sensorStatus === "ok" ? liveText : null)} headingLevel={3} data-card="memory-temps">
      {details.error !== null ? (
        <Notice tone="error" role="alert">
          {details.error}
        </Notice>
      ) : d === null ? null : (
        <div className="hw-stack">
          {temps.length > 0 && (
            <>
              <Readings items={temps} />
              <p className="muted">Sensors are listed by bus address; the slot each one belongs to cannot be read.</p>
            </>
          )}
          <SensorNote status={d.sensorStatus} what="memory" />
          {temps.length === 0 && d.sensorStatus === "ok" && <p className="muted">No module temperature sensors found.</p>}
        </div>
      )}
    </Card>
  );
}

function Slots({ details }: { details: LiveRead<MemoryDetails> }) {
  if (details.error !== null) return null;
  const table = details.data === null ? null : slotTable(details.data.slots);
  return (
    <Card title="Slots" headingLevel={3} className="hw-wide" data-card="memory-slots">
      {table === null ? <p className="muted">…</p> : table.rows.length === 0 ? <p className="muted">Nothing reported.</p> : <HwTable columns={table.columns} rows={table.rows} />}
    </Card>
  );
}

export default function MemoryView({ specs, load, series, timings, timingsError, onRetryTimings, details, liveText }: Props): JSX.Element {
  const pct = load === null ? null : percentOf(load.memoryUsedBytes, load.memoryTotalBytes);
  const mem = specs?.memory;
  const speed = mem?.configuredSpeedMts ?? mem?.ratedSpeedMts ?? null;
  const warn = pct !== null && Math.round(pct) >= 90;
  const now = [
    { label: "Used", value: load === null ? "…" : formatUsedOf(load.memoryUsedBytes, load.memoryTotalBytes) },
    { label: "Usage", value: load === null ? "…" : usageText(pct), warn },
  ];
  const reminder = specs === null ? null : xmpReminder(specs);
  const table = specs === null ? null : moduleTable(specs.memory.modules);
  // The summary already has a Speed row when the speed is known; the Timings and Gear-down rows moved here from the Now card.
  const summary = specs === null ? [] : kvRows(memorySummaryRows(specs));
  const installed = [
    ...summary,
    ...(summary.some((r) => r.label === "Speed") ? [] : [{ label: "Speed", value: specs === null ? "…" : speed ? `${speed} MT/s` : "—" }]),
    { label: "Timings", value: timingsError !== null && timings === null ? "Timings n/a" : timingsText(timings) },
    { label: "Gear-down", value: gdmCmdText(timings, timingsError !== null) },
  ];
  return (
    <HwView
      now={<Readings items={now} />}
      charts={<LineChart label="Memory usage" series={series.mem} max={100} format={percent} />}
      sensors={<ModuleTemps details={details} liveText={liveText} />}
      info={
        <>
          <Card title="Installed" headingLevel={3}>
            {specs === null || reminder === null ? (
              <p className="muted">…</p>
            ) : (
              <div className="hw-stack">
                <KeyValue rows={installed} />
                <Notice tone={reminder.likelyOff ? "warning" : "info"} role="note">
                  {reminder.text}
                </Notice>
              </div>
            )}
          </Card>
          <Card title="Modules" headingLevel={3} className="hw-wide">
            {table === null ? (
              <p className="muted">…</p>
            ) : table.rows.length === 0 ? (
              <p className="muted">Nothing reported.</p>
            ) : (
              <HwTable columns={table.columns} rows={table.rows} />
            )}
          </Card>
          <Slots details={details} />
          <Timings timings={timings} error={timingsError} onRetry={onRetryTimings} />
        </>
      }
    />
  );
}
