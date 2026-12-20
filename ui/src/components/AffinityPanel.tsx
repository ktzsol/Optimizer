import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  commands,
  type CpuTopology,
  type InterruptInventory,
  type InterruptPlan,
  type InterruptRunResult,
  type PciDevice,
} from "../bindings";
import { TradeoffHint } from "./TradeoffHint";
import { Button, Checkbox, Dialog, Notice } from "./ui";
import {
  coreKind,
  currentAffinity,
  describeMask,
  findDevice,
  groupTitle,
  hasAll,
  maskToCpus,
  toggleCpus,
} from "../lib/affinity";
import { describeError } from "../lib/errors";
import { valueLabel } from "../lib/interruptsText";
import { useLatestRequest } from "../lib/useLatestRequest";

interface Loaded {
  topology: CpuTopology;
  inventory: InterruptInventory;
}

function hex(mask: number): string {
  return `0x${BigInt(mask).toString(16)}`;
}

function sameAsCurrent(selection: number | null, current: ReturnType<typeof currentAffinity>): boolean {
  if (selection === null) return current.kind === "default";
  return current.kind === "mask" && current.mask === selection;
}

/** The group's select-all box. The shared Checkbox has no ref prop: the indeterminate state is set on its input through a wrapper. */
function GroupCheckbox({
  label,
  checked,
  indeterminate,
  disabled,
  onChange,
}: {
  label: ReactNode;
  checked: boolean;
  indeterminate: boolean;
  disabled: boolean;
  onChange: () => void;
}) {
  const wrap = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const input = wrap.current?.querySelector("input");
    if (input) input.indeterminate = indeterminate;
  });
  return (
    <span ref={wrap} className="aff-group-head-wrap">
      <Checkbox className="aff-group-head" label={label} checked={checked} disabled={disabled} onChange={onChange} />
    </span>
  );
}

export default function AffinityPanel({ controllerId, controllerName }: { controllerId: string; controllerName: string }) {
  const [opened, setOpened] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [data, setData] = useState<Loaded | null>(null);
  const [selection, setSelection] = useState<number | null>(null);
  const [plan, setPlan] = useState<InterruptPlan | null>(null);
  const [planIsUndo, setPlanIsUndo] = useState(false);
  const [planning, setPlanning] = useState(false);
  const [applying, setApplying] = useState(false);
  const [restorePoint, setRestorePoint] = useState(true);
  const [actionError, setActionError] = useState<string | null>(null);
  const [result, setResult] = useState<InterruptRunResult | null>(null);
  const beginLoad = useLatestRequest();
  const beginAction = useLatestRequest();

  const load = useCallback(
    (resetSelection: boolean) => {
      const current = beginLoad();
      setLoading(true);
      setError(null);
      Promise.all([commands.cpuTopology(), commands.listInterruptDevices()])
        .then(([topology, inventory]) => {
          if (!current()) return;
          setData({ topology, inventory });
          if (resetSelection) {
            const device = findDevice(inventory.devices, controllerId);
            const cur = device ? currentAffinity(device) : { kind: "default" as const };
            setSelection(cur.kind === "mask" ? cur.mask : null);
          }
        })
        .catch((e: unknown) => {
          if (current()) setError(describeError(e));
        })
        .finally(() => {
          if (current()) setLoading(false);
        });
    },
    [beginLoad, controllerId],
  );

  useEffect(() => {
    if (opened && data === null) load(true);
    // Fetch once, on first open.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened]);

  // A reviewed plan belongs to the selection it was made for; editing the selection discards it.
  useEffect(() => {
    setPlan(null);
    setPlanIsUndo(false);
  }, [selection]);

  const device: PciDevice | undefined = data ? findDevice(data.inventory.devices, controllerId) : undefined;
  const topology = data?.topology;
  const current = device ? currentAffinity(device) : null;

  function review() {
    if (!device) return;
    const mine = beginAction();
    setPlanning(true);
    setActionError(null);
    setResult(null);
    commands
      .planInterruptChanges([{ id: device.id, field: "affinity", value: selection }])
      .then((p) => {
        if (!mine()) return;
        setPlan(p);
        setPlanIsUndo(false);
        setRestorePoint(true);
      })
      .catch((e: unknown) => {
        if (mine()) setActionError(describeError(e));
      })
      .finally(() => {
        if (mine()) setPlanning(false);
      });
  }

  function restoreOriginal() {
    if (!device) return;
    const mine = beginAction();
    setPlanning(true);
    setActionError(null);
    setResult(null);
    commands
      .planUndoInterrupt(device.id, "affinity")
      .then((p) => {
        if (!mine()) return;
        setPlan(p);
        setPlanIsUndo(true);
        setRestorePoint(true);
      })
      .catch((e: unknown) => {
        if (!mine()) return;
        setActionError(describeError(e));
        load(true);
      })
      .finally(() => {
        if (mine()) setPlanning(false);
      });
  }

  function apply() {
    if (!plan) return;
    const wasUndo = planIsUndo;
    const mine = beginAction();
    setApplying(true);
    setActionError(null);
    commands
      .applyInterruptPlan(plan.planId, plan.restorePointAvailable && restorePoint)
      .then((r) => {
        if (!mine()) return;
        setResult(r);
        setPlan(null);
        setPlanIsUndo(false);
        load(wasUndo);
      })
      .catch((e: unknown) => {
        if (mine()) setActionError(describeError(e));
      })
      .finally(() => {
        if (mine()) setApplying(false);
      });
  }

  function cancel() {
    setPlan(null);
    setPlanIsUndo(false);
    setActionError(null);
  }

  function renderBody() {
    if (loading && !data) return <p className="muted">Reading CPU layout…</p>;
    if (error) {
      return (
        <div>
          <Notice tone="error" role="alert">
            {error}
          </Notice>
          <Button size="small" onClick={() => load(true)}>
            Retry
          </Button>
        </div>
      );
    }
    if (!data || !topology) return null;
    if (!device || !current) {
      return <p className="muted">This controller isn't in the interrupt list, so its affinity can't be set here.</p>;
    }
    const currentText =
      current.kind === "default"
        ? "Windows default (any CPU)"
        : current.kind === "mask"
          ? describeMask(topology, current.mask)
          : current.kind === "largeMask"
            ? "A CPU mask this app can't display is set; applying replaces it with the CPUs below"
            : `Another policy is set (DevicePolicy ${current.policy}); applying replaces it with the CPUs below`;
    if (device.storageController) {
      return <p>Current: {currentText}</p>;
    }
    if (!topology.supported) {
      return <p className="muted">Not available on PCs with more than 53 logical processors or several processor groups.</p>;
    }
    const canEdit = data.inventory.elevated;
    const canRestore = canEdit && device.savedOriginals.includes("affinity");
    const mask = selection ?? 0;
    const groups = topology.l3Groups.map((g, i) => ({
      key: `g${i}`,
      title: groupTitle(topology, i),
      mask: g.mask,
      index: i,
    }));
    const outside = topology.cores.filter((c) => !topology.l3Groups.some((g) => hasAll(g.mask, c.mask)));
    const outsideMask = outside.reduce((acc, c) => Number(BigInt(acc) | BigInt(c.mask)), 0);
    if (outside.length > 0) groups.push({ key: "other", title: "Other", mask: outsideMask, index: -1 });

    const unchanged = sameAsCurrent(selection, current);
    const busy = planning || applying;

    return (
      <div>
        <p className="muted">
          Pins this controller's interrupts to the CPUs you pick. Every port on {controllerName} is affected. To keep a
          high-polling mouse next to a game on a dual-CCD chip, pick the CCD the game runs on (usually the 3D V-Cache
          CCD) and plug the mouse into a port on this controller.
        </p>
        <p>Current: {currentText}</p>
        {!canEdit && <p className="muted">Run the app as administrator to change this.</p>}
        {canEdit && (
          <>
            <div className="aff-presets">
              <Button size="small" disabled={busy} onClick={() => setSelection(null)}>
                Windows default
              </Button>
              {topology.l3Groups.length > 1 &&
                topology.l3Groups.map((g, i) => (
                  <Button key={`p${i}`} size="small" disabled={busy} onClick={() => setSelection(g.mask)}>
                    {`CCD ${i + 1}${g.vCache ? " (V-Cache)" : ""}`}
                  </Button>
                ))}
            </div>
            {groups.map((g) => {
              const cores = (g.index >= 0 ? topology.cores.filter((c) => hasAll(g.mask, c.mask)) : outside);
              const all = hasAll(mask, g.mask) && g.mask !== 0;
              const some = !all && maskToCpus(g.mask).some((c) => hasAll(mask, Number(1n << BigInt(c))));
              return (
                <div key={g.key} className="aff-group">
                  <GroupCheckbox
                    label={<span>{g.title}</span>}
                    checked={all}
                    indeterminate={some}
                    disabled={busy}
                    onChange={() => setSelection(toggleCpus(mask, maskToCpus(g.mask)))}
                  />
                  <div className="aff-cores">
                    {cores.map((core) => {
                      const kind = coreKind(topology, core);
                      const n = topology.cores.indexOf(core);
                      return (
                        <div key={String(core.mask)} className="aff-core">
                          <span className="aff-core-label">
                            Core {n}
                            {kind ? ` ${kind}` : ""}
                          </span>
                          {maskToCpus(core.mask).map((cpu) => {
                            const on = hasAll(mask, Number(1n << BigInt(cpu)));
                            return (
                              <button
                                key={cpu}
                                type="button"
                                className="aff-cpu"
                                aria-pressed={on}
                                aria-label={`CPU ${cpu}`}
                                disabled={busy}
                                onClick={() => setSelection(toggleCpus(mask, [cpu]))}
                              >
                                {cpu}
                              </button>
                            );
                          })}
                        </div>
                      );
                    })}
                  </div>
                </div>
              );
            })}
            <p>
              Selected: {selection === null ? "Windows default (any CPU)" : selection === 0 ? "No CPUs" : describeMask(topology, selection)}
              {selection !== null && selection !== 0 && <span className="muted-inline"> ({hex(selection)})</span>}
            </p>
            <div className="actions">
              <Button variant="primary" disabled={busy || unchanged || selection === 0 || plan !== null} onClick={review}>
                {planning ? "Reviewing..." : "Review change"}
              </Button>
              {canRestore && plan === null && (
                <Button disabled={busy} onClick={restoreOriginal}>
                  Restore original
                </Button>
              )}
            </div>
          </>
        )}
        {plan && (
          <Dialog
            title={controllerName}
            onCancel={() => !applying && cancel()}
            actions={
              <>
                <Button variant="primary" disabled={applying || plan.items.every((i) => i.skipReason !== null)} onClick={apply}>
                  {applying ? "Applying..." : "Apply"}
                </Button>
                <Button disabled={applying} onClick={cancel}>
                  Cancel
                </Button>
              </>
            }
          >
            {planIsUndo && <p>Restore the original affinity setting for this controller.</p>}
            <ul className="review-list">
              {plan.items.map((i) => (
                <li key={`${i.id}\n${i.field}`}>
                  {valueLabel(i.field, i.current)} &rarr; {valueLabel(i.field, i.new)}
                  {i.skipReason && <span className="muted-inline"> Skipped: {i.skipReason}</span>}
                  {i.hints.map((h) => (
                    <TradeoffHint key={h.text} hint={h} />
                  ))}
                </li>
              ))}
            </ul>
            {plan.rebootRequired && <p>A restart is required for this change to take effect.</p>}
            {plan.restorePointAvailable && (
              <Checkbox
                label="Create a restore point first (recommended)"
                checked={restorePoint}
                disabled={applying}
                onChange={(e) => setRestorePoint(e.currentTarget.checked)}
              />
            )}
            {applying && restorePoint && plan.restorePointAvailable && (
              <p className="muted-inline">Creating a restore point&hellip; this can take a minute.</p>
            )}
          </Dialog>
        )}
        {actionError && (
          <Notice tone="error" role="alert">
            {actionError}
          </Notice>
        )}
        {result && (
          <Notice tone="info" role="status">
            <ul className="review-list">
              {result.items.map((r) => (
                <li key={`${r.id}\n${r.field}`}>
                  <span className={r.skipped ? "muted-inline" : r.ok ? "result ok" : "result bad"}>{r.message}</span>
                </li>
              ))}
            </ul>
            {result.restorePoint && (
              <p className={result.restorePoint.ok ? "" : "result bad"}>{result.restorePoint.message}</p>
            )}
            {result.items.some((r) => r.ok && !r.skipped) && <p>Restart Windows to apply.</p>}
          </Notice>
        )}
      </div>
    );
  }

  return (
    <details
      className="aff"
      onToggle={(e) => {
        if (e.currentTarget.open) setOpened(true);
      }}
    >
      <summary>Interrupt affinity (whole controller)</summary>
      {opened && renderBody()}
    </details>
  );
}
