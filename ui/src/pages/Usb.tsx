import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent, type ReactNode, type RefObject } from "react";
import { listen } from "@tauri-apps/api/event";
import { commands, type UsbController, type UsbDeviceDetails, type UsbPowerState, type UsbTopology } from "../bindings";
import AffinityPanel from "../components/AffinityPanel";
import ContextMenu from "../components/ContextMenu";
import { Button, Card, Checkbox, KeyValue, Notice, PageHeader, Segmented, useContextMenu } from "../components/ui";
import { describeError } from "../lib/errors";
import { usePoll } from "../lib/usePoll";
import { useLatestRequest } from "../lib/useLatestRequest";
import {
  attachmentLabel,
  buildTree,
  classTriple,
  endpointLine,
  endpointsSummary,
  findConnector,
  groupEndpoints,
  interfaceClassLabel,
  maxSpeedLabel,
  pollRateLabel,
  powerLabel,
  snapshotKey,
  speedHint,
  speedLabel,
  usbVersionLabel,
  vidPid,
  type ConnectorNode,
  type ControllerNode,
} from "../lib/usbModel";

export const USB_POLL_MS = 2000;
export const USB_POLL_SAFETY_MS = 10000;

const BELOW_TITLE = "This port supports USB 3 but the device is running at USB 2 speed.";

const POWER_TEXT: Record<UsbPowerState, string> = {
  d0: "Active (D0)",
  d1: "Low power (D1)",
  d2: "Low power (D2)",
  d3: "Suspended (D3)",
  unknown: "Unknown",
};

type Selection = { kind: "controller" | "port" | "device"; id: string } | null;
type OnSelect = (s: NonNullable<Selection>) => void;
/** `useContextMenu().bind`: spread onto an item to give it the "Details" menu (right click, ContextMenu key, Shift+F10). */
type MenuBind = (s: NonNullable<Selection>) => {
  onContextMenu: (e: ReactMouseEvent<HTMLElement>) => void;
  onKeyDown: (e: ReactKeyboardEvent<HTMLElement>) => void;
};

function is(sel: Selection, kind: "controller" | "port" | "device", id: string): boolean {
  return sel?.kind === kind && sel.id === id;
}

function stateText(n: ConnectorNode): string {
  if (n.statusText) return n.statusText;
  if (n.state === "empty") return "Empty";
  return n.device ? "In use" : "Connected";
}

function visible(list: ConnectorNode[], showInternal: boolean): ConnectorNode[] {
  return showInternal ? list : list.filter((c) => !c.internal);
}

interface ItemProps {
  node: ConnectorNode;
  selection: Selection;
  showInternal: boolean;
  onSelect: OnSelect;
  bind: MenuBind;
}

function ConnectorItem({ node, selection, showInternal, onSelect, bind }: ItemProps) {
  const children = visible(node.children, showInternal);
  const tileSelected = is(selection, "port", node.id);
  const deviceSelected = is(selection, "device", node.id);
  const empty = node.state === "empty";
  const device = node.device;
  const aria = `${node.label}, ${stateText(node)}${device ? `, ${device.name}` : ""}`;
  return (
    <li className="usb-item">
      <div className="usb-chain">
        <button
          type="button"
          className={`usb-tile ${node.state}${empty ? " compact" : ""}${tileSelected ? " selected" : ""}${node.internal ? " internal" : ""}`}
          aria-pressed={tileSelected}
          aria-label={aria}
          onClick={() => onSelect({ kind: "port", id: node.id })}
          {...bind({ kind: "port", id: node.id })}
        >
          <span className="usb-tile-top">
            <span className="usb-tile-label">{node.label}</span>
            <span className="usb-tag">{maxSpeedLabel(node)}</span>
            {node.typeC && <span className="usb-tag">C</span>}
          </span>
          {(!device || node.statusText) && <span className="usb-tile-status">{stateText(node)}</span>}
        </button>
        {device && (
          <>
            <span className="usb-link" aria-hidden="true">
              <span className={`usb-speed${node.belowCapability ? " below" : ""}`} title={node.belowCapability ? BELOW_TITLE : undefined}>
                {speedLabel(device.speed)}
              </span>
            </span>
            <button
              type="button"
              className={`usb-device${deviceSelected ? " selected" : ""}`}
              aria-pressed={deviceSelected}
              aria-label={`${device.name}, details`}
              onClick={() => onSelect({ kind: "device", id: node.id })}
              {...bind({ kind: "device", id: node.id })}
            >
              <span className="usb-device-name">
                <span className="usb-ellip" title={device.name}>
                  {device.name}
                </span>
                {device.isHub && <span className="usb-tag hub">Hub</span>}
              </span>
              {device.manufacturer && <span className="usb-device-sub">{device.manufacturer}</span>}
            </button>
          </>
        )}
      </div>
      {children.length > 0 && (
        <ul className="usb-branch">
          {children.map((c) => (
            <ConnectorItem key={c.id} node={c} selection={selection} showInternal={showInternal} onSelect={onSelect} bind={bind} />
          ))}
        </ul>
      )}
    </li>
  );
}

function ControllerDiagram({
  node,
  selection,
  showInternal,
  onSelect,
  bind,
}: {
  node: ControllerNode;
  selection: Selection;
  showInternal: boolean;
  onSelect: OnSelect;
  bind: MenuBind;
}) {
  const { controller } = node;
  const connectors = visible(node.connectors, showInternal);
  return (
    <Card className="usb-panel">
      <div className="usb-controller-row">
        <div className="usb-controller">
          <button
            type="button"
            className="usb-controller-name"
            title={controller.name}
            aria-pressed={is(selection, "controller", controller.id)}
            aria-label={`${controller.name}, controller details`}
            onClick={() => onSelect({ kind: "controller", id: controller.id })}
            {...bind({ kind: "controller", id: controller.id })}
          >
            {controller.name}
          </button>
          <span
            className={`usb-attach ${controller.attachment}`}
            title={`${controller.attachmentNote ?? ""}${controller.pciId ? `${controller.attachmentNote ? " · " : ""}PCI ${controller.pciId}` : ""}` || undefined}
          >
            {attachmentLabel(controller.attachment)}
          </span>
          {controller.attachmentNote && <span className="usb-attach-note">{controller.attachmentNote}</span>}
          {controller.attachment === "unknown" && controller.pciId && (
            <span className="usb-attach-note">PCI {controller.pciId}</span>
          )}
          {controller.location && <span className="usb-device-sub">{controller.location}</span>}
          <span className="usb-device-sub">
            {node.inUse} of {node.total} ports in use
          </span>
        </div>
        {controller.error ? (
          <p className="usb-error">{controller.error}</p>
        ) : connectors.length === 0 ? (
          <p className="muted usb-none">No ports reported.</p>
        ) : (
          <ul className="usb-branch root">
            {connectors.map((c) => (
              <ConnectorItem key={c.id} node={c} selection={selection} showInternal={showInternal} onSelect={onSelect} bind={bind} />
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}

function TreeRows({
  nodes,
  depth,
  selection,
  showInternal,
  onSelect,
  bind,
}: {
  nodes: ConnectorNode[];
  depth: number;
  selection: Selection;
  showInternal: boolean;
  onSelect: OnSelect;
  bind: MenuBind;
}) {
  return (
    <ul className="usb-tlist">
      {visible(nodes, showInternal).map((n) => (
        <li key={n.id}>
          <button
            type="button"
            className={`usb-trow ${n.state}${is(selection, n.device ? "device" : "port", n.id) ? " selected" : ""}`}
            style={{ paddingLeft: 8 + depth * 18 }}
            aria-pressed={is(selection, n.device ? "device" : "port", n.id)}
            onClick={() => onSelect({ kind: n.device ? "device" : "port", id: n.id })}
            {...bind({ kind: n.device ? "device" : "port", id: n.id })}
          >
            <span className="usb-trow-text">
              {n.label}: {n.device ? `${n.device.name} — ${speedLabel(n.device.speed)}` : stateText(n).toLowerCase()}
              {n.device && n.statusText ? ` (${n.statusText})` : ""}
            </span>
          </button>
          {n.children.length > 0 && (
            <TreeRows nodes={n.children} depth={depth + 1} selection={selection} showInternal={showInternal} onSelect={onSelect} bind={bind} />
          )}
        </li>
      ))}
    </ul>
  );
}

function Popup({
  title,
  subtitle,
  onClose,
  onBack,
  backRef,
  children,
}: {
  title: string;
  subtitle?: string;
  onClose: () => void;
  onBack?: () => void;
  backRef?: RefObject<HTMLButtonElement | null>;
  children: ReactNode;
}) {
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const onBackRef = useRef(onBack);
  onBackRef.current = onBack;

  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const scroller = document.querySelector<HTMLElement>(".content");
    const prevScroller = scroller ? scroller.style.overflowY : "";
    const prevBody = document.body.style.overflow;
    if (scroller) scroller.style.overflowY = "hidden";
    document.body.style.overflow = "hidden";
    closeRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        (onBackRef.current ?? onCloseRef.current)();
      } else if (e.key === "Tab") {
        const popup = popupRef.current;
        if (!popup) return;
        const items = Array.from(
          popup.querySelectorAll<HTMLElement>(
            'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])',
          ),
        ).filter((el) => el.getClientRects().length > 0);
        if (items.length === 0) {
          e.preventDefault();
          return;
        }
        const first = items[0];
        const last = items[items.length - 1];
        const active = document.activeElement;
        if (!popup.contains(active)) {
          e.preventDefault();
          first.focus();
        } else if (e.shiftKey && active === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && active === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("keydown", onKey);
      if (scroller) scroller.style.overflowY = prevScroller;
      document.body.style.overflow = prevBody;
      if (previous && document.contains(previous)) previous.focus();
    };
  }, []);

  return (
    <div
      className="usb-overlay"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div ref={popupRef} className="usb-popup" role="dialog" aria-modal="true" aria-labelledby="usb-popup-title">
        <div className="usb-popup-head">
          {onBack && (
            <Button ref={backRef} size="small" className="usb-popup-back" aria-label="Back" onClick={onBack}>
              ‹
            </Button>
          )}
          <div className="usb-popup-titles">
            <h2 id="usb-popup-title" className="usb-path">
              {title}
            </h2>
            {subtitle && <p className="usb-popup-sub">{subtitle}</p>}
          </div>
          <Button ref={closeRef} size="small" className="usb-popup-close" aria-label="Close" onClick={onClose}>
            ×
          </Button>
        </div>
        <div className="usb-popup-body">{children}</div>
      </div>
    </div>
  );
}

function Rows({ rows }: { rows: [string, ReactNode][] }) {
  return <KeyValue className="usb-kv" rows={rows.map(([label, value]) => ({ label, value }))} />;
}

function connectionText(controller: UsbController): string {
  const attach = attachmentLabel(controller.attachment);
  return controller.attachmentNote ? `${attach} — ${controller.attachmentNote}` : attach;
}

function ControllerPopup({ node, onClose }: { node: ControllerNode; onClose: () => void }) {
  const { controller } = node;
  const rows: [string, ReactNode][] = [];
  rows.push(["Connection", connectionText(controller)]);
  if (controller.pciId) rows.push(["PCI id", controller.pciId]);
  if (controller.location) rows.push(["Location", controller.location]);
  rows.push(["Ports", `${node.inUse} of ${node.total} in use`]);
  if (controller.error) rows.push(["Error", controller.error]);
  return (
    <Popup title={controller.name} onClose={onClose}>
      <Rows rows={rows} />
      <AffinityPanel controllerId={controller.id} controllerName={controller.name} />
    </Popup>
  );
}

function PortPopup({
  node,
  path,
  controller,
  onClose,
}: {
  node: ConnectorNode;
  path: string[];
  controller: UsbController;
  onClose: () => void;
}) {
  const d = node.device;
  const rows: [string, ReactNode][] = [];
  rows.push(["Status", stateText(node)]);
  const caps = [node.ports.some((p) => p.supportsUsb2) ? "USB 2" : null, node.supportsUsb3 ? "USB 3" : null].filter(Boolean);
  rows.push(["Supports", caps.join(" and ") || "Unknown"]);
  const companions = node.ports.filter((p) => p.companion).map((p) => `port ${p.companion!.port}`);
  if (node.ports.length > 1) rows.push(["Ports", node.ports.map((p) => p.number).join(" and ")]);
  else if (companions.length > 0) rows.push(["Companion", [...new Set(companions)].join(", ")]);
  const flags = [
    node.typeC ? "Type-C" : null,
    node.ports.some((p) => p.debugCapable) ? "Debug capable" : null,
    node.internal ? "Internal / not user-connectable" : null,
  ].filter(Boolean);
  if (flags.length > 0) rows.push(["Flags", flags.join(", ")]);
  if (d) rows.push(["Device", d.name]);
  rows.push(["Controller", `${controller.name} · ${attachmentLabel(controller.attachment)}`]);
  return (
    <Popup title={node.label} subtitle={path.slice(0, -1).join(" › ")} onClose={onClose}>
      <Rows rows={rows} />
    </Popup>
  );
}

function EndpointList({ details }: { details: UsbDeviceDetails }) {
  return (
    <div className="usb-ep-wrap">
      <div className="usb-ep">EP0 · Control · {details.maxPacket0} B</div>
      {groupEndpoints(details.endpoints).map((g) => (
        <section key={g.interface} className="usb-ep-group">
          <h3 className="usb-ep-if">
            Interface {g.interface} · {interfaceClassLabel(g.class, g.subclass, g.protocol)}{" "}
            <span className="usb-ep-class">{classTriple(g.class, g.subclass, g.protocol)}</span>
          </h3>
          <ul className="usb-ep-list">
            {g.endpoints.map((ep) => (
              <li key={ep.address} className={ep.open ? "usb-ep" : "usb-ep usb-ep-idle"}>
                {endpointLine(ep)}
                {!ep.open && <span className="usb-ep-tag">idle</span>}
              </li>
            ))}
          </ul>
        </section>
      ))}
      <p className="muted usb-popup-note">
        Values from the active configuration descriptor. Idle = no open pipe (e.g. an audio stream that isn't playing). Periods are what the
        device declares; low/full-speed interrupt periods are rounded down to a power of two as xHCI schedules them.
      </p>
    </div>
  );
}

function DevicePopup({
  node,
  path,
  controller,
  onClose,
}: {
  node: ConnectorNode;
  path: string[];
  controller: UsbController;
  onClose: () => void;
}) {
  const d = node.device;
  const hubId = node.deviceAt?.hubId ?? null;
  const portNo = node.deviceAt?.port ?? null;
  const vendorId = d?.vendorId ?? 0;
  const productId = d?.productId ?? 0;
  const instanceId = d?.instanceId ?? null;
  const [details, setDetails] = useState<UsbDeviceDetails | null>(null);
  const [status, setStatus] = useState<"loading" | "ready" | "failed">("loading");
  const [view, setView] = useState<"main" | "endpoints">("main");
  const backRef = useRef<HTMLButtonElement | null>(null);
  const endpointsBtnRef = useRef<HTMLButtonElement | null>(null);
  const viewMounted = useRef(false);

  useEffect(() => {
    if (!viewMounted.current) {
      viewMounted.current = true;
      return;
    }
    (view === "endpoints" ? backRef : endpointsBtnRef).current?.focus();
  }, [view]);

  // Keyed on the device identity only, so the 2 s topology poll never re-reads (and wakes) the device.
  useEffect(() => {
    setDetails(null);
    setView("main");
    if (hubId == null || portNo == null) {
      setStatus("failed");
      return;
    }
    setStatus("loading");
    let alive = true;
    commands
      .usbDeviceDetails(hubId, portNo)
      .then((r) => {
        if (!alive) return;
        if (r.vendorId !== vendorId || r.productId !== productId) {
          setStatus("failed");
          return;
        }
        setDetails(r);
        setStatus("ready");
      })
      .catch(() => {
        if (alive) setStatus("failed");
      });
    return () => {
      alive = false;
    };
  }, [hubId, portNo, vendorId, productId, instanceId]);

  if (!d) return null;
  const rows: [string, ReactNode][] = [];
  if (node.state === "problem") {
    const dm = d.problemCode != null ? `Device Manager error code ${d.problemCode}` : null;
    const text = node.statusText?.startsWith("Device error code") ? dm : (node.statusText ?? dm);
    if (text) rows.push(["Problem", text]);
  }
  if (d.manufacturer) rows.push(["Manufacturer", d.manufacturer]);
  if (d.functions.length > 0) rows.push(["Type", d.functions.join(", ")]);

  const hint = details ? speedHint(d, details, node.supportsUsb3) : null;
  const version = hint && details?.usbVersion ? ` · ${usbVersionLabel(details.usbVersion)} device` : "";
  rows.push([
    "Speed",
    <>
      {speedLabel(d.speed)}
      {version}
      {hint && <span className="usb-dd-hint">{hint}</span>}
    </>,
  ]);
  if (status === "loading") rows.push(["Max current", "…"]);
  else {
    const power = details ? powerLabel(details) : null;
    if (power) rows.push(["Max current", power]);
  }
  if (details && details.pollIntervalUs != null && !d.isHub) {
    rows.push([
      "Max polling rate",
      <span title="Fastest rate the device asks Windows to poll its input (HID) endpoints, from its USB descriptors. Its actual report rate can be lower, e.g. a mouse set to 1000 Hz in its own software.">
        {pollRateLabel(details.pollIntervalUs)}
      </span>,
    ]);
  }
  if (details && details.endpoints.length > 0) {
    rows.push([
      "Endpoints",
      <Button variant="plain" size="small" className="usb-linkbtn" ref={endpointsBtnRef} onClick={() => setView("endpoints")}>
        {endpointsSummary(details.endpoints)} ›
      </Button>,
    ]);
  }
  rows.push(["Port", `${node.label} · ${maxSpeedLabel(node)}${node.typeC ? " · Type-C" : ""}${node.internal ? " · internal" : ""}`]);
  rows.push(["Controller", `${controller.name} · ${attachmentLabel(controller.attachment)}`]);
  if (d.powerState) rows.push(["Power state", POWER_TEXT[d.powerState]]);
  if (d.service) rows.push(["Driver", d.service]);
  rows.push(["VID:PID", vidPid(d)]);
  if (view === "endpoints" && details) {
    return (
      <Popup
        title={d.name}
        subtitle={`Endpoints · ${speedLabel(d.speed)}`}
        onClose={onClose}
        onBack={() => setView("main")}
        backRef={backRef}
      >
        <EndpointList details={details} />
      </Popup>
    );
  }
  return (
    <Popup title={d.name} subtitle={path.join(" › ")} onClose={onClose}>
      <Rows rows={rows} />
      {status === "failed" && <p className="muted usb-popup-note">Some details could not be read.</p>}
    </Popup>
  );
}

export default function Usb() {
  const [topo, setTopo] = useState<UsbTopology | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const [showInternal, setShowInternal] = useState(false);
  const [view, setView] = useState<"diagram" | "tree">("diagram");
  const [selection, setSelection] = useState<Selection>(null);
  const menu = useContextMenu<NonNullable<Selection>>();
  const { target: menuTarget, close: closeMenu } = menu;
  const lastKey = useRef<string | null>(null);
  const manualRunning = useRef(false);
  const begin = useLatestRequest();

  const apply = useCallback((t: UsbTopology) => {
    const key = snapshotKey(t);
    if (key === lastKey.current) return;
    lastKey.current = key;
    setTopo(t);
  }, []);

  const load = useCallback(() => {
    const current = begin();
    manualRunning.current = true;
    setLoading(true);
    setError(null);
    setRefreshError(null);
    commands
      .usbTopology()
      .then((t) => {
        if (current()) apply(t);
      })
      .catch((e: unknown) => {
        if (current()) setError(describeError(e));
      })
      .finally(() => {
        if (current()) {
          manualRunning.current = false;
          setLoading(false);
        }
      });
  }, [apply, begin]);

  useEffect(() => {
    load();
  }, [load]);

  const tick = useCallback(async () => {
    if (manualRunning.current) return;
    const current = begin();
    try {
      const t = await commands.usbTopology();
      if (!current()) return;
      setRefreshError(null);
      setError(null);
      apply(t);
    } catch (e) {
      if (!current()) return;
      if (lastKey.current === null) setError(describeError(e));
      else setRefreshError(describeError(e));
    }
  }, [apply, begin]);

  // Plug/unplug events make the 2 s poll unnecessary; it stays as a slow safety net, but only once the
  // backend watcher is confirmed active and our listener is registered.
  const [watcherActive, setWatcherActive] = useState(false);
  const [listening, setListening] = useState(false);
  const tickRef = useRef(tick);
  tickRef.current = tick;

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | null = null;
    commands
      .usbWatchActive()
      .then((a) => {
        if (alive) setWatcherActive(a);
      })
      .catch(() => {});
    listen("usb-changed", () => {
      void tickRef.current();
    })
      .then((fn) => {
        if (alive) {
          unlisten = fn;
          setListening(true);
        } else {
          fn();
        }
      })
      .catch(() => {});
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  usePoll(tick, {
    enabled: true,
    intervalMs: watcherActive && listening ? USB_POLL_SAFETY_MS : USB_POLL_MS,
    pauseWhenHidden: true,
    immediate: false,
  });

  const tree = useMemo(() => (topo ? buildTree(topo) : []), [topo]);
  const selectedController = useMemo(
    () => (selection?.kind === "controller" ? (tree.find((c) => c.controller.id === selection.id) ?? null) : null),
    [tree, selection],
  );
  const selected = useMemo(
    () => (selection && selection.kind !== "controller" ? findConnector(tree, selection.id) : null),
    [tree, selection],
  );
  const gone =
    selection?.kind === "controller"
      ? !selectedController
      : selection?.kind === "device"
        ? !selected?.node.device
        : !!selection && !selected;

  // Clear (rather than keep) a selection whose target vanished, so the popup cannot reopen for
  // whatever gets plugged into that port next.
  useEffect(() => {
    if (selection && topo && gone) setSelection(null);
  }, [selection, topo, gone]);

  const onSelect = useCallback<OnSelect>((sel) => setSelection(sel), []);
  const onClose = useCallback(() => setSelection(null), []);

  const totals = tree.reduce((a, c) => ({ inUse: a.inUse + c.inUse, total: a.total + c.total }), { inUse: 0, total: 0 });

  // The item under an open menu can vanish with the next topology snapshot: close its menu with it.
  const menuName = useMemo(() => {
    if (!menuTarget) return null;
    const sel = menuTarget.value;
    if (sel.kind === "controller") return tree.find((c) => c.controller.id === sel.id)?.controller.name ?? null;
    const found = findConnector(tree, sel.id);
    if (!found) return null;
    return sel.kind === "device" ? (found.node.device?.name ?? null) : found.node.label;
  }, [menuTarget, tree]);
  useEffect(() => {
    if (menuTarget && menuName === null) closeMenu();
  }, [menuTarget, menuName, closeMenu]);

  const intro = topo ? (
    <>
      <p>
        {tree.length} {tree.length === 1 ? "controller" : "controllers"} · {totals.inUse} of {totals.total} ports in use
      </p>
      {tree.some((c) => c.controller.attachment === "cpu" || c.controller.attachment === "chipset") && (
        <p className="usb-legend">CPU direct ports are wired straight to the processor. Chipset ports share the chipset's link to the processor.</p>
      )}
      {tree.length > 0 && <p className="usb-hint">Click a port or device for details. Click a controller name for its settings.</p>}
    </>
  ) : null;

  return (
    <section className="page usb-page">
      <PageHeader
        title="USB"
        actions={
          <>
            <Segmented
              aria-label="View"
              value={view}
              onChange={setView}
              options={[
                { value: "diagram", label: "Diagram" },
                { value: "tree", label: "Tree" },
              ]}
            />
            <Checkbox label="Show internal ports" checked={showInternal} onChange={(e) => setShowInternal(e.target.checked)} />
            <Button disabled={loading} onClick={load}>
              Refresh
            </Button>
          </>
        }
      >
        {intro}
      </PageHeader>
      {error && (
        <Notice tone="error" role="alert">
          <p>{error}</p>
          <Button onClick={load}>Retry</Button>
        </Notice>
      )}
      {refreshError && <Notice tone="error">Couldn't refresh: {refreshError}</Notice>}
      {loading && !topo && <p className="muted">Reading USB devices…</p>}
      {topo?.warnings.map((w) => (
        <Notice key={w}>{w}</Notice>
      ))}
      {topo && tree.length === 0 && <p className="muted">No USB host controllers found.</p>}
      {topo && tree.length > 0 && view === "diagram" && (
        <div className="usb-diagram">
          {tree.map((c) => (
            <ControllerDiagram key={c.controller.id} node={c} selection={selection} showInternal={showInternal} onSelect={onSelect} bind={menu.bind} />
          ))}
        </div>
      )}
      {topo && tree.length > 0 && view === "tree" && (
        <Card className="usb-panel">
          {tree.map((c) => (
            <div key={c.controller.id} className="usb-tctrl-block">
              <button
                type="button"
                className="usb-tctrl"
                title={c.controller.name}
                aria-pressed={is(selection, "controller", c.controller.id)}
                aria-label={`${c.controller.name}, controller details`}
                onClick={() => onSelect({ kind: "controller", id: c.controller.id })}
                {...menu.bind({ kind: "controller", id: c.controller.id })}
              >
                {c.controller.name} · {attachmentLabel(c.controller.attachment)} — {c.inUse} of {c.total} ports in use
              </button>
              {c.controller.error && <p className="usb-error">{c.controller.error}</p>}
              <TreeRows nodes={c.connectors} depth={0} selection={selection} showInternal={showInternal} onSelect={onSelect} bind={menu.bind} />
            </div>
          ))}
        </Card>
      )}
      {selectedController && <ControllerPopup node={selectedController} onClose={onClose} />}
      {selection?.kind === "port" && selected && (
        <PortPopup node={selected.node} path={selected.path} controller={selected.controller} onClose={onClose} />
      )}
      {selection?.kind === "device" && selected?.node.device && (
        <DevicePopup node={selected.node} path={selected.path} controller={selected.controller} onClose={onClose} />
      )}
      {menuTarget && menuName !== null && (
        <ContextMenu
          key={`${menuTarget.value.kind}:${menuTarget.value.id}:${menuTarget.x}:${menuTarget.y}`}
          x={menuTarget.x}
          y={menuTarget.y}
          items={[{ kind: "action", label: "Details", onSelect: () => onSelect(menuTarget.value) }]}
          onClose={closeMenu}
          label={`${menuName} actions`}
        />
      )}
    </section>
  );
}
