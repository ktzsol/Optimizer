import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import {
  commands,
  type InterruptChange,
  type InterruptField,
  type InterruptInventory,
  type InterruptPlan,
  type InterruptRunResult,
  type JournalEntry,
  type PciDevice,
} from "../bindings";
import { AlertDialog } from "../components/AlertDialog";
import { JournalList } from "../components/JournalList";
import { TradeoffHint } from "../components/TradeoffHint";
import { describeError } from "../lib/errors";
import { isExpired, EXPIRED_MESSAGE } from "../lib/planErrors";
import { useLatestRequest } from "../lib/useLatestRequest";
import { basename } from "../lib/tweakText";
import {
  editKey,
  fieldLabel,
  interruptKindLabel,
  journalTargetName,
  matchesQuery,
  modeLabel,
  msiSettingLabel,
  parseLimit,
  priorityLabel,
  sortDevices,
  supportLabel,
  valueLabel,
  type SortKey,
} from "../lib/interruptsText";

export default function Interrupts() {
  const [inventory, setInventory] = useState<InterruptInventory | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [hideNone, setHideNone] = useState(false);
  const [sortKey, setSortKey] = useState<SortKey>("class");
  const [sortDesc, setSortDesc] = useState(false);
  const [edits, setEdits] = useState<Map<string, InterruptChange>>(new Map());
  // Draft text of "Set value" message limits; an invalid draft blocks the review.
  const [limitDrafts, setLimitDrafts] = useState<Map<string, string>>(new Map());
  const [plan, setPlan] = useState<InterruptPlan | null>(null);
  const [planning, setPlanning] = useState(false);
  const [applying, setApplying] = useState(false);
  const [restorePoint, setRestorePoint] = useState(true);
  const [result, setResult] = useState<InterruptRunResult | null>(null);
  const [history, setHistory] = useState<JournalEntry[] | null>(null);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [showHistory, setShowHistory] = useState(false);
  const [planKind, setPlanKind] = useState<"edits" | "undo">("edits");
  const [dialogError, setDialogError] = useState<string | null>(null);
  const [expired, setExpired] = useState(false);
  const beginLoad = useLatestRequest();
  const beginHistory = useLatestRequest();

  const refreshHistory = useCallback(() => {
    const current = beginHistory();
    commands
      .interruptHistory(20)
      .then((h) => {
        if (!current()) return;
        setHistory(h);
        setHistoryError(null);
      })
      .catch((e: unknown) => {
        if (current()) setHistoryError(describeError(e));
      });
  }, [beginHistory]);

  const load = useCallback(() => {
    const current = beginLoad();
    setLoading(true);
    return commands
      .listInterruptDevices()
      .then((result) => {
        if (!current()) return;
        setInventory(result);
        setError(null);
      })
      .catch((e: unknown) => {
        if (current()) setError(describeError(e));
      })
      .finally(() => {
        if (current()) setLoading(false);
      });
  }, [beginLoad]);

  useEffect(() => {
    void load();
    refreshHistory();
  }, [load, refreshHistory]);

  const devices = inventory?.devices ?? [];

  const visible = useMemo(() => {
    const filtered = devices.filter((d) => (!hideNone || d.modeInUse !== "none") && matchesQuery(d, query));
    return sortDevices(filtered, sortKey, sortDesc);
  }, [devices, query, hideNone, sortKey, sortDesc]);

  const msiCount = devices.filter((d) => d.modeInUse === "msi").length;
  const editable = inventory?.elevated === true;
  const hasInvalidLimit = [...limitDrafts.values()].some((t) => t.trim() === "" || parseLimit(t) === "invalid");

  function setEdit(id: string, field: InterruptField, value: number | null | undefined) {
    setEdits((prev) => {
      const next = new Map(prev);
      if (value === undefined) next.delete(editKey(id, field));
      else next.set(editKey(id, field), { id, field, value });
      return next;
    });
  }

  function setLimitDraft(id: string, text: string | undefined) {
    setLimitDrafts((prev) => {
      const next = new Map(prev);
      if (text === undefined) next.delete(id);
      else next.set(id, text);
      return next;
    });
  }

  function startPlan(kind: "edits" | "undo") {
    setPlanning(true);
    setResult(null);
    setError(null);
    setDialogError(null);
    setExpired(false);
    const request = kind === "undo" ? commands.planUndoInterrupts() : commands.planInterruptChanges([...edits.values()]);
    request
      .then((p) => {
        setPlanKind(kind);
        setPlan(p);
        setRestorePoint(true);
      })
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setPlanning(false));
  }

  function review() {
    startPlan("edits");
  }

  function reviewUndo() {
    startPlan("undo");
  }

  function cancelReview() {
    setPlan(null);
    setDialogError(null);
    setExpired(false);
  }

  function apply() {
    if (!plan) return;
    setApplying(true);
    setDialogError(null);
    commands
      .applyInterruptPlan(plan.planId, plan.restorePointAvailable && restorePoint)
      .then((r) => {
        setResult(r);
        setPlan(null);
        setEdits(new Map());
        setLimitDrafts(new Map());
        void load();
        refreshHistory();
      })
      .catch((e: unknown) => {
        if (isExpired(e)) {
          setExpired(true);
          setDialogError(EXPIRED_MESSAGE);
        } else {
          setDialogError(describeError(e));
        }
      })
      .finally(() => setApplying(false));
  }

  function revealBackup() {
    commands.revealInterruptBackup().catch((e: unknown) => setError(describeError(e)));
  }

  function sortBy(key: SortKey) {
    if (key === sortKey) {
      setSortDesc((d) => !d);
    } else {
      setSortKey(key);
      setSortDesc(false);
    }
  }

  function header(key: SortKey, label: string) {
    const active = sortKey === key;
    return (
      <th key={key} aria-sort={active ? (sortDesc ? "descending" : "ascending") : "none"}>
        <button type="button" className="th-button" onClick={() => sortBy(key)}>
          {label}
          {active ? (sortDesc ? " ▾" : " ▴") : ""}
        </button>
      </th>
    );
  }

  return (
    <section>
      <div className="title-row">
        <h1>Interrupts</h1>
        <button type="button" className="button" onClick={() => void load()} disabled={loading || planning || applying}>
          {loading ? "Scanning..." : "Rescan"}
        </button>
      </div>
      <p className="muted">
        How each PCI device signals interrupts, read from the device registry. These are hints to Windows, never
        limits; changes need a restart to take effect.
      </p>
      {inventory && !editable && (
        <p className="muted">Run the app as administrator to change interrupt settings.</p>
      )}
      <p className="muted">
        {inventory ? `${devices.length} devices, ${msiCount} using MSI` : "Scanning devices..."}
      </p>

      {inventory?.warnings.map((w) => (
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
          placeholder="Filter by name, class or driver"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Filter devices"
        />
        <label className="check">
          <input type="checkbox" checked={hideNone} onChange={(e) => setHideNone(e.currentTarget.checked)} />
          Hide devices without interrupts
        </label>
      </div>

      {editable && (
        <div className="toolbar wrap">
          <button
            type="button"
            className="button primary"
            disabled={edits.size === 0 || hasInvalidLimit || planning || applying}
            onClick={review}
          >
            Review {edits.size} change{edits.size === 1 ? "" : "s"}
          </button>
          <button type="button" className="button" disabled={planning || applying} onClick={reviewUndo}>
            Undo all changes
          </button>
        </div>
      )}

      {plan && (
        <AlertDialog labelledBy="interrupts-review-title" onCancel={() => !applying && cancelReview()}>
          <p>
            <strong id="interrupts-review-title">
              Review {plan.items.length} change{plan.items.length === 1 ? "" : "s"}
            </strong>
          </p>
          <ul className="review-list">
            {plan.items.map((i) => (
              <li key={editKey(i.id, i.field)}>
                <strong>{i.name}</strong>: {fieldLabel(i.field)} {valueLabel(i.field, i.current)} &rarr;{" "}
                {valueLabel(i.field, i.new)}
                {i.undo ? " (undo)" : ""}
                {i.skipReason && <span className="muted-inline"> Skipped: {i.skipReason}</span>}
                {i.hints.map((h) => (
                  <TradeoffHint key={h.text} hint={h} />
                ))}
              </li>
            ))}
          </ul>
          {plan.rebootRequired && <p>A restart is required for these changes to take effect.</p>}
          {plan.restorePointAvailable && (
            <label className="check">
              <input
                type="checkbox"
                checked={restorePoint}
                disabled={applying}
                onChange={(e) => setRestorePoint(e.currentTarget.checked)}
              />
              Create a restore point first (recommended: a wrong setting on some devices can stop Windows from
              booting)
            </label>
          )}
          {applying && restorePoint && plan.restorePointAvailable && (
            <p className="muted-inline">Creating a restore point&hellip; this can take a minute.</p>
          )}
          {dialogError && (
            <p role="alert" className="result bad">
              {dialogError}
            </p>
          )}
          <div className="actions">
            <button
              type="button"
              className="button primary"
              disabled={!plan.rebootRequired || applying || expired}
              onClick={apply}
            >
              {applying ? "Applying..." : "Apply changes"}
            </button>
            {expired && (
              <button type="button" className="button" disabled={planning} onClick={() => startPlan(planKind)}>
                Review again
              </button>
            )}
            <button type="button" className="button" disabled={applying} onClick={cancelReview}>
              Cancel
            </button>
          </div>
        </AlertDialog>
      )}

      {result && (
        <div className="notice info" role="status">
          <p>
            <strong>Results</strong>
          </p>
          <ul className="review-list">
            {result.items.map((r) => (
              <li key={editKey(r.id, r.field)}>
                <strong>{r.name}</strong> ({fieldLabel(r.field)}):{" "}
                {r.skipped ? (
                  <span className="muted-inline">{r.message}</span>
                ) : r.ok ? (
                  <span className="result ok">{r.message}</span>
                ) : (
                  <span className="result bad">{r.message}</span>
                )}
              </li>
            ))}
          </ul>
          {result.restorePoint && (
            <p className={result.restorePoint.ok ? "" : "result bad"}>{result.restorePoint.message}</p>
          )}
          {result.backupFile && (
            <p>
              Registry backup saved: <span className="mono">{basename(result.backupFile)}</span>{" "}
              <button type="button" className="button small" onClick={revealBackup}>
                Show backup
              </button>
            </p>
          )}
          {result.rebootRequired && <p>Restart Windows to apply the changes.</p>}
          <div className="actions">
            <button type="button" className="button" onClick={() => setResult(null)}>
              Dismiss
            </button>
          </div>
        </div>
      )}

      <div className="table-wrap">
        <table>
          <thead>
            <tr>
              {header("name", "Device")}
              {header("mode", "Mode in use")}
              <th>MSI capability</th>
              <th>MSI setting</th>
              <th>Message limit</th>
              <th>Priority</th>
            </tr>
          </thead>
          <tbody>
            {visible.map((d) => (
              <DeviceRow
                key={d.id}
                device={d}
                open={expanded === d.id}
                onToggle={() => setExpanded(expanded === d.id ? null : d.id)}
                editable={editable}
                edits={edits}
                limitDraft={limitDrafts.get(d.id)}
                onEdit={(field, value) => setEdit(d.id, field, value)}
                onLimitDraft={(text) => setLimitDraft(d.id, text)}
              />
            ))}
          </tbody>
        </table>
        {inventory && visible.length === 0 && <p className="muted pad">No devices match.</p>}
      </div>

      <div className="changes">
        <button type="button" className="button" aria-expanded={showHistory} onClick={() => setShowHistory((v) => !v)}>
          {showHistory ? "Hide history" : "History"}
        </button>
        {showHistory && (
          <JournalList
            entries={history}
            error={historyError}
            emptyText="Nothing has been changed yet."
            title={(h) => `${interruptKindLabel(h.kind)} ${journalTargetName(h.detail, h.targetId)}`}
          />
        )}
      </div>
    </section>
  );
}

function hex(value: number | null): string {
  return value === null ? "Not set" : `0x${value.toString(16)}`;
}

interface RowProps {
  device: PciDevice;
  open: boolean;
  onToggle: () => void;
  editable: boolean;
  edits: Map<string, InterruptChange>;
  limitDraft: string | undefined;
  onEdit: (field: InterruptField, value: number | null | undefined) => void;
  onLimitDraft: (text: string | undefined) => void;
}

/** "" = unchanged, "none" = remove the value, otherwise the number. */
function selectValue(change: InterruptChange | undefined): string {
  if (!change) return "";
  return change.value === null ? "none" : String(change.value);
}

function fromSelect(text: string): number | null | undefined {
  if (text === "") return undefined;
  return text === "none" ? null : Number(text);
}

function DeviceRow({ device: d, open, onToggle, editable, edits, limitDraft, onEdit, onLimitDraft }: RowProps) {
  const s = d.settings;
  const msiEdit = edits.get(editKey(d.id, "msiSupported"));
  const limitEdit = edits.get(editKey(d.id, "messageNumberLimit"));
  const priorityEdit = edits.get(editKey(d.id, "devicePriority"));
  const limitMode = limitDraft !== undefined ? "set" : limitEdit ? "none" : "";
  const limitInvalid = limitDraft !== undefined && (limitDraft.trim() === "" || parseLimit(limitDraft) === "invalid");
  return (
    <Fragment>
      <tr
        className={`row ${open ? "open" : ""}`}
        onClick={onToggle}
      >
        <td className="trunc" title={d.name}>
          <button
            type="button"
            className="row-toggle"
            aria-expanded={open}
            onClick={(ev) => {
              ev.stopPropagation();
              onToggle();
            }}
          >
            {d.name}
          </button>
          {d.class && <span className="chip plain">{d.class}</span>}
          {d.storageController && <span className="chip plain">Storage controller</span>}
          {d.problemCode !== null && <span className="chip plain">Problem code {d.problemCode}</span>}
        </td>
        <td>{modeLabel(d)}</td>
        <td>{supportLabel(d.support, d.maxMessages)}</td>
        <td>{msiSettingLabel(s.msiSupported)}</td>
        <td>{s.messageNumberLimit === null ? "Not set" : s.messageNumberLimit}</td>
        <td>{priorityLabel(s.devicePriority)}</td>
      </tr>
      {open && (
        <tr className="detail">
          <td colSpan={6}>
            <dl>
              <dt>Instance id</dt>
              <dd>{d.id}</dd>
              {d.location && (
                <>
                  <dt>Location</dt>
                  <dd>{d.location}</dd>
                </>
              )}
              {d.service && (
                <>
                  <dt>Service</dt>
                  <dd>{d.service}</dd>
                </>
              )}
              {d.manufacturer && (
                <>
                  <dt>Manufacturer</dt>
                  <dd>{d.manufacturer}</dd>
                </>
              )}
              <dt>Allocated IRQs</dt>
              <dd>{d.irqs.length === 0 ? "None" : d.irqs.join(", ")}</dd>
              <dt>Registry path</dt>
              <dd>{s.registryPath}</dd>
              {!s.readable && (
                <>
                  <dt>Registry access</dt>
                  <dd>Some values could not be read</dd>
                </>
              )}
              <dt>DevicePolicy</dt>
              <dd>{s.devicePolicy === null ? "Not set" : s.devicePolicy}</dd>
              <dt>AssignmentSetOverride</dt>
              <dd>{hex(s.assignmentSetOverride)}</dd>
            </dl>
            {d.hints.map((h) => (
              <TradeoffHint key={h.text} hint={h} />
            ))}
            {editable && (
              <fieldset className="changes">
                <legend>Change</legend>
                <label>
                  MSI mode{" "}
                  <select
                    value={selectValue(msiEdit)}
                    onChange={(e) => onEdit("msiSupported", fromSelect(e.currentTarget.value))}
                  >
                    <option value="">Unchanged</option>
                    <option value="none">Not set</option>
                    <option value="1">On (1)</option>
                    <option value="0">Off (0)</option>
                  </select>
                </label>{" "}
                <label>
                  Message limit{" "}
                  <select
                    value={limitMode}
                    onChange={(e) => {
                      const mode = e.currentTarget.value;
                      if (mode === "") {
                        onLimitDraft(undefined);
                        onEdit("messageNumberLimit", undefined);
                      } else if (mode === "none") {
                        onLimitDraft(undefined);
                        onEdit("messageNumberLimit", null);
                      } else {
                        onLimitDraft("");
                        onEdit("messageNumberLimit", undefined);
                      }
                    }}
                  >
                    <option value="">Unchanged</option>
                    <option value="none">Not set</option>
                    <option value="set">Set value</option>
                  </select>
                </label>
                {limitMode === "set" && (
                  <input
                    type="text"
                    inputMode="numeric"
                    aria-label="Message limit value"
                    aria-invalid={limitInvalid}
                    placeholder="1 to 2048"
                    value={limitDraft}
                    onChange={(e) => {
                      const text = e.currentTarget.value;
                      onLimitDraft(text);
                      const parsed = text.trim() === "" ? "invalid" : parseLimit(text);
                      onEdit("messageNumberLimit", parsed === "invalid" ? undefined : parsed);
                    }}
                  />
                )}{" "}
                <label>
                  Priority{" "}
                  <select
                    value={selectValue(priorityEdit)}
                    onChange={(e) => onEdit("devicePriority", fromSelect(e.currentTarget.value))}
                  >
                    <option value="">Unchanged</option>
                    <option value="none">Not set</option>
                    <option value="0">0 Undefined</option>
                    <option value="1">1 Low</option>
                    <option value="2">2 Normal</option>
                    <option value="3">3 High</option>
                  </select>
                </label>
                {limitInvalid && <p className="result bad">The message limit must be a whole number from 1 to 2048.</p>}
              </fieldset>
            )}
          </td>
        </tr>
      )}
    </Fragment>
  );
}
