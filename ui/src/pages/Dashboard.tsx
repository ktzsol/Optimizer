import { useCallback, useEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import {
  commands,
  type CpuTopology,
  type DramTimings,
  type JournalEntry,
  type SystemLoad,
  type SystemSpecs,
  type TweakList,
} from "../bindings";
import { Button, Card, Chip, Notice, PageHeader, Section } from "../components/ui";
import { describeError } from "../lib/errors";
import { formatStart } from "../lib/format";
import { useLatestRequest } from "../lib/useLatestRequest";
import { usePoll } from "../lib/usePoll";
import { historyStatusLabel, historyKindLabel } from "../lib/tweakText";
import { interruptKindLabel, journalTargetName } from "../lib/interruptsText";
import { OVERVIEW_LABEL } from "../lib/pages";
import {
  HEATMAP_COLUMNS,
  formatGhz,
  formatMhz,
  gdmCmdText,
  heatFill,
  heatGridColumns,
  heatText,
  latestThreads,
  threadGroups,
  heatmapHeight,
  formatTempC,
  formatWatts,
  formatUsedOf,
  mergeActivity,
  percentOf,
  ramTimingsDetails,
  timingsText,
  usageText,
  type ActivityItem,
} from "../lib/dashboardModel";

type Props = {
  active: boolean;
};

/** Each data source keeps its last good data while a reload runs or fails. */
type Source<T> = { data: T | null; error: string | null; loading: boolean };

function emptySource<T>(): Source<T> {
  return { data: null, error: null, loading: false };
}

/** A one-shot source: `reload` keeps stale data, drops replies from older reloads and after unmount. */
function useSource<T>(fetcher: () => Promise<T>): [Source<T>, () => void] {
  const [state, setState] = useState<Source<T>>(emptySource);
  const begin = useLatestRequest();
  const fetchRef = useRef(fetcher);
  fetchRef.current = fetcher;
  const reload = useCallback(() => {
    const current = begin();
    setState((s) => ({ ...s, loading: true }));
    fetchRef.current().then(
      (data) => {
        if (current()) setState({ data, error: null, loading: false });
      },
      (e: unknown) => {
        if (current()) setState((s) => ({ ...s, error: describeError(e), loading: false }));
      },
    );
  }, [begin]);
  return [state, reload];
}

function applySettled<T>(set: Dispatch<SetStateAction<Source<T>>>, r: PromiseSettledResult<T>): void {
  if (r.status === "fulfilled") set({ data: r.value, error: null, loading: false });
  else set((s) => ({ ...s, error: describeError(r.reason), loading: false }));
}

/** Big usage number (plus temperature when given) with labels, and one or two vertical lists of small detail lines. The first list always renders every line ("—" or "…" while missing); the optional second list may be absent or change length once data arrives. */
function MonStat({
  name,
  usage,
  temp,
  warn,
  details,
  details2,
  children,
}: {
  name: string;
  usage: string;
  temp?: string;
  warn: boolean;
  details: string[];
  details2?: string[];
  children?: ReactNode;
}) {
  return (
    <div className="mon-stat" role="group" aria-label={name}>
      <div className="mon-nums">
        <div className="mon-num">
          <span className={warn ? "mon-num-value warn" : "mon-num-value"}>{usage}</span>
          <span className="mon-num-label">{name} usage</span>
        </div>
        {temp !== undefined && (
          <div className="mon-num">
            <span className="mon-num-value">{temp}</span>
            <span className="mon-num-label">{name} temp</span>
          </div>
        )}
      </div>
      <div className="mon-details">
        {details.map((d, i) => (
          <span key={i} className="mon-detail">
            {d}
          </span>
        ))}
        {children}
      </div>
      {details2 && details2.length > 0 && (
        <div className="mon-details">
          {details2.map((d, i) => (
            <span key={i} className="mon-detail">
              {d}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

/** Per-thread CPU use for the newest sample: one cell per logical processor (labelled with its index), grouped by CCD or P/E cores. */
function ThreadGrid({ threads, topology }: { threads: number[] | null; topology: CpuTopology | null }) {
  const n = threads?.length ?? (navigator.hardwareConcurrency || 0);
  const cols = heatGridColumns(n);
  const dense = n > 32;
  const groups = threadGroups(topology, n);
  return (
    <div
      className={dense ? "heat-groups dense" : "heat-groups"}
      role="img"
      aria-label={
        threads
          ? `CPU use per thread, ${n} threads${groups.length > 1 ? `, ${groups.map((g) => `${g.label} ${g.threads.length}`).join(", ")}` : ""}`
          : "CPU use per thread, waiting for data"
      }
    >
      {groups.map((g) => (
        <div key={g.label || "all"} className="heat-group">
          {g.label && <span className="heat-group-label">{g.label}</span>}
          <div className="heat-grid" style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}>
            {g.threads.map((i) =>
              threads ? (
                <div
                  key={i}
                  className="heat-cell"
                  title={`Thread ${i}: ${Math.round(threads[i])}%`}
                  style={{ background: heatFill(threads[i]), color: heatText(threads[i]) }}
                >
                  {dense ? null : i}
                </div>
              ) : (
                <div key={i} className="heat-cell" title={`Thread ${i}`}>
                  {dense ? null : i}
                </div>
              ),
            )}
          </div>
        </div>
      ))}
    </div>
  );
}

function ThreadHistory({ history }: { history: (number | null)[][] }) {
  const n = history.length > 0 ? history[history.length - 1].length : 0;
  const seconds = HEATMAP_COLUMNS * 2;
  const shown = history.length > HEATMAP_COLUMNS ? history.slice(history.length - HEATMAP_COLUMNS) : history;
  const offset = HEATMAP_COLUMNS - shown.length;
  return (
    <div className="mon-heat">
      {n > 0 && (
        <svg
          className="heatmap"
          role="img"
          aria-label={`CPU use per thread, ${n} threads, last ${seconds} seconds`}
          viewBox={`0 0 ${HEATMAP_COLUMNS} ${n}`}
          preserveAspectRatio="none"
          shapeRendering="crispEdges"
          style={{ height: `${heatmapHeight(n)}px` }}
        >
          {shown.map((sample, i) =>
            sample.length !== n
              ? null
              : sample.map((raw, t) => {
                  const v = raw ?? 0;
                  return (
                    <rect key={`${i}-${t}`} x={offset + i} y={t} width={1} height={1} fill={heatFill(v)}>
                      {i === shown.length - 1 && <title>{`Thread ${t}: ${Math.round(v)}%`}</title>}
                    </rect>
                  );
                }),
          )}
        </svg>
      )}
      <span className="mon-heat-detail">{n === 0 ? "…" : `${n} threads · last ${seconds} s`}</span>
    </div>
  );
}

function ErrorList({ errors }: { errors: (string | null)[] }) {
  return (
    <>
      {errors.map((e, i) =>
        e ? (
          <Notice key={i} tone="error" role="alert">
            {e}
          </Notice>
        ) : null,
      )}
    </>
  );
}

function Loading() {
  return <p className="muted">Loading…</p>;
}

function activityText(a: ActivityItem, tweakTitle: (id: string) => string): string {
  switch (a.area) {
    case "Cleanup":
      return a.kind === "cleanup.recycle_item" ? `Recycled ${a.targetId}` : "Cleanup run";
    case "Startup":
      return a.detail;
    case "Tweaks":
      return a.kind === "tweaks.restore_point" ? historyKindLabel(a.kind) : `${historyKindLabel(a.kind)} ${tweakTitle(a.targetId)}`;
    case "Interrupts":
      return `${interruptKindLabel(a.kind)} ${journalTargetName(a.detail, a.targetId)}`;
  }
}

export default function Dashboard({ active }: Props) {
  const [load, setLoad] = useState<Source<SystemLoad>>(emptySource);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const [timings, setTimings] = useState<DramTimings | null>(null);
  const [timingsFailed, setTimingsFailed] = useState(false);
  const [showHistory, setShowHistory] = useState(false);
  const timingsAsked = useRef(false);
  // Lazy, cached, read-only: once per mount (first time the page is active) and on Refresh. Keeps the previous value while reloading.
  const loadTimings = useCallback(function run(retry: boolean) {
    commands.dramTimings().then(
      (t) => {
        if (!mounted.current) return;
        setTimings(t);
        setTimingsFailed(false);
        if (t.status === "busy" && retry) {
          window.setTimeout(() => {
            if (mounted.current) run(false);
          }, 1000);
        }
      },
      () => {
        if (mounted.current) setTimingsFailed(true);
      },
    );
  }, []);
  useEffect(() => {
    if (!active || timingsAsked.current) return;
    timingsAsked.current = true;
    loadTimings(true);
  }, [active, loadTimings]);

  const [specs, reloadSpecs] = useSource<SystemSpecs>(() => commands.systemSpecs());
  const [topology, reloadTopology] = useSource<CpuTopology>(() => commands.cpuTopology());
  const [tweaks, reloadTweaks] = useSource<TweakList>(() => commands.listTweaks());
  const [cleanups, reloadCleanups] = useSource<JournalEntry[]>(() => commands.recentCleanups());
  const [startup, reloadStartup] = useSource<JournalEntry[]>(() => commands.recentStartupChanges());
  const [tweakLog, reloadTweakLog] = useSource<JournalEntry[]>(() => commands.tweakHistory(10));
  const [interruptLog, reloadInterruptLog] = useSource<JournalEntry[]>(() => commands.interruptHistory(10));

  // Specs and topology don't change while the app runs: once on mount (topology never on Refresh).
  useEffect(() => {
    reloadSpecs();
    reloadTopology();
  }, [reloadSpecs, reloadTopology]);

  // Everything else reloads on mount and silently each time the page is re-opened.
  useEffect(() => {
    if (!active) return;
    reloadTweaks();
    reloadCleanups();
    reloadStartup();
    reloadTweakLog();
    reloadInterruptLog();
  }, [active, reloadTweaks, reloadCleanups, reloadStartup, reloadTweakLog, reloadInterruptLog]);

  // usePoll ticks immediately whenever `enabled` turns true, so re-opening the page refreshes live data at once.
  usePoll(
    async () => {
      const [l] = await Promise.allSettled([commands.systemLoad()]);
      if (!mounted.current) return;
      applySettled(setLoad, l);
    },
    { enabled: active, intervalMs: 2000, pauseWhenHidden: true, immediate: true },
  );

  const busy = [specs, tweaks, cleanups, startup, tweakLog, interruptLog].some((x) => x.loading);

  function refresh() {
    reloadSpecs();
    reloadTweaks();
    reloadCleanups();
    reloadStartup();
    reloadTweakLog();
    reloadInterruptLog();
    loadTimings(true);
  }

  const l = load.data;
  const memPct = l ? percentOf(l.memoryUsedBytes, l.memoryTotalBytes) : null;
  const tweakTitle = (id: string) => tweaks.data?.tweaks.find((t) => t.id === id)?.title ?? id;

  const cleanupRuns = (cleanups.data ?? []).filter((h) => h.kind === "cleanup.run" || h.kind === "cleanup.recycle_item");
  const logsReady = cleanups.data !== null || startup.data !== null || tweakLog.data !== null || interruptLog.data !== null;
  const activity = mergeActivity(cleanupRuns, startup.data ?? [], tweakLog.data ?? [], interruptLog.data ?? [], 5);

  const s = specs.data;
  const memSpecs = s?.memory;
  const speed = memSpecs?.configuredSpeedMts ?? memSpecs?.ratedSpeedMts ?? null;

  const topologySettled = topology.data !== null || topology.error !== null;
  const latest = l === null ? null : latestThreads(l.cpuThreadHistory);
  const monitorBody =
    l === null ? (
      load.error ? null : <Loading />
    ) : (
      <div className="mon">
        <div className="mon-grid">
          <div className="mon-q mon-stat-q">
            <MonStat
              name="CPU"
              usage={usageText(l.cpuPercent)}
              temp={formatTempC(l.cpuTempC)}
              warn={l.cpuPercent !== null && Math.round(l.cpuPercent) >= 90}
              details={[formatGhz(l.cpuMhz), `Power ${formatWatts(l.cpuPowerW)}`, latest ? `${latest.length} threads` : "…"]}
            >
              <div className="mon-extra">
                <Button size="small" aria-expanded={showHistory} aria-controls="mon-history" onClick={() => setShowHistory((v) => !v)}>
                  {showHistory ? "Hide last 60 s" : "Show last 60 s"}
                </Button>
              </div>
            </MonStat>
          </div>
          <div className="mon-q mon-cpu-cells">
            <ThreadGrid threads={topologySettled ? latest : null} topology={topology.data ?? null} />
          </div>
          {l.gpuSupported && (
            <div className="mon-q mon-stat-q mon-row2">
              <MonStat
                name="GPU"
                usage={usageText(l.gpuPercent)}
                temp={formatTempC(l.gpuTempC)}
                warn={l.gpuPercent !== null && Math.round(l.gpuPercent) >= 90}
                details={[
                  formatGhz(l.gpuMhz),
                  `VRAM ${formatUsedOf(l.gpuVramUsedBytes, l.gpuVramTotalBytes)}`,
                  `VRAM clock ${formatMhz(l.gpuMemMhz)}`,
                  `Power ${formatWatts(l.gpuPowerW)}`,
                ]}
              />
            </div>
          )}
          <div className="mon-q mon-stat-q mon-row2">
            <MonStat
              name="RAM"
              usage={usageText(memPct)}
              warn={memPct !== null && Math.round(memPct) >= 90}
              details={[
                formatUsedOf(l.memoryUsedBytes, l.memoryTotalBytes),
                speed ? `${speed} MT/s` : "—",
                timings === null && timingsFailed ? "Timings n/a" : timingsText(timings),
                gdmCmdText(timings, timingsFailed),
              ]}
              details2={ramTimingsDetails(timings, timingsFailed)}
            />
          </div>
        </div>
        <div id="mon-history" className="mon-history" hidden={!showHistory}>
          {showHistory && <ThreadHistory history={l.cpuThreadHistory} />}
        </div>
      </div>
    );

  return (
    <section className="page overview">
      <PageHeader
        title={OVERVIEW_LABEL}
        actions={
          <Button onClick={refresh} disabled={busy}>
            Refresh
          </Button>
        }
      >
        Your PC at a glance.
      </PageHeader>

      <div className="overview-grid">
        <Card className="overview-monitor" title="Monitor" headingLevel={2}>
          <p className="muted card-desc">Live CPU, GPU and memory use.</p>
          <ErrorList errors={[load.error, specs.error]} />
          {monitorBody}
        </Card>
      </div>

      <Section title="Recent changes">
        <ErrorList errors={[tweaks.error, cleanups.error, startup.error, tweakLog.error, interruptLog.error]} />
        {!logsReady ? (
          <Loading />
        ) : activity.length === 0 ? (
          <p className="muted">No changes made with this app yet.</p>
        ) : (
          <ul className="group overview-recent" aria-label="Recent changes">
            {activity.map((a) => (
              <li key={`${a.area}-${a.id}`} className="group-row">
                <Chip tone={a.status === "ok" ? "new" : "changed"}>{historyStatusLabel(a.status)}</Chip>
                <time className="overview-time">{formatStart(a.at)}</time>
                <span className="overview-recent-text">
                  {a.area}: {activityText(a, tweakTitle)}
                </span>
              </li>
            ))}
          </ul>
        )}
      </Section>
    </section>
  );
}
