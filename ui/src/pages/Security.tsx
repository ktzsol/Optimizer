import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  commands,
  type HardwareFix,
  type SecurityGuideEntry,
  type SecurityStatus,
  type TweakAction,
  type TweakInfo,
  type TweakPlan,
} from "../bindings";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { TradeoffHint } from "../components/TradeoffHint";
import { Button, Card, Dialog, KeyValue, Notice, PageHeader, Switch, Toolbar, useContextMenu } from "../components/ui";
import { cx } from "../components/ui/Button";
import { describeError } from "../lib/errors";
import { isExpired } from "../lib/planErrors";
import { hasSwitch, switchTweakId, switchView } from "../lib/securitySwitch";

/** A planned switch change waiting for the user's confirmation. */
type Pending = { entry: SecurityGuideEntry; action: TweakAction; plan: TweakPlan };

const svgProps = {
  width: 14,
  height: 14,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 2,
  strokeLinecap: "round",
  strokeLinejoin: "round",
  "aria-hidden": true,
} as const;

function PerfIcon({ id, perf }: { id: string; perf: { estimate: string; why: string } }) {
  return (
    <span className="sec-ico sec-perf">
      <svg {...svgProps}>
        <path d="M3 17a9 9 0 0 1 18 0" />
        <line x1="12" y1="17" x2="17" y2="10" />
      </svg>
      <span role="tooltip" id={`perf-${id}`} className="sec-tip">
        <strong>Performance cost: {perf.estimate}</strong>
        <span>{perf.why}</span>
      </span>
    </span>
  );
}

function HardwareFixIcon({ id, fix }: { id: string; fix: HardwareFix }) {
  return (
    <span className={"sec-ico sec-hw " + fix.level}>
      <svg {...svgProps}>
        <rect x="6" y="6" width="12" height="12" rx="1" />
        <rect x="9.5" y="9.5" width="5" height="5" />
        <path d="M9 3v3M15 3v3M9 18v3M15 18v3M3 9h3M3 15h3M18 9h3M18 15h3" />
      </svg>
      <span role="tooltip" id={`hw-${id}`} className="sec-tip">
        {fix.summary}
      </span>
    </span>
  );
}

function AnticheatIcon({ id }: { id: string }) {
  return (
    <span className="sec-ico sec-ac">
      <svg {...svgProps}>
        <path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z" />
        <path d="M9 12l2 2 4-4" />
      </svg>
      <span role="tooltip" id={`ac-${id}`} className="sec-tip">
        This setting may be required by an anti-cheat.
      </span>
    </span>
  );
}

function describedBy(g: SecurityGuideEntry, st: SecurityStatus | undefined): string {
  const ids: string[] = [];
  if (g.performance) ids.push(`perf-${g.id}`);
  if (st?.hardwareFix) ids.push(`hw-${g.id}`);
  if (g.anticheats.length > 0) ids.push(`ac-${g.id}`);
  return ids.join(" ");
}

export default function Security() {
  const [guide, setGuide] = useState<SecurityGuideEntry[]>([]);
  const [guideError, setGuideError] = useState<string | null>(null);
  const [status, setStatus] = useState<SecurityStatus[] | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [statusLoading, setStatusLoading] = useState(false);
  // The switches' tweaks by id; null when they couldn't be loaded (tiles then show without switches).
  const [switches, setSwitches] = useState<Map<string, TweakInfo> | null>(null);
  const [switchesError, setSwitchesError] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [needsRestart, setNeedsRestart] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const detailRef = useRef<HTMLDivElement>(null);
  const tileMenu = useContextMenu<string>();
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    commands
      .securityGuide()
      .then((g) => {
        if (!cancelled) setGuide(g);
      })
      .catch((e: unknown) => {
        if (!cancelled) setGuideError(describeError(e));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const loadStatus = useCallback(() => {
    setStatusLoading(true);
    return commands
      .securityStatus()
      .then((s) => {
        if (!alive.current) return;
        setStatus(s);
        setStatusError(null);
      })
      .catch((e: unknown) => {
        if (alive.current) setStatusError(describeError(e));
      })
      .finally(() => {
        if (alive.current) setStatusLoading(false);
      });
  }, []);

  const loadSwitches = useCallback(
    () =>
      commands
        .listTweaks()
        .then((l) => {
          if (!alive.current) return;
          setSwitches(new Map(l.tweaks.filter((t) => t.category === "security").map((t) => [t.id, t])));
          setSwitchesError(null);
        })
        .catch((e: unknown) => {
          if (!alive.current) return;
          setSwitches(null);
          setSwitchesError(describeError(e));
        }),
    [],
  );

  // Separate requests, so a slow Windows query never delays the guide or the switches.
  const reload = useCallback(() => Promise.all([loadStatus(), loadSwitches()]), [loadStatus, loadSwitches]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const toggle = (id: string) => setSelected((prev) => (prev === id ? null : id));

  useEffect(() => {
    if (selected !== null) detailRef.current?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  // Nothing is written here: this only asks what the change would do, then waits for confirmation.
  function review(entry: SecurityGuideEntry, tweak: TweakInfo, action: TweakAction) {
    if (busy || pending) return;
    setBusy(true);
    setActionError(null);
    commands
      .planTweaks([{ id: tweak.id, action }])
      .then((plan) => {
        if (alive.current) setPending({ entry, action, plan });
      })
      .catch((e: unknown) => {
        if (alive.current) setActionError(describeError(e));
      })
      .finally(() => {
        if (alive.current) setBusy(false);
      });
  }

  function confirm() {
    if (!pending || busy) return;
    setBusy(true);
    commands
      .applyTweakPlan(pending.plan.planId, false)
      .then((r) => {
        if (!alive.current) return;
        const item = r.items[0];
        if (!item || !item.ok || item.skipped) setActionError(item?.message ?? "The change was not made.");
        if (r.restart.reboot) setNeedsRestart(true);
      })
      .catch((e: unknown) => {
        if (!alive.current) return;
        setActionError(isExpired(e) ? "That confirmation expired. Use the switch again." : describeError(e));
      })
      .finally(() => {
        if (!alive.current) return;
        setPending(null);
        setBusy(false);
        // Also after a failure: part of the change may have been written.
        void reload();
      });
  }

  const planItem = pending?.plan.items[0] ?? null;
  const skipReason = pending ? (planItem ? planItem.skipReason : "Nothing to change.") : null;
  const turningOff = pending?.action === "apply";
  const detail = selected ? (guide.find((x) => x.id === selected) ?? null) : null;
  const detailStatus = selected ? status?.find((x) => x.id === selected) : undefined;

  // What the right-click menu of a tile offers: the same things the tile does (details, and the switch when it has one).
  function tileMenuItems(g: SecurityGuideEntry): MenuItem[] {
    const items: MenuItem[] = [{ kind: "action", label: selected === g.id ? "Hide details" : "Show details", onSelect: () => toggle(g.id) }];
    const tweak = switches?.get(switchTweakId(g.id));
    const st = status?.find((x) => x.id === g.id);
    const sw = tweak ? switchView(tweak, st ? st.state : null, g.whereToFind) : null;
    const switchLoading = hasSwitch(g.id) && !switchesError && (!switches || (!status && !statusError));
    if (!switchLoading && tweak && sw) {
      const disabled = sw.disabled || busy || pending !== null;
      // The dialog's own words. An enabled entry says what confirming will do; a blocked one is named after the switch position.
      const turnsOff = sw.disabled ? sw.checked : sw.action === "apply";
      items.push({ kind: "action", label: turnsOff ? "Turn off" : "Turn on", disabled, onSelect: () => review(g, tweak, sw.action) });
      if (sw.disabled && sw.hint) items.push({ kind: "note", label: sw.hint });
    }
    return items;
  }
  const menuTile = tileMenu.target ? guide.find((x) => x.id === tileMenu.target?.value) : undefined;

  const detailRows: { label: string; value: ReactNode }[] = [];
  if (detail) {
    if (detail.whereToFind) detailRows.push({ label: "Where", value: detail.whereToFind });
    if (detail.ifOffGain) detailRows.push({ label: "If off, you gain", value: detail.ifOffGain });
    if (detail.ifOffCost) detailRows.push({ label: "If off, you give up", value: detail.ifOffCost });
    if (detail.performance) {
      detailRows.push({
        label: "Performance cost",
        value: (
          <>
            <strong>{detail.performance.estimate}</strong>
            <p>{detail.performance.why}</p>
          </>
        ),
      });
    }
    if (detailStatus?.hardwareFix) detailRows.push({ label: "This CPU", value: detailStatus.hardwareFix.summary });
    if (detail.alternative) detailRows.push({ label: "Instead", value: detail.alternative });
    if (detail.anticheats.length > 0) {
      detailRows.push({
        label: "Anti-cheats",
        value: (
          <ul className="sec-ac-list">
            {detail.anticheats.map((a) => (
              <li key={a.name}>
                {a.name}
                <span className={"sec-ac-want " + (a.wantsOn ? "on" : "off")}>{a.wantsOn ? "Wants on" : "Wants off"}</span>
                {a.note && <span className="sec-ac-note">{a.note}</span>}
              </li>
            ))}
          </ul>
        ),
      });
    }
  }

  return (
    <section className="page">
      <PageHeader title="Security">
        The tiles show the current state read from Windows. Tiles with a switch can be turned off and back on here;
        the rest are changed in Windows or in the PC&apos;s firmware. Click a tile to see what it does and what
        turning it off trades. Tiles with the gauge icon cost some performance; point at the icon for why and roughly
        how much.
      </PageHeader>
      {guideError && (
        <Notice tone="error" role="alert">
          {guideError}
        </Notice>
      )}
      {pending && (
        <Dialog
          title={turningOff ? `Turn off ${pending.entry.title}?` : `Turn ${pending.entry.title} back on?`}
          onCancel={() => !busy && setPending(null)}
          actions={
            <>
              <Button disabled={busy} onClick={() => setPending(null)}>
                {skipReason ? "Close" : "Cancel"}
              </Button>
              {!skipReason && (
                <Button disabled={busy} aria-busy={busy} onClick={confirm}>
                  {busy ? "Working..." : turningOff ? "Turn off" : "Turn on"}
                </Button>
              )}
            </>
          }
        >
          {skipReason ? (
            <p>{skipReason}</p>
          ) : (
            <>
              {turningOff && <p>You give up: {pending.entry.ifOffCost}</p>}
              {turningOff && <TradeoffHint hint={planItem?.tradeoff} />}
              {planItem && planItem.ops.length > 0 && (
                <ul className="plain-list">
                  {planItem.ops.map((o, i) => (
                    <li key={`${i}:${o.targetLabel}`} className="mono">
                      {o.targetLabel}: {o.from} &rarr; {o.to}
                    </li>
                  ))}
                </ul>
              )}
              {pending.plan.restart.reboot && <p>Takes effect after you restart the PC.</p>}
              <p className="muted-inline">
                {turningOff
                  ? "The current values are saved first, so you can turn it back on here."
                  : "This puts back the values saved when it was turned off here."}
              </p>
            </>
          )}
        </Dialog>
      )}
      {actionError && (
        <Notice tone="error" role="alert">
          {actionError}
        </Notice>
      )}
      {needsRestart && (
        <Notice tone="info" role="status">
          Restart the PC to finish the change.
        </Notice>
      )}
      <Toolbar className="sec-head">
        <span className="muted-inline">
          {status ? `${status.filter((x) => x.state === "on").length} of ${guide.length} on` : ""}
        </span>
        <Button size="small" onClick={() => void reload()} disabled={statusLoading || busy} aria-busy={statusLoading}>
          Refresh
        </Button>
      </Toolbar>
      {statusError && <p className="muted">Couldn&apos;t read the current state: {statusError}</p>}
      {switchesError && <p className="muted">Couldn&apos;t load the switches: {switchesError}</p>}
      <ul className="sec-tiles" aria-label="Current state of Windows security settings">
        {guide.map((g) => {
          const st = status?.find((x) => x.id === g.id);
          const checking = statusLoading && !status;
          const state = st?.state ?? "unknown";
          const label = checking ? "Checking…" : state === "on" ? "On" : state === "off" ? "Off" : "Unknown";
          const isSelected = selected === g.id;
          const tweak = switches?.get(switchTweakId(g.id));
          const sw = tweak ? switchView(tweak, st ? st.state : null, g.whereToFind) : null;
          // Show the pill disabled until both the tweak list and the first live state are known.
          const switchLoading = hasSwitch(g.id) && !switchesError && (!switches || (!status && !statusError));
          const menu = tileMenu.bind(g.id);
          return (
            <li key={g.id}>
              <Card className={cx("sec-tile", isSelected && "selected", (sw || switchLoading) && "has-switch")} onContextMenu={menu.onContextMenu}>
                <button
                  type="button"
                  className="sec-tile-head"
                  aria-expanded={isSelected}
                  aria-controls="sec-detail"
                  aria-describedby={describedBy(g, st) || undefined}
                  onClick={() => toggle(g.id)}
                  onKeyDown={menu.onKeyDown}
                >
                  <span className={"sec-title " + (checking ? "unknown" : state)}>
                    {g.title}
                    {g.performance && <PerfIcon id={g.id} perf={g.performance} />}
                    {st?.hardwareFix && <HardwareFixIcon id={g.id} fix={st.hardwareFix} />}
                    {g.anticheats.length > 0 && <AnticheatIcon id={g.id} />}
                  </span>
                  <span className="sr-only">{label}</span>
                  {st?.detail && <span className="muted sec-detail">{st.detail}</span>}
                </button>
                {switchLoading && <Switch checked={false} loading onChange={() => {}} aria-label={`${g.title}: loading`} />}
                {!switchLoading && tweak && sw && (
                  <Switch
                    checked={sw.checked}
                    aria-label={g.title}
                    aria-describedby={sw.hint ? `sec-hint-${g.id}` : undefined}
                    disabled={sw.disabled || busy || pending !== null}
                    onChange={() => review(g, tweak, sw.action)}
                  />
                )}
                {!switchLoading && sw?.hint && (
                  <span id={`sec-hint-${g.id}`} className="sec-hint">
                    {sw.hint}
                  </span>
                )}
              </Card>
            </li>
          );
        })}
      </ul>
      {tileMenu.target && menuTile && (
        <ContextMenu
          key={`${menuTile.id}:${tileMenu.target.x}:${tileMenu.target.y}`}
          x={tileMenu.target.x}
          y={tileMenu.target.y}
          items={tileMenuItems(menuTile)}
          onClose={tileMenu.close}
          label={`${menuTile.title} actions`}
        />
      )}
      {detail && (
        <div id="sec-detail" ref={detailRef} role="region" aria-labelledby="sec-detail-title">
          <Card className="sec-detail-panel" title={<span id="sec-detail-title">{detail.title}</span>}>
            <p className="sec-lead">{detail.whatItDoes}</p>
            <KeyValue rows={detailRows} />
          </Card>
        </div>
      )}
    </section>
  );
}
