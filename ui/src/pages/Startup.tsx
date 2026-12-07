import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import {
  commands,
  type JournalEntry,
  type Risk,
  type StartupEntry,
  type StartupScan,
  type StartupSource,
} from "../bindings";
import { describeError } from "../lib/errors";
import { JournalList } from "../components/JournalList";
import { formatStart } from "../lib/format";
import { useLatestRequest } from "../lib/useLatestRequest";
import { signatureLabel } from "../lib/signature";
import {
  isWow64,
  selectableIds,
  sortEntries,
  undoableIds,
  type SortDir,
  type SortKey,
} from "../lib/startupModel";

const SOURCE_LABELS: Record<StartupSource, string> = {
  run: "Run key",
  runOnce: "Run-once key",
  policyRun: "Policy Run key",
  startupFolder: "Startup folder",
  scheduledTask: "Scheduled task",
  service: "Service",
  winlogon: "Winlogon",
  packagedApp: "Store app",
  driver: "Driver",
  ifeo: "Image hijack",
  appInit: "AppInit DLL",
  activeSetup: "Active Setup",
  wmiSubscription: "WMI subscription",
  logonScript: "Logon script",
};

const RISK_RANK: Record<Risk, number> = { low: 0, medium: 1, high: 2 };

type RiskFilter = "all" | "medium" | "high";
type SourceFilter = StartupSource | "all";
type StateFilter = "all" | "enabled" | "disabled";
type RowResult = { ok: boolean; text: string };

const COLUMNS: { key: SortKey; label: string }[] = [
  { key: "risk", label: "Risk" },
  { key: "name", label: "Name" },
  { key: "source", label: "Source" },
  { key: "state", label: "State" },
];

/** What actually runs: the script/DLL a host executes, else the launched file. */
function runsLabel(e: StartupEntry): string {
  const path = e.targetPath ?? e.exePath ?? e.command;
  return path.split(/[\\/]/).pop() ?? path;
}

export default function Startup() {
  const [scan, setScan] = useState<StartupScan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [riskFilter, setRiskFilter] = useState<RiskFilter>("all");
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");
  const [stateFilter, setStateFilter] = useState<StateFilter>("all");
  const [hideWindows, setHideWindows] = useState(true);
  const [recentOnly, setRecentOnly] = useState(false);
  // Toggle flow: ask for confirmation inline, then show the outcome next to the entry.
  const [confirming, setConfirming] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, RowResult>>({});
  const [sortKey, setSortKey] = useState<SortKey>("risk");
  const [sortDir, setSortDir] = useState<SortDir>("desc");
  const [selection, setSelection] = useState<Set<string>>(new Set());
  const [bulkConfirm, setBulkConfirm] = useState<"enable" | "disable" | null>(null);
  const [bulkBusy, setBulkBusy] = useState(false);
  const [bulkSummary, setBulkSummary] = useState<string | null>(null);
  const [undoBusy, setUndoBusy] = useState<number | null>(null);
  const [undoError, setUndoError] = useState<string | null>(null);
  const [adminBusy, setAdminBusy] = useState(false);
  const [adminError, setAdminError] = useState<string | null>(null);
  const [changes, setChanges] = useState<JournalEntry[] | null>(null);
  const [changesError, setChangesError] = useState<string | null>(null);
  const [showChanges, setShowChanges] = useState(false);
  const beginScan = useLatestRequest();

  const loadChanges = useCallback(() => {
    commands
      .recentStartupChanges()
      .then((c) => {
        setChanges(c);
        setChangesError(null);
      })
      .catch((e: unknown) => setChangesError(describeError(e)));
  }, []);

  const setRowResult = useCallback((id: string, r: RowResult | null) => {
    setResults((prev) => {
      const next = { ...prev };
      if (r) next[id] = r;
      else delete next[id];
      return next;
    });
  }, []);

  /** One switch can govern several entries (all actions of a task): merge every returned entry. */
  const mergeEntries = useCallback((updated: StartupEntry[]) => {
    const byId = new Map(updated.map((u) => [u.id, u]));
    setScan((prev) =>
      prev ? { ...prev, entries: prev.entries.map((e) => byId.get(e.id) ?? e) } : prev,
    );
  }, []);

  const toggleEntry = useCallback(
    (entry: StartupEntry) => {
      const enable = entry.state === "disabled";
      setConfirming(null);
      setBulkConfirm(null);
      setBusyId(entry.id);
      setRowResult(entry.id, null);
      commands
        .setStartupEnabled(entry.id, enable)
        .then((updated) => {
          mergeEntries(updated);
          setRowResult(entry.id, {
            ok: true,
            text: enable ? "Enabled. It will start with Windows again." : "Disabled. It won't start with Windows.",
          });
        })
        .catch((e: unknown) => setRowResult(entry.id, { ok: false, text: describeError(e) }))
        .finally(() => {
          setBusyId(null);
          loadChanges();
        });
    },
    [loadChanges, mergeEntries, setRowResult],
  );

  const runBulk = useCallback(
    (ids: string[], enable: boolean) => {
      setBulkConfirm(null);
      setConfirming(null);
      setBulkBusy(true);
      setBulkSummary(null);
      commands
        .setStartupEnabledMany(ids, enable)
        .then((rs) => {
          mergeEntries(rs.flatMap((r) => r.entries));
          const ok = rs.filter((r) => r.ok);
          const okIds = new Set(ok.map((r) => r.id));
          const changed = ok.filter((r) => r.changed).length;
          const already = ok.length - changed;
          const failed = rs.length - ok.length;
          setResults((prev) => {
            const next = { ...prev };
            for (const r of rs) {
              if (r.ok) delete next[r.id];
              else next[r.id] = { ok: false, text: r.error ?? "Couldn't change this entry." };
            }
            return next;
          });
          setSelection((prev) => new Set([...prev].filter((id) => !okIds.has(id))));
          setBulkSummary(
            `Done: ${changed} changed` + (already ? `, ${already} already ${enable ? "enabled" : "disabled"}` : "") + `, ${failed} failed`,
          );
        })
        .catch((e: unknown) => setBulkSummary(describeError(e)))
        .finally(() => {
          setBulkBusy(false);
          loadChanges();
        });
    },
    [loadChanges, mergeEntries],
  );

  const undoChange = useCallback(
    (journalId: number) => {
      setConfirming(null);
      setBulkConfirm(null);
      setUndoBusy(journalId);
      setUndoError(null);
      commands
        .undoStartupChange(journalId)
        .then((updated) => {
          mergeEntries(updated);
          setResults((prev) => {
            const next = { ...prev };
            for (const u of updated) delete next[u.id];
            return next;
          });
        })
        .catch((e: unknown) => setUndoError(describeError(e)))
        .finally(() => {
          setUndoBusy(null);
          loadChanges();
        });
    },
    [loadChanges, mergeEntries],
  );

  const restartAdmin = useCallback(() => {
    setAdminBusy(true);
    setAdminError(null);
    commands
      .restartAsAdmin()
      .catch((e: unknown) => {
        const text = describeError(e);
        setAdminError(/cancelled/i.test(text) ? "Cancelled" : text);
      })
      .finally(() => setAdminBusy(false));
  }, []);

  const reveal = useCallback(
    (id: string) => {
      commands
        .revealStartupEntry(id)
        .catch((e: unknown) => setRowResult(id, { ok: false, text: describeError(e) }));
    },
    [setRowResult],
  );

  const load = useCallback(() => {
    const current = beginScan();
    setLoading(true);
    setResults({});
    setBulkSummary(null);
    return commands
      .scanStartup()
      .then((result) => {
        if (!current()) return;
        setScan(result);
        setError(null);
      })
      .catch((e: unknown) => {
        if (current()) setError(describeError(e));
      })
      .finally(() => {
        if (current()) setLoading(false);
      });
  }, [beginScan]);

  useEffect(() => {
    void load();
    loadChanges();
  }, [load, loadChanges]);

  const entries = useMemo(() => scan?.entries ?? [], [scan]);

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const minRank = riskFilter === "all" ? 0 : RISK_RANK[riskFilter];
    const filtered = entries.filter(
      (e) =>
        RISK_RANK[e.risk] >= minRank &&
        (sourceFilter === "all" || e.source === sourceFilter) &&
        (stateFilter === "all" || e.state === stateFilter) &&
        // Hiding Windows components never hides anything flagged, new or changed.
        (!hideWindows || !e.isWindowsComponent || e.risk !== "low" || e.isNew || e.changed || e.note !== null) &&
        (!recentOnly || e.isNew || e.changed) &&
        (needle === "" ||
          e.name.toLowerCase().includes(needle) ||
          e.command.toLowerCase().includes(needle) ||
          (e.signature.publisher ?? "").toLowerCase().includes(needle)),
    );
    return sortEntries(filtered, sortKey, sortDir);
  }, [entries, query, riskFilter, sourceFilter, stateFilter, hideWindows, recentOnly, sortKey, sortDir]);

  const undoable = useMemo(() => undoableIds(changes ?? []), [changes]);
  const selectable = useMemo(() => selectableIds(visible), [visible]);
  // Only entries still on screen and toggleable count: ids that vanished after a merge or rescan drop out.
  const selected = useMemo(() => selectable.filter((id) => selection.has(id)), [selectable, selection]);
  const allSelected = selectable.length > 0 && selected.length === selectable.length;
  const working = busyId !== null || bulkBusy || undoBusy !== null;

  useEffect(() => {
    if (selected.length === 0) setBulkConfirm(null);
  }, [selected.length]);

  const sortBy = (key: SortKey) => {
    if (key === sortKey) setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    else {
      setSortKey(key);
      setSortDir(key === "risk" ? "desc" : "asc");
    }
  };

  const flagged = entries.filter((e) => e.risk !== "low").length;
  const recent = entries.filter((e) => e.isNew || e.changed).length;
  const hidden = hideWindows
    ? entries.filter((e) => e.isWindowsComponent && e.risk === "low" && !e.isNew && !e.changed && e.note === null).length
    : 0;

  return (
    <section>
      <div className="title-row">
        <h1>Startup</h1>
        <button type="button" className="button" onClick={() => void load()} disabled={loading || working}>
          {loading ? "Scanning..." : "Rescan"}
        </button>
      </div>
      <p className="muted">
        {scan
          ? `${entries.length} entries, ${flagged} flagged, ${recent} new or changed in the last 7 days.`
          : "Scanning startup locations..."}{" "}
        Scores are heuristic hints, not malware verdicts.
      </p>

      {scan?.isBaseline && (
        <p className="notice info">
          First scan: this is now your baseline. Entries that appear or change after this will be
          flagged.
        </p>
      )}
      {scan && !scan.elevated && (
        <p className="notice">
          Not running as administrator: you can review everything, but machine-wide entries and
          scheduled tasks can&rsquo;t be changed.{" "}
          <button type="button" className="button" disabled={adminBusy} onClick={restartAdmin}>
            {adminBusy ? "Waiting..." : "Restart as administrator"}
          </button>
          {adminError && (
            <span role="alert" className="result bad">
              {" "}
              {adminError}
            </span>
          )}
        </p>
      )}
      {scan && scan.removedSinceLast > 0 && (
        <p className="muted">{scan.removedSinceLast} entries from the previous scan are gone.</p>
      )}
      {scan?.warnings.map((w) => (
        <p key={w} className="notice">
          {w}
        </p>
      ))}
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
      )}

      <div className="toolbar wrap">
        <input
          type="search"
          placeholder="Filter by name, command or publisher"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Filter startup entries"
        />
        <select
          value={sourceFilter}
          onChange={(e) => setSourceFilter(e.currentTarget.value as SourceFilter)}
          aria-label="Source"
        >
          <option value="all">All sources</option>
          {(Object.keys(SOURCE_LABELS) as StartupSource[]).map((s) => (
            <option key={s} value={s}>
              {SOURCE_LABELS[s]}
            </option>
          ))}
        </select>
        <select
          value={stateFilter}
          onChange={(e) => setStateFilter(e.currentTarget.value as StateFilter)}
          aria-label="State"
        >
          <option value="all">Enabled and disabled</option>
          <option value="enabled">Enabled only</option>
          <option value="disabled">Disabled only</option>
        </select>
        <select
          value={riskFilter}
          onChange={(e) => setRiskFilter(e.currentTarget.value as RiskFilter)}
          aria-label="Minimum risk"
        >
          <option value="all">All risk levels</option>
          <option value="medium">Medium and above</option>
          <option value="high">High only</option>
        </select>
        <label className="check">
          <input
            type="checkbox"
            checked={hideWindows}
            onChange={(e) => setHideWindows(e.currentTarget.checked)}
          />
          Hide Windows components{hidden > 0 ? ` (${hidden})` : ""}
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={recentOnly}
            onChange={(e) => setRecentOnly(e.currentTarget.checked)}
          />
          New or changed only
        </label>
      </div>

      {selected.length > 0 && (
        <div className="actions" role="group" aria-label="Selected entries">
          <strong>{selected.length} selected</strong>
          {bulkConfirm === null ? (
            <>
              <button type="button" className="button" disabled={working || loading} onClick={() => setBulkConfirm("disable")}>
                Disable selected
              </button>
              <button type="button" className="button" disabled={working || loading} onClick={() => setBulkConfirm("enable")}>
                Enable selected
              </button>
              <button type="button" className="button" disabled={working} onClick={() => {
                  setBulkConfirm(null);
                  setSelection(new Set());
                }}>
                Clear
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="button primary"
                disabled={working || loading}
                onClick={() => runBulk(selected, bulkConfirm === "enable")}
              >
                {bulkConfirm === "enable" ? "Enable" : "Disable"}
              </button>
              <button type="button" className="button" onClick={() => setBulkConfirm(null)}>
                Cancel
              </button>
              <span>
                {bulkConfirm === "enable"
                  ? `Let ${selected.length} selected entries start with Windows again?`
                  : `Stop ${selected.length} selected entries starting with Windows? You can turn them back on here.`}
              </span>
            </>
          )}
        </div>
      )}
      {(bulkBusy || bulkSummary) && (
        <p role="status" className="muted">
          {bulkBusy ? "Working..." : bulkSummary}
        </p>
      )}

      <div className="table-wrap">
        <table>
          <thead>
            <tr>
              <th className="sel">
                <input
                  type="checkbox"
                  aria-label="Select all shown entries"
                  checked={allSelected}
                  ref={(el) => {
                    if (el) el.indeterminate = selected.length > 0 && !allSelected;
                  }}
                  disabled={selectable.length === 0 || working}
                  onChange={() => {
                    setBulkConfirm(null);
                    setSelection(allSelected ? new Set() : new Set(selectable));
                  }}
                />
              </th>
              {COLUMNS.map((c) => (
                <th
                  key={c.key}
                  aria-sort={sortKey === c.key ? (sortDir === "asc" ? "ascending" : "descending") : "none"}
                >
                  <button type="button" className="th-button" onClick={() => sortBy(c.key)}>
                    {c.label}
                    {sortKey === c.key ? (sortDir === "asc" ? " ▲" : " ▼") : ""}
                  </button>
                </th>
              ))}
              <th>Runs</th>
              <th aria-sort={sortKey === "publisher" ? (sortDir === "asc" ? "ascending" : "descending") : "none"}>
                <button type="button" className="th-button" onClick={() => sortBy("publisher")}>
                  Publisher{sortKey === "publisher" ? (sortDir === "asc" ? " ▲" : " ▼") : ""}
                </button>
              </th>
            </tr>
          </thead>
          <tbody>
            {visible.map((e) => {
              const isOpen = expanded === e.id;
              const toggle = () => setExpanded(isOpen ? null : e.id);
              const shownReasons = e.reasons.filter((r) => r.weight !== 0 || e.risk !== "low");
              const res = results[e.id];
              const revealPath = e.targetPath ?? e.exePath;
              return (
                <Fragment key={e.id}>
                  <tr
                    className={`row ${isOpen ? "open" : ""}`}
                    onClick={toggle}
                  >
                    <td className="sel" onClick={(ev) => ev.stopPropagation()}>
                      {e.canToggle && (
                        <input
                          type="checkbox"
                          aria-label={`Select ${e.name}`}
                          checked={selection.has(e.id)}
                          disabled={working}
                          onChange={(ev) => {
                            const on = ev.currentTarget.checked;
                            setBulkConfirm(null);
                            setSelection((prev) => {
                              const next = new Set(prev);
                              if (on) next.add(e.id);
                              else next.delete(e.id);
                              return next;
                            });
                          }}
                        />
                      )}
                    </td>
                    <td>
                      <span className={`badge ${e.risk}`}>
                        {e.risk} {e.score}
                      </span>
                    </td>
                    <td className="trunc" title={e.name}>
                      <button
                        type="button"
                        className="row-toggle"
                        aria-expanded={isOpen}
                        onClick={(ev) => {
                          ev.stopPropagation();
                          toggle();
                        }}
                      >
                        {e.name}
                      </button>
                      {e.isNew && <span className="chip new">new</span>}
                      {e.changed && <span className="chip changed">changed</span>}
                      {e.fileMissing && <span className="chip changed">missing file</span>}
                      {isWow64(e) && <span className="chip">32-bit</span>}
                      {e.managedBy && (
                        <span className="chip" title={`Managed by the tweak “${e.managedBy}”`}>
                          tweak
                        </span>
                      )}
                      {res && !res.ok && <div className="result bad row-error">{res.text}</div>}
                    </td>
                    <td>
                      {SOURCE_LABELS[e.source]}
                      <span className="muted-inline"> · {e.scope === "user" ? "you" : "all"}</span>
                    </td>
                    <td className="nw">{e.state === "enabled" ? "Enabled" : "Disabled"}</td>
                    <td className="trunc" title={e.targetPath ?? e.exePath ?? e.command}>
                      {runsLabel(e)}
                    </td>
                    <td className="trunc" title={signatureLabel(e.signature)}>
                      {signatureLabel(e.signature)}
                    </td>
                  </tr>
                  {isOpen && (
                    <tr className="detail">
                      <td colSpan={7}>
                        <dl>
                          <dt>Command</dt>
                          <dd>{e.command}</dd>
                          <dt>Launches</dt>
                          <dd>{e.exePath ?? "(opened by file association)"}</dd>
                          {e.targetPath && (
                            <>
                              <dt>Actually runs</dt>
                              <dd>{e.targetPath}</dd>
                            </>
                          )}
                          <dt>Location</dt>
                          <dd>{e.location}</dd>
                          <dt>First seen</dt>
                          <dd>{formatStart(e.firstSeen)}</dd>
                          {e.note && (
                            <>
                              <dt>Note</dt>
                              <dd>{e.note}</dd>
                            </>
                          )}
                          {e.dependents.length > 0 && (
                            <>
                              <dt>Needed by</dt>
                              <dd>{e.dependents.join(", ")}</dd>
                            </>
                          )}
                          {e.managedBy && (
                            <>
                              <dt>Managed by</dt>
                              <dd>
                                Tweak &ldquo;{e.managedBy}&rdquo;. While that tweak is applied, change this on the Tweaks
                                page.
                              </dd>
                            </>
                          )}
                          {e.toggleBlockedReason && (
                            <>
                              <dt>Can&rsquo;t toggle</dt>
                              <dd>{e.toggleBlockedReason}</dd>
                            </>
                          )}
                        </dl>
                        <div className="actions">
                          {e.canToggle && confirming !== e.id && (
                            <button
                              type="button"
                              className="button"
                              disabled={working || loading}
                              onClick={() => {
                                setRowResult(e.id, null);
                                setConfirming(e.id);
                              }}
                            >
                              {busyId === e.id ? "Working..." : e.state === "enabled" ? "Disable" : "Enable"}
                            </button>
                          )}
                          {e.canToggle && confirming === e.id && (
                            <>
                              {/* Buttons first so the confirm button lands exactly where Disable/Enable was. */}
                              <button
                                type="button"
                                className="button primary"
                                disabled={working || loading}
                                onClick={() => toggleEntry(e)}
                              >
                                {e.state === "enabled" ? "Disable" : "Enable"}
                              </button>
                              <button type="button" className="button" onClick={() => setConfirming(null)}>
                                Cancel
                              </button>
                              <span>
                                {e.state === "enabled"
                                  ? `Stop "${e.name}" starting with Windows? You can turn it back on here.`
                                  : `Let "${e.name}" start with Windows again?`}
                              </span>
                              {e.managedBy && <span className="muted-inline">Also managed by the tweak &ldquo;{e.managedBy}&rdquo;.</span>}
                            </>
                          )}
                          {res && (
                            <span role="status" className={res.ok ? "result ok" : "result bad"}>
                              {res.text}
                            </span>
                          )}
                        </div>
                        {!e.fileMissing && revealPath && (
                          <div className="actions">
                            <button type="button" className="button" onClick={() => reveal(e.id)}>
                              Open file location
                            </button>
                          </div>
                        )}
                        <ul className="reasons">
                          {shownReasons.map((r, ri) => (
                            <li key={`${ri}:${r.code}${r.text}`}>
                              <span className="weight">{r.weight > 0 ? `+${r.weight}` : r.weight}</span>{" "}
                              {r.text}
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
        {scan && visible.length === 0 && <p className="muted pad">No entries match.</p>}
      </div>

      <div className="changes">
        <button
          type="button"
          className="button"
          aria-expanded={showChanges}
          onClick={() => {
            if (!showChanges) loadChanges();
            setShowChanges((s) => !s);
          }}
        >
          {showChanges ? "Hide recent changes" : "Recent changes"}
        </button>
        {showChanges && (
          <JournalList
            entries={changes}
            error={changesError}
            emptyText="Nothing has been changed yet."
            title={(c) => c.detail}
            renderAction={(c) =>
              undoable.has(c.id) ? (
                <button
                  type="button"
                  className="button small"
                  disabled={undoBusy !== null || working}
                  onClick={() => undoChange(c.id)}
                >
                  {undoBusy === c.id ? "Undoing..." : "Undo"}
                </button>
              ) : null
            }
          />
        )}
        {showChanges && undoError && (
          <p role="alert" className="result bad">
            {undoError}
          </p>
        )}
      </div>
    </section>
  );
}
