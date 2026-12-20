import { useCallback, useEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import {
  commands,
  type CpuTopology,
  type DefragStatus,
  type DramTimings,
  type DriveInfo,
  type JournalEntry,
  type ProcessInfo,
  type SecurityGuideEntry,
  type SecurityStatus,
  type StoreHealth,
  type SystemLoad,
  type SystemSpecs,
  type TweakList,
} from "../bindings";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { Button, Card, Chip, Notice, PageHeader, Pill, ProgressBar, Section, useContextMenu } from "../components/ui";
import { describeError } from "../lib/errors";
import { formatBytes, formatStart } from "../lib/format";
import { useLatestRequest } from "../lib/useLatestRequest";
import { usePoll } from "../lib/usePoll";
import { useNetworkStatus } from "../lib/useNetworkStatus";
import { connectivityStatus, networkTileStats } from "../lib/networkModel";
import { historyStatusLabel, historyKindLabel } from "../lib/tweakText";
import { interruptKindLabel, journalTargetName } from "../lib/interruptsText";
import { OVERVIEW_LABEL, PAGES, type Page } from "../lib/pages";
import {
  HEATMAP_COLUMNS,
  canDefrag,
  defragText,
  formatGhz,
  formatMhz,
  gdmCmdText,
  heatFill,
  heatGridColumns,
  heatText,
  latestThreads,
  threadGroups,
  heatmapHeight,
  OVERVIEW_CARDS,
  formatTempC,
  formatWatts,
  formatUptime,
  formatUsedOf,
  isLowSpace,
  lastCompleted,
  mergeActivity,
  percentOf,
  processCardStatus,
  securityCardStatus,
  storageCardStatus,
  summarizeProcesses,
  summarizeSecurity,
  summarizeTweaks,
  ramTimingsDetails,
  timingsText,
  uniqueGpuLines,
  usageText,
  type ActivityItem,
} from "../lib/dashboardModel";

type Props = {
  active: boolean;
  onNavigate: (page: Exclude<Page, "dashboard">) => void;
  elevated: boolean | null;
  version: string | null;
  storeHealth: StoreHealth | null;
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

type Tone = "good" | "warn" | "bad" | "neutral";

/** One labelled row of a `dl.kv` list. */
function Stat({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt>{label}</dt>
      <dd>{children}</dd>
    </>
  );
}

function Stats({ children }: { children: ReactNode }) {
  return <dl className="kv">{children}</dl>;
}

/** Label (with its pills) left, value right, bar underneath. */
function Meter({
  label,
  ariaLabel,
  valueText,
  percent,
  warn,
  warnAt,
}: {
  label: ReactNode;
  ariaLabel: string;
  valueText: string;
  percent: number | null;
  warn?: boolean;
  warnAt?: number;
}) {
  const p = percent === null ? null : Math.round(percent);
  const red = warn || (warnAt != null && p !== null && p >= warnAt);
  return (
    <div className="overview-meter">
      <div className="overview-meter-head">
        <span className="overview-meter-label">{label}</span>
        <span className="overview-meter-value">{valueText}</span>
      </div>
      {p !== null && <ProgressBar role="meter" value={p / 100} tone={red ? "bad" : "default"} aria-label={ariaLabel} />}
    </div>
  );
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

function driveName(d: Pick<DriveInfo, "id" | "label">): string {
  return d.label ? `${d.id} ${d.label}` : d.id;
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

function historyText(h: StoreHealth | null): string {
  if (h === null) return "…";
  if (h.kind === "ok") return "Saved";
  if (h.kind === "recovered") return "Reset (old file kept)";
  return "Not saved this session";
}

export default function Dashboard({ active, onNavigate, elevated, version, storeHealth }: Props) {
  const [load, setLoad] = useState<Source<SystemLoad>>(emptySource);
  const [procs, setProcs] = useState<Source<ProcessInfo[]>>(emptySource);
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
  const [guide, reloadGuide] = useSource<SecurityGuideEntry[]>(() => commands.securityGuide());
  const [drives, reloadDrives] = useSource<DriveInfo[]>(() => commands.listDrives());
  const [security, reloadSecurity] = useSource<SecurityStatus[]>(() => commands.securityStatus());
  const [tweaks, reloadTweaks] = useSource<TweakList>(() => commands.listTweaks());
  const [cleanups, reloadCleanups] = useSource<JournalEntry[]>(() => commands.recentCleanups());
  const [startup, reloadStartup] = useSource<JournalEntry[]>(() => commands.recentStartupChanges());
  const [tweakLog, reloadTweakLog] = useSource<JournalEntry[]>(() => commands.tweakHistory(10));
  const [interruptLog, reloadInterruptLog] = useSource<JournalEntry[]>(() => commands.interruptHistory(10));

  const [defrag, setDefrag] = useState<DefragStatus | null>(null);
  const [defragError, setDefragError] = useState<{ driveId: string; message: string } | null>(null);
  const [confirmId, setConfirmId] = useState<string | null>(null);
  // Picks up a job that is still running (or just finished) when the user comes back to Overview.
  useEffect(() => {
    if (!active) return;
    commands.defragStatus().then(
      (st) => {
        if (mounted.current) setDefrag(st);
      },
      () => {},
    );
  }, [active]);
  usePoll(
    async () => {
      try {
        const st = await commands.defragStatus();
        if (!mounted.current) return;
        setDefrag(st);
        if (st?.state === "done") reloadDrives();
      } catch {
        // Keep the old state; the next tick tries again.
      }
    },
    { enabled: active && defrag?.state === "running", intervalMs: 2000, pauseWhenHidden: true, immediate: false },
  );
  const defragRunning = defrag?.state === "running";
  // Right-click menu on a drive block (only drives with a Defragment button).
  const driveMenu = useContextMenu<string>();
  const { target: driveMenuTarget, close: closeDriveMenu } = driveMenu;
  const menuDrive = driveMenuTarget ? drives.data?.find((d) => d.id === driveMenuTarget.value && canDefrag(d)) : undefined;
  // The drive can disappear from the list while its menu is open: close the menu with it.
  useEffect(() => {
    if (driveMenuTarget && drives.data && !menuDrive) closeDriveMenu();
  }, [driveMenuTarget, drives.data, menuDrive, closeDriveMenu]);
  function startDefrag(driveId: string) {
    setConfirmId(null);
    setDefragError(null);
    commands.startDefrag(driveId).then(
      () => {
        if (!mounted.current) return;
        // Show the job at once, which also turns the status poll on; the real status replaces it below.
        setDefrag({ driveId, state: "running", percent: null, error: null });
        commands.defragStatus().then(
          (st) => {
            if (mounted.current && st !== null) setDefrag(st);
          },
          () => {
            // The poll retries.
          },
        );
      },
      (e: unknown) => {
        if (mounted.current) setDefragError({ driveId, message: describeError(e) });
      },
    );
  }

  // Specs, topology and the security guide don't change while the app runs: once on mount (topology never on Refresh).
  useEffect(() => {
    reloadSpecs();
    reloadGuide();
    reloadTopology();
  }, [reloadSpecs, reloadGuide, reloadTopology]);

  // Everything else reloads on mount and silently each time the page is re-opened.
  useEffect(() => {
    if (!active) return;
    reloadDrives();
    reloadSecurity();
    reloadTweaks();
    reloadCleanups();
    reloadStartup();
    reloadTweakLog();
    reloadInterruptLog();
  }, [active, reloadDrives, reloadSecurity, reloadTweaks, reloadCleanups, reloadStartup, reloadTweakLog, reloadInterruptLog]);

  // usePoll ticks immediately whenever `enabled` turns true, so re-opening the page refreshes live data at once.
  usePoll(
    async () => {
      const [l, p] = await Promise.allSettled([commands.systemLoad(), commands.listProcesses()]);
      if (!mounted.current) return;
      applySettled(setLoad, l);
      applySettled(setProcs, p);
    },
    { enabled: active, intervalMs: 2000, pauseWhenHidden: true, immediate: true },
  );

  const net = useNetworkStatus(active);

  const busy = [specs, guide, drives, security, tweaks, cleanups, startup, tweakLog, interruptLog].some((x) => x.loading);

  function refresh() {
    net.refresh();
    reloadSpecs();
    reloadGuide();
    reloadDrives();
    reloadSecurity();
    reloadTweaks();
    reloadCleanups();
    reloadStartup();
    reloadTweakLog();
    reloadInterruptLog();
    loadTimings(true);
  }

  const l = load.data;
  const memPct = l ? percentOf(l.memoryUsedBytes, l.memoryTotalBytes) : null;
  const procSummary = procs.data ? summarizeProcesses(procs.data) : null;
  const secSummary = security.data ? summarizeSecurity(security.data) : null;
  // Same source as the Security page: the guide entry's `title`, matched by id.
  const secLabel = (id: string) => guide.data?.find((g) => g.id === id)?.title ?? id;
  const tweakSummary = tweaks.data ? summarizeTweaks(tweaks.data.tweaks) : null;
  const tweakTitle = (id: string) => tweaks.data?.tweaks.find((t) => t.id === id)?.title ?? id;

  const cleanupRuns = (cleanups.data ?? []).filter((h) => h.kind === "cleanup.run" || h.kind === "cleanup.recycle_item");
  const lastClean = lastCompleted(cleanupRuns);
  const lastStartup = lastCompleted(startup.data ?? []);
  const logsReady = cleanups.data !== null || startup.data !== null || tweakLog.data !== null || interruptLog.data !== null;
  const activity = mergeActivity(cleanupRuns, startup.data ?? [], tweakLog.data ?? [], interruptLog.data ?? [], 5);

  const s = specs.data;
  const cores = s?.cpu.cores ?? null;
  const threads = s?.cpu.threads ?? null;
  const memSpecs = s?.memory;
  const memParts: string[] = [];
  if (memSpecs?.installedBytes) memParts.push(`${formatBytes(memSpecs.installedBytes)} installed`);
  if (memSpecs?.memoryType) memParts.push(memSpecs.memoryType);
  const speed = memSpecs?.configuredSpeedMts ?? memSpecs?.ratedSpeedMts ?? null;
  if (speed) memParts.push(`${speed} MT/s`);

  const procStatus = processCardStatus(procSummary);
  const driveStatus = storageCardStatus(drives.data);
  const secStatus = securityCardStatus(secSummary);
  // Drop the "16-Core Processor" / "Eight-Core Processor" / "64-Cores" suffix: the Cores row below already says it.
  const fullCpuName = s?.cpu.name?.trim() ?? "";
  const cpuName = fullCpuName.replace(/\s+(?:\d+|[A-Za-z]+)-Cores?(?:\s+Processor)?\s*$/i, "") || fullCpuName;
  const coreParts: string[] = [];
  if (cores) coreParts.push(`${cores} cores`);
  if (threads) coreParts.push(`${threads} threads`);
  const memSpecParts = memParts.map((x) => x.replace(/ installed$/, ""));
  const osName = s?.os.name?.replace(/^Microsoft\s+/, "") ?? "";
  const osLine = [osName, s?.os.build ? `build ${s.os.build}` : null].filter((x): x is string => !!x).join(" · ");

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

  function driveMenuItems(d: DriveInfo): MenuItem[] {
    const items: MenuItem[] = [
      {
        kind: "action",
        label: "Defragment",
        disabled: defragRunning || elevated !== true || confirmId === d.id,
        onSelect: () => {
          setConfirmId(d.id);
          setDefragError(null);
        },
      },
    ];
    if (elevated === false) items.push({ kind: "note", label: "Needs administrator" });
    return items;
  }

  const bodies: Record<string, { errors?: (string | null)[]; status?: { tone: Tone; text: string } | null; body: ReactNode }> = {
    cleanup: {
      errors: [cleanups.error],
      body: (
        <Stats>
          <Stat label="Last cleanup">{cleanups.data === null ? "…" : lastClean === null ? "Never" : formatStart(lastClean)}</Stat>
        </Stats>
      ),
    },
    storage: {
      errors: [drives.error],
      status: driveStatus,
      body:
        drives.data === null ? (
          drives.error ? null : <Loading />
        ) : drives.data.length === 0 ? (
          <p className="muted">No drives found.</p>
        ) : (
          <div className="overview-drives">
            {drives.data.map((d) => {
              const low = isLowSpace(d);
              const name = driveName(d);
              const mine = defrag?.driveId === d.id ? defrag : null;
              const defraggable = canDefrag(d);
              return (
                <div
                  key={d.id}
                  className="overview-drive"
                  data-drive-menu={defraggable ? "" : undefined}
                  onContextMenu={defraggable ? driveMenu.bind(d.id).onContextMenu : undefined}
                >
                  <Meter
                    label={
                      <>
                        {name}
                        {d.isSystem && (
                          <Pill tone="neutral" dot>
                            System
                          </Pill>
                        )}
                        {low && (
                          <Pill tone="bad" dot>
                            Low space
                          </Pill>
                        )}
                      </>
                    }
                    ariaLabel={`${name} used`}
                    valueText={`${formatBytes(d.free)} free of ${formatBytes(d.total)}`}
                    percent={percentOf(d.used, d.total)}
                    warn={low}
                  />
                  {defraggable && (
                    <div className="overview-drive-action">
                      {confirmId === d.id ? (
                        <>
                          <span className="muted-inline">Can take hours and can't be stopped from here.</span>
                          <Button size="small" onClick={() => startDefrag(d.id)}>
                            Start
                          </Button>
                          <Button size="small" onClick={() => setConfirmId(null)}>
                            Cancel
                          </Button>
                        </>
                      ) : (
                        <Button
                          size="small"
                          disabled={defragRunning || elevated !== true}
                          onClick={() => {
                            setConfirmId(d.id);
                            setDefragError(null);
                          }}
                        >
                          Defragment
                        </Button>
                      )}
                      {elevated === false && <span className="muted-inline">Needs administrator</span>}
                      {mine && (
                        <span className={mine.state === "failed" ? "result bad" : "muted-inline"} role="status">
                          {defragText(mine)}
                        </span>
                      )}
                      {mine?.state === "running" && (
                        <span className="muted-inline">Runs in the background; Windows' Optimize Drives can stop it.</span>
                      )}
                      {defragError?.driveId === d.id && (
                        <span role="alert" className="result bad">
                          {defragError.message}
                        </span>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        ),
    },
    startup: {
      errors: [startup.error],
      body: (
        <Stats>
          <Stat label="Last change">{startup.data === null ? "…" : lastStartup === null ? "None" : formatStart(lastStartup)}</Stat>
        </Stats>
      ),
    },
    specs: {
      errors: [specs.error],
      body:
        s === null ? (
          specs.error ? null : <Loading />
        ) : (
          <Stats>
            {cpuName && <Stat label="CPU">{cpuName}</Stat>}
            {coreParts.length > 0 && <Stat label="Cores">{coreParts.join(" · ")}</Stat>}
            {uniqueGpuLines(s.gpus).map((g, i) => (
              <Stat key={i} label="GPU">
                {g.name}
                {g.vramBytes ? <span className="muted"> · {formatBytes(g.vramBytes)}</span> : null}
              </Stat>
            ))}
            {memSpecParts.length > 0 && <Stat label="Memory">{memSpecParts.join(" · ")}</Stat>}
            {osLine && <Stat label="Windows">{osLine}</Stat>}
          </Stats>
        ),
    },
    processes: {
      errors: [procs.error],
      status: procStatus,
      body: (
        <Stats>
          <Stat label="Uptime">{l !== null ? formatUptime(l.uptimeSecs) : load.error ? "—" : "…"}</Stat>
          <Stat label="Running">{procSummary !== null ? procSummary.total : procs.error ? "—" : "…"}</Stat>
        </Stats>
      ),
    },
    security: {
      errors: [security.error],
      status: secStatus,
      body:
        secSummary === null ? (
          security.error ? null : <Loading />
        ) : (
          <>
            <Stats>
              <Stat label="Protections">
                {secSummary.on} of {secSummary.on + secSummary.off + secSummary.unknown} on
                {secSummary.unknown > 0 ? ` · ${secSummary.unknown} unknown` : ""}
              </Stat>
            </Stats>
            {secSummary.off > 0 && (
              <ul className="overview-pills">
                {secSummary.offIds.slice(0, 5).map((id) => (
                  <li key={id}>
                    <Pill tone="bad" dot>
                      {secLabel(id)}
                      <span className="sr-only"> (off)</span>
                    </Pill>
                  </li>
                ))}
                {secSummary.offIds.length > 5 && <li className="muted">+{secSummary.offIds.length - 5} more</li>}
              </ul>
            )}
          </>
        ),
    },
    tweaks: {
      errors: [tweaks.error],
      body:
        tweakSummary === null ? (
          tweaks.error ? null : <Loading />
        ) : (
          <>
            <Meter
              label="Applied"
              ariaLabel="Tweaks applied"
              valueText={`${tweakSummary.applied} of ${tweakSummary.applicable}`}
              percent={percentOf(tweakSummary.applied, tweakSummary.applicable)}
            />
            {tweakSummary.partial > 0 && (
              <div>
                <Pill tone="warn" dot>
                  {tweakSummary.partial} partial
                </Pill>
              </div>
            )}
          </>
        ),
    },
    network: {
      errors: [net.error],
      status: net.data ? connectivityStatus(net.data.connectivity) : null,
      body:
        net.data === null ? (
          net.error ? null : (
            <Loading />
          )
        ) : (
          <Stats>
            {networkTileStats(net.data, net.rates).map((x) => (
              <Stat key={x.label} label={x.label}>
                {x.value}
              </Stat>
            ))}
          </Stats>
        ),
    },
    settings: {
      status: storeHealth !== null && storeHealth.kind !== "ok" ? { tone: "warn", text: historyText(storeHealth) } : null,
      body: (
        <Stats>
          <Stat label="Mode">{elevated === null ? "…" : elevated ? "Administrator" : "Standard user"}</Stat>
          <Stat label="Version">{version ?? "…"}</Stat>
          <Stat label="Undo history">{historyText(storeHealth)}</Stat>
        </Stats>
      ),
    },
  };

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
        Your PC at a glance. Open any card for the full page.
      </PageHeader>

      <div className="overview-grid">
        <Card className="overview-monitor" title="Monitor" headingLevel={2}>
          <p className="muted card-desc">Live CPU, GPU and memory use.</p>
          <ErrorList errors={[load.error]} />
          {monitorBody}
        </Card>
        {OVERVIEW_CARDS.map((id) => {
          const page = PAGES.find((p) => p.id === id);
          if (!page) return null;
          const b = bodies[id];
          return (
            <Card
              key={id}
              headingLevel={2}
              title={
                <button type="button" className="card-link" title={page.description} onClick={() => onNavigate(id)}>
                  {page.label}
                  <span className="card-link-chevron" aria-hidden="true">
                    ›
                  </span>
                </button>
              }
              status={
                b?.status ? (
                  <Pill tone={b.status.tone} dot>
                    {b.status.text}
                  </Pill>
                ) : undefined
              }
            >
              <p className="muted card-desc">{page.description}</p>
              <ErrorList errors={b?.errors ?? []} />
              {b?.body}
            </Card>
          );
        })}
      </div>

      <Section title="Recent changes">
        <ErrorList errors={[tweakLog.error, interruptLog.error]} />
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
    </section>
  );
}
