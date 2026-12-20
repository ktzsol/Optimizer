import { useCallback, useEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import {
  commands,
  type CpuDetails,
  type CpuTopology,
  type DiskDetail,
  type DiskInfo,
  type DramTimings,
  type GpuSensors,
  type JournalEntry,
  type MemoryDetails,
  type SystemLoad,
  type SystemSpecs,
  type TweakList,
} from "../bindings";
import { Button, Card, Chip, Notice, PageHeader, Section } from "../components/ui";
import { describeError } from "../lib/errors";
import { formatStart } from "../lib/format";
import { infoForDisk, type LiveRead } from "../lib/hwDetailsModel";
import { formatSpecsText } from "../lib/specsText";
import { useLatestRequest } from "../lib/useLatestRequest";
import { usePoll } from "../lib/usePoll";
import { useNetworkStatus } from "../lib/useNetworkStatus";
import { historyStatusLabel, historyKindLabel } from "../lib/tweakText";
import { interruptKindLabel, journalTargetName } from "../lib/interruptsText";
import { OVERVIEW_LABEL } from "../lib/pages";
import { mergeActivity, type ActivityItem } from "../lib/dashboardModel";
import {
  EMPTY_LOAD_SERIES,
  connectedAdapters,
  detailForDisk,
  hardwareTabs,
  pushLoadSample,
  pushNetSamples,
  resolveTab,
  type LoadSeries,
  type NetSeries,
} from "../lib/hardwareModel";
import HardwareTabs from "./overview/HardwareTabs";
import CpuView from "./overview/CpuView";
import GpuView from "./overview/GpuView";
import MemoryView from "./overview/MemoryView";
import DiskView from "./overview/DiskView";
import NetView from "./overview/NetView";
import BoardView from "./overview/BoardView";

type Props = {
  active: boolean;
  /** Whether the app runs as administrator (null until known). CPU temperature and power need it. */
  elevated: boolean | null;
};

/** Each data source keeps its last good data while a reload runs or fails; `at` is when the last good reply came. */
type Source<T> = LiveRead<T>;

function emptySource<T>(): Source<T> {
  return { data: null, error: null, loading: false, at: null };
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
        if (current()) setState({ data, error: null, loading: false, at: Date.now() });
      },
      (e: unknown) => {
        if (current()) setState((s) => ({ ...s, error: describeError(e), loading: false }));
      },
    );
  }, [begin]);
  return [state, reload];
}

function applySettled<T>(set: Dispatch<SetStateAction<Source<T>>>, r: PromiseSettledResult<T>): void {
  if (r.status === "fulfilled") set({ data: r.value, error: null, loading: false, at: Date.now() });
  else set((s) => ({ ...s, error: describeError(r.reason), loading: false }));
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

export default function Dashboard({ active, elevated }: Props) {
  const [load, setLoad] = useState<Source<SystemLoad>>(emptySource);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const copyTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(copyTimer.current), []);

  const [timings, setTimings] = useState<DramTimings | null>(null);
  const [timingsError, setTimingsError] = useState<string | null>(null);
  const timingsAsked = useRef(false);
  // Lazy, cached, read-only: once per mount (first time the page is active) and on Refresh. Keeps the previous value while reloading.
  const loadTimings = useCallback(function run(retry: boolean) {
    commands.dramTimings().then(
      (t) => {
        if (!mounted.current) return;
        setTimings(t);
        setTimingsError(null);
        if (t.status === "busy" && retry) {
          window.setTimeout(() => {
            if (mounted.current) run(false);
          }, 1000);
        }
      },
      (e: unknown) => {
        if (mounted.current) setTimingsError(describeError(e));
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
  const [disks, reloadDisks] = useSource<DiskDetail[]>(() => commands.diskHealth());
  // On-demand hardware readings: requested when their tab opens and on Refresh, never on a timer.
  const [cpuDetails, reloadCpuDetails] = useSource<CpuDetails>(() => commands.cpuDetails());
  const [gpuDetails, reloadGpuDetails] = useSource<GpuSensors[]>(() => commands.gpuDetails());
  const [memoryDetails, reloadMemoryDetails] = useSource<MemoryDetails>(() => commands.memoryDetails());
  const [diskInfos, reloadDiskInfos] = useSource<DiskInfo[]>(() => commands.diskInfo());
  const [tweaks, reloadTweaks] = useSource<TweakList>(() => commands.listTweaks());
  const [cleanups, reloadCleanups] = useSource<JournalEntry[]>(() => commands.recentCleanups());
  const [startup, reloadStartup] = useSource<JournalEntry[]>(() => commands.recentStartupChanges());
  const [tweakLog, reloadTweakLog] = useSource<JournalEntry[]>(() => commands.tweakHistory(10));
  const [interruptLog, reloadInterruptLog] = useSource<JournalEntry[]>(() => commands.interruptHistory(10));
  const net = useNetworkStatus(active);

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

  // The last 60 seconds of every charted value. The page stays mounted while hidden and its polls pause, so the samples are stale when it comes back: start over then.
  const [loadSeries, setLoadSeries] = useState<LoadSeries>(EMPTY_LOAD_SERIES);
  const [netSeries, setNetSeries] = useState<ReadonlyMap<number, NetSeries>>(() => new Map());
  useEffect(() => {
    if (!active) return;
    setLoadSeries(EMPTY_LOAD_SERIES);
    setNetSeries(new Map());
  }, [active]);

  // usePoll ticks immediately whenever `enabled` turns true, so re-opening the page refreshes live data at once.
  usePoll(
    async () => {
      const [l] = await Promise.allSettled([commands.systemLoad()]);
      if (!mounted.current) return;
      applySettled(setLoad, l);
      if (l.status === "fulfilled") setLoadSeries((prev) => pushLoadSample(prev, l.value));
    },
    { enabled: active, intervalMs: 2000, pauseWhenHidden: true, immediate: true },
  );

  const adapters = net.data?.adapters ?? [];
  const adaptersRef = useRef(adapters);
  adaptersRef.current = adapters;
  // One more sample per connected adapter each time the network hook delivers new rates.
  useEffect(() => {
    const ids = connectedAdapters(adaptersRef.current).map((a) => a.ifIndex);
    setNetSeries((prev) => pushNetSamples(prev, ids, net.rates));
  }, [net.rates]);

  const [selected, setSelected] = useState("cpu");
  const tabs = hardwareTabs(specs.data, load.data, adapters, net.rates);
  const selectedId = resolveTab(tabs, selected);
  const selectedTab = tabs.find((t) => t.id === selectedId) ?? tabs[0];
  const selectedIndex = tabs.indexOf(selectedTab);

  // Drive health is slow: read it the first time any disk tab opens, never poll it.
  const disksAsked = useRef(false);
  const diskTabOpen = selectedTab.kind === "disk";
  useEffect(() => {
    if (!diskTabOpen || disksAsked.current) return;
    disksAsked.current = true;
    reloadDisks();
  }, [diskTabOpen, reloadDisks]);

  // The on-demand readings of a tab kind are requested each time that kind becomes the selected one while the page is active
  // (the first activation included, and a re-activation), so switching from one drive to another does not ask again.
  const askedKinds = useRef(new Set<string>());
  const kind = selectedTab.kind;
  useEffect(() => {
    if (!active) return;
    switch (kind) {
      case "cpu":
        reloadCpuDetails();
        break;
      case "gpu":
        reloadGpuDetails();
        break;
      case "memory":
        reloadMemoryDetails();
        break;
      case "disk":
        reloadDiskInfos();
        break;
      default:
        return;
    }
    askedKinds.current.add(kind);
  }, [active, kind, reloadCpuDetails, reloadGpuDetails, reloadMemoryDetails, reloadDiskInfos]);

  const busy = [specs, tweaks, cleanups, startup, tweakLog, interruptLog, disks, cpuDetails, gpuDetails, memoryDetails, diskInfos].some((x) => x.loading);

  function refresh() {
    reloadSpecs();
    reloadTweaks();
    reloadCleanups();
    reloadStartup();
    reloadTweakLog();
    reloadInterruptLog();
    loadTimings(true);
    if (disksAsked.current) reloadDisks();
    if (kind === "cpu" || askedKinds.current.has("cpu")) reloadCpuDetails();
    if (kind === "gpu" || askedKinds.current.has("gpu")) reloadGpuDetails();
    if (kind === "memory" || askedKinds.current.has("memory")) reloadMemoryDetails();
    if (kind === "disk" || askedKinds.current.has("disk")) reloadDiskInfos();
  }

  function copy() {
    if (specs.data === null) return;
    setCopyError(null);
    navigator.clipboard
      .writeText(formatSpecsText(specs.data, timings, disks.data))
      .then(() => {
        setCopied(true);
        window.clearTimeout(copyTimer.current);
        copyTimer.current = window.setTimeout(() => setCopied(false), 2000);
      })
      .catch((e: unknown) => setCopyError(`Could not copy: ${describeError(e)}`));
  }

  const tweakTitle = (id: string) => tweaks.data?.tweaks.find((t) => t.id === id)?.title ?? id;

  const cleanupRuns = (cleanups.data ?? []).filter((h) => h.kind === "cleanup.run" || h.kind === "cleanup.recycle_item");
  const logsReady = cleanups.data !== null || startup.data !== null || tweakLog.data !== null || interruptLog.data !== null;
  const activity = mergeActivity(cleanupRuns, startup.data ?? [], tweakLog.data ?? [], interruptLog.data ?? [], 5);

  const topologySettled = topology.data !== null || topology.error !== null;

  let detail: ReactNode = null;
  switch (selectedTab.kind) {
    case "cpu":
      detail = (
        <CpuView
          specs={specs.data}
          load={load.data}
          topology={topology.data}
          topologySettled={topologySettled}
          series={loadSeries}
          elevated={elevated}
          details={cpuDetails}
        />
      );
      break;
    case "gpu":
      detail = <GpuView specs={specs.data} load={load.data} series={loadSeries} details={gpuDetails} />;
      break;
    case "memory":
      detail = (
        <MemoryView
          specs={specs.data}
          load={load.data}
          series={loadSeries}
          timings={timings}
          timingsError={timingsError}
          onRetryTimings={() => loadTimings(true)}
          details={memoryDetails}
        />
      );
      break;
    case "disk": {
      const list = specs.data?.disks ?? [];
      detail = (
        <DiskView
          disk={list[selectedTab.index] ?? null}
          detail={detailForDisk(disks.data, list, selectedTab.index)}
          info={infoForDisk(diskInfos.data, list, selectedTab.index)}
          health={disks}
          infos={diskInfos}
        />
      );
      break;
    }
    case "net": {
      const a = adapters.find((x) => `net:${x.ifIndex}` === selectedTab.id);
      detail = a ? <NetView adapter={a} rates={net.rates.get(a.ifIndex)} series={netSeries.get(a.ifIndex)} /> : null;
      break;
    }
    case "board":
      detail = <BoardView specs={specs.data} />;
      break;
  }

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

      <Card
        className="hw-card"
        title="Hardware"
        headingLevel={2}
        action={
          <Button size="small" disabled={specs.data === null} onClick={copy}>
            {copied ? "Copied" : "Copy as text"}
          </Button>
        }
      >
        <ErrorList errors={[load.error, specs.error, net.error, copyError]} />
        <HardwareTabs tabs={tabs} selected={selectedId} onSelect={setSelected} />
        <div role="tabpanel" className="hw-detail" aria-labelledby={`hw-tab-${selectedIndex}`}>
          {detail}
        </div>
        {specs.data !== null && specs.data.warnings.length > 0 && (
          <ul className="muted-inline hw-warnings">
            {specs.data.warnings.map((w, i) => (
              <li key={i}>{w}</li>
            ))}
          </ul>
        )}
      </Card>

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
