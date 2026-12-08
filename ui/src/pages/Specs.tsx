import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type DiskDetail, type DramTimings, type SystemSpecs } from "../bindings";
import { describeError } from "../lib/errors";
import { useLatestRequest } from "../lib/useLatestRequest";
import {
  boardRows,
  cpuRows,
  diskHealthRows,
  formatBytes,
  formatSpecsText,
  gpuRows,
  memorySummaryRows,
  moduleRows,
  moduleTitle,
  osRows,
  rawRegisterLines,
  timingRows,
  timingsHeader,
  xmpReminder,
  type Row,
} from "../lib/specsText";

const DASH = "—";

const TABS = ["CPU", "Mainboard", "Memory", "Graphics", "Storage", "System"] as const;
type Tab = (typeof TABS)[number];

function Grid({ rows }: { rows: Row[] }) {
  if (rows.length === 0) return <p className="muted">Nothing reported.</p>;
  return (
    <dl className="spec-grid">
      {rows.map(([label, value]) => (
        <div key={label} className="spec-row">
          <dt>{label}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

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

function Timings({ timings, error, onRetry }: { timings: DramTimings | null; error: string | null; onRetry: () => void }) {
  const [copied, setCopied] = useState(false);
  function copyInstall() {
    navigator.clipboard
      .writeText(PAWNIO_INSTALL)
      .then(() => setCopied(true))
      .catch(() => setCopied(false));
  }
  let body: React.ReactNode;
  const rawLines = timings === null ? [] : rawRegisterLines(timings);
  if (error) {
    body = (
      <>
        <p className="muted">{error}</p>
        <button type="button" className="button" onClick={onRetry}>
          Retry
        </button>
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
                <span className="badge medium">Unverified on this CPU generation — compare with BIOS/CPU-Z</span>
              </p>
            )}
            {timings.detail !== null && <p className="muted">{timings.detail}</p>}
            <Grid rows={timingRows(timings)} />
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
              <button type="button" className="button" onClick={copyInstall}>
                {copied ? "Copied" : "Copy"}
              </button>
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
              <button type="button" className="button" onClick={onRetry}>
                Retry
              </button>
            )}
          </>
        );
    }
  }
  return (
    <div className="spec-card">
      <h3>Timings</h3>
      {body}
      <p className="muted">Read-only via PawnIO; SPD/XMP/EXPO tables, FCLK/UCLK and voltages are not read.</p>
    </div>
  );
}

const DISK_STATUS_NOTE: Record<DiskDetail["healthStatus"], string | null> = {
  ok: null,
  needsAdmin: "Run Optimizer as administrator to read drive health.",
  notReported: "This drive doesn't report health data (common for USB, RAID and virtual disks).",
  failed: "Drive health could not be read.",
};

function DriveHealth({ details, error, onRetry }: { details: DiskDetail[] | null; error: string | null; onRetry: () => void }) {
  if (error) {
    return (
      <>
        <p className="muted">{error}</p>
        <button type="button" className="button" onClick={onRetry}>
          Retry
        </button>
      </>
    );
  }
  if (details === null) return <p className="muted">Reading drive health…</p>;
  return (
    <>
      {details.map((d, i) => {
        const note = DISK_STATUS_NOTE[d.healthStatus];
        const rows = diskHealthRows(d);
        return (
          <div key={i} className="spec-card">
            <h3>{d.disk.model ?? `Disk ${i + 1}`}</h3>
            {rows.length > 0 && <Grid rows={rows} />}
            {note !== null && <p className="muted">{note}</p>}
            {d.dram !== null && <p className="muted">DRAM verdict is inferred from the drive's host-memory-buffer request.</p>}
          </div>
        );
      })}
    </>
  );
}

function Panel({
  specs,
  tab,
  timings,
  timingsError,
  onRetryTimings,
  diskDetails,
  diskError,
  onRetryDisks,
}: {
  specs: SystemSpecs;
  tab: Tab;
  timings: DramTimings | null;
  timingsError: string | null;
  onRetryTimings: () => void;
  diskDetails: DiskDetail[] | null;
  diskError: string | null;
  onRetryDisks: () => void;
}) {
  switch (tab) {
    case "CPU":
      return <Grid rows={cpuRows(specs)} />;
    case "Mainboard":
      return <Grid rows={boardRows(specs)} />;
    case "Memory": {
      const r = xmpReminder(specs);
      return (
        <>
          <Grid rows={memorySummaryRows(specs)} />
          <p className={r.likelyOff ? "notice" : "notice info"} role="note">
            {r.text}
          </p>
          {specs.memory.modules.map((m, i) => (
            <div key={i} className="spec-card">
              <h3>{moduleTitle(m)}</h3>
              <Grid rows={moduleRows(m).filter(([label]) => label !== "Slot")} />
            </div>
          ))}
          <Timings timings={timings} error={timingsError} onRetry={onRetryTimings} />
        </>
      );
    }
    case "Graphics":
      return specs.gpus.length === 0 ? (
        <p className="muted">No graphics adapters found.</p>
      ) : (
        <>
          {specs.gpus.map((g, i) => (
            <div key={i} className="spec-card">
              <Grid rows={gpuRows(g)} />
            </div>
          ))}
        </>
      );
    case "Storage":
      return specs.disks.length === 0 ? (
        <p className="muted">No physical disks reported.</p>
      ) : (
        <>
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Model</th>
                  <th>Size</th>
                  <th>Type</th>
                  <th>Bus</th>
                  <th>Firmware</th>
                </tr>
              </thead>
              <tbody>
                {specs.disks.map((d, i) => (
                  <tr key={i}>
                    <td>{d.model ?? DASH}</td>
                    <td className="nw">{d.sizeBytes === null ? DASH : formatBytes(d.sizeBytes)}</td>
                    <td className="nw">{d.mediaType ?? DASH}</td>
                    <td className="nw">{d.busType ?? DASH}</td>
                    <td>{d.firmware ?? DASH}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <DriveHealth details={diskDetails} error={diskError} onRetry={onRetryDisks} />
        </>
      );
    case "System":
      return <Grid rows={osRows(specs)} />;
  }
}

export default function Specs() {
  const [specs, setSpecs] = useState<SystemSpecs | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>("CPU");
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const copyTimer = useRef<number | undefined>(undefined);
  const [timings, setTimings] = useState<DramTimings | null>(null);
  const [timingsError, setTimingsError] = useState<string | null>(null);
  const timingsRequested = useRef(false);
  const [diskDetails, setDiskDetails] = useState<DiskDetail[] | null>(null);
  const [diskError, setDiskError] = useState<string | null>(null);
  const diskRequested = useRef(false);
  const beginDisks = useLatestRequest();

  const load = useCallback(() => {
    setLoading(true);
    setError(null);
    commands
      .systemSpecs()
      .then(setSpecs)
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setLoading(false));
  }, []);

  const loadTimings = useCallback(() => {
    timingsRequested.current = true;
    setTimings(null);
    setTimingsError(null);
    commands
      .dramTimings()
      .then(setTimings)
      .catch((e: unknown) => setTimingsError(describeError(e)));
  }, []);

  const loadDisks = useCallback(() => {
    diskRequested.current = true;
    setDiskDetails(null);
    setDiskError(null);
    const current = beginDisks();
    commands
      .diskHealth()
      .then((d) => {
        if (current()) setDiskDetails(d);
      })
      .catch((e: unknown) => {
        if (current()) setDiskError(describeError(e));
      });
  }, [beginDisks]);

  // Drive health is read lazily: first time the Storage tab opens.
  useEffect(() => {
    if (tab === "Storage" && !diskRequested.current) loadDisks();
  }, [tab, loadDisks]);

  // Timings are read lazily: first time the Memory tab opens.
  useEffect(() => {
    if (tab === "Memory" && !timingsRequested.current) loadTimings();
  }, [tab, loadTimings]);

  const refresh = useCallback(() => {
    load();
    if (timingsRequested.current) loadTimings();
    if (diskRequested.current) loadDisks();
  }, [load, loadTimings, loadDisks]);

  useEffect(() => {
    load();
    return () => window.clearTimeout(copyTimer.current);
  }, [load]);

  function copy() {
    if (!specs) return;
    setCopyError(null);
    navigator.clipboard
      .writeText(formatSpecsText(specs, timings, diskDetails))
      .then(() => {
        setCopied(true);
        window.clearTimeout(copyTimer.current);
        copyTimer.current = window.setTimeout(() => setCopied(false), 2000);
      })
      .catch((e: unknown) => setCopyError(`Could not copy: ${describeError(e)}`));
  }

  return (
    <section>
      <div className="title-row">
        <h1>System</h1>
        <div className="actions">
          <button type="button" className="button" disabled={loading} onClick={refresh}>
            Refresh
          </button>
          <button type="button" className="button" disabled={!specs} onClick={copy}>
            {copied ? "Copied" : "Copy as text"}
          </button>
        </div>
      </div>
      <p className="muted">
        Read-only. DRAM timings need the PawnIO driver and administrator rights; SPD data is not read.
      </p>
      {copyError && <p className="notice error">{copyError}</p>}
      {error && (
        <div className="notice error">
          <p>{error}</p>
          <button type="button" className="button" onClick={load}>
            Retry
          </button>
        </div>
      )}
      {loading && !specs && <p className="muted">Reading hardware details…</p>}
      {specs && (
        <>
          <div className="spec-tabs" role="tablist" aria-label="Spec sections">
            {TABS.map((t) => (
              <button
                key={t}
                type="button"
                role="tab"
                aria-selected={tab === t}
                className={`spec-tab ${tab === t ? "active" : ""}`}
                onClick={() => setTab(t)}
              >
                {t}
              </button>
            ))}
          </div>
          <div role="tabpanel">
            <Panel
              specs={specs}
              tab={tab}
              timings={timings}
              timingsError={timingsError}
              onRetryTimings={loadTimings}
              diskDetails={diskDetails}
              diskError={diskError}
              onRetryDisks={loadDisks}
            />
          </div>
          {specs.warnings.length > 0 && (
            <ul className="muted-inline spec-warnings">
              {specs.warnings.map((w, i) => (
                <li key={i}>{w}</li>
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}
