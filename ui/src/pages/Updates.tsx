import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type HardwareInventory,
  type HintStatus,
  type RebootBehavior,
  type UpdateCheckProgress,
  type UpdateItem,
  type UpdateKind,
  type VendorHints,
} from "../bindings";
import { describeError } from "../lib/errors";
import { formatBytes, formatStart } from "../lib/format";
import { usePoll } from "../lib/usePoll";

const POLL_MS = 1000;
const DASH = "—";

const GROUPS: { kind: UpdateKind; label: string }[] = [
  { kind: "security", label: "Security" },
  { kind: "critical", label: "Critical" },
  { kind: "driver", label: "Drivers" },
  { kind: "other", label: "Other" },
];

const REBOOT_LABEL: Record<RebootBehavior, string> = {
  never: "Never",
  mayRequire: "May require",
  always: "Required",
  unknown: DASH,
};

function orDash(value: string | null | undefined): string {
  return value && value.trim() !== "" ? value : DASH;
}

function joinParts(parts: (string | null | undefined)[]): string {
  const shown = parts.filter((p): p is string => !!p && p.trim() !== "");
  return shown.length > 0 ? shown.join(" ") : DASH;
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <tr>
      <th scope="row">{label}</th>
      <td>{children}</td>
    </tr>
  );
}

function ThisPc({ inv }: { inv: HardwareInventory }) {
  return (
    <div className="panel pc">
      <h2>This PC</h2>
      <table>
        <tbody>
          <Row label="System">{joinParts([inv.system.manufacturer, inv.system.model])}</Row>
          <Row label="Motherboard">{joinParts([inv.board.manufacturer, inv.board.product])}</Row>
          <Row label="BIOS">
            {inv.bios.manufacturer || inv.bios.version || inv.bios.releaseDate
              ? [inv.bios.manufacturer, inv.bios.version, inv.bios.releaseDate].filter((p) => !!p).join(", ")
              : DASH}
          </Row>
          <Row label={inv.cpus.length === 1 ? "CPU" : "CPUs"}>
            {inv.cpus.length === 0
              ? DASH
              : inv.cpus.map((c, i) => (
                  <div key={i}>
                    {orDash(c.name)}
                    {c.cores !== null && (
                      <span className="muted-inline">
                        {" "}
                        &middot; {c.cores} cores{c.logicalProcessors !== null && `, ${c.logicalProcessors} threads`}
                      </span>
                    )}
                  </div>
                ))}
          </Row>
          <Row label={inv.gpus.length === 1 ? "GPU" : "GPUs"}>
            {inv.gpus.length === 0
              ? DASH
              : inv.gpus.map((g, i) => (
                  <div key={i}>
                    {orDash(g.name)}
                    <span className="muted-inline">
                      {" "}
                      &middot; driver {orDash(g.driverVersion)} ({orDash(g.driverDate)})
                    </span>
                  </div>
                ))}
          </Row>
          <Row label="Windows">
            {joinParts([inv.os.caption])}
            {inv.os.build && <span className="muted-inline"> &middot; build {inv.os.build}</span>}
          </Row>
        </tbody>
      </table>
      <p className="muted-inline">Windows Update last checked: {inv.windowsUpdateLastSearch ?? "unknown"}</p>
      {inv.warnings.length > 0 && (
        <ul className="muted-inline">
          {inv.warnings.map((w, i) => (
            <li key={i}>{w}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

function Drivers({ inv }: { inv: HardwareInventory }) {
  const [expanded, setExpanded] = useState<string | null>(null);
  const sorted = useMemo(
    () =>
      [...inv.drivers].sort(
        (a, b) =>
          b.score - a.score ||
          orDash(a.deviceClass).localeCompare(orDash(b.deviceClass)) ||
          orDash(a.deviceName).localeCompare(orDash(b.deviceName)),
      ),
    [inv.drivers],
  );
  const needAttention = inv.drivers.filter((d) => d.risk !== "low").length;
  return (
    <details className="drivers spaced">
      <summary>
        Device drivers ({inv.drivers.length}, {needAttention} need attention)
      </summary>
      <div className="table-wrap spaced">
        <table>
          <thead>
            <tr>
              <th>Risk</th>
              <th>Class</th>
              <th>Device</th>
              <th>Provider</th>
              <th>Version</th>
              <th>Date</th>
              <th>Signed</th>
            </tr>
          </thead>
          <tbody>
            {sorted.map((d, i) => {
              const id = `${d.deviceClass ?? ""}|${d.deviceName ?? ""}|${d.driverVersion ?? ""}`;
              const isOpen = expanded === id;
              const toggle = () => setExpanded(isOpen ? null : id);
              const shownReasons = d.reasons.filter((r) => r.weight !== 0 || d.risk !== "low");
              return (
                <Fragment key={`${id}#${i}`}>
                  <tr
                    className={`row ${isOpen ? "open" : ""}`}
                    onClick={toggle}
                  >
                    <td>
                      <span className={`badge ${d.risk}`}>
                        {d.risk} {d.score}
                      </span>
                    </td>
                    <td>{orDash(d.deviceClass)}</td>
                    <td className="trunc wide" title={d.deviceName ?? undefined}>
                      <button
                        type="button"
                        className="row-toggle"
                        aria-expanded={isOpen}
                        onClick={(e) => {
                          e.stopPropagation();
                          toggle();
                        }}
                      >
                        {orDash(d.deviceName)}
                      </button>
                    </td>
                    <td className="trunc" title={d.provider ?? undefined}>
                      {orDash(d.provider)}
                    </td>
                    <td className="nw">{orDash(d.driverVersion)}</td>
                    <td className="nw">{orDash(d.driverDate)}</td>
                    <td className="nw">{d.isSigned === null ? DASH : d.isSigned ? "Yes" : "No"}</td>
                  </tr>
                  {isOpen && (
                    <tr className="detail">
                      <td colSpan={7}>
                        <ul className="reasons">
                          {shownReasons.map((r) => (
                            <li key={r.code}>
                              <span className="weight">{r.weight > 0 ? `+${r.weight}` : r.weight}</span> {r.text}
                            </li>
                          ))}
                          {shownReasons.length === 0 && <li>No signals.</li>}
                        </ul>
                      </td>
                    </tr>
                  )}
                </Fragment>
              );
            })}
          </tbody>
        </table>
      </div>
    </details>
  );
}

function UpdateRow({ item }: { item: UpdateItem }) {
  const driverLine = item.driver ? [item.driver.provider, item.driver.class].filter((p) => !!p).join(" · ") : "";
  return (
    <tr>
      <td className="trunc wide" title={item.title}>
        {item.title}
        {driverLine !== "" && <div className="muted-inline path">{driverLine}</div>}
      </td>
      <td>{item.kbArticles.length > 0 ? item.kbArticles.map((k) => `KB${k}`).join(", ") : DASH}</td>
      <td className="nw">{orDash(item.severity)}</td>
      <td className="num">{item.maxDownloadBytes === null ? DASH : formatBytes(item.maxDownloadBytes)}</td>
      <td className="nw">{REBOOT_LABEL[item.reboot]}</td>
      <td className="nw">{orDash(item.published)}</td>
    </tr>
  );
}

function UpdateTable({ items }: { items: UpdateItem[] }) {
  return (
    <div className="table-wrap spaced">
      <table>
        <thead>
          <tr>
            <th>Title</th>
            <th>KB</th>
            <th>Severity</th>
            <th className="num" title="The largest download Windows Update reports; actual downloads are usually much smaller.">
              Max size
            </th>
            <th>Reboot</th>
            <th>Published</th>
          </tr>
        </thead>
        <tbody>
          {GROUPS.map((g) => {
            const rows = items.filter((i) => i.kind === g.kind);
            if (rows.length === 0) return null;
            return (
              <Fragment key={g.kind}>
                <tr className="group-row">
                  <td colSpan={6}>
                    {g.label} ({rows.length})
                  </td>
                </tr>
                {rows.map((item) => (
                  <UpdateRow key={item.updateId} item={item} />
                ))}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

const HINT_STATUS_LABEL: Record<HintStatus, string> = {
  updateAvailable: "Update available",
  upToDate: "Up to date",
  checkVendorPage: "Check vendor page",
  unknown: "Unknown",
};

function VersionCell({ version, date }: { version: string | null; date: string | null }) {
  if (!version) return <>{DASH}</>;
  return (
    <>
      {version}
      {date && <div className="muted-inline">{date}</div>}
    </>
  );
}

function VendorHintsPanel({
  hints,
  busy,
  onCheck,
  onOpen,
}: {
  hints: VendorHints | null;
  busy: boolean;
  onCheck: () => void;
  onOpen: (id: string) => void;
}) {
  const nvidiaChecked = hints?.hints.find((h) => h.vendor === "NVIDIA" && h.checkedAt !== null)?.checkedAt ?? null;
  return (
    <div className="panel spaced">
      <h2>Vendor updates</h2>
      <div className="actions">
        <button type="button" className="button small primary" disabled={busy} onClick={onCheck}>
          Check vendor sites
        </button>
        {busy && <span className="muted-inline">Contacting vendor sites&hellip;</span>}
      </div>
      {hints && hints.hints.length === 0 && <p className="muted-inline">No graphics adapter, chipset or BIOS details found.</p>}
      {hints && hints.hints.length > 0 && (
        <div className="table-wrap">
          <table className="vendor-table">
            <thead>
              <tr>
                <th>Device</th>
                <th>Installed</th>
                <th>Latest</th>
                <th>Status</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {hints.hints.map((h) => (
                <tr key={h.id}>
                  <td>
                    {h.device}
                    {h.note && <div className="muted-inline">{h.note}</div>}
                  </td>
                  <td>
                    <VersionCell version={h.installed} date={h.installedDate} />
                  </td>
                  <td>
                    <VersionCell version={h.latest} date={h.latestDate} />
                  </td>
                  <td>
                    <span className={h.status === "updateAvailable" ? "chip new" : "chip"}>
                      {HINT_STATUS_LABEL[h.status]}
                    </span>
                  </td>
                  <td className="nw">
                    {h.linkLabel && (
                      <button type="button" className="link-button" onClick={() => onOpen(h.id)}>
                        {h.linkLabel}
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <p className="muted-inline">
        Only nvidia.com is contacted, and only when you click Check vendor sites. Other vendors are links to their
        official pages. Last checked: {nvidiaChecked !== null ? formatStart(nvidiaChecked) : "never"}.
      </p>
    </div>
  );
}

export default function Updates({ active }: { active: boolean }) {
  const [inventory, setInventory] = useState<HardwareInventory | null>(null);
  const [loadingInventory, setLoadingInventory] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [checkId, setCheckId] = useState<number | null>(null);
  const [check, setCheck] = useState<UpdateCheckProgress | null>(null);
  const [starting, setStarting] = useState(false);
  const [vendor, setVendor] = useState<VendorHints | null>(null);
  const [vendorBusy, setVendorBusy] = useState(false);
  // Ignores replies from a check that is no longer the one on screen.
  const currentCheck = useRef<number | null>(null);
  const inventoryRequested = useRef(false);

  // `online` = false only reads cached lookups; true contacts the vendor sites.
  const loadVendor = useCallback((online: boolean) => {
    if (online) setVendorBusy(true);
    return commands
      .vendorHints(online)
      .then((h) => {
        setVendor(h);
        setError(null);
      })
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => {
        if (online) setVendorBusy(false);
      });
  }, []);

  const loadInventory = useCallback(
    (refresh: boolean) => {
      setLoadingInventory(true);
      commands
        .hardwareInventory(refresh)
        .then((inv) => {
          setInventory(inv);
          setError(null);
          void loadVendor(false);
        })
        .catch((e: unknown) => setError(describeError(e)))
        .finally(() => setLoadingInventory(false));
    },
    [loadVendor],
  );

  function openVendorLink(id: string) {
    commands.openVendorLink(id).catch((e: unknown) => setError(describeError(e)));
  }

  // Read the hardware the first time the page is shown, not at app start.
  useEffect(() => {
    if (!active || inventoryRequested.current) return;
    inventoryRequested.current = true;
    loadInventory(false);
  }, [active, loadInventory]);

  // Poll the running check until it reaches a terminal state, errors, or the page unmounts.
  usePoll(
    async () => {
      if (checkId === null) return;
      const id = checkId;
      try {
        const p = await commands.updateCheckStatus(id);
        if (currentCheck.current === id) setCheck(p);
      } catch (e: unknown) {
        if (currentCheck.current !== id) return;
        const message = describeError(e);
        // Stop polling and unblock the button instead of waiting forever.
        setCheck((p) => (p && p.checkId === id ? { ...p, state: "failed", error: message } : p));
        throw e;
      }
    },
    { enabled: checkId !== null && check?.state === "running", intervalMs: POLL_MS },
  );

  function startCheck() {
    setStarting(true);
    setError(null);
    commands
      .startUpdateCheck()
      .then((id) => {
        currentCheck.current = id;
        setCheckId(id);
        setCheck({ checkId: id, state: "running", elapsedSecs: 0, items: [], truncated: false, error: null });
      })
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setStarting(false));
  }

  function cancel() {
    if (checkId !== null) commands.cancelUpdateCheck(checkId).catch((e: unknown) => setError(describeError(e)));
  }

  function openSettings() {
    commands.openWindowsUpdate().catch((e: unknown) => setError(describeError(e)));
  }

  const running = check?.state === "running";

  return (
    <section>
      <h1>Updates</h1>
      <p className="muted">
        Read-only: this page lists what Windows Update offers. Nothing is downloaded or installed here &mdash; use
        Windows Update to install.
      </p>
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
      )}

      <div className="actions">
        <button type="button" className="button small" onClick={openSettings}>
          Open Windows Update
        </button>
        <button
          type="button"
          className="button small"
          disabled={loadingInventory}
          onClick={() => loadInventory(true)}
        >
          Refresh hardware
        </button>
      </div>

      {loadingInventory && <p className="muted-inline">Reading hardware&hellip;</p>}
      <div className="panels stacked">
        {inventory && <ThisPc inv={inventory} />}
        <div className="panel">
          <h2>Windows Update</h2>
          <div className="actions">
            {running ? (
              <button type="button" className="button" onClick={cancel}>
                Cancel
              </button>
            ) : (
              <button type="button" className="button primary" disabled={starting} onClick={startCheck}>
                Check for updates
              </button>
            )}
          </div>
          {running && check && (
            <p className="muted-inline">
              Searching Windows Update&hellip; {check.elapsedSecs}s (this can take a few minutes)
            </p>
          )}
          {check?.state === "cancelled" && <p className="notice info">Check cancelled.</p>}
          {check?.state === "failed" && (
            <p role="alert" className="notice error">
              {check.error ?? "The update check failed."}
            </p>
          )}
          {check?.state === "done" && check.items.length === 0 && (
            <p className="notice info">No pending updates found.</p>
          )}
          {check?.state === "done" && check.items.length > 0 && (
            <>
              <UpdateTable items={check.items} />
              {check.truncated && <p className="muted-inline">Showing the first 500 updates.</p>}
              <p className="muted-inline">
                Max size is the largest package Windows Update could send (every variant combined); the actual download
                is usually far smaller.
              </p>
            </>
          )}
        </div>
      </div>

      {inventory && (
        <VendorHintsPanel
          hints={vendor}
          busy={vendorBusy}
          onCheck={() => void loadVendor(true)}
          onOpen={openVendorLink}
        />
      )}

      {inventory && <Drivers inv={inventory} />}
    </section>
  );
}
