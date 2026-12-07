import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  commands,
  type JournalEntry,
  type RevertSource,
  type TweakAction,
  type TweakChange,
  type SetupProfile,
  type TweakInfo,
  type TweakList,
  type TweakPlan,
  type TweakPlanItem,
  type TweakRisk,
  type TweakRunItem,
  type TweakRunResult,
  type TweakStatus,
} from "../bindings";
import { AlertDialog } from "../components/AlertDialog";
import { ExplorerRestart } from "../components/ExplorerRestart";
import { useRestartControls } from "../components/RestartControls";
import { JournalList } from "../components/JournalList";
import { TradeoffHint } from "../components/TradeoffHint";
import { describeError } from "../lib/errors";
import { isExpired } from "../lib/planErrors";
import {
  basename,
  CATEGORY_LABELS,
  CATEGORY_ORDER,
  explorerOutcome,
  historyKindLabel,
  restartSummary,
  restartText,
  type ListedCategory,
} from "../lib/tweakText";
import { useLatestRequest } from "../lib/useLatestRequest";
import { TWEAKS_CHANGED_EVENT } from "../lib/displayConfirm";
import { presetSelection } from "../lib/setupText";
import { TweakPresets } from "../components/TweakPresets";

const RISK_BADGE: Record<TweakRisk, { cls: string; label: string }> = {
  safe: { cls: "low", label: "Safe" },
  moderate: { cls: "medium", label: "Moderate" },
  advanced: { cls: "high", label: "Advanced" },
};
const STATUS_LABELS: Record<TweakStatus, string> = {
  applied: "Applied",
  notApplied: "Not applied",
  partial: "Partially applied",
  notApplicable: "Not applicable",
};

type CategoryFilter = ListedCategory | "all";
type StatusFilter = "all" | "applied" | "notApplied" | "partial" | "changedByApp" | "drifted";

/** The review to (re)run: explicit changes, or "revert everything this app changed". */
type ReviewSource = { kind: "changes"; changes: TweakChange[] } | { kind: "all" };

function revertWord(source: RevertSource | null): string {
  if (source === "savedOriginal") return "Undo";
  if (source === "windowsDefault") return "Restore Windows default";
  return "Revert";
}

function actionWord(item: TweakPlanItem): string {
  return item.action === "apply" ? "Apply" : revertWord(item.revertSource);
}

function revertButtonLabel(t: TweakInfo): string {
  if (t.ops.length > 0 && t.ops.every((o) => o.savedOriginal !== null)) return "Undo";
  if (t.ops.every((o) => o.savedOriginal === null)) return "Restore Windows default";
  return "Revert";
}

function canRevert(t: TweakInfo): boolean {
  if (!t.changedByApp && !t.defaultDiffers) return false;
  return t.status !== "notApplicable" && t.revertBlocked === null && (t.status !== "notApplied" || t.changedByApp);
}

/** What ticking the checkbox means for this tweak; null when only the explicit details button may change it. */
function defaultAction(t: TweakInfo): TweakAction | null {
  if (t.status === "applied" && !t.changedByApp) return null;
  return t.status === "applied" ? "revert" : "apply";
}

/** The action that undoes a successful result, if it still applies to the tweak's current state. */
function undoActionFor(r: TweakRunItem, t: TweakInfo | undefined): TweakAction | null {
  if (!t || !r.ok || r.skipped || t.status === "notApplicable") return null;
  if (r.action === "apply") return t.changedByApp && canRevert(t) ? "revert" : null;
  return t.status !== "applied" && t.applyBlocked === null ? "apply" : null;
}

const SET_OUTSIDE_REASON =
  "Set outside this app. To replace it, open the details and use Restore Windows default.";

function disabledReason(t: TweakInfo): string | null {
  if (t.status === "notApplicable") return t.notApplicableReason ?? "Not applicable on this PC.";
  const action = defaultAction(t);
  if (action === null) return SET_OUTSIDE_REASON;
  return action === "apply" ? t.applyBlocked : t.revertBlocked;
}

/** Why an Apply can't be picked now: a tweak it can't be used with is already picked for Apply. */
function conflictReason(t: TweakInfo, all: TweakInfo[], selected: Map<string, TweakAction>): string | null {
  if (selected.has(t.id) || defaultAction(t) !== "apply") return null;
  for (const partnerId of t.conflictsWith) {
    if (selected.get(partnerId) !== "apply") continue;
    const title = all.find((x) => x.id === partnerId)?.title ?? partnerId;
    return `Can't be used with “${title}”.`;
  }
  return null;
}

export default function Tweaks({ presetsRequest, active = true, onBusyChange }: {
  presetsRequest?: number | null;
  active?: boolean;
  /** Told whenever the page starts or stops planning/applying (list or preset). */
  onBusyChange?: (busy: boolean) => void;
} = {}) {
  const [list, setList] = useState<TweakList | null>(null);
  const [history, setHistory] = useState<JournalEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  const [category, setCategory] = useState<CategoryFilter>("all");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [query, setQuery] = useState("");
  const [hideNA, setHideNA] = useState(true);

  const [selected, setSelected] = useState<Map<string, TweakAction>>(new Map());
  const [expanded, setExpanded] = useState<Set<string>>(new Set());

  const [plan, setPlan] = useState<TweakPlan | null>(null);
  const [source, setSource] = useState<ReviewSource | null>(null);
  const [planning, setPlanning] = useState(false);
  const [applying, setApplying] = useState(false);
  const [dialogError, setDialogError] = useState<string | null>(null);
  const [expired, setExpired] = useState(false);
  const [result, setResult] = useState<TweakRunResult | null>(null);
  const [showHistory, setShowHistory] = useState(false);
  const [restorePoint, setRestorePoint] = useState(true);
  const [revealError, setRevealError] = useState<string | null>(null);

  const [view, setView] = useState<"presets" | "list">("presets");
  const [presetBusy, setPresetBusy] = useState(false);
  const [profiles, setProfiles] = useState<SetupProfile[] | null>(null);
  const [profilesError, setProfilesError] = useState<string | null>(null);
  const consumedPresetsRequest = useRef<number | null>(null);
  const firstActiveRun = useRef(true);
  const [presetNote, setPresetNote] = useState<string | null>(null);

  const begin = useLatestRequest();
  const loadAll = useCallback(() => {
    const current = begin();
    setLoading(true);
    return Promise.all([commands.listTweaks(), commands.tweakHistory(20)])
      .then(([l, h]) => {
        if (!current()) return;
        setList(l);
        setHistory(h);
        setError(null);
        // Drop selections that no longer exist or no longer have a default action.
        setSelected((prev) => {
          const next = new Map<string, TweakAction>();
          for (const [id, action] of prev) {
            const t = l.tweaks.find((x) => x.id === id);
            if (t && defaultAction(t) !== null) next.set(id, action);
          }
          return next.size === prev.size ? prev : next;
        });
      })
      .catch((e: unknown) => {
        if (current()) setError(describeError(e));
      })
      .finally(() => {
        if (current()) setLoading(false);
      });
  }, [begin]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  // The page stays mounted while hidden; reload when the user comes back so the list isn't stale.
  useEffect(() => {
    if (firstActiveRun.current) {
      firstActiveRun.current = false;
      return;
    }
    if (!active) return;
    void loadAll();
  }, [active, loadAll]);

  // The refresh-rate dialog (mounted in the app root) says when a rate was kept or put back.
  useEffect(() => {
    const reload = () => {
      void loadAll();
    };
    window.addEventListener(TWEAKS_CHANGED_EVENT, reload);
    return () => window.removeEventListener(TWEAKS_CHANGED_EVENT, reload);
  }, [loadAll]);

  const tweaks = useMemo(() => (list?.tweaks ?? []).filter((t) => t.category !== "security"), [list]);

  useEffect(() => {
    let cancelled = false;
    commands
      .getSetupOverview()
      .then((o) => {
        if (!cancelled) setProfiles(o.profiles);
      })
      .catch((e: unknown) => {
        if (!cancelled) setProfilesError(describeError(e));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // The Setup page asks for the Presets view; each request key is used once.
  useEffect(() => {
    if (presetsRequest == null || consumedPresetsRequest.current === presetsRequest) return;
    consumedPresetsRequest.current = presetsRequest;
    setView("presets");
  }, [presetsRequest]);

  function customizePreset(p: SetupProfile) {
    if (!list) return;
    const { selection, skipped } = presetSelection(list.tweaks, p.tweakIds);
    setSelected(selection);
    setCategory("all");
    setStatusFilter("all");
    setQuery("");
    setPresetNote(
      `${p.name} preset: selected ${selection.size} tweaks.` +
        (skipped.length > 0 ? ` ${skipped.length} already applied or not available on this PC.` : "") +
        " Use Review changes to see the plan.",
    );
    setView("list");
  }

  const onPresetApplied = useCallback(() => {
    void loadAll();
  }, [loadAll]);

  const byId = useMemo(() => new Map(tweaks.map((t) => [t.id, t])), [tweaks]);
  // Looks in the full list so a Security switch reverted by "Revert all" still shows its title.
  const titleOf = (id: string) => byId.get(id)?.title ?? list?.tweaks.find((t) => t.id === id)?.title ?? id;

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return tweaks.filter(
      (t) =>
        (category === "all" || t.category === category) &&
        (!hideNA || t.status !== "notApplicable") &&
        (statusFilter === "all" ||
          (statusFilter === "changedByApp" ? t.changedByApp : statusFilter === "drifted" ? t.drifted : t.status === statusFilter)) &&
        (needle === "" ||
          t.title.toLowerCase().includes(needle) ||
          t.effect.toLowerCase().includes(needle) ||
          t.id.toLowerCase().includes(needle)),
    );
  }, [tweaks, category, hideNA, statusFilter, query]);

  const hiddenNA = hideNA ? tweaks.filter((t) => t.status === "notApplicable").length : 0;
  const anyChangedByApp = tweaks.some((t) => t.changedByApp);

  function toggleSelected(t: TweakInfo) {
    setSelected((prev) => {
      const next = new Map(prev);
      const action = defaultAction(t);
      if (next.has(t.id)) next.delete(t.id);
      else if (action !== null) next.set(t.id, action);
      return next;
    });
  }

  function toggleExpanded(id: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function review(src: ReviewSource) {
    setPlanning(true);
    setError(null);
    setDialogError(null);
    setExpired(false);
    setResult(null);
    const request = src.kind === "all" ? commands.planRevertAllTweaks() : commands.planTweaks(src.changes);
    request
      .then((p) => {
        setSource(src);
        setRestorePoint(true);
        setPlan(p);
      })
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setPlanning(false));
  }

  function reviewSelected() {
    review({ kind: "changes", changes: [...selected].map(([id, action]) => ({ id, action })) });
  }

  function cancelReview() {
    setPlan(null);
    setSource(null);
    setDialogError(null);
    setExpired(false);
  }

  function apply() {
    if (!plan) return;
    setApplying(true);
    setDialogError(null);
    commands
      .applyTweakPlan(plan.planId, plan.restorePointAvailable && restorePoint)
      .then((r) => {
        setRevealError(null);
        setResult(r);
        setPlan(null);
        setSource(null);
        setSelected(new Map());
        return loadAll();
      })
      .catch((e: unknown) => {
        setDialogError(describeError(e));
        const expiredPlan = isExpired(e);
        setExpired(expiredPlan);
        // A failed apply may still have written part of the plan; refresh so the list matches.
        if (!expiredPlan) void loadAll();
      })
      .finally(() => setApplying(false));
  }

  function revealBackup() {
    setRevealError(null);
    commands.revealTweakBackup().catch((e: unknown) => setRevealError(describeError(e)));
  }

  const allSkipped = plan ? plan.items.every((i) => i.skipReason !== null) : true;
  const runItems = plan?.items.filter((i) => i.skipReason === null) ?? [];
  const hasFeatureOps = runItems.some((i) =>
    i.ops.some((o) => o.targetLabel.startsWith("Windows feature ") || o.targetLabel.startsWith("Windows capability ")),
  );
  const skippedItems = plan?.items.filter((i) => i.skipReason !== null) ?? [];
  const planRestart = plan ? restartSummary(plan.restart) : null;
  const busy = planning || applying || presetBusy;
  useEffect(() => { onBusyChange?.(busy); }, [busy, onBusyChange]);
  const restart = useRestartControls({ disabled: busy });
  const makingRestorePoint = applying && !!plan?.restorePointAvailable && restorePoint;

  const managedBy =
    list && (list.management.domainJoined || list.management.mdmEnrolled)
      ? list.management.domainJoined && list.management.mdmEnrolled
        ? "Group Policy and MDM"
        : list.management.domainJoined
          ? "Group Policy"
          : "MDM"
      : null;

  function renderItem(i: TweakPlanItem, index: number) {
    const outsideRestore = i.action === "revert" && byId.get(i.id)?.changedByApp === false;
    return (
      <li key={`${index}:${i.id}`}>
        <strong>{outsideRestore ? "Restore Windows default" : actionWord(i)}</strong> {i.title}
        {outsideRestore && (
          <p className="tradeoff" role="note">
            <span className="tradeoff-label">Set outside this app</span> This was set outside this app &mdash; by you,
            another tool, or your organization. Restoring the Windows default replaces it. Applying this tweak
            afterwards puts the current values back.
          </p>
        )}
        {i.ops.length > 0 && (
          <ul className="plain-list">
            {i.ops.map((o, oi) => (
              <li key={`${oi}:${o.targetLabel}`} className="mono">
                {o.targetLabel}: {o.from} &rarr; {o.to}
              </li>
            ))}
          </ul>
        )}
        {i.action === "apply" && <TradeoffHint hint={i.tradeoff} />}
        {i.skipReason && <div className="muted-inline">{i.skipReason}</div>}
      </li>
    );
  }

  return (
    <section>
      <div className="title-row">
        <h1>Tweaks</h1>
        <div className="title-actions">
          {restart.buttons}
          <button type="button" className="button" onClick={() => void loadAll()} disabled={loading || busy}>
            {loading ? "Loading..." : "Refresh"}
          </button>
        </div>
      </div>
      {restart.feedback}
      <p className="muted">
        Each change is reviewed before it is applied, and this app saves the previous value so it can be undone.
        {list ? ` Windows build ${list.build}.` : ""}
      </p>

      {list && !list.elevated && (
        <p className="notice">Running without administrator rights: machine-wide tweaks are read-only.</p>
      )}
      {list?.otherAccount && (
        <p className="notice">
          Administrator rights belong to a different account than the one you are signed in with, so per-user tweaks
          can&rsquo;t be changed here.
        </p>
      )}
      {managedBy && (
        <p className="notice">This PC is managed by {managedBy}; it may change some of these settings back.</p>
      )}
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
      )}

      <div className="segmented" role="group" aria-label="View">
        <button
          type="button"
          className={`button ${view === "presets" ? "on" : ""}`}
          aria-pressed={view === "presets"}
          disabled={presetBusy}
          onClick={() => setView("presets")}
        >
          Presets
        </button>
        <button
          type="button"
          className={`button ${view === "list" ? "on" : ""}`}
          aria-pressed={view === "list"}
          disabled={presetBusy}
          onClick={() => setView("list")}
        >
          All tweaks
        </button>
      </div>

      <div hidden={view !== "presets"}>
        <TweakPresets
          profiles={profiles}
          loadError={profilesError}
          tweaks={list?.tweaks ?? null}
          disabled={planning || applying || loading}
          onBusyChange={setPresetBusy}
          onApplied={onPresetApplied}
          onCustomize={customizePreset}
        />
      </div>

      {view === "list" && (
        <>
      {presetNote && (
        <div className="notice info" role="status">
          <p>{presetNote}</p>
          <div className="actions">
            <button type="button" className="button small" onClick={() => setPresetNote(null)}>
              Dismiss
            </button>
          </div>
        </div>
      )}

      <div className="toolbar wrap">
        <div className="segmented" role="group" aria-label="Category">
          {(["all", ...CATEGORY_ORDER] as CategoryFilter[]).map((c) => (
            <button
              key={c}
              type="button"
              className={`button ${category === c ? "on" : ""}`}
              aria-pressed={category === c}
              onClick={() => setCategory(c)}
            >
              {c === "all" ? "All" : CATEGORY_LABELS[c]}
            </button>
          ))}
        </div>
        <select
          value={statusFilter}
          onChange={(e) => setStatusFilter(e.currentTarget.value as StatusFilter)}
          aria-label="Status"
        >
          <option value="all">All statuses</option>
          <option value="applied">Applied</option>
          <option value="notApplied">Not applied</option>
          <option value="partial">Partial</option>
          <option value="changedByApp">Changed by this app</option>
          <option value="drifted">Changed outside this app</option>
        </select>
        <input
          type="search"
          placeholder="Filter by title, effect or id"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Filter tweaks"
        />
        <label className="check">
          <input type="checkbox" checked={hideNA} onChange={(e) => setHideNA(e.currentTarget.checked)} />
          Hide not applicable{hiddenNA > 0 ? ` (${hiddenNA})` : ""}
        </label>
      </div>

      <div className="action-bar">
        <div className="actions">
          <span>{selected.size} selected</span>
          <button type="button" className="button primary" disabled={selected.size === 0 || busy} onClick={reviewSelected}>
            {planning ? "Preparing..." : "Review changes"}
          </button>
          <button type="button" className="button" disabled={selected.size === 0 || busy} onClick={() => setSelected(new Map())}>
            Clear selection
          </button>
          <button
            type="button"
            className="button"
            disabled={!anyChangedByApp || busy}
            onClick={() => review({ kind: "all" })}
          >
            Revert everything this app changed
          </button>
        </div>
      </div>
        </>
      )}

      {plan && (
        <AlertDialog labelledBy="tweaks-review-title" onCancel={() => !applying && cancelReview()}>
          <p>
            <strong id="tweaks-review-title">
              Review {plan.items.length} change{plan.items.length === 1 ? "" : "s"}
            </strong>
          </p>
          {runItems.length > 0 && <ul className="review-list">{runItems.map(renderItem)}</ul>}
          {skippedItems.length > 0 && (
            <>
              <p>Will be skipped</p>
              <ul className="review-list">{skippedItems.map(renderItem)}</ul>
            </>
          )}
          {planRestart && <p>{planRestart}</p>}
          {hasFeatureOps && (
            <p className="muted-inline">
              Windows feature changes can take several minutes. Keep Optimizer open until they finish.
            </p>
          )}
          {plan.restorePointAvailable && (
            <>
              <label className="check">
                <input
                  type="checkbox"
                  checked={restorePoint}
                  disabled={applying}
                  onChange={(e) => setRestorePoint(e.currentTarget.checked)}
                />
                Create a restore point first
              </label>
              <p className="muted-inline">
                Takes up to a minute. Windows makes at most one restore point every 24 hours.
              </p>
            </>
          )}
          {dialogError && (
            <p role="alert" className="result bad">
              {dialogError}
            </p>
          )}
          <div className="actions">
            <button type="button" className="button primary" disabled={allSkipped || applying || expired} onClick={apply}>
              {makingRestorePoint ? "Creating restore point..." : applying ? "Applying..." : "Apply changes"}
            </button>
            {expired && source && (
              <button type="button" className="button" disabled={planning} onClick={() => review(source)}>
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
              <li key={`${r.id}:${r.action}`}>
                <strong>{titleOf(r.id)}</strong>:{" "}
                {r.skipped ? (
                  <span className="muted-inline">{r.message ?? "Skipped."}</span>
                ) : r.ok ? (
                  <span className="result ok">{r.action === "apply" ? "Applied" : "Reverted"}</span>
                ) : (
                  <span className="result bad">{r.message ?? "Failed."}</span>
                )}
                {(() => {
                  const undo = undoActionFor(r, byId.get(r.id));
                  return undo === null ? null : (
                    <>
                      {" "}
                      <button
                        type="button"
                        className="button small"
                        disabled={busy}
                        aria-label={`Undo ${titleOf(r.id)}`}
                        onClick={() => review({ kind: "changes", changes: [{ id: r.id, action: undo }] })}
                      >
                        Undo
                      </button>
                    </>
                  );
                })()}
                {r.ok && !r.skipped && r.note && <div className="muted-inline">{r.note}</div>}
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
                Show in folder
              </button>
            </p>
          )}
          {revealError && <p className="result bad">{revealError}</p>}
          {explorerOutcome(result) === "restarted" && <p>File Explorer was restarted.</p>}
          {explorerOutcome(result) === "needed" && (
            <>
              {result.explorerRestartError && (
                <p className="result bad">
                  Couldn&rsquo;t restart File Explorer automatically: {result.explorerRestartError}
                </p>
              )}
              <ExplorerRestart />
            </>
          )}
          {restartText(result.restart).map((t) => (
            <p key={t}>{t}</p>
          ))}
          <div className="actions">
            <button type="button" className="button" onClick={() => setResult(null)}>
              Dismiss
            </button>
          </div>
        </div>
      )}

      {view === "list" && (
        <>
      {CATEGORY_ORDER.map((cat) => {
        const group = visible.filter((t) => t.category === cat);
        if (group.length === 0) return null;
        return (
          <div key={cat} className="tweak-group">
            <h2>
              {CATEGORY_LABELS[cat]} ({group.length})
            </h2>
            {group.map((t) => {
              const reason = disabledReason(t) ?? conflictReason(t, tweaks, selected);
              const isOpen = expanded.has(t.id);
              const risk = RISK_BADGE[t.risk];
              const hasSaved = t.ops.some((o) => o.savedOriginal !== null);
              const checkId = `tweak-${t.id}`;
              return (
                <Fragment key={t.id}>
                  <div className={`tweak-row ${t.status === "notApplicable" ? "dim" : ""}`}>
                    <input
                      id={checkId}
                      type="checkbox"
                      checked={selected.has(t.id)}
                      disabled={reason !== null || busy}
                      title={reason ?? undefined}
                      onChange={() => toggleSelected(t)}
                    />
                    <div className="tweak-body">
                      <label htmlFor={checkId}>
                        <strong>{t.title}</strong>
                      </label>
                      <p>{t.effect}</p>
                      <TradeoffHint hint={t.tradeoff} compact />
                      {t.note && <p className="muted-inline">{t.note}</p>}
                      <div className="tweak-chips">
                        <span className={`badge ${risk.cls}`}>{risk.label}</span>
                        <span className={`badge ${t.status === "applied" ? "low" : "neutral"}`}>
                          {STATUS_LABELS[t.status]}
                        </span>
                        {t.changedByApp && <span className="chip new">Changed by this app</span>}
                        {t.drifted && <span className="chip changed">Changed outside this app</span>}
                        {t.setOutside && !t.changedByApp && <span className="chip plain">Already set outside this app</span>}
                        {t.restoredDefault && (
                          <span className="chip plain">Windows default restored &mdash; Apply puts the previous values back</span>
                        )}
                        {t.policyOverride && (
                          <span className="chip changed" title={t.policyOverride}>
                            Policy override
                          </span>
                        )}
                        {t.setsPolicy && (
                          <span
                            className="chip plain"
                            title="This tweak sets a Windows policy. While it is applied, the matching switch in Settings is greyed out and shows 'Some settings are managed by your organization'."
                          >
                            Policy · locks the Settings toggle
                          </span>
                        )}
                        {t.restart === "explorer" && <span className="chip plain">Explorer restart</span>}
                        {t.restart === "signOut" && <span className="chip plain">Sign out</span>}
                        {t.restart === "reboot" && <span className="chip plain">Reboot</span>}
                        <span className="chip plain">
                          {t.source === "documented" ? "Documented by Microsoft" : "Community-known"}
                        </span>
                      </div>
                      <div className="actions">
                        <button
                          type="button"
                          className="button small"
                          aria-expanded={isOpen}
                          onClick={() => toggleExpanded(t.id)}
                        >
                          {isOpen ? "Hide settings" : "Show settings"}
                        </button>
                        {t.changedByApp && canRevert(t) && (
                          <button
                            type="button"
                            className="button small"
                            disabled={busy}
                            onClick={() => review({ kind: "changes", changes: [{ id: t.id, action: "revert" }] })}
                          >
                            {revertButtonLabel(t)}
                          </button>
                        )}
                      </div>
                      {isOpen && (
                        <div>
                          <div className="table-wrap">
                            <table className="ops-table">
                              <thead>
                                <tr>
                                  <th>Setting</th>
                                  <th>Current</th>
                                  <th>This tweak sets</th>
                                  <th>Windows default</th>
                                  {hasSaved && <th>Saved original</th>}
                                </tr>
                              </thead>
                              <tbody>
                                {t.ops.map((o, oi) => (
                                  <tr key={`${oi}:${o.targetLabel}`}>
                                    <td className="mono">{o.targetLabel}</td>
                                    <td>
                                      {o.present ? o.current : "not on this PC"}
                                      {o.error && <div className="result bad">{o.error}</div>}
                                    </td>
                                    <td>{o.present ? o.applied : "not on this PC"}</td>
                                    <td>{o.present ? o.windowsDefault : "not on this PC"}</td>
                                    {hasSaved && <td>{o.savedOriginal ?? ""}</td>}
                                  </tr>
                                ))}
                              </tbody>
                            </table>
                          </div>
                          {!t.changedByApp && canRevert(t) && (
                            <div className="actions spaced">
                              <button
                                type="button"
                                className="button"
                                disabled={busy}
                                onClick={() => review({ kind: "changes", changes: [{ id: t.id, action: "revert" }] })}
                              >
                                Restore Windows default
                              </button>
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  </div>
                </Fragment>
              );
            })}
          </div>
        );
      })}
      {list && visible.length === 0 && <p className="muted pad">No tweaks match.</p>}
      {list === null && !error && (
        <p className="loading-text pad" role="status" aria-live="polite">
          Loading tweaks…
        </p>
      )}
        </>
      )}

      <div className="changes">
        <button type="button" className="button" aria-expanded={showHistory} onClick={() => setShowHistory((s) => !s)}>
          {showHistory ? "Hide history" : "History"}
        </button>
        {showHistory && (
          <JournalList
            entries={history}
            error={null}
            emptyText="Nothing has been changed yet."
            title={(h) =>
              h.kind === "tweaks.restore_point"
                ? historyKindLabel(h.kind)
                : `${historyKindLabel(h.kind)} ${titleOf(h.targetId)}`
            }
          />
        )}
      </div>
    </section>
  );
}
