import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  commands,
  type DefragStatus,
  type DriveInfo,
  type NodeChildren,
  type RevealTarget,
  type ScanProgress,
  type ScanSummary,
  type TreeNode,
} from "../bindings";
import { canDefrag, defragText } from "../lib/dashboardModel";
import { describeError } from "../lib/errors";
import { formatBytes } from "../lib/format";
import { squarify } from "../lib/treemap";
import { useDefrag, type DefragError } from "../lib/useDefrag";
import { usePoll } from "../lib/usePoll";
import { AlertDialog } from "../components/AlertDialog";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { Button, useContextMenu } from "../components/ui";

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

function count(n: number): string {
  return n.toLocaleString();
}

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

const IN_BIN = <span className="chip changed">In Recycle Bin</span>;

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
    <div
      className={`drive-card ${active ? "active" : ""}`}
      data-drive-menu={defraggable ? "" : undefined}
      onContextMenu={defraggable ? onContextMenu : undefined}
    >
      <div className="drive-title">
        <strong>{drive.id}</strong> {drive.label || "Local disk"}
        {drive.isSystem && <span className="chip new">system</span>}
      </div>
      <div className="muted-inline">
        {drive.fs || "?"} &middot; {drive.kind}
      </div>
      <div className="bar" role="img" aria-label={`${used.toFixed(0)}% used`}>
        <div className={`bar-fill ${used > 90 ? "full" : ""}`} style={{ width: `${used}%` }} />
      </div>
      <div className="muted-inline">
        {formatBytes(drive.used)} used of {formatBytes(drive.total)} &middot; {formatBytes(drive.free)} free
      </div>
      <div className="actions">
        {scanning ? (
          <button type="button" className="button" onClick={onCancel}>
            Cancel
          </button>
        ) : (
          <button
            type="button"
            className="button primary"
            disabled={!drive.scannable || busy}
            title={drive.notScannableReason ?? undefined}
            onClick={onScan}
          >
            {active && progress?.state === "done" ? "Rescan" : "Scan"}
          </button>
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
    </div>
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

  return (
    <section>
      <h1>Storage</h1>
      <p className="muted">
        Sizes are file sizes as listed by Windows. Nothing is changed unless you choose to move an item to the Recycle Bin;
        cloud-only files are not downloaded.
      </p>
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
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

      {progress?.state === "cancelled" && <p className="notice info">Scan cancelled.</p>}

      {view && summary && (
        <>
          <div className="crumbs" aria-label="Location">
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
            <button
              type="button"
              className="button small"
              onClick={() => reveal({ kind: "node", id: view.node.id })}
            >
              Show in Explorer
            </button>
            {view.node.id !== 0 && !view.node.removed && (
              <button
                type="button"
                className="button small"
                onClick={() => askToMove({ kind: "node", id: view.node.id }, view.node.name, view.node.size, true)}
              >
                Move to Recycle Bin
              </button>
            )}
            {view.node.removed && <> {IN_BIN}</>}
          </div>

          {pending && (
            <AlertDialog
              labelledBy="recycle-confirm-text"
              onCancel={() => {
                if (!pending.busy) setPending(null);
              }}
              className="notice confirm"
            >
              {pending.error === null ? (
                <p id="recycle-confirm-text">
                  Move <strong>{pending.name}</strong> ({formatBytes(pending.size)}) to the Recycle Bin? You can restore it
                  from the Recycle Bin.
                </p>
              ) : (
                <p id="recycle-confirm-text">
                  Couldn&rsquo;t move <strong>{pending.name}</strong>: {pending.error}
                </p>
              )}
              <div className="actions">
                {pending.error === null && (
                  <button type="button" className="button primary" disabled={pending.busy} onClick={confirmMove}>
                    {pending.busy ? "Moving…" : "Move"}
                  </button>
                )}
                <button type="button" className="button" disabled={pending.busy} onClick={() => setPending(null)}>
                  {pending.error === null ? "Cancel" : "Close"}
                </button>
              </div>
            </AlertDialog>
          )}
          {movedAny && <p className="muted-inline">Sizes update after the next scan.</p>}

          <Treemap data={view} onOpen={(n) => open(summary.scanId, n.id)} />

          <div className="table-wrap spaced">
            <table>
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Type</th>
                  <th className="num">Size</th>
                  <th className="num">Share</th>
                  <th className="num">Files</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {view.children.map((c) => (
                  <tr key={nodeKey(c)} className={c.removed ? "dim" : undefined}>
                    <td className="trunc wide">
                      {c.removed && <>{IN_BIN} </>}
                      {c.hasChildren && !c.removed ? (
                        <button type="button" className="link-button" onClick={() => open(summary.scanId, c.id)}>
                          {c.name}
                        </button>
                      ) : (
                        c.name
                      )}
                    </td>
                    <td className="nw">{KIND_LABEL[c.kind]}</td>
                    <td className="num">{formatBytes(c.size)}</td>
                    <td className="num">{percent(c.size, view.node.size)}</td>
                    <td className="num">{count(c.files)}</td>
                    <td>
                      {c.kind !== "filesLump" && c.kind !== "unreadable" && !c.removed && (
                        <button
                          type="button"
                          className="button small"
                          onClick={() => reveal({ kind: "node", id: c.id })}
                        >
                          Show
                        </button>
                      )}
                      {c.kind !== "filesLump" && c.kind !== "unreadable" && c.kind !== "link" && c.kind !== "cloudFolder" && !c.removed && (
                        <button
                          type="button"
                          className="button small"
                          onClick={() => askToMove({ kind: "node", id: c.id }, c.name, c.size)}
                        >
                          Move to Recycle Bin
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
                {view.hiddenCount > 0 && (
                  <tr>
                    <td colSpan={2} className="muted-inline">
                      {count(view.hiddenCount)} smaller items
                    </td>
                    <td className="num">{formatBytes(view.hiddenBytes)}</td>
                    <td className="num">{percent(view.hiddenBytes, view.node.size)}</td>
                    <td colSpan={2} />
                  </tr>
                )}
              </tbody>
            </table>
          </div>

          <div className="panels">
            <div className="panel">
              <h2>Largest files on {summary.driveId}</h2>
              <table>
                <tbody>
                  {summary.largestFiles.slice(0, 15).map((f, i) => (
                    <tr key={`${f.folder}\\${f.name}`} className={f.removed ? "dim" : undefined}>
                      <td className="trunc wide" title={`${f.folder}\\${f.name}`}>
                        {f.removed && <>{IN_BIN} </>}
                        {f.name}
                        <div className="muted-inline path">{f.folder}</div>
                        {!f.removed && (
                          <div className="row-actions">
                            <button
                              type="button"
                              className="button small"
                              onClick={() => reveal({ kind: "largeFile", index: i })}
                            >
                              Show
                            </button>
                            <button
                              type="button"
                              className="button small"
                              onClick={() => askToMove({ kind: "largeFile", index: i }, f.name, f.size)}
                            >
                              Move to Recycle Bin
                            </button>
                          </div>
                        )}
                      </td>
                      <td className="num">{formatBytes(f.size)}</td>
                      <td className="num muted-inline">{when(f.modified)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <div className="panel">
              <h2>By file type</h2>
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
        </>
      )}
    </section>
  );
}
