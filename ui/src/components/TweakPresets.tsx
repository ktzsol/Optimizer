import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState } from "react";
import { commands, type SetupProfile, type TweakInfo, type TweakPlan, type TweakRunResult } from "../bindings";
import { describeError } from "../lib/errors";
import { TWEAK_PROGRESS_EVENT, type StepProgress, type TweakProgress } from "../lib/tweakProgress";
import { explorerOutcome, presetGroups, restartText } from "../lib/tweakText";
import ContextMenu, { type MenuItem } from "./ContextMenu";
import { ExplorerRestart } from "./ExplorerRestart";
import { Button, Card, Checkbox, Chip, Dialog, Notice, ProgressBar, useContextMenu } from "./ui";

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
  const menu = useContextMenu<string>();
  const { target: menuTarget, close: closeMenu } = menu;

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
      const { plan, skipped } = await commands.planPreset(p.id);
      if (plan === null) {
        setPreset({ profileId: p.id, phase: null, error: null, result: null, skipped: skipped.length, nothing: true, titles: {}, plan: null, progress: null });
        return;
      }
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
      <Notice tone="error" role="alert">
        {loadError}
      </Notice>
    );
  }
  if (profiles === null) return <p className="muted">Loading presets…</p>;

  const menuProfile = menuTarget ? profiles.find((p) => p.id === menuTarget.value) : undefined;

  /** The same three actions the card's buttons offer, with their current labels and disabled rules. */
  function menuItems(p: SetupProfile): MenuItem[] {
    const blocked = (disabled || presetActive || tweaks === null);
    return [
      {
        kind: "action",
        label: preset?.profileId === p.id && preset.phase === "applying" ? "Applying…" : "Apply…",
        disabled: blocked,
        onSelect: () => void planProfile(p),
      },
      { kind: "action", label: "Customize", disabled: blocked, onSelect: () => onCustomize(p) },
      { kind: "action", label: expanded.has(p.id) ? "Hide details" : "Show details", onSelect: () => toggleExpanded(p.id) },
    ];
  }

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
          const bound = menu.bind(p.id);
          const resultOk = st?.result ? failedItems.length === 0 && (st.result.restorePoint?.ok ?? true) : false;
          return (
            <Card
              key={p.id}
              title={p.name}
              className={`preset-card${menuTarget?.value === p.id ? " menu" : ""}`}
              data-preset={p.id}
              role="group"
              aria-label={p.name}
              tabIndex={0}
              onContextMenu={bound.onContextMenu}
              onKeyDown={bound.onKeyDown}
            >
              <p className="muted-inline">{p.description}</p>
              <p className="muted-inline">
                {uniqueIds.length} tweaks{tweaks !== null ? ` · ${appliedCount} already applied` : ""}
              </p>
              <div className="actions">
                <Button size="small" variant="primary" disabled={blocked} onClick={() => void planProfile(p)}>
                  {st?.phase === "applying" ? "Applying…" : "Apply…"}
                </Button>
                <Button size="small" disabled={blocked} onClick={() => onCustomize(p)}>
                  Customize
                </Button>
                <Button size="small" aria-expanded={isOpen} aria-controls={detailsId} onClick={() => toggleExpanded(p.id)}>
                  {isOpen ? "Hide details" : "Show details"}
                </Button>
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
                              {i.status === "applied" && <Chip>Applied</Chip>}
                              {(i.status === "notApplicable" || i.status === null) && <Chip>Not available</Chip>}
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
                <Dialog
                  title={`Apply the ${p.name} preset?`}
                  onCancel={cancelConfirm}
                  actions={
                    <>
                      <Button variant="primary" onClick={() => void applyProfile()}>
                        Apply
                      </Button>
                      <Button onClick={cancelConfirm}>Cancel</Button>
                    </>
                  }
                >
                  <p>
                    This applies {changeCount} change{changeCount === 1 ? "" : "s"} to Windows right away. Most can be undone from All
                    tweaks.
                  </p>
                  {st.plan?.restorePointAvailable && (
                    <>
                      <Checkbox
                        label="Create a restore point first"
                        checked={restorePoint}
                        onChange={(e) => setRestorePoint(e.currentTarget.checked)}
                      />
                      <p className="muted-inline">Takes up to a minute. Windows makes at most one restore point every 24 hours.</p>
                    </>
                  )}
                </Dialog>
              )}
              {st?.phase === "applying" && (
                <Notice tone="info" role="status" aria-live="polite" className="preset-progress">
                  <ProgressBar
                    aria-label={`Applying ${p.name}`}
                    value={st.progress?.stage === "item" ? (st.progress.total > 0 ? st.progress.index / st.progress.total : 0) : null}
                  />
                  <p>
                    {st.progress === null
                      ? "Starting…"
                      : st.progress.stage === "restorePoint"
                        ? "Creating a restore point… this can take up to a minute."
                        : `Applying ${st.progress.index + 1} of ${st.progress.total}: ${st.titles[st.progress.id] ?? st.progress.id}`}
                  </p>
                  <p className="muted-inline">Optional Windows features can take several minutes. Keep Optimizer open.</p>
                </Notice>
              )}
              {st?.nothing && (
                <p role="status" className="muted-inline">
                  Everything in this preset is already applied or not available on this PC.
                </p>
              )}
              {st?.error && (
                <Notice tone="error" role="alert">
                  {st.error}
                </Notice>
              )}
              {st?.result && (
                <div ref={resultRef} tabIndex={-1} role="status" className="preset-result">
                  <Notice tone={resultOk ? "success" : "warning"}>
                    <p className="preset-done">
                      <strong>
                        {resultOk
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
                    {st.result.restorePoint &&
                      (st.result.restorePoint.ok ? (
                        <p className="muted-inline">{st.result.restorePoint.message}</p>
                      ) : (
                        <Notice tone="error">{st.result.restorePoint.message}</Notice>
                      ))}
                    {failedItems.length > 0 && (
                      <Notice tone="error">
                        <ul>
                          {failedItems.map((i) => (
                            <li key={i.id}>
                              {st.titles[i.id] ?? i.id}: {i.message}
                            </li>
                          ))}
                        </ul>
                      </Notice>
                    )}
                    {explorerOutcome(st.result) === "restarted" && <p>File Explorer was restarted.</p>}
                    {explorerOutcome(st.result) === "needed" && (
                      <>
                        {st.result.explorerRestartError && (
                          <Notice tone="error">
                            Couldn&rsquo;t restart File Explorer automatically: {st.result.explorerRestartError}
                          </Notice>
                        )}
                        <ExplorerRestart />
                      </>
                    )}
                    {restartText(st.result.restart).map((t) => (
                      <p key={t}>{t}</p>
                    ))}
                  </Notice>
                </div>
              )}
            </Card>
          );
        })}
      </div>
      {menuTarget && menuProfile && (
        <ContextMenu
          key={`${menuTarget.value}:${menuTarget.x}:${menuTarget.y}`}
          x={menuTarget.x}
          y={menuTarget.y}
          items={menuItems(menuProfile)}
          onClose={closeMenu}
          label={`${menuProfile.name} actions`}
        />
      )}
    </>
  );
}
