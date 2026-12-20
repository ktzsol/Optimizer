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
import { count, formatBytes } from "../lib/format";
import { usePoll } from "../lib/usePoll";
import { Button, Card, Checkbox, Chip, Dialog, Notice, PageHeader, ProgressBar, Section } from "../components/ui";

const POLL_MS = 500;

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

  return (
    <section className="page cleanup">
      <PageHeader title="Cleanup">
        Removes only temporary and cache files that programs recreate, from a fixed list of places. Files are
        deleted permanently (they don&rsquo;t go to the Recycle Bin), so you review what will be removed first.
      </PageHeader>
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      <div className="sto-table cln-table">
        <table>
          <colgroup>
            <col className="cln-c-sel" />
            <col className="cln-c-what" />
            <col className="cln-c-files" />
            <col className="cln-c-space" />
          </colgroup>
          <thead>
            <tr>
              <th className="cln-c-sel" aria-label="Select" />
              <th className="cln-c-what">What</th>
              <th className="cln-c-files num">Files</th>
              <th className="cln-c-space num">Space</th>
            </tr>
          </thead>
          <tbody>
            {categories.map((c) => {
              const item = plan?.items.find((i) => i.id === c.id);
              return (
                <tr key={c.id} data-cleanup={c.id} className={c.available ? undefined : "dim"}>
                  <td className="cln-c-sel">
                    <Checkbox
                      label={null}
                      aria-label={`Include ${c.name}`}
                      checked={selected.has(c.id)}
                      disabled={!c.available || running}
                      onChange={() => toggle(c.id)}
                    />
                  </td>
                  <td className="cln-c-what">
                    <strong>{c.name}</strong>
                    {c.needsAdmin && <Chip tone="changed">admin</Chip>}
                    <div className="muted-inline">{c.available ? c.description : c.unavailableReason}</div>
                    {item?.blockedReason && <div className="result bad">{item.blockedReason}</div>}
                    {item?.warning && <div className="result bad">Not everything can be cleaned: {item.warning}</div>}
                    {item && !item.blockedReason && item.youngBytes > 0 && (
                      <div className="muted-inline">
                        {formatBytes(item.youngBytes)} more is too new to remove yet.
                      </div>
                    )}
                  </td>
                  <td className="cln-c-files num">
                    {item && !item.blockedReason ? (c.reportsFiles ? count(item.files) : "—") : ""}
                  </td>
                  <td className="cln-c-space num">{item && !item.blockedReason ? formatBytes(item.bytes) : ""}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      <div className="actions spaced">
        <Button variant="primary" disabled={selected.size === 0 || analyzing || running} onClick={analyze}>
          {analyzing ? "Analyzing…" : plan ? "Analyze again" : "Analyze selected"}
        </Button>
        {plan && runnable.length > 0 && !confirming && !running && (
          <Button onClick={() => setConfirming(true)}>Clean {formatBytes(plan.totalBytes)}&hellip;</Button>
        )}
        {plan && runnable.length === 0 && <span className="muted-inline">Nothing here can be cleaned right now.</span>}
      </div>

      {plan && confirming && (
        <Dialog
          tone="danger"
          title={`Permanently delete about ${formatBytes(plan.totalBytes)} in ${count(plan.totalFiles)} files?`}
          onCancel={() => setConfirming(false)}
          actions={
            <>
              <Button variant="primary" onClick={run}>
                Yes, delete permanently
              </Button>
              <Button onClick={() => setConfirming(false)}>Cancel</Button>
            </>
          }
        >
          <p>
            {runnable.map((i) => nameOf(i.id)).join(", ")}. This can&rsquo;t be undone. Files in use by running
            programs are skipped; close browsers first if you included their caches.
          </p>
        </Dialog>
      )}

      {progress && (
        <Card
          className="cln-progress"
          title={
            running
              ? `Cleaning${progress.current ? `: ${nameOf(progress.current)}` : ""}`
              : `${progress.state === "cancelled" ? "Stopped" : progress.state === "failed" ? "Failed" : "Done"}: ${formatBytes(progress.bytesFreed)} freed in ${count(progress.filesDeleted)} files`
          }
        >
          {running && (
            <>
              <ProgressBar value={null} aria-label="Cleaning" />
              <p className="muted-inline">
                {count(progress.filesDeleted)} files, {formatBytes(progress.bytesFreed)} freed so far
              </p>
              <div className="actions">
                <Button onClick={() => commands.cancelCleanup().catch((e: unknown) => setError(describeError(e)))}>Stop</Button>
              </div>
            </>
          )}
          {progress.error && <Notice tone="error">{progress.error}</Notice>}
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
        </Card>
      )}

      {history.length > 0 && (
        <Section title="Recent cleanups">
          <ul className="group cln-recent" aria-label="Recent cleanups">
            {history
              .filter((h) => h.kind === "cleanup.run" || h.kind === "cleanup.recycle_item")
              .map((h) => (
                <li key={h.id} className="group-row">
                  <Chip tone={h.status === "ok" ? "new" : "changed"}>
                    {h.status === "ok" ? "ok" : h.status === "pending" ? "pending" : "incomplete"}
                  </Chip>
                  <span className="cln-recent-text">
                    {new Date(h.at * 1000).toLocaleString()} &middot;{" "}
                    {h.kind === "cleanup.recycle_item" && <>{h.targetId}: </>}
                    {h.message ?? "in progress"}
                  </span>
                </li>
              ))}
          </ul>
        </Section>
      )}
    </section>
  );
}
