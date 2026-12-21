import { useState, type JSX, type ReactNode } from "react";
import type { SensorAccess } from "../../bindings";
import { Button, Card, Pill, ProgressBar } from "../../components/ui";
import { cx } from "../../components/ui/Button";
import { isPending, readAtText, sensorNoteText, type LiveRead, type Reading } from "../../lib/hwDetailsModel";

export type { Reading };

/** One line per item, for a KeyValue cell that lists several values (addresses, gateways, DNS servers). */
export function Lines({ items }: { items: string[] }): JSX.Element {
  return (
    <>
      {items.map((x) => (
        <div key={x}>{x}</div>
      ))}
    </>
  );
}

/** A grid of tiles: the muted label above, the value below (optionally a note and a bar). Tiles wrap; nothing widens the grid. */
export function Readings({ items, size = "regular" }: { items: Reading[]; size?: "regular" | "large" }): JSX.Element {
  return (
    <dl className={cx("hw-readings", size === "large" && "large")}>
      {items.map((r) => (
        <div key={r.label} className="hw-reading">
          <dt>{r.label}</dt>
          <dd>
            <span className={cx("hw-reading-value", r.warn && "hw-warn")}>
              {r.pill !== undefined ? (
                <Pill dot tone={r.pill === "ok" ? "good" : r.pill === "warn" ? "warn" : "neutral"}>
                  {r.value}
                </Pill>
              ) : (
                r.value
              )}
            </span>
            {r.bar !== undefined && (
              <ProgressBar value={r.bar} tone={r.warn ? "warn" : "default"} role="meter" aria-label={r.label} aria-valuetext={r.note ?? r.value} />
            )}
            {r.note !== undefined && <span className="hw-reading-note">{r.note}</span>}
          </dd>
        </div>
      ))}
    </dl>
  );
}

export type HwViewProps = {
  /** Title of the top card; "Now" by default. */
  nowTitle?: string;
  /** Card status slot of the top card. */
  nowStatus?: ReactNode;
  /** Body of the top card; omitted: no top card. */
  now?: ReactNode;
  /** LineChart elements; omitted: no "Last 60 seconds" card. */
  charts?: ReactNode;
  /** Further full-width monitoring cards (headingLevel 3). */
  sensors?: ReactNode;
  /** Specification cards (headingLevel 3); `.hw-wide` opts a card into the full width. */
  info?: ReactNode;
};

/** The status slot of a card fed by an on-demand reading: when it was read, or that the first read is running. */
export function readStatus(r: LiveRead<unknown>): ReactNode {
  const text = r.data !== null ? readAtText(r.at) : isPending(r) ? "Reading sensors…" : null;
  return text === null ? undefined : <span className="hw-status">{text}</span>;
}

/** Status slot of a card whose figures may be live: `liveText` when there is one, else the snapshot's status. */
export function liveStatus(details: LiveRead<unknown>, liveText: string | null): ReactNode {
  return liveText === null ? readStatus(details) : <span className="hw-status">{liveText}</span>;
}

const has = (n: ReactNode): boolean => n !== undefined && n !== null && n !== false;

/** The one layout of every hardware tab: live monitoring on top (now, charts, sensors), specification cards below. */
export function HwView({ nowTitle = "Now", nowStatus, now, charts, sensors, info }: HwViewProps): JSX.Element {
  return (
    <>
      {(has(now) || has(charts) || has(sensors)) && (
        <div className="hw-monitor">
          {has(now) && (
            <Card title={nowTitle} status={nowStatus} headingLevel={3}>
              {now}
            </Card>
          )}
          {has(charts) && (
            <Card title="Last 60 seconds" headingLevel={3}>
              <div className="hw-charts">{charts}</div>
            </Card>
          )}
          {sensors}
        </div>
      )}
      {has(info) && <div className="hw-info">{info}</div>}
    </>
  );
}

/** A table of short text cells: a normal table when the card is wide, one label/value block per row when it is narrow. */
export function HwTable({
  columns,
  rows,
  rowClassName,
}: {
  columns: string[];
  rows: ReactNode[][];
  rowClassName?: (row: number) => string | undefined;
}): JSX.Element {
  return (
    <div className="hw-table-wrap">
      <table className="hw-table">
        <thead>
          <tr>
            {columns.map((c) => (
              <th key={c} scope="col">
                {c}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, r) => (
            <tr key={r} className={rowClassName?.(r)}>
              {row.map((v, c) => (
                <td key={c} data-label={columns[c]}>
                  {v}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

const PAWNIO_URL = "https://pawnio.eu";
const PAWNIO_INSTALL = "winget install --id namazso.PawnIO --exact";

/** The PawnIO driver is missing: where to get it and the install command, with a Copy button. */
export function PawnIoHelp({ subject = "timings" }: { subject?: "timings" | "sensors" }): JSX.Element {
  const [copied, setCopied] = useState(false);
  function copyInstall() {
    navigator.clipboard
      .writeText(PAWNIO_INSTALL)
      .then(() => setCopied(true))
      .catch(() => setCopied(false));
  }
  return (
    <>
      <p className="muted">
        The installer normally sets up PawnIO; it may be missing if Optimizer was installed offline. {subject === "timings" ? "Timings need" : "These readings need"} the PawnIO driver (used by ZenTimings, LibreHardwareMonitor). Get it from {PAWNIO_URL} or run:
      </p>
      <p>
        <code>{PAWNIO_INSTALL}</code>{" "}
        <Button size="small" onClick={copyInstall}>
          {copied ? "Copied" : "Copy"}
        </Button>
      </p>
    </>
  );
}

/** Why a sensor group is empty: a muted sentence, or the PawnIO instructions; nothing when the sensors work. */
export function SensorNote({ status, what }: { status: SensorAccess; what: "cpu" | "memory" }): JSX.Element | null {
  if (status === "pawnIoMissing") {
    return (
      <div className="hw-stack">
        <PawnIoHelp subject="sensors" />
      </div>
    );
  }
  const text = sensorNoteText(status, what);
  return text === null ? null : <p className="muted">{text}</p>;
}
