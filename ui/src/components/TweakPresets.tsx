import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState } from "react";
import { commands, type SetupProfile, type TweakInfo, type TweakPlan, type TweakRunResult } from "../bindings";
import { describeError } from "../lib/errors";
import { presetSelection } from "../lib/setupText";
import { TWEAK_PROGRESS_EVENT, type StepProgress, type TweakProgress } from "../lib/tweakProgress";
import { explorerOutcome, presetGroups, restartText } from "../lib/tweakText";
import { AlertDialog } from "./AlertDialog";
import { ExplorerRestart } from "./ExplorerRestart";

interface PresetState {
  profileId: string;
  phase: "planning" | "confirm" | "applying" | null;
  error: string | null;
  result: TweakRunResult | null;
  skipped: number;
  nothing: boolean;
  titles: Record<string, string>;
  plan: TweakPlan | null;
  progress: StepProgress | null;
}

interface Props {
  /** null while loading */
  profiles: SetupProfile[] | null;
  /** getSetupOverview failure */
  loadError: string | null;
  /** The page's current list, for titles and status. */
  tweaks: TweakInfo[] | null;
  /** Page busy (list planning/applying). */
  disabled: boolean;
  /** True while a preset is planning/confirming/applying. */
  onBusyChange: (busy: boolean) => void;
  /** Called after an apply finishes (success or error). */
  onApplied: () => void;
  onCustomize: (p: SetupProfile) => void;
}

export function TweakPresets({ profiles, loadError, tweaks, disabled, onBusyChange, onApplied, onCustomize }: Props) {
  const [preset, setPreset] = useState<PresetState | null>(null);
  const [restorePoint, setRestorePoint] = useState(true);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());

  const presetActive = !!preset?.phase;
  useEffect(() => onBusyChange(presetActive), [presetActive, onBusyChange]);

  const statusById = useMemo(() => new Map((tweaks ?? []).map((t) => [t.id, t.status] as const)), [tweaks]);

  function toggleExpanded(id: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  async function planProfile(p: SetupProfile) {
    if (presetActive) return;
    setRestorePoint(true);
    setPreset({ profileId: p.id, phase: "planning", error: null, result: null, skipped: 0, nothing: false, titles: {}, plan: null, progress: null });
    try {
      const list = await commands.listTweaks();
      const { selection, skipped } = presetSelection(list.tweaks, p.tweakIds);
      if (selection.size === 0) {
        setPreset({ profileId: p.id, phase: null, error: null, result: null, skipped: skipped.length, nothing: true, titles: {}, plan: null, progress: null });
        return;
      }
      const plan = await commands.planTweaks([...selection].map(([id, action]) => ({ id, action })));
      const titles: Record<string, string> = {};
      for (const item of plan.items) titles[item.id] = item.title;
      setPreset({ profileId: p.id, phase: "confirm", error: null, result: null, skipped: skipped.length, nothing: false, titles, plan, progress: null });
    } catch (e) {
      setPreset({ profileId: p.id, phase: null, error: describeError(e), result: null, skipped: 0, nothing: false, titles: {}, plan: null, progress: null });
    }
  }

  async function applyProfile() {
    if (!preset || preset.phase !== "confirm" || !preset.plan) return;
    const { plan, profileId } = preset;
    setPreset({ ...preset, phase: "applying", progress: null });
    let unlisten: () => void = () => {};
    try {
      unlisten = await listen<TweakProgress>(TWEAK_PROGRESS_EVENT, (e) => {
        const p = e.payload;
        if (p.stage === "displayConfirm" || p.planId !== plan.planId) return;
        setPreset((cur) => (cur && cur.profileId === profileId && cur.phase === "applying" ? { ...cur, progress: p } : cur));
      });
    } catch {
      // Without the event the bar just stays indeterminate.
    }
    try {
      const result = await commands.applyTweakPlan(plan.planId, plan.restorePointAvailable && restorePoint);
      setPreset((cur) => (cur && cur.profileId === profileId ? { ...cur, phase: null, plan: null, progress: null, result } : cur));
    } catch (e) {
      setPreset((cur) =>
        cur && cur.profileId === profileId ? { ...cur, phase: null, plan: null, progress: null, error: describeError(e) } : cur,
      );
    } finally {
      unlisten();
      onApplied();
    }
  }

  const resultRef = useRef<HTMLDivElement | null>(null);
  const presetResult = preset?.result;
  useEffect(() => {
    if (!presetResult) return;
    const el = resultRef.current;
    el?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
    el?.focus({ preventScroll: true });
  }, [presetResult]);

  function cancelConfirm() {
    setPreset((cur) => (cur && cur.phase === "confirm" ? null : cur));
  }

  if (loadError) {
    return (
      <p role="alert" className="notice error">
        {loadError}
      </p>
    );
  }
  if (profiles === null) return <p className="muted">Loading presets…</p>;

  return (
    <>
      <p className="muted">
        A preset selects a group of tweaks and applies them in one go, after an optional restore point. Tweaks that are
        already applied or not available on this PC are skipped, and most can be undone from All tweaks.
      </p>
      <div className="preset-cards">
        {profiles.map((p) => {
          const st = preset?.profileId === p.id ? preset : null;
          const failedItems = st?.result?.items.filter((i) => !i.ok && !i.skipped) ?? [];
          const totalSkipped = (st?.skipped ?? 0) + (st?.result?.items.filter((i) => i.skipped).length ?? 0);
          const changeCount = st?.plan?.items.filter((i) => i.skipReason === null).length ?? 0;
          const uniqueIds = [...new Set(p.tweakIds)];
          const appliedCount = uniqueIds.filter((id) => statusById.get(id) === "applied").length;
          const isOpen = expanded.has(p.id);
          const detailsId = `preset-details-${p.id}`;
          const blocked = disabled || presetActive || tweaks === null;
          return (
            <div key={p.id} className="panel preset-card">
              <h2>{p.name}</h2>
              <p className="muted-inline">{p.description}</p>
              <p className="muted-inline">
                {uniqueIds.length} tweaks{tweaks !== null ? ` · ${appliedCount} already applied` : ""}
              </p>
              <div className="actions">
                <button type="button" className="button small primary" disabled={blocked} onClick={() => void planProfile(p)}>
                  {st?.phase === "applying" ? "Applying…" : "Apply…"}
                </button>
                <button type="button" className="button small" disabled={blocked} onClick={() => onCustomize(p)}>
                  Customize
                </button>
                <button
                  type="button"
                  className="button small"
                  aria-expanded={isOpen}
                  aria-controls={detailsId}
                  onClick={() => toggleExpanded(p.id)}
                >
                  {isOpen ? "Hide details" : "Show details"}
                </button>
              </div>
              {isOpen && (
                <div id={detailsId} className="preset-details">
                  <h3>Things to note</h3>
                  <ul className="preset-notes">
                    {p.notes.map((n) => (
                      <li key={n}>{n}</li>
                    ))}
                  </ul>
                  <h3>Included tweaks ({uniqueIds.length})</h3>
                  {tweaks === null ? (
                    <p className="muted-inline">Loading tweaks…</p>
                  ) : (
                    presetGroups(p.tweakIds, tweaks).map((g) => (
                      <div key={g.key}>
                        <h4>
                          {g.label} ({g.items.length})
                        </h4>
                        <ul className="preset-tweak-list">
                          {g.items.map((i) => (
                            <li key={i.id}>
                              {i.title}
                              {i.status === "applied" && <span className="chip">Applied</span>}
                              {(i.status === "notApplicable" || i.status === null) && <span className="chip">Not available</span>}
                            </li>
                          ))}
                        </ul>
                      </div>
                    ))
                  )}
                </div>
              )}
              {st?.phase === "planning" && <p className="muted-inline">Preparing&hellip;</p>}
              {st?.phase === "confirm" && (
                <AlertDialog labelledBy={`preset-confirm-${p.id}`} onCancel={cancelConfirm} className="notice confirm">
                  <p id={`preset-confirm-${p.id}`}>
                    <strong>Apply the {p.name} preset?</strong>
                  </p>
                  <p>
                    This applies {changeCount} change{changeCount === 1 ? "" : "s"} to Windows right away. Most can be undone from All
                    tweaks.
                  </p>
                  {st.plan?.restorePointAvailable && (
                    <>
                      <label className="check">
                        <input type="checkbox" checked={restorePoint} onChange={(e) => setRestorePoint(e.currentTarget.checked)} />
                        Create a restore point first
                      </label>
                      <p className="muted-inline">Takes up to a minute. Windows makes at most one restore point every 24 hours.</p>
                    </>
                  )}
                  <div className="actions">
                    <button type="button" className="button primary" onClick={() => void applyProfile()}>
                      Apply
                    </button>
                    <button type="button" className="button" onClick={cancelConfirm}>
                      Cancel
                    </button>
                  </div>
                </AlertDialog>
              )}
              {st?.phase === "applying" && (
                <div role="status" aria-live="polite" className="notice preset-progress">
                  {st.progress?.stage === "item" ? (
                    <div
                      className="preset-progress-bar"
                      role="progressbar"
                      aria-label={`Applying ${p.name}`}
                      aria-valuemin={0}
                      aria-valuemax={st.progress.total}
                      aria-valuenow={st.progress.index}
                    >
                      <span
                        style={{
                          width: `${st.progress.total > 0 ? Math.round((st.progress.index / st.progress.total) * 100) : 0}%`,
                        }}
                      />
                    </div>
                  ) : (
                    <div className="preset-progress-bar indeterminate">
                      <span />
                    </div>
                  )}
                  <p>
                    {st.progress === null
                      ? "Starting…"
                      : st.progress.stage === "restorePoint"
                        ? "Creating a restore point… this can take up to a minute."
                        : `Applying ${st.progress.index + 1} of ${st.progress.total}: ${st.titles[st.progress.id] ?? st.progress.id}`}
                  </p>
                  <p className="muted-inline">Optional Windows features can take several minutes. Keep Optimizer open.</p>
                </div>
              )}
              {st?.nothing && (
                <p role="status" className="muted-inline">
                  Everything in this preset is already applied or not available on this PC.
                </p>
              )}
              {st?.error && (
                <p role="alert" className="notice error">
                  {st.error}
                </p>
              )}
              {st?.result && (
                <div
                  ref={resultRef}
                  tabIndex={-1}
                  role="status"
                  className={failedItems.length === 0 && (st.result.restorePoint?.ok ?? true) ? "notice success" : "notice"}
                >
                  <p className="preset-done">
                    <strong>
                      {failedItems.length === 0 && (st.result.restorePoint?.ok ?? true)
                        ? `✓ ${p.name} applied — done.`
                        : `${p.name} finished with ${failedItems.length + (st.result.restorePoint?.ok === false ? 1 : 0)} problem${
                            failedItems.length + (st.result.restorePoint?.ok === false ? 1 : 0) === 1 ? "" : "s"
                          }.`}
                    </strong>
                  </p>
                  <p>
                    Applied {st.result.items.filter((i) => i.ok && !i.skipped).length} of {st.result.items.length} tweaks.
                    {totalSkipped > 0 && ` ${totalSkipped} skipped (already applied or not available).`}
                  </p>
                  {st.result.restorePoint && (
                    <p className={st.result.restorePoint.ok ? "muted-inline" : "notice error"}>{st.result.restorePoint.message}</p>
                  )}
                  {failedItems.length > 0 && (
                    <div className="notice error">
                      <ul>
                        {failedItems.map((i) => (
                          <li key={i.id}>
                            {st.titles[i.id] ?? i.id}: {i.message}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                  {explorerOutcome(st.result) === "restarted" && <p>File Explorer was restarted.</p>}
                  {explorerOutcome(st.result) === "needed" && (
                    <>
                      {st.result.explorerRestartError && (
                        <p className="result bad">Couldn&rsquo;t restart File Explorer automatically: {st.result.explorerRestartError}</p>
                      )}
                      <ExplorerRestart />
                    </>
                  )}
                  {restartText(st.result.restart).map((t) => (
                    <p key={t}>{t}</p>
                  ))}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </>
  );
}
