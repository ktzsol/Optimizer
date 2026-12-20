import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type JournalEntry,
  type Risk,
  type StartupEntry,
  type StartupScan,
  type StartupSource,
} from "../bindings";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { Badge, Button, Checkbox, Chip, Notice, PageHeader, SearchField, Select, SelectMenu, SortHeader, TableScroll, Toolbar, useContextMenu } from "../components/ui";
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

/** key null = not sortable. The column order is the table order. */
const COLUMNS: { key: SortKey | null; label: string; cell: string }[] = [
  { key: "risk", label: "Risk", cell: "su-c-risk" },
  { key: "name", label: "Name", cell: "su-c-name" },
  { key: "source", label: "Source", cell: "su-c-source" },
  { key: "state", label: "State", cell: "su-c-state" },
  { key: null, label: "Runs", cell: "su-c-runs" },
  { key: "publisher", label: "Publisher", cell: "su-c-pub" },
];
/** The select-all checkbox column comes first. */
const COLUMN_COUNT = COLUMNS.length + 1;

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
  const menu = useContextMenu<string>();
  const { target: menuTarget, close: closeMenu } = menu;
  const selectAllCell = useRef<HTMLTableCellElement>(null);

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

  // The shared Checkbox has no ref prop: reach its input through the header cell.
  useEffect(() => {
    const input = selectAllCell.current?.querySelector("input");
    if (input) input.indeterminate = selected.length > 0 && !allSelected;
  }, [selected.length, allSelected]);

  const menuRow = menuTarget ? visible.find((e) => e.id === menuTarget.value) : undefined;
  // The row can vanish after a rescan or a filter change: close its menu with it.
  useEffect(() => {
    if (menuTarget && !menuRow) closeMenu();
  }, [menuTarget, menuRow, closeMenu]);

  /** The same actions the open row offers: the toggle (with its inline confirmation) and the file location. */
  function menuItems(e: StartupEntry): MenuItem[] {
    const items: MenuItem[] = [];
    if (e.canToggle) {
      items.push({
        kind: "action",
        label: busyId === e.id ? "Working..." : e.state === "enabled" ? "Disable" : "Enable",
        disabled: working || loading,
        onSelect: () => {
          setRowResult(e.id, null);
          setConfirming(e.id);
          setExpanded(e.id);
        },
      });
    }
    if (!e.fileMissing && (e.targetPath ?? e.exePath)) {
      items.push({ kind: "action", label: "Open file location", onSelect: () => reveal(e.id) });
    }
    return items;
  }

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
    <section className={`page page-fill startup${showChanges ? " su-journal-open" : ""}`}>
      <PageHeader
        title="Startup"
        actions={
          <Button onClick={() => void load()} disabled={loading || working}>
            {loading ? "Scanning..." : "Rescan"}
          </Button>
        }
      >
        {scan
          ? `${entries.length} entries, ${flagged} flagged, ${recent} new or changed in the last 7 days.`
          : "Scanning startup locations..."}{" "}
        Scores are heuristic hints, not malware verdicts.
      </PageHeader>

      {scan?.isBaseline && (
        <Notice tone="info">
          First scan: this is now your baseline. Entries that appear or change after this will be
          flagged.
        </Notice>
      )}
      {scan && !scan.elevated && (
        <Notice>
          Not running as administrator: you can review everything, but machine-wide entries and
          scheduled tasks can&rsquo;t be changed.{" "}
          <Button size="small" disabled={adminBusy} onClick={restartAdmin}>
            {adminBusy ? "Waiting..." : "Restart as administrator"}
          </Button>
          {adminError && (
            <span role="alert" className="result bad">
              {" "}
              {adminError}
            </span>
          )}
        </Notice>
      )}
      {scan && scan.removedSinceLast > 0 && (
        <p className="muted">{scan.removedSinceLast} entries from the previous scan are gone.</p>
      )}
      {scan?.warnings.map((w) => (
        <Notice key={w}>{w}</Notice>
      ))}
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      <Toolbar>
        <SearchField
          className="su-search"
          placeholder="Filter by name, command or publisher"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Filter startup entries"
        />
        <Select aria-label="Source" value={sourceFilter} onChange={(e) => setSourceFilter(e.currentTarget.value as SourceFilter)}>
          <option value="all">All sources</option>
          {(Object.keys(SOURCE_LABELS) as StartupSource[]).map((s) => (
            <option key={s} value={s}>
              {SOURCE_LABELS[s]}
            </option>
          ))}
        </Select>
        <SelectMenu
          aria-label="State"
          value={stateFilter}
          onChange={setStateFilter}
          options={[
            { value: "all", label: "Enabled and disabled" },
            { value: "enabled", label: "Enabled only" },
            { value: "disabled", label: "Disabled only" },
          ]}
        />
        <SelectMenu
          aria-label="Minimum risk"
          value={riskFilter}
          onChange={setRiskFilter}
          options={[
            { value: "all", label: "All risk levels" },
            { value: "medium", label: "Medium and above" },
            { value: "high", label: "High only" },
          ]}
        />
        <Checkbox
          label={`Hide Windows components${hidden > 0 ? ` (${hidden})` : ""}`}
          checked={hideWindows}
          onChange={(e) => setHideWindows(e.currentTarget.checked)}
        />
        <Checkbox label="New or changed only" checked={recentOnly} onChange={(e) => setRecentOnly(e.currentTarget.checked)} />
      </Toolbar>

      {selected.length > 0 && (
        <Toolbar className="su-bulk" role="group" aria-label="Selected entries">
          <strong>{selected.length} selected</strong>
          {bulkConfirm === null ? (
            <>
              <Button disabled={working || loading} onClick={() => setBulkConfirm("disable")}>
                Disable selected
              </Button>
              <Button disabled={working || loading} onClick={() => setBulkConfirm("enable")}>
                Enable selected
              </Button>
              <Button
                disabled={working}
                onClick={() => {
                  setBulkConfirm(null);
                  setSelection(new Set());
                }}
              >
                Clear
              </Button>
            </>
          ) : (
            <>
              <Button variant="primary" disabled={working || loading} onClick={() => runBulk(selected, bulkConfirm === "enable")}>
                {bulkConfirm === "enable" ? "Enable" : "Disable"}
              </Button>
              <Button onClick={() => setBulkConfirm(null)}>Cancel</Button>
              <span>
                {bulkConfirm === "enable"
                  ? `Let ${selected.length} selected entries start with Windows again?`
                  : `Stop ${selected.length} selected entries starting with Windows? You can turn them back on here.`}
              </span>
            </>
          )}
        </Toolbar>
      )}
      {(bulkBusy || bulkSummary) && (
        <p role="status" className="muted">
          {bulkBusy ? "Working..." : bulkSummary}
        </p>
      )}

      <TableScroll className="su-scroll">
        <table className="su-table">
          <colgroup>
            <col className="su-c-sel" />
            {COLUMNS.map((c) => (
              <col key={c.cell} className={c.cell} />
            ))}
          </colgroup>
          <thead>
            <tr>
              <th className="su-c-sel" ref={selectAllCell}>
                <Checkbox
                  label={null}
                  aria-label="Select all shown entries"
                  checked={allSelected}
                  disabled={selectable.length === 0 || working}
                  onChange={() => {
                    setBulkConfirm(null);
                    setSelection(allSelected ? new Set() : new Set(selectable));
                  }}
                />
              </th>
              {COLUMNS.map((c) =>
                c.key === null ? (
                  <th key={c.cell} className={c.cell}>
                    {c.label}
                  </th>
                ) : (
                  <SortHeader
                    key={c.cell}
                    className={c.cell}
                    label={c.label}
                    sortKey={c.key}
                    activeKey={sortKey}
                    descending={sortDir === "desc"}
                    onSort={sortBy}
                  />
                ),
              )}
            </tr>
          </thead>
          <tbody>
            {visible.map((e) => {
              const isOpen = expanded === e.id;
              const toggle = () => setExpanded(isOpen ? null : e.id);
              const shownReasons = e.reasons.filter((r) => r.weight !== 0 || e.risk !== "low");
              const res = results[e.id];
              const revealPath = e.targetPath ?? e.exePath;
              const hasActions = e.canToggle || (!e.fileMissing && !!revealPath);
              const sourceText = `${SOURCE_LABELS[e.source]} · ${e.scope === "user" ? "you" : "all"}`;
              const signature = signatureLabel(e.signature);
              return (
                <Fragment key={e.id}>
                  <tr
                    data-startup-row={e.id}
                    className={`row su-row${isOpen ? " open" : ""}${menuTarget?.value === e.id ? " menu" : ""}`}
                    onClick={toggle}
                    {...(hasActions ? { tabIndex: 0, ...menu.bind(e.id) } : {})}
                  >
                    <td className="su-c-sel" onClick={(ev) => ev.stopPropagation()}>
                      {e.canToggle && (
                        <Checkbox
                          label={null}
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
                    <td className="su-c-risk">
                      <Badge tone={e.risk}>
                        {e.risk} {e.score}
                      </Badge>
                    </td>
                    <td className="su-c-name" title={e.name}>
                      <div className="su-cell-flex">
                        <button
                          type="button"
                          className="row-toggle su-name-text"
                          aria-expanded={isOpen}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            toggle();
                          }}
                        >
                          {e.name}
                        </button>
                        {e.isNew && <Chip tone="new">new</Chip>}
                        {e.changed && <Chip tone="changed">changed</Chip>}
                        {e.fileMissing && <Chip tone="changed">missing file</Chip>}
                        {isWow64(e) && <Chip>32-bit</Chip>}
                        {e.managedBy && <Chip title={`Managed by the tweak “${e.managedBy}”`}>tweak</Chip>}
                      </div>
                      {res && !res.ok && <div className="result bad row-error">{res.text}</div>}
                    </td>
                    <td className="su-c-source" title={sourceText}>
                      {SOURCE_LABELS[e.source]}
                      <span className="muted-inline"> · {e.scope === "user" ? "you" : "all"}</span>
                    </td>
                    <td className="su-c-state">{e.state === "enabled" ? "Enabled" : "Disabled"}</td>
                    <td className="su-c-runs" title={e.targetPath ?? e.exePath ?? e.command}>
                      {runsLabel(e)}
                    </td>
                    <td className="su-c-pub" title={signature}>
                      {signature}
                    </td>
                  </tr>
                  {isOpen && (
                    <tr className="detail">
                      <td colSpan={COLUMN_COUNT}>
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
                            <Button
                              disabled={working || loading}
                              onClick={() => {
                                setRowResult(e.id, null);
                                setConfirming(e.id);
                              }}
                            >
                              {busyId === e.id ? "Working..." : e.state === "enabled" ? "Disable" : "Enable"}
                            </Button>
                          )}
                          {e.canToggle && confirming === e.id && (
                            <>
                              {/* Buttons first so the confirm button lands exactly where Disable/Enable was. */}
                              <Button variant="primary" disabled={working || loading} onClick={() => toggleEntry(e)}>
                                {e.state === "enabled" ? "Disable" : "Enable"}
                              </Button>
                              <Button onClick={() => setConfirming(null)}>Cancel</Button>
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
                            <Button onClick={() => reveal(e.id)}>Open file location</Button>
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
      </TableScroll>

      <div className="su-changes">
        <Button
          aria-expanded={showChanges}
          onClick={() => {
            if (!showChanges) loadChanges();
            setShowChanges((s) => !s);
          }}
        >
          {showChanges ? "Hide recent changes" : "Recent changes"}
        </Button>
        {showChanges && (
          <div className="su-journal">
            <JournalList
              entries={changes}
              error={changesError}
              emptyText="Nothing has been changed yet."
              title={(c) => c.detail}
              renderAction={(c) =>
                undoable.has(c.id) ? (
                  <Button size="small" disabled={undoBusy !== null || working} onClick={() => undoChange(c.id)}>
                    {undoBusy === c.id ? "Undoing..." : "Undo"}
                  </Button>
                ) : null
              }
            />
          </div>
        )}
        {showChanges && undoError && (
          <p role="alert" className="result bad">
            {undoError}
          </p>
        )}
      </div>

      {menuTarget && menuRow && (
        <ContextMenu
          key={`${menuTarget.value}:${menuTarget.x}:${menuTarget.y}`}
          x={menuTarget.x}
          y={menuTarget.y}
          items={menuItems(menuRow)}
          onClose={closeMenu}
          label={`${menuRow.name} actions`}
        />
      )}
    </section>
  );
}
