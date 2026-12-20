import { Fragment, useCallback, useEffect, useMemo, useState, type HTMLAttributes } from "react";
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
import ContextMenu from "../components/ContextMenu";
import { Button, Card, Checkbox, Chip, Dialog, Notice, PageHeader, SearchField, Select, SortHeader, TableScroll, TextField, Toolbar, useContextMenu } from "../components/ui";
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
  const menu = useContextMenu<string>();
  const { target: menuTarget, close: closeMenu } = menu;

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

  const menuRow = menuTarget ? visible.find((d) => d.id === menuTarget.value) : undefined;
  // The row can vanish after a rescan or a filter change: close its menu with it.
  useEffect(() => {
    if (menuTarget && !menuRow) closeMenu();
  }, [menuTarget, menuRow, closeMenu]);

  const toggleRow = (id: string) => setExpanded((cur) => (cur === id ? null : id));
  const panelOpen = plan !== null || result !== null;

  return (
    <section className={`page page-fill interrupts${panelOpen ? " irq-panel-open" : ""}${showHistory ? " irq-journal-open" : ""}`}>
      <PageHeader
        title="Interrupts"
        actions={
          <Button onClick={() => void load()} disabled={loading || planning || applying}>
            {loading ? "Scanning..." : "Rescan"}
          </Button>
        }
      >
        <p>
          How each PCI device signals interrupts, read from the device registry. These are hints to Windows, never
          limits; changes need a restart to take effect.
        </p>
        {inventory && !editable && <p>Run the app as administrator to change interrupt settings.</p>}
        <p>{inventory ? `${devices.length} devices, ${msiCount} using MSI` : "Scanning devices..."}</p>
      </PageHeader>

      {inventory?.warnings.map((w) => (
        <Notice key={w}>{w}</Notice>
      ))}
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      <Toolbar>
        <SearchField
          className="irq-search"
          placeholder="Filter by name, class or driver"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Filter devices"
        />
        <Checkbox label="Hide devices without interrupts" checked={hideNone} onChange={(e) => setHideNone(e.currentTarget.checked)} />
        {editable && (
          <div className="irq-edit-bar">
            <Button variant="primary" disabled={edits.size === 0 || hasInvalidLimit || planning || applying} onClick={review}>
              Review {edits.size} change{edits.size === 1 ? "" : "s"}
            </Button>
            <Button disabled={planning || applying} onClick={reviewUndo}>
              Undo all changes
            </Button>
          </div>
        )}
      </Toolbar>

      {plan && (
        <Dialog
          title={`Review ${plan.items.length} change${plan.items.length === 1 ? "" : "s"}`}
          onCancel={() => !applying && cancelReview()}
          actions={
            <>
              <Button variant="primary" disabled={!plan.rebootRequired || applying || expired} onClick={apply}>
                {applying ? "Applying..." : "Apply changes"}
              </Button>
              {expired && (
                <Button disabled={planning} onClick={() => startPlan(planKind)}>
                  Review again
                </Button>
              )}
              <Button disabled={applying} onClick={cancelReview}>
                Cancel
              </Button>
            </>
          }
        >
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
            <Checkbox
              label="Create a restore point first (recommended: a wrong setting on some devices can stop Windows from booting)"
              checked={restorePoint}
              disabled={applying}
              onChange={(e) => setRestorePoint(e.currentTarget.checked)}
            />
          )}
          {applying && restorePoint && plan.restorePointAvailable && (
            <p className="muted-inline">Creating a restore point&hellip; this can take a minute.</p>
          )}
          {dialogError && (
            <Notice tone="error" role="alert">
              {dialogError}
            </Notice>
          )}
        </Dialog>
      )}

      {result && (
        <Card title="Results" role="status" className="irq-results">
          <div className="irq-results-scroll">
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
            {result.restorePoint &&
              (result.restorePoint.ok ? <p>{result.restorePoint.message}</p> : <Notice tone="error">{result.restorePoint.message}</Notice>)}
            {result.backupFile && (
              <p>
                Registry backup saved: <span className="mono">{basename(result.backupFile)}</span>{" "}
                <Button size="small" onClick={revealBackup}>
                  Show backup
                </Button>
              </p>
            )}
            {result.rebootRequired && <p>Restart Windows to apply the changes.</p>}
          </div>
          <div className="actions">
            <Button onClick={() => setResult(null)}>Dismiss</Button>
          </div>
        </Card>
      )}

      <TableScroll className="irq-scroll">
        <table className="irq-table">
          <thead>
            <tr>
              <SortHeader className="irq-c-name" label="Device" sortKey="name" activeKey={sortKey} descending={sortDesc} onSort={sortBy} />
              <SortHeader label="Mode in use" sortKey="mode" activeKey={sortKey} descending={sortDesc} onSort={sortBy} />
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
                onToggle={() => toggleRow(d.id)}
                menuProps={menu.bind(d.id)}
                menuActive={menuTarget?.value === d.id}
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
      </TableScroll>

      <div className="irq-changes">
        <Button aria-expanded={showHistory} onClick={() => setShowHistory((v) => !v)}>
          {showHistory ? "Hide history" : "History"}
        </Button>
        {showHistory && (
          <div className="irq-journal">
            <JournalList
              entries={history}
              error={historyError}
              emptyText="Nothing has been changed yet."
              title={(h) => `${interruptKindLabel(h.kind)} ${journalTargetName(h.detail, h.targetId)}`}
            />
          </div>
        )}
      </div>

      {menuTarget && menuRow && (
        <ContextMenu
          key={`${menuTarget.value}:${menuTarget.x}:${menuTarget.y}`}
          x={menuTarget.x}
          y={menuTarget.y}
          items={[
            {
              kind: "action",
              label: expanded === menuRow.id ? "Hide details" : "Show details",
              onSelect: () => toggleRow(menuRow.id),
            },
          ]}
          onClose={closeMenu}
          label={`${menuRow.name} actions`}
        />
      )}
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
  /** `useContextMenu().bind(id)`: right click, the ContextMenu key and Shift+F10 open the row's menu. */
  menuProps: Pick<HTMLAttributes<HTMLElement>, "onContextMenu" | "onKeyDown">;
  menuActive: boolean;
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

function DeviceRow({ device: d, open, onToggle, menuProps, menuActive, editable, edits, limitDraft, onEdit, onLimitDraft }: RowProps) {
  const s = d.settings;
  const msiEdit = edits.get(editKey(d.id, "msiSupported"));
  const limitEdit = edits.get(editKey(d.id, "messageNumberLimit"));
  const priorityEdit = edits.get(editKey(d.id, "devicePriority"));
  const limitMode = limitDraft !== undefined ? "set" : limitEdit ? "none" : "";
  const limitInvalid = limitDraft !== undefined && (limitDraft.trim() === "" || parseLimit(limitDraft) === "invalid");
  return (
    <Fragment>
      <tr
        data-irq-row={d.id}
        className={`row irq-row${open ? " open" : ""}${menuActive ? " menu" : ""}`}
        onClick={onToggle}
        tabIndex={0}
        {...menuProps}
      >
        <td className="irq-c-name" title={d.name}>
          <button
            type="button"
            className="row-toggle irq-name-text"
            aria-expanded={open}
            onClick={(ev) => {
              ev.stopPropagation();
              onToggle();
            }}
          >
            {d.name}
          </button>
          {d.class && <Chip>{d.class}</Chip>}
          {d.storageController && <Chip>Storage controller</Chip>}
          {d.problemCode !== null && <Chip>Problem code {d.problemCode}</Chip>}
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
              <fieldset className="irq-editor">
                <legend>Change</legend>
                <label>
                  MSI mode{" "}
                  <Select
                    value={selectValue(msiEdit)}
                    onChange={(e) => onEdit("msiSupported", fromSelect(e.currentTarget.value))}
                  >
                    <option value="">Unchanged</option>
                    <option value="none">Not set</option>
                    <option value="1">On (1)</option>
                    <option value="0">Off (0)</option>
                  </Select>
                </label>{" "}
                <label>
                  Message limit{" "}
                  <Select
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
                  </Select>
                </label>
                {limitMode === "set" && (
                  <TextField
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
                  <Select
                    value={selectValue(priorityEdit)}
                    onChange={(e) => onEdit("devicePriority", fromSelect(e.currentTarget.value))}
                  >
                    <option value="">Unchanged</option>
                    <option value="none">Not set</option>
                    <option value="0">0 Undefined</option>
                    <option value="1">1 Low</option>
                    <option value="2">2 Normal</option>
                    <option value="3">3 High</option>
                  </Select>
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
