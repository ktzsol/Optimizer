import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  commands,
  type DefragStatus,
  type DriveInfo,
  type LargeFile,
  type NodeChildren,
  type RevealTarget,
  type ScanProgress,
  type ScanSummary,
  type TreeNode,
} from "../bindings";
import { canDefrag, defragText } from "../lib/dashboardModel";
import { describeError } from "../lib/errors";
import { count, formatBytes } from "../lib/format";
import { squarify } from "../lib/treemap";
import { useDefrag, type DefragError } from "../lib/useDefrag";
import { usePoll } from "../lib/usePoll";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { Button, Card, Chip, Dialog, Notice, PageHeader, ProgressBar, useContextMenu } from "../components/ui";

const POLL_MS = 500;
const MAP_W = 1000;
const MAP_H = 360;

const KIND_LABEL: Record<TreeNode["kind"], string> = {
  directory: "Folder",
  file: "File",
  filesLump: "Smaller files",
  link: "Link (not followed)",
  cloudFolder: "Cloud folder (not downloaded)",
  unreadable: "Couldn't be read",
};

function percent(part: number, whole: number): string {
  return whole > 0 ? `${((part / whole) * 100).toFixed(part / whole < 0.1 ? 1 : 0)}%` : "-";
}

function when(unixSeconds: number): string {
  return unixSeconds > 0 ? new Date(unixSeconds * 1000).toLocaleDateString() : "-";
}

/** An item the user asked to move to the Recycle Bin, waiting for confirmation (or showing why not). */
interface PendingMove {
  target: RevealTarget;
  name: string;
  size: number;
  /** The folder being viewed, so a recycled current folder can navigate up. */
  isCurrent: boolean;
  busy: boolean;
  error: string | null;
}

const IN_BIN = <Chip tone="changed">In Recycle Bin</Chip>;

/** What one row of the children table or of Largest files offers; the inline buttons and the context menu both read it. */
interface RowActions {
  key: string;
  target: RevealTarget;
  name: string;
  size: number;
  canShow: boolean;
  canMove: boolean;
}

function nodeActions(c: TreeNode): RowActions {
  const shown = !c.removed && c.kind !== "filesLump" && c.kind !== "unreadable";
  return {
    key: nodeKey(c),
    target: { kind: "node", id: c.id },
    name: c.name,
    size: c.size,
    canShow: shown,
    canMove: shown && c.kind !== "link" && c.kind !== "cloudFolder",
  };
}

function fileActions(f: LargeFile, index: number): RowActions {
  return { key: `file:${index}`, target: { kind: "largeFile", index }, name: f.name, size: f.size, canShow: !f.removed, canMove: !f.removed };
}

/** Largest files shows this many entries; the Show / Move targets index into the full list. */
const LARGEST_SHOWN = 15;

function nodeKey(n: TreeNode): string {
  return `${n.kind}:${n.id}`;
}

/** Stable colour per name so a folder keeps its colour while you drill around. */
function fillFor(n: TreeNode | null): string {
  if (n === null) return "hsl(220 8% 45%)";
  if (n.kind === "filesLump" || n.kind === "link" || n.kind === "cloudFolder" || n.kind === "unreadable") return "hsl(220 8% 42%)";
  let hash = 0;
  for (const ch of n.name) hash = (hash * 31 + ch.codePointAt(0)!) >>> 0;
  const hue = hash % 360;
  return n.kind === "file" ? `hsl(${hue} 30% 36%)` : `hsl(${hue} 50% 34%)`;
}

interface Cell {
  node: TreeNode | null; // null = "everything smaller"
  label: string;
}

function Treemap({
  data,
  onOpen,
}: {
  data: NodeChildren;
  onOpen: (n: TreeNode) => void;
}) {
  const cells = useMemo(() => {
    const items = data.children
      .filter((c) => c.size > 0)
      .map((c): { value: number; data: Cell } => ({ value: c.size, data: { node: c, label: c.name } }));
    if (data.hiddenBytes > 0) {
      items.push({
        value: data.hiddenBytes,
        data: { node: null, label: `${count(data.hiddenCount)} smaller items` },
      });
    }
    return squarify(items, { x: 0, y: 0, w: MAP_W, h: MAP_H });
  }, [data]);

  if (cells.length === 0) return <p className="muted pad">Nothing to draw here.</p>;

  return (
    <svg
      className="treemap"
      viewBox={`0 0 ${MAP_W} ${MAP_H}`}
      role="group"
      aria-label={`Size map of ${data.path}`}
    >
      {cells.map((c) => {
        const { node, label } = c.data;
        const openable = node !== null && node.hasChildren;
        const size = node?.size ?? data.hiddenBytes;
        const text = `${label} - ${formatBytes(size)} (${percent(size, data.node.size)})`;
        const maxChars = Math.floor((c.w - 10) / 7);
        const shown = label.length > maxChars ? `${label.slice(0, Math.max(maxChars - 1, 0))}\u2026` : label;
        return (
          <g
            key={node ? nodeKey(node) : "other"}
            className={openable ? "cell openable" : "cell"}
            tabIndex={openable ? 0 : undefined}
            role={openable ? "button" : "img"}
            aria-label={text}
            onClick={() => openable && onOpen(node)}
            onKeyDown={(e) => {
              if (openable && (e.key === "Enter" || e.key === " ")) {
                e.preventDefault();
                onOpen(node);
              }
            }}
          >
            <title>{text}</title>
            <rect x={c.x} y={c.y} width={c.w} height={c.h} fill={fillFor(node)} />
            {c.w > 60 && c.h > 34 && maxChars > 2 && (
              <>
                <text x={c.x + 6} y={c.y + 16} fill="#fff" fontSize="13" pointerEvents="none">
                  {shown}
                </text>
                <text x={c.x + 6} y={c.y + 31} fill="#ffffffcc" fontSize="11" pointerEvents="none">
                  {formatBytes(size)}
                </text>
              </>
            )}
          </g>
        );
      })}
    </svg>
  );
}

function driveName(d: Pick<DriveInfo, "id" | "label">): string {
  return d.label ? `${d.id} ${d.label}` : d.id;
}

/** The Defragment state of the whole page, as one drive card needs it. */
interface DefragView {
  /** The job's status when it belongs to this drive. */
  mine: DefragStatus | null;
  /** Any drive is being defragmented. */
  running: boolean;
  elevated: boolean | null;
  confirming: boolean;
  error: DefragError | null;
  onAsk: () => void;
  onCancelAsk: () => void;
  onStart: () => void;
}

function DriveCard({
  drive,
  busy,
  active,
  progress,
  defrag,
  onScan,
  onCancel,
  onContextMenu,
}: {
  drive: DriveInfo;
  busy: boolean;
  active: boolean;
  progress: ScanProgress | null;
  defrag: DefragView;
  onScan: () => void;
  onCancel: () => void;
  onContextMenu?: (e: MouseEvent<HTMLElement>) => void;
}) {
  const used = drive.total > 0 ? (drive.used / drive.total) * 100 : 0;
  const scanning = active && progress?.state === "running";
  const defraggable = canDefrag(drive);
  return (
    <Card
      className={`drive-card${active ? " active" : ""}`}
      title={
        <>
          <strong>{drive.id}</strong> {drive.label || "Local disk"}
        </>
      }
      status={drive.isSystem ? <Chip tone="new">system</Chip> : undefined}
      data-drive-menu={defraggable ? "" : undefined}
      onContextMenu={defraggable ? onContextMenu : undefined}
    >
      <div className="muted-inline">
        {drive.fs || "?"} &middot; {drive.kind}
      </div>
      <div className="drive-bar">
        <ProgressBar value={used / 100} tone={used > 90 ? "bad" : "default"} role="meter" aria-label={`${used.toFixed(0)}% used`} />
      </div>
      <div className="muted-inline">
        {formatBytes(drive.used)} used of {formatBytes(drive.total)} &middot; {formatBytes(drive.free)} free
      </div>
      <div className="actions">
        {scanning ? (
          <Button onClick={onCancel}>Cancel</Button>
        ) : (
          <Button variant="primary" disabled={!drive.scannable || busy} title={drive.notScannableReason ?? undefined} onClick={onScan}>
            {active && progress?.state === "done" ? "Rescan" : "Scan"}
          </Button>
        )}
        {!drive.scannable && <span className="muted-inline">{drive.notScannableReason}</span>}
      </div>
      {scanning && progress && (
        <div className="muted-inline scan-line">
          {count(progress.files)} files, {formatBytes(progress.bytes)} &middot; {(progress.elapsedMs / 1000).toFixed(0)}s
          <div className="trunc-line" title={progress.currentDir}>
            {progress.currentDir}
          </div>
        </div>
      )}
      {defraggable && (
        <div className="drive-defrag">
          {defrag.confirming ? (
            <>
              <span className="muted-inline">Can take hours and can't be stopped from here.</span>
              <Button size="small" onClick={defrag.onStart}>
                Start
              </Button>
              <Button size="small" onClick={defrag.onCancelAsk}>
                Cancel
              </Button>
            </>
          ) : (
            <Button size="small" disabled={defrag.running || defrag.elevated !== true} onClick={defrag.onAsk}>
              Defragment
            </Button>
          )}
          {defrag.elevated === false && <span className="muted-inline">Needs administrator</span>}
          {defrag.mine && (
            <span className={defrag.mine.state === "failed" ? "result bad" : "muted-inline"} role="status">
              {defragText(defrag.mine)}
            </span>
          )}
          {defrag.mine?.state === "running" && <span className="muted-inline">Runs in the background; Windows' Optimize Drives can stop it.</span>}
          {defrag.error?.driveId === drive.id && (
            <span role="alert" className="result bad">
              {defrag.error.message}
            </span>
          )}
        </div>
      )}
    </Card>
  );
}

export default function Storage({ active }: { active: boolean }) {
  const [drives, setDrives] = useState<DriveInfo[]>([]);
  const [drivesLoading, setDrivesLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [scanId, setScanId] = useState<number | null>(null);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [view, setView] = useState<NodeChildren | null>(null);
  const [summary, setSummary] = useState<ScanSummary | null>(null);
  const [starting, setStarting] = useState(false);
  const [pending, setPending] = useState<PendingMove | null>(null);
  const [movedAny, setMovedAny] = useState(false);
  // Ignores replies from a scan that is no longer the one on screen.
  const currentScan = useRef<number | null>(null);
  // Only the latest drill-down request may update the view.
  const openSeq = useRef(0);

  const loadDrives = useCallback(() => {
    commands
      .listDrives()
      .then((d) => {
        setDrives(d);
        setError(null);
      })
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setDrivesLoading(false));
  }, []);

  useEffect(loadDrives, [loadDrives]);

  // Defragment: the same job, status poll and confirmation the drive cards used to have on Overview.
  const defrag = useDefrag(active, loadDrives);
  const [elevated, setElevated] = useState<boolean | null>(null);
  useEffect(() => {
    commands.ping().then(
      (r) => setElevated(r.isElevated),
      () => setElevated(null),
    );
  }, []);
  // Right-click menu on a drive card (only drives with a Defragment button).
  const driveMenu = useContextMenu<string>();
  const { target: driveMenuTarget, close: closeDriveMenu } = driveMenu;
  const menuDrive = driveMenuTarget ? drives.find((d) => d.id === driveMenuTarget.value && canDefrag(d)) : undefined;
  // The drive can disappear from the list while its menu is open: close the menu with it.
  useEffect(() => {
    if (driveMenuTarget && !drivesLoading && !menuDrive) closeDriveMenu();
  }, [driveMenuTarget, drivesLoading, menuDrive, closeDriveMenu]);

  function driveMenuItems(d: DriveInfo): MenuItem[] {
    const items: MenuItem[] = [
      {
        kind: "action",
        label: "Defragment",
        disabled: defrag.running || elevated !== true || defrag.confirmId === d.id,
        onSelect: () => defrag.ask(d.id),
      },
    ];
    if (elevated === false) items.push({ kind: "note", label: "Needs administrator" });
    return items;
  }

  // Right-click menu on a row of the children table or of Largest files: the same actions the row's buttons offer.
  const rowMenu = useContextMenu<{ key: string }>();
  const { target: rowMenuTarget, close: closeRowMenu } = rowMenu;

  const open = useCallback((id: number, nodeId: number) => {
    setPending(null);
    const seq = ++openSeq.current;
    commands
      .scanChildren(id, nodeId)
      .then((v) => {
        if (currentScan.current === id && openSeq.current === seq) setView(v);
      })
      .catch((e: unknown) => setError(describeError(e)));
  }, []);

  // Poll the running scan; when it finishes load its summary and the top level.
  usePoll(
    async () => {
      if (scanId === null) return;
      const id = scanId;
      try {
        const p = await commands.scanStatus(id);
        if (currentScan.current !== id) return;
        setProgress(p);
        if (p.state === "done") {
          open(id, 0);
          commands
            .scanSummary(id)
            .then((s) => currentScan.current === id && setSummary(s))
            .catch((e: unknown) => setError(describeError(e)));
          loadDrives();
        } else if (p.state === "failed") {
          setError(p.error ?? "The scan failed");
        }
      } catch (e: unknown) {
        const message = describeError(e);
        setError(message);
        // Stop polling and unblock the Scan buttons instead of waiting forever.
        setProgress((p) => (p && p.scanId === id ? { ...p, state: "failed", error: message } : p));
        throw e;
      }
    },
    { enabled: scanId !== null && progress?.state === "running", intervalMs: POLL_MS },
  );

  function startScan(drive: DriveInfo) {
    setStarting(true);
    setError(null);
    commands
      .startScan(drive.id)
      .then((id) => {
        currentScan.current = id;
        setScanId(id);
        setView(null);
        setSummary(null);
        setPending(null);
        setMovedAny(false);
        setProgress({
          scanId: id,
          driveId: drive.id,
          state: "running",
          files: 0,
          dirs: 0,
          bytes: 0,
          currentDir: "",
          skipped: 0,
          elapsedMs: 0,
          error: null,
        });
      })
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setStarting(false));
  }

  function cancel() {
    if (scanId !== null) commands.cancelScan(scanId).catch((e: unknown) => setError(describeError(e)));
  }

  function reveal(target: RevealTarget) {
    if (scanId === null) return;
    commands.revealInExplorer(scanId, target).catch((e: unknown) => setError(describeError(e)));
  }

  function askToMove(target: RevealTarget, name: string, size: number, isCurrent = false) {
    setPending({ target, name, size, isCurrent, busy: false, error: null });
  }

  function confirmMove() {
    if (scanId === null || pending === null || pending.busy || view === null) return;
    const id = scanId;
    const move = pending;
    // Where to go if the folder on screen is the one that was moved.
    const parent = view.breadcrumb.length > 1 ? view.breadcrumb[view.breadcrumb.length - 2].id : 0;
    const here = view.node.id;
    setPending({ ...move, busy: true, error: null });
    commands
      .recycleScanItem(id, move.target)
      .then(() => {
        loadDrives();
        if (currentScan.current !== id) return;
        setPending(null);
        setMovedAny(true);
        open(id, move.isCurrent ? parent : here);
        commands
          .scanSummary(id)
          .then((s) => currentScan.current === id && setSummary(s))
          .catch((e: unknown) => setError(describeError(e)));
      })
      .catch((e: unknown) => {
        // The reason is shown once, inside the confirm notice.
        if (currentScan.current === id) setPending({ ...move, busy: false, error: describeError(e) });
      });
  }

  const running = progress?.state === "running";
  const driveUsed = summary?.driveUsed ?? 0;

  // The row behind the open row menu; the view can change under it (drill-down, a recycled item, a new scan).
  let menuRow: RowActions | undefined;
  if (rowMenuTarget && view && summary) {
    const key = rowMenuTarget.value.key;
    const node = view.children.find((c) => nodeKey(c) === key);
    if (node) menuRow = nodeActions(node);
    else {
      const index = summary.largestFiles.slice(0, LARGEST_SHOWN).findIndex((_, i) => `file:${i}` === key);
      if (index >= 0) menuRow = fileActions(summary.largestFiles[index], index);
    }
  }
  const menuRowItems = menuRow ? rowMenuItems(menuRow) : [];
  useEffect(() => {
    if (rowMenuTarget && menuRowItems.length === 0) closeRowMenu();
  }, [rowMenuTarget, menuRowItems.length, closeRowMenu]);

  function rowMenuItems(r: RowActions): MenuItem[] {
    const items: MenuItem[] = [];
    if (r.canShow) items.push({ kind: "action", label: "Show in Explorer", onSelect: () => reveal(r.target) });
    if (r.canMove) items.push({ kind: "action", label: "Move to Recycle Bin", onSelect: () => askToMove(r.target, r.name, r.size) });
    return items;
  }

  /** Row props: only a row that offers an action is focusable and opens the row menu. */
  function rowProps(r: RowActions, dim: boolean) {
    const dimmed = dim ? " dim" : "";
    if (!r.canShow && !r.canMove) return { className: dimmed.trim() || undefined };
    const open = rowMenuTarget?.value.key === r.key ? " open" : "";
    return { className: `sto-row${open}${dimmed}`, tabIndex: 0, ...rowMenu.bind({ key: r.key }) };
  }

  return (
    <section className="page storage">
      <PageHeader title="Drives">
        Sizes are file sizes as listed by Windows. Nothing is changed unless you choose to move an item to the Recycle Bin;
        cloud-only files are not downloaded.
      </PageHeader>
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      {drivesLoading && <p className="muted">Loading drives&hellip;</p>}
      <div className="drives">
        {drives.map((d) => (
          <DriveCard
            key={d.id}
            drive={d}
            busy={starting || running}
            active={progress?.driveId === d.id}
            progress={progress?.driveId === d.id ? progress : null}
            defrag={{
              mine: defrag.status?.driveId === d.id ? defrag.status : null,
              running: defrag.running,
              elevated,
              confirming: defrag.confirmId === d.id,
              error: defrag.error,
              onAsk: () => defrag.ask(d.id),
              onCancelAsk: defrag.cancel,
              onStart: () => defrag.start(d.id),
            }}
            onScan={() => startScan(d)}
            onCancel={cancel}
            onContextMenu={driveMenu.bind(d.id).onContextMenu}
          />
        ))}
      </div>

      {driveMenuTarget && menuDrive && (
        <ContextMenu
          key={`${menuDrive.id}:${driveMenuTarget.x}:${driveMenuTarget.y}`}
          x={driveMenuTarget.x}
          y={driveMenuTarget.y}
          items={driveMenuItems(menuDrive)}
          onClose={closeDriveMenu}
          label={`${driveName(menuDrive)} actions`}
        />
      )}

      {rowMenuTarget && menuRow && menuRowItems.length > 0 && (
        <ContextMenu
          key={`${rowMenuTarget.value.key}:${rowMenuTarget.x}:${rowMenuTarget.y}`}
          x={rowMenuTarget.x}
          y={rowMenuTarget.y}
          items={menuRowItems}
          onClose={closeRowMenu}
          label={`${menuRow.name} actions`}
        />
      )}

      {progress?.state === "cancelled" && <Notice tone="info">Scan cancelled.</Notice>}

      {view && summary && (
        <div className="sto-results">
          <div className="crumbs" aria-label="Location">
            <span className="crumbs-trail">
              {view.breadcrumb.map((c, i) => (
                <span key={c.id}>
                  {i > 0 && <span className="sep"> &rsaquo; </span>}
                  {i === view.breadcrumb.length - 1 ? (
                    <strong>{c.name}</strong>
                  ) : (
                    <button type="button" className="link-button" onClick={() => open(summary.scanId, c.id)}>
                      {c.name}
                    </button>
                  )}
                </span>
              ))}
              <span className="muted-inline">
                {" "}
                &middot; {formatBytes(view.node.size)} in {count(view.node.files)} files
              </span>
            </span>
            <span className="crumbs-actions">
              <Button size="small" onClick={() => reveal({ kind: "node", id: view.node.id })}>
                Show in Explorer
              </Button>
              {view.node.id !== 0 && !view.node.removed && (
                <Button size="small" onClick={() => askToMove({ kind: "node", id: view.node.id }, view.node.name, view.node.size, true)}>
                  Move to Recycle Bin
                </Button>
              )}
              {view.node.removed && IN_BIN}
            </span>
          </div>

          {pending && (
            <Dialog
              tone="danger"
              title={
                pending.error === null ? (
                  <>
                    Move <strong>{pending.name}</strong> ({formatBytes(pending.size)}) to the Recycle Bin?
                  </>
                ) : (
                  <>
                    Couldn&rsquo;t move <strong>{pending.name}</strong>
                  </>
                )
              }
              onCancel={() => {
                if (!pending.busy) setPending(null);
              }}
              actions={
                <>
                  {pending.error === null && (
                    <Button variant="primary" disabled={pending.busy} onClick={confirmMove}>
                      {pending.busy ? "Moving…" : "Move"}
                    </Button>
                  )}
                  <Button disabled={pending.busy} onClick={() => setPending(null)}>
                    {pending.error === null ? "Cancel" : "Close"}
                  </Button>
                </>
              }
            >
              {pending.error === null ? <p>You can restore it from the Recycle Bin.</p> : <p>{pending.error}</p>}
            </Dialog>
          )}
          {movedAny && <p className="muted-inline">Sizes update after the next scan.</p>}

          <Treemap data={view} onOpen={(n) => open(summary.scanId, n.id)} />

          <div className="sto-table sto-children">
            <table>
              <colgroup>
                <col className="sto-c-name" />
                <col className="sto-c-type" />
                <col className="sto-c-size" />
                <col className="sto-c-share" />
                <col className="sto-c-files" />
                <col className="sto-c-act" />
              </colgroup>
              <thead>
                <tr>
                  <th className="sto-c-name">Name</th>
                  <th className="sto-c-type">Type</th>
                  <th className="sto-c-size num">Size</th>
                  <th className="sto-c-share num">Share</th>
                  <th className="sto-c-files num">Files</th>
                  <th className="sto-c-act" />
                </tr>
              </thead>
              <tbody>
                {view.children.map((c) => {
                  const a = nodeActions(c);
                  return (
                    <tr key={a.key} {...rowProps(a, c.removed)}>
                      <td className="sto-c-name">
                        {c.removed && <>{IN_BIN} </>}
                        {c.hasChildren && !c.removed ? (
                          <button type="button" className="link-button" onClick={() => open(summary.scanId, c.id)}>
                            {c.name}
                          </button>
                        ) : (
                          c.name
                        )}
                      </td>
                      <td className="sto-c-type">{KIND_LABEL[c.kind]}</td>
                      <td className="sto-c-size num">{formatBytes(c.size)}</td>
                      <td className="sto-c-share num">{percent(c.size, view.node.size)}</td>
                      <td className="sto-c-files num">{count(c.files)}</td>
                      <td className="sto-c-act">
                        <div className="row-actions">
                          {a.canShow && (
                            <Button size="small" onClick={() => reveal(a.target)}>
                              Show
                            </Button>
                          )}
                          {a.canMove && (
                            <Button size="small" onClick={() => askToMove(a.target, c.name, c.size)}>
                              Move to Recycle Bin
                            </Button>
                          )}
                        </div>
                      </td>
                    </tr>
                  );
                })}
                {view.hiddenCount > 0 && (
                  <tr>
                    <td className="sto-c-name muted-inline">{count(view.hiddenCount)} smaller items</td>
                    <td className="sto-c-type" />
                    <td className="sto-c-size num">{formatBytes(view.hiddenBytes)}</td>
                    <td className="sto-c-share num">{percent(view.hiddenBytes, view.node.size)}</td>
                    <td className="sto-c-files" />
                    <td className="sto-c-act" />
                  </tr>
                )}
              </tbody>
            </table>
          </div>

          <div className="panels">
            <Card title={`Largest files on ${summary.driveId}`}>
              <div className="sto-table sto-files">
                <table>
                  <colgroup>
                    <col className="sto-c-fname" />
                    <col className="sto-c-fsize" />
                    <col className="sto-c-fdate" />
                  </colgroup>
                  <tbody>
                    {summary.largestFiles.slice(0, LARGEST_SHOWN).map((f, i) => {
                      const a = fileActions(f, i);
                      return (
                        <tr key={`${f.folder}\\${f.name}`} {...rowProps(a, f.removed)}>
                          <td className="sto-c-fname" title={`${f.folder}\\${f.name}`}>
                            {f.removed && <>{IN_BIN} </>}
                            {f.name}
                            <div className="muted-inline path">{f.folder}</div>
                            {!f.removed && (
                              <div className="row-actions">
                                <Button size="small" onClick={() => reveal(a.target)}>
                                  Show
                                </Button>
                                <Button size="small" onClick={() => askToMove(a.target, f.name, f.size)}>
                                  Move to Recycle Bin
                                </Button>
                              </div>
                            )}
                          </td>
                          <td className="sto-c-fsize num">{formatBytes(f.size)}</td>
                          <td className="sto-c-fdate num muted-inline">{when(f.modified)}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </Card>
            <Card title="By file type">
              <div className="sto-table sto-types">
                <table>
                  <tbody>
                    {summary.extensions.map((x) => (
                      <tr key={x.ext}>
                        <td>{x.ext === "" ? "(no extension)" : `.${x.ext}`}</td>
                        <td className="num">{formatBytes(x.bytes)}</td>
                        <td className="num muted-inline">{count(x.files)} files</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </Card>
          </div>

          <div className="notes muted-inline">
            <p>
              Scan found {formatBytes(summary.totalBytes)} in {count(summary.totalFiles)} files and{" "}
              {count(summary.totalDirs)} folders; Windows reports {formatBytes(driveUsed)} used.
              {summary.totalBytes < driveUsed &&
                " The difference is usually system files (page file, hibernation, restore points) and folders that couldn't be read."}
              {summary.totalBytes > driveUsed &&
                " Larger than reported usually means hard links (such as C:\\Windows\\WinSxS) are counted once per link, and compressed or sparse files at their full size."}
            </p>
            {summary.cloudOnlyBytes > 0 && (
              <p>{formatBytes(summary.cloudOnlyBytes)} of cloud-only files are not stored on this drive and are not counted.</p>
            )}
            {summary.skippedCount > 0 && (
              <p>
                {count(summary.skippedCount)} folders couldn&rsquo;t be read
                {summary.skippedPaths.length > 0 && <>, for example: {summary.skippedPaths.slice(0, 5).join(", ")}</>}.
              </p>
            )}
            {summary.truncated && (
              <p>This drive has more folders than the map keeps in detail. Totals are complete, but some folders are shown combined into their parent and the largest-files list may miss files inside them.</p>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
