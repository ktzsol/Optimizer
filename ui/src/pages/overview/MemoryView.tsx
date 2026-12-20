import { useState, type JSX } from "react";
import type { DramTimings, SystemLoad, SystemSpecs } from "../../bindings";
import { Badge, Button, Card, KeyValue, LineChart, Notice } from "../../components/ui";
import { formatUsedOf, gdmCmdText, percentOf, timingsText, usageText } from "../../lib/dashboardModel";
import { chunk, kvRows, moduleTable, type LoadSeries } from "../../lib/hardwareModel";
import { memorySummaryRows, rawRegisterLines, timingRows, timingsHeader, xmpReminder } from "../../lib/specsText";

const percent = (v: number) => `${Math.round(v)}%`;

const PAWNIO_URL = "https://pawnio.eu";
const PAWNIO_INSTALL = "winget install --id namazso.PawnIO --exact";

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
  const [copied, setCopied] = useState(false);
  function copyInstall() {
    navigator.clipboard
      .writeText(PAWNIO_INSTALL)
      .then(() => setCopied(true))
      .catch(() => setCopied(false));
  }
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
        body = (
          <>
            <p className="muted">
              The installer normally sets up PawnIO; it may be missing if Optimizer was installed offline. Timings need the PawnIO driver (used by ZenTimings, LibreHardwareMonitor). Get it from {PAWNIO_URL} or run:
            </p>
            <p>
              <code>{PAWNIO_INSTALL}</code>{" "}
              <Button size="small" onClick={copyInstall}>
                {copied ? "Copied" : "Copy"}
              </Button>
            </p>
          </>
        );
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
};

export default function MemoryView({ specs, load, series, timings, timingsError, onRetryTimings }: Props): JSX.Element {
  const pct = load === null ? null : percentOf(load.memoryUsedBytes, load.memoryTotalBytes);
  const mem = specs?.memory;
  const speed = mem?.configuredSpeedMts ?? mem?.ratedSpeedMts ?? null;
  const warn = pct !== null && Math.round(pct) >= 90;
  const now = [
    { label: "Used", value: load === null ? "…" : formatUsedOf(load.memoryUsedBytes, load.memoryTotalBytes) },
    { label: "Usage", value: <span className={warn ? "hw-warn" : undefined}>{load === null ? "…" : usageText(pct)}</span> },
    { label: "Speed", value: specs === null ? "…" : speed ? `${speed} MT/s` : "—" },
    { label: "Timings", value: timingsError !== null && timings === null ? "Timings n/a" : timingsText(timings) },
    { label: "Gear-down", value: gdmCmdText(timings, timingsError !== null) },
  ];
  const reminder = specs === null ? null : xmpReminder(specs);
  const table = specs === null ? null : moduleTable(specs.memory.modules);
  return (
    <>
      <Card title="Now" headingLevel={3}>
        <div className="hw-stack">
          <KeyValue rows={now} />
          <LineChart label="Memory usage" series={series.mem} max={100} format={percent} />
        </div>
      </Card>
      <Card title="Installed" headingLevel={3}>
        {specs === null || reminder === null ? (
          <p className="muted">…</p>
        ) : (
          <div className="hw-stack">
            <KeyValue rows={kvRows(memorySummaryRows(specs))} />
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
          <div className="hw-table-wrap">
            <table className="hw-table">
              <thead>
                <tr>
                  {table.columns.map((c) => (
                    <th key={c} scope="col">
                      {c}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {table.rows.map((row, r) => (
                  <tr key={r}>
                    {row.map((v, c) => (
                      <td key={c} data-label={table.columns[c]}>
                        {v}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
      <Timings timings={timings} error={timingsError} onRetry={onRetryTimings} />
    </>
  );
}
