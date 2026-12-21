import { useCallback, useEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import {
  commands,
  type CpuDetails,
  type CpuLive,
  type CpuTopology,
  type DiskDetail,
  type DiskInfo,
  type DramTimings,
  type GpuLive,
  type GpuSensors,
  type JournalEntry,
  type MemoryDetails,
  type MemoryLive,
  type SystemLoad,
  type SystemSpecs,
  type TweakList,
} from "../bindings";
import { Button, Card, Chip, Notice, PageHeader, Section } from "../components/ui";
import { describeError } from "../lib/errors";
import { formatStart } from "../lib/format";
import { infoForDisk, type LiveRead } from "../lib/hwDetailsModel";
import {
  LIVE_INTERVAL_MS,
  applyDiskRejected,
  applyDiskSample,
  applyRejected,
  applySample,
  applyStatusSample,
  createLiveGate,
  emptyLive,
  gpuLivePolls,
  isNvmeDisk,
  liveStatusText,
  memoryPollStops,
  mergeCpu,
  mergeDisk,
  mergeGpus,
  mergeMemory,
  SNAPSHOT_BUSY_RETRY,
  snapshotRetryDue,
  staleDiskLive,
  type DiskLiveMap,
  type LiveState,
} from "../lib/hwLiveModel";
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
  // Snapshot hardware readings (limits, identity, slots, SATA SMART): requested when their tab opens, when the page is re-opened and on Refresh, never on a timer.
  // The figures that change at runtime come from the four `*Live` commands below, polled only while their tab is visible.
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
  // Retries left for a `busy` CPU / memory snapshot; only an explicit request (tab open, Refresh) refills it.
  const busyRetries = useRef({ cpu: 0, memory: 0 });
  useEffect(() => {
    if (!active) return;
    switch (kind) {
      case "cpu":
        busyRetries.current.cpu = SNAPSHOT_BUSY_RETRY.max;
        reloadCpuDetails();
        break;
      case "gpu":
        reloadGpuDetails();
        break;
      case "memory":
        busyRetries.current.memory = SNAPSHOT_BUSY_RETRY.max;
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

  // A snapshot that came back `busy` (another program held the sensors) is asked for again by itself, at most SNAPSHOT_BUSY_RETRY.max times
  // per explicit request. This is a one-shot setTimeout armed by a reply, not usePoll and not an interval: a successful, failed, notElevated,
  // unsupported or pawnIoMissing snapshot, a rejected call, leaving the tab or the page, a Refresh in flight (loading) and unmount all clear it.
  // It reads the raw snapshot source, never the merged details prop. Only cpuDetails and memoryDetails carry a status; GPU and drives get no retry.
  const cpuVisible = active && kind === "cpu";
  useEffect(() => {
    if (!snapshotRetryDue(cpuDetails, cpuVisible, busyRetries.current.cpu)) return;
    const t = window.setTimeout(() => {
      if (document.hidden) return; // window hidden: no call; the retry is dropped and left to Refresh or the next tab open
      busyRetries.current.cpu -= 1;
      reloadCpuDetails();
    }, SNAPSHOT_BUSY_RETRY.delayMs);
    return () => window.clearTimeout(t);
  }, [cpuVisible, cpuDetails, reloadCpuDetails]);
  const memoryVisible = active && kind === "memory";
  useEffect(() => {
    if (!snapshotRetryDue(memoryDetails, memoryVisible, busyRetries.current.memory)) return;
    const t = window.setTimeout(() => {
      if (document.hidden) return;
      busyRetries.current.memory -= 1;
      reloadMemoryDetails();
    }, SNAPSHOT_BUSY_RETRY.delayMs);
    return () => window.clearTimeout(t);
  }, [memoryVisible, memoryDetails, reloadMemoryDetails]);

  // Live sensor figures of the visible hardware tab, laid over the snapshots above. They start over whenever the tab or the page is left,
  // so an old sample is never shown over a fresh snapshot; a reply that arrives after leaving is dropped by the generation check.
  // Refresh does not reset them (the figures would jump back to the older snapshot for a moment).
  const [cpuLive, setCpuLive] = useState<LiveState<CpuLive>>(emptyLive);
  const [gpuLive, setGpuLive] = useState<LiveState<GpuLive[]>>(emptyLive);
  const [memoryLive, setMemoryLive] = useState<LiveState<MemoryLive>>(emptyLive);
  const [diskLive, setDiskLive] = useState<DiskLiveMap>(() => new Map());
  const liveGen = useRef(0);
  useEffect(() => {
    liveGen.current += 1;
    setCpuLive(emptyLive());
    setGpuLive(emptyLive());
    setMemoryLive(emptyLive());
    setDiskLive(new Map());
  }, [active, kind]);

  const diskList = specs.data?.disks ?? [];
  const selectedInfo = kind === "disk" ? infoForDisk(diskInfos.data, diskList, selectedTab.index) : null;
  const cpuPolling = active && kind === "cpu";
  const gpuPolling = active && kind === "gpu" && gpuLivePolls(gpuDetails.data);
  const memoryPolling = active && kind === "memory" && !memoryPollStops(memoryLive.data?.sensorStatus ?? memoryDetails.data?.sensorStatus);
  const diskPolling = active && kind === "disk" && isNvmeDisk(selectedInfo);
  // `immediate: false`: the snapshot requested on tab open is the first frame, the first live call follows one interval later.
  // usePoll chains timeouts only inside one poll loop. What guarantees no overlap and the minimum interval across tab switches and window hide/show
  // is one gate per command (created once per mounted page, outside the reset above): it starts no call while the previous one is out or
  // before the minimum interval has passed, and such a tick does nothing. A tick must never reject (that would end the poll).
  const [liveGates] = useState(() => ({
    cpu: createLiveGate(LIVE_INTERVAL_MS.cpu),
    gpu: createLiveGate(LIVE_INTERVAL_MS.gpu),
    memory: createLiveGate(LIVE_INTERVAL_MS.memory),
    disk: createLiveGate(LIVE_INTERVAL_MS.disk),
  }));
  usePoll(
    async () => {
      const gen = liveGen.current;
      if (document.hidden) return; // a timer that fires after the window was hidden starts no call
      const r = await liveGates.cpu(() => commands.cpuLive());
      if (r === null) return; // not started: previous call still out, or too soon
      if (!mounted.current || gen !== liveGen.current) return;
      const now = Date.now();
      setCpuLive((prev) => (r.status === "fulfilled" ? applyStatusSample(prev, r.value, now) : applyRejected(prev, describeError(r.reason))));
    },
    { enabled: cpuPolling, intervalMs: LIVE_INTERVAL_MS.cpu, pauseWhenHidden: true, immediate: false },
  );
  usePoll(
    async () => {
      const gen = liveGen.current;
      if (document.hidden) return;
      const r = await liveGates.gpu(() => commands.gpuLive());
      if (r === null) return;
      if (!mounted.current || gen !== liveGen.current) return;
      const now = Date.now();
      setGpuLive((prev) => (r.status === "fulfilled" ? applySample(prev, r.value, now) : applyRejected(prev, describeError(r.reason))));
    },
    { enabled: gpuPolling, intervalMs: LIVE_INTERVAL_MS.gpu, pauseWhenHidden: true, immediate: false },
  );
  usePoll(
    async () => {
      const gen = liveGen.current;
      if (document.hidden) return;
      const r = await liveGates.memory(() => commands.memoryLive());
      if (r === null) return;
      if (!mounted.current || gen !== liveGen.current) return;
      const now = Date.now();
      setMemoryLive((prev) => (r.status === "fulfilled" ? applyStatusSample(prev, r.value, now) : applyRejected(prev, describeError(r.reason))));
    },
    { enabled: memoryPolling, intervalMs: LIVE_INTERVAL_MS.memory, pauseWhenHidden: true, immediate: false },
  );
  usePoll(
    async () => {
      const gen = liveGen.current;
      if (document.hidden) return;
      const r = await liveGates.disk(() => commands.diskLive());
      if (r === null) return;
      if (!mounted.current || gen !== liveGen.current) return;
      const now = Date.now();
      setDiskLive((prev) => (r.status === "fulfilled" ? applyDiskSample(prev, r.value, now) : applyDiskRejected(prev)));
    },
    { enabled: diskPolling, intervalMs: LIVE_INTERVAL_MS.disk, pauseWhenHidden: true, immediate: false },
  );
  // A kept drive sample stops saying "Live" while its poll is off; the next delivered sample makes it live again.
  useEffect(() => {
    if (!diskPolling) setDiskLive(staleDiskLive);
  }, [diskPolling]);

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
    if (kind === "cpu" || askedKinds.current.has("cpu")) {
      busyRetries.current.cpu = SNAPSHOT_BUSY_RETRY.max;
      reloadCpuDetails();
    }
    if (kind === "gpu" || askedKinds.current.has("gpu")) reloadGpuDetails();
    if (kind === "memory" || askedKinds.current.has("memory")) {
      busyRetries.current.memory = SNAPSHOT_BUSY_RETRY.max;
      reloadMemoryDetails();
    }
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

  // "Live" only sits over a card whose snapshot is on screen without an error; otherwise the card shows the snapshot's own status.
  const snapshotShown = (s: { data: unknown; error: string | null }) => s.data !== null && s.error === null;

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
          details={{ ...cpuDetails, data: mergeCpu(cpuDetails.data, cpuLive.data) }}
          liveText={snapshotShown(cpuDetails) ? liveStatusText(cpuLive, cpuPolling) : null}
        />
      );
      break;
    case "gpu":
      detail = (
        <GpuView
          specs={specs.data}
          load={load.data}
          series={loadSeries}
          details={{ ...gpuDetails, data: mergeGpus(gpuDetails.data, gpuLive.data) }}
          liveText={snapshotShown(gpuDetails) && gpuLivePolls(gpuDetails.data) ? liveStatusText(gpuLive, gpuPolling) : null}
        />
      );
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
          details={{ ...memoryDetails, data: mergeMemory(memoryDetails.data, memoryLive.data) }}
          liveText={snapshotShown(memoryDetails) ? liveStatusText(memoryLive, memoryPolling) : null}
        />
      );
      break;
    case "disk": {
      detail = (
        <DiskView
          disk={diskList[selectedTab.index] ?? null}
          detail={detailForDisk(disks.data, diskList, selectedTab.index)}
          info={mergeDisk(selectedInfo, diskLive)}
          health={disks}
          infos={diskInfos}
          liveText={
            snapshotShown(diskInfos)
              ? liveStatusText(selectedInfo?.diskNumber != null ? diskLive.get(selectedInfo.diskNumber) : null, diskPolling)
              : null
          }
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
