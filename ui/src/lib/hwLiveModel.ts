import type {
  CpuDetails,
  CpuLive,
  DiskInfo,
  DiskLive,
  GpuLive,
  GpuSensors,
  MemoryDetails,
  MemoryLive,
  NvmeHealthLog,
  SensorAccess,
  SmuLive,
  SmuReadings,
} from "../bindings";
import { readAtText } from "./hwDetailsModel.ts";

/** Poll interval of each live command (the backend's minimum). */
export const LIVE_INTERVAL_MS = { cpu: 1000, gpu: 1000, memory: 2000, disk: 5000 } as const;

/** Consecutive ticks that may be held back (busy, failed, a rejected call) before a card stops saying "Live". */
export const LIVE_HOLD_TICKS = 3;

export type LiveState<T> = {
  /** The sample on screen; null before the first reply. */
  data: T | null;
  /** When `data` was read (ms since epoch); null before the first reply. */
  at: number | null;
  /** Consecutive ticks since `data` was last replaced. */
  held: number;
  /** Message of the latest rejected call; null after a reply. */
  error: string | null;
};

export function emptyLive<T>(): LiveState<T> {
  return { data: null, at: null, held: 0, error: null };
}

const shown = <T>(sample: T, now: number): LiveState<T> => ({ data: sample, at: now, held: 0, error: null });
const held = <T>(prev: LiveState<T>): LiveState<T> => ({ data: prev.data, at: prev.at, held: prev.held + 1, error: null });

/** For `cpuLive` / `memoryLive` replies (they carry `sensorStatus`): a busy sample is never shown, a failed one only after a few ticks. */
export function applyStatusSample<T extends { sensorStatus: SensorAccess }>(prev: LiveState<T>, sample: T, now: number): LiveState<T> {
  if (sample.sensorStatus === "busy") return held(prev);
  if (sample.sensorStatus === "failed" && prev.data?.sensorStatus !== "failed" && prev.held < LIVE_HOLD_TICKS) return held(prev);
  return shown(sample, now);
}

/** For replies without a status (`gpuLive`): always shown as delivered. */
export function applySample<T>(_prev: LiveState<T>, sample: T, now: number): LiveState<T> {
  return shown(sample, now);
}

export function applyRejected<T>(prev: LiveState<T>, message: string): LiveState<T> {
  return { ...prev, held: prev.held + 1, error: message };
}

export function isLive(s: { at: number | null; held: number }): boolean {
  return s.at !== null && s.held <= LIVE_HOLD_TICKS;
}

/** Card status text: null = no live sample yet (the caller falls back to the snapshot's status). */
export function liveStatusText(s: { at: number | null; held: number } | null | undefined, polling: boolean): string | null {
  if (s == null || s.at === null) return null;
  return polling && isLive(s) ? "Live" : readAtText(s.at);
}

// --- drives ---------------------------------------------------------------------------------------

export type DiskLiveEntry = { health: NvmeHealthLog; at: number; held: number };
/** Key = disk number. */
export type DiskLiveMap = ReadonlyMap<number, DiskLiveEntry>;

export function applyDiskSample(prev: DiskLiveMap, sample: DiskLive[], now: number): DiskLiveMap {
  const next = new Map<number, DiskLiveEntry>();
  for (const [n, e] of prev) next.set(n, { ...e, held: e.held + 1 });
  for (const s of sample) {
    if (s.health !== null) next.set(s.diskNumber, { health: s.health, at: now, held: 0 });
  }
  return next;
}

export function applyDiskRejected(prev: DiskLiveMap): DiskLiveMap {
  const next = new Map<number, DiskLiveEntry>();
  for (const [n, e] of prev) next.set(n, { ...e, held: e.held + 1 });
  return next;
}

/** Every kept drive sample stops counting as live (its poll went off); the next delivered sample makes it live again. */
export function staleDiskLive(prev: DiskLiveMap): DiskLiveMap {
  let changed = false;
  for (const e of prev.values()) {
    if (e.held <= LIVE_HOLD_TICKS) {
      changed = true;
      break;
    }
  }
  if (!changed) return prev;
  const next = new Map<number, DiskLiveEntry>();
  for (const [n, e] of prev) next.set(n, { ...e, held: LIVE_HOLD_TICKS + 1 });
  return next;
}

// --- one call at a time, not sooner than the minimum interval ---------------------------------------

/** Result of a gated call: null = not started (the previous call is still out, or the minimum interval has not passed). */
export type LiveGate = <T>(call: () => Promise<T>) => Promise<PromiseSettledResult<T> | null>;

/** One gate per live command. `setTimer` is injectable for the checks; the default calls `window.setTimeout` at call time (never captured at module load: the capture mock replaces it). */
export function createLiveGate(minMs: number, setTimer: (fn: () => void, ms: number) => unknown = (fn, ms) => window.setTimeout(fn, ms)): LiveGate {
  let inFlight = false;
  let cooling = false;
  return async <T>(call: () => Promise<T>): Promise<PromiseSettledResult<T> | null> => {
    if (inFlight || cooling) return null;
    inFlight = true;
    cooling = true;
    setTimer(() => {
      cooling = false;
    }, minMs);
    try {
      // A synchronous throw of `call` becomes a rejection here, so the gate itself never rejects.
      const [r] = await Promise.allSettled([new Promise<T>((resolve) => resolve(call()))]);
      return r;
    } finally {
      inFlight = false;
    }
  };
}

// --- merging a live sample over its snapshot ---------------------------------------------------

/** The limits and FCLK/UCLK/MCLK come from the snapshot, every measured value from the live sample. */
export function mergeSmu(snapshot: SmuReadings | null, live: SmuLive | null): SmuReadings | null {
  if (snapshot === null && live === null) return null;
  return {
    pptLimitW: snapshot?.pptLimitW ?? null,
    tdcLimitA: snapshot?.tdcLimitA ?? null,
    edcLimitA: snapshot?.edcLimitA ?? null,
    thmLimitC: snapshot?.thmLimitC ?? null,
    fclkMhz: snapshot?.fclkMhz ?? null,
    uclkMhz: snapshot?.uclkMhz ?? null,
    mclkMhz: snapshot?.mclkMhz ?? null,
    pptW: live?.pptW ?? null,
    tdcA: live?.tdcA ?? null,
    edcA: live?.edcA ?? null,
    thmC: live?.thmC ?? null,
    socPowerW: live?.socPowerW ?? null,
    vddVidV: live?.vddVidV ?? null,
    vddcrVddV: live?.vddcrVddV ?? null,
    vddcrSocV: live?.vddcrSocV ?? null,
    vddMiscV: live?.vddMiscV ?? null,
    cldoVddpV: live?.cldoVddpV ?? null,
    vddgIodV: live?.vddgIodV ?? null,
    vddgCcdV: live?.vddgCcdV ?? null,
    iodHotspotC: live?.iodHotspotC ?? null,
    ccdL3TempsC: live?.ccdL3TempsC ?? [],
  };
}

export function mergeCpu(snapshot: CpuDetails | null, live: CpuLive | null): CpuDetails | null {
  if (snapshot === null) return null;
  if (live === null) return snapshot;
  return { ...snapshot, sensorStatus: live.sensorStatus, cores: live.cores, ccdTemps: live.ccdTemps, smu: mergeSmu(snapshot.smu, live.smu) };
}

export function mergeMemory(snapshot: MemoryDetails | null, live: MemoryLive | null): MemoryDetails | null {
  if (snapshot === null) return null;
  if (live === null) return snapshot;
  return { ...snapshot, sensorStatus: live.sensorStatus, moduleTemps: live.moduleTemps };
}

const samePci = (a: GpuSensors, b: GpuLive): boolean =>
  a.pciBus !== null &&
  a.pciDevice !== null &&
  a.pciFunction !== null &&
  b.pciBus !== null &&
  b.pciDevice !== null &&
  b.pciFunction !== null &&
  a.pciBus === b.pciBus &&
  a.pciDevice === b.pciDevice &&
  a.pciFunction === b.pciFunction;

/** Each snapshot card gets the live reading of its own adapter (PCI location, else the same position with the same ids); none found: not reported. */
export function mergeGpus(snapshot: GpuSensors[] | null, live: GpuLive[] | null): GpuSensors[] | null {
  if (snapshot === null) return null;
  if (live === null) return snapshot;
  return snapshot.map((g, i) => {
    const byPci = live.find((l) => samePci(g, l));
    const atIndex = live[i];
    const l = byPci ?? (atIndex !== undefined && atIndex.vendorId === g.vendorId && atIndex.deviceId === g.deviceId ? atIndex : undefined);
    return l === undefined
      ? { ...g, tempC: null, hotspotC: null, powerW: null, fanRpm: null, fanPct: null, voltageMv: null }
      : { ...g, tempC: l.tempC, hotspotC: l.hotspotC, powerW: l.powerW, fanRpm: l.fanRpm, fanPct: l.fanPct, voltageMv: l.voltageMv };
  });
}

export function mergeDisk(info: DiskInfo | null, live: DiskLiveMap): DiskInfo | null {
  if (info === null || info.diskNumber === null) return info;
  const entry = live.get(info.diskNumber);
  return entry === undefined ? info : { ...info, nvmeLog: entry.health };
}

/** A snapshot that came back `busy` is asked for again by itself: at most `max` times per explicit request, `delayMs` after each busy reply. */
export const SNAPSHOT_BUSY_RETRY = { delayMs: 1500, max: 2 } as const;

/** True only for a settled, error-free snapshot whose status is `busy`, on the visible tab, with retries left. */
export function snapshotRetryDue(
  src: { data: { sensorStatus: SensorAccess } | null; error: string | null; loading: boolean },
  visible: boolean,
  retriesLeft: number,
): boolean {
  return visible && !src.loading && src.error === null && src.data?.sensorStatus === "busy" && retriesLeft > 0;
}

/** Memory sensors that will not come back on their own: stop polling. */
export function memoryPollStops(status: SensorAccess | null | undefined): boolean {
  return status === "unsupported" || status === "notElevated";
}

/** Graphics card figures are polled only while the snapshot lists at least one card (none yet, a failed first read, or an empty list: no poll). */
export function gpuLivePolls(snapshot: readonly unknown[] | null | undefined): boolean {
  return snapshot != null && snapshot.length > 0;
}

/** Only NVMe drives are polled (a SATA read goes through SMART and can spin up a sleeping drive). */
export function isNvmeDisk(info: DiskInfo | null): boolean {
  return info !== null && info.diskNumber !== null && (info.interface ?? "").trim().toLowerCase() === "nvme";
}
