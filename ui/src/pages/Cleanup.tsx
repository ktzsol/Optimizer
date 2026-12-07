import { useCallback, useEffect, useState } from "react";
import {
  commands,
  type CleanupCategoryInfo,
  type CleanupCategoryResult,
  type CleanupPlan,
  type CleanupProgress,
  type JournalEntry,
} from "../bindings";
import { describeError } from "../lib/errors";
import { formatBytes } from "../lib/format";
import { usePoll } from "../lib/usePoll";
import { AlertDialog } from "../components/AlertDialog";

const POLL_MS = 500;

function count(n: number): string {
  return n.toLocaleString();
}

function skippedNote(r: CleanupCategoryResult): string {
  const parts: string[] = [];
  if (r.skippedInUse > 0) parts.push(`${count(r.skippedInUse)} in use by other programs`);
  if (r.skippedYoung > 0) parts.push(`${count(r.skippedYoung)} too new`);
  if (r.skippedSpecial > 0) parts.push(`${count(r.skippedSpecial)} special files left alone`);
  if (r.skippedDenied > 0) parts.push(`${count(r.skippedDenied)} not allowed`);
  if (r.skippedOther > 0) parts.push(`${count(r.skippedOther)} other`);
  return parts.length > 0 ? `Skipped: ${parts.join(", ")}.` : "";
}

export default function Cleanup() {
  const [categories, setCategories] = useState<CleanupCategoryInfo[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [plan, setPlan] = useState<CleanupPlan | null>(null);
  const [analyzing, setAnalyzing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [progress, setProgress] = useState<CleanupProgress | null>(null);
  const [history, setHistory] = useState<JournalEntry[]>([]);
  const [error, setError] = useState<string | null>(null);

  const loadHistory = useCallback(() => {
    commands
      .recentCleanups()
      .then(setHistory)
      .catch((e: unknown) => setError(describeError(e)));
  }, []);

  useEffect(() => {
    commands
      .listCleanupCategories()
      .then(setCategories)
      .catch((e: unknown) => setError(describeError(e)));
    // Pick up a run that started before this page was (re)opened.
    commands
      .cleanupStatus()
      .then((p) => p.state !== "idle" && setProgress(p))
      .catch((e: unknown) => setError(describeError(e)));
    loadHistory();
  }, [loadHistory]);

  const running = progress?.state === "running";

  usePoll(
    async () => {
      try {
        const p = await commands.cleanupStatus();
        setProgress(p);
        if (p.state !== "running") {
          loadHistory();
          // Sizes changed; offer a fresh analysis next time instead of a stale plan.
          setPlan(null);
        }
      } catch (e: unknown) {
        const message = describeError(e);
        setError(message);
        setProgress((p) => (p ? { ...p, state: "failed", error: message } : p));
        throw e;
      }
    },
    { enabled: running, intervalMs: POLL_MS },
  );

  function toggle(id: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
    // The plan shows what the user agreed to; a different selection needs a new one.
    setPlan(null);
    setConfirming(false);
  }

  function analyze() {
    setAnalyzing(true);
    setError(null);
    setConfirming(false);
    setProgress(null);
    commands
      .analyzeCleanup([...selected])
      .then(setPlan)
      .catch((e: unknown) => setError(describeError(e)))
      .finally(() => setAnalyzing(false));
  }

  function run() {
    if (!plan) return;
    setConfirming(false);
    setError(null);
    commands
      .runCleanup(plan.planId)
      .then(() =>
        setProgress({
          state: "running",
          planId: plan.planId,
          current: null,
          filesDeleted: 0,
          bytesFreed: 0,
          results: [],
          error: null,
        }),
      )
      .catch((e: unknown) => {
        setError(describeError(e));
        setPlan(null);
      });
  }

  const nameOf = (id: string) => categories.find((c) => c.id === id)?.name ?? id;
  const reportsFiles = (id: string) => categories.find((c) => c.id === id)?.reportsFiles ?? true;
  const runnable = plan?.items.filter((i) => i.blockedReason === null) ?? [];
  const finished = progress && progress.state !== "running";

  return (
    <section>
      <h1>Cleanup</h1>
      <p className="muted">
        Removes only temporary and cache files that programs recreate, from a fixed list of places. Files are
        deleted permanently (they don&rsquo;t go to the Recycle Bin), so you review what will be removed first.
      </p>
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
      )}

      <div className="table-wrap">
        <table>
          <thead>
            <tr>
              <th aria-label="Select" />
              <th>What</th>
              <th className="num">Files</th>
              <th className="num">Space</th>
            </tr>
          </thead>
          <tbody>
            {categories.map((c) => {
              const item = plan?.items.find((i) => i.id === c.id);
              return (
                <tr key={c.id} className={c.available ? "" : "dim"}>
                  <td>
                    <input
                      type="checkbox"
                      aria-label={`Include ${c.name}`}
                      checked={selected.has(c.id)}
                      disabled={!c.available || running}
                      onChange={() => toggle(c.id)}
                    />
                  </td>
                  <td className="wrap">
                    <strong>{c.name}</strong>
                    {c.needsAdmin && <span className="chip changed">admin</span>}
                    <div className="muted-inline">{c.available ? c.description : c.unavailableReason}</div>
                    {item?.blockedReason && <div className="result bad">{item.blockedReason}</div>}
                    {item?.warning && <div className="result bad">Not everything can be cleaned: {item.warning}</div>}
                    {item && !item.blockedReason && item.youngBytes > 0 && (
                      <div className="muted-inline">
                        {formatBytes(item.youngBytes)} more is too new to remove yet.
                      </div>
                    )}
                  </td>
                  <td className="num">
                    {item && !item.blockedReason ? (c.reportsFiles ? count(item.files) : "—") : ""}
                  </td>
                  <td className="num">{item && !item.blockedReason ? formatBytes(item.bytes) : ""}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      <div className="actions spaced">
        <button
          type="button"
          className="button primary"
          disabled={selected.size === 0 || analyzing || running}
          onClick={analyze}
        >
          {analyzing ? "Analyzing…" : plan ? "Analyze again" : "Analyze selected"}
        </button>
        {plan && runnable.length > 0 && !confirming && !running && (
          <button type="button" className="button" onClick={() => setConfirming(true)}>
            Clean {formatBytes(plan.totalBytes)}&hellip;
          </button>
        )}
        {plan && runnable.length === 0 && <span className="muted-inline">Nothing here can be cleaned right now.</span>}
      </div>

      {plan && confirming && (
        <AlertDialog labelledBy="cleanup-confirm-title" onCancel={() => setConfirming(false)} className="notice confirm">
          <p>
            <strong id="cleanup-confirm-title">
              Permanently delete about {formatBytes(plan.totalBytes)} in {count(plan.totalFiles)} files?
            </strong>
          </p>
          <p>
            {runnable.map((i) => nameOf(i.id)).join(", ")}. This can&rsquo;t be undone. Files in use by running
            programs are skipped; close browsers first if you included their caches.
          </p>
          <div className="actions">
            <button type="button" className="button primary" onClick={run}>
              Yes, delete permanently
            </button>
            <button type="button" className="button" onClick={() => setConfirming(false)}>
              Cancel
            </button>
          </div>
        </AlertDialog>
      )}

      {progress && (
        <div className="changes">
          {running ? (
            <>
              <h2>Cleaning{progress.current ? `: ${nameOf(progress.current)}` : ""}</h2>
              <p className="muted-inline">
                {count(progress.filesDeleted)} files, {formatBytes(progress.bytesFreed)} freed so far
              </p>
              <div className="actions">
                <button type="button" className="button" onClick={() => commands.cancelCleanup().catch((e: unknown) => setError(describeError(e)))}>
                  Stop
                </button>
              </div>
            </>
          ) : (
            finished && (
              <h2>
                {progress.state === "cancelled" ? "Stopped" : progress.state === "failed" ? "Failed" : "Done"}:{" "}
                {formatBytes(progress.bytesFreed)} freed in {count(progress.filesDeleted)} files
              </h2>
            )
          )}
          {progress.error && <p className="notice error">{progress.error}</p>}
          <ul className="journal">
            {progress.results.map((r) => (
              <li key={r.id}>
                <strong>{nameOf(r.id)}</strong>: {formatBytes(r.bytesFreed)} freed
                {` (${reportsFiles(r.id) ? count(r.filesDeleted) : "—"} files)`}.{" "}
                <span className="muted-inline">{skippedNote(r)}</span>
                {r.stopped && <div className="result bad">Stopped: {r.stopped}</div>}
              </li>
            ))}
          </ul>
        </div>
      )}

      {history.length > 0 && (
        <div className="changes">
          <h2>Recent cleanups</h2>
          <ul className="journal">
            {history
              .filter((h) => h.kind === "cleanup.run" || h.kind === "cleanup.recycle_item")
              .map((h) => (
                <li key={h.id}>
                  <span className={`chip ${h.status === "ok" ? "new" : "changed"}`}>
                    {h.status === "ok" ? "ok" : h.status === "pending" ? "pending" : "incomplete"}
                  </span>{" "}
                  {new Date(h.at * 1000).toLocaleString()} &middot;{" "}
                  {h.kind === "cleanup.recycle_item" && <>{h.targetId}: </>}
                  {h.message ?? "in progress"}
                </li>
              ))}
          </ul>
        </div>
      )}
    </section>
  );
}
