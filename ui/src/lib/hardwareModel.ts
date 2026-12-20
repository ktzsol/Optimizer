import type { DiskDetail, DiskSpecs, MemoryModule, NetAdapter, SystemLoad, SystemSpecs } from "../bindings";
import { formatUsedOf, percentOf } from "./dashboardModel.ts";
import { niceMax, pushSample, type Series } from "./history.ts";
import { linkSpeedText, ratesText, type NetRates } from "./networkModel.ts";
import { formatBytes, moduleRows, type Row } from "./specsText.ts";

export type HwKind = "cpu" | "gpu" | "memory" | "disk" | "net" | "board";
export type HwTab = { id: string; kind: HwKind; index: number; label: string; title: string; summary: string };

const GB = 1024 ** 3;
const NOTHING = "…";

function present(v: string | null | undefined): v is string {
  return v !== null && v !== undefined && v.trim() !== "";
}

/** The adapters that get a tab: the ones the Network page marks "Connected". */
export function connectedAdapters(adapters: NetAdapter[]): NetAdapter[] {
  return adapters.filter((a) => a.connected);
}

function joinSummary(parts: (string | null)[]): string {
  const kept = parts.filter((p): p is string => p !== null);
  return kept.length > 0 ? kept.join(" · ") : NOTHING;
}

const pct = (v: number | null | undefined): string | null => (v === null || v === undefined ? null : `${Math.round(v)}%`);
const celsius = (v: number | null | undefined): string | null => (v === null || v === undefined ? null : `${Math.round(v)} °C`);

/** The adapter the live GPU readings belong to is the one with the most dedicated memory; the first one when none reports any. */
function mainGpuName(specs: SystemSpecs | null): string | null {
  if (specs === null || specs.gpus.length === 0) return null;
  let best = specs.gpus[0];
  for (const g of specs.gpus) if ((g.dedicatedVramBytes ?? 0) > (best.dedicatedVramBytes ?? 0)) best = g;
  return best.name;
}

/** Tab order: CPU, GPU, Memory, one per disk, one per connected adapter, Motherboard. Without specs only the four fixed tabs exist. */
export function hardwareTabs(specs: SystemSpecs | null, load: SystemLoad | null, adapters: NetAdapter[], rates: Map<number, NetRates>): HwTab[] {
  const tabs: HwTab[] = [];
  const cpuName = specs?.cpu.name;
  tabs.push({
    id: "cpu",
    kind: "cpu",
    index: 0,
    label: "CPU",
    title: present(cpuName) ? cpuName : "CPU",
    summary: load === null ? NOTHING : joinSummary([pct(load.cpuPercent), celsius(load.cpuTempC)]),
  });
  const gpuName = mainGpuName(specs);
  tabs.push({
    id: "gpu",
    kind: "gpu",
    index: 0,
    label: "GPU",
    title: present(gpuName) ? gpuName : "GPU",
    summary: load === null ? NOTHING : joinSummary([pct(load.gpuPercent), celsius(load.gpuTempC)]),
  });
  const mem = specs?.memory;
  const memTitle = mem ? [mem.memoryType, mem.installedBytes === null ? null : formatBytes(mem.installedBytes)].filter(present).join(" · ") : "";
  tabs.push({
    id: "memory",
    kind: "memory",
    index: 0,
    label: "Memory",
    title: memTitle === "" ? "Memory" : memTitle,
    summary: load === null ? NOTHING : formatUsedOf(load.memoryUsedBytes, load.memoryTotalBytes),
  });
  if (specs !== null) {
    specs.disks.forEach((d, i) => {
      const name = present(d.model) ? d.model : `Disk ${i + 1}`;
      tabs.push({
        id: `disk:${i}`,
        kind: "disk",
        index: i,
        label: name,
        title: name,
        summary: d.sizeBytes === null ? NOTHING : formatBytes(d.sizeBytes),
      });
    });
    connectedAdapters(adapters).forEach((a, i) => {
      const r = rates.get(a.ifIndex);
      const link = linkSpeedText(a);
      tabs.push({
        id: `net:${a.ifIndex}`,
        kind: "net",
        index: i,
        label: a.name,
        title: present(a.description) ? a.description : a.name,
        summary: r !== undefined ? ratesText(r) : link === "—" ? NOTHING : link,
      });
    });
  }
  const b = specs?.board;
  const boardName = [b?.boardManufacturer, b?.boardProduct].filter(present).join(" ");
  tabs.push({
    id: "board",
    kind: "board",
    index: 0,
    label: "Motherboard",
    title: boardName === "" ? "Motherboard" : boardName,
    summary: present(b?.boardProduct) ? b.boardProduct : present(b?.systemProduct) ? b.systemProduct : NOTHING,
  });
  return tabs;
}

/** `selected` if a tab has it, else the CPU tab. */
export function resolveTab(tabs: HwTab[], selected: string): string {
  return tabs.some((t) => t.id === selected) ? selected : "cpu";
}

// --- live history ----------------------------------------------------------------------------

export type LoadSeries = { cpu: Series; cpuTemp: Series; cpuPower: Series; gpu: Series; gpuTemp: Series; gpuVram: Series; mem: Series };

export const EMPTY_LOAD_SERIES: LoadSeries = { cpu: [], cpuTemp: [], cpuPower: [], gpu: [], gpuTemp: [], gpuVram: [], mem: [] };

/** One more sample on every charted value; a reading that is absent becomes null. VRAM is in GB. */
export function pushLoadSample(prev: LoadSeries, l: SystemLoad): LoadSeries {
  return {
    cpu: pushSample(prev.cpu, l.cpuPercent),
    cpuTemp: pushSample(prev.cpuTemp, l.cpuTempC),
    cpuPower: pushSample(prev.cpuPower, l.cpuPowerW),
    gpu: pushSample(prev.gpu, l.gpuPercent),
    gpuTemp: pushSample(prev.gpuTemp, l.gpuTempC),
    gpuVram: pushSample(prev.gpuVram, l.gpuVramUsedBytes === null ? null : l.gpuVramUsedBytes / GB),
    mem: pushSample(prev.mem, percentOf(l.memoryUsedBytes, l.memoryTotalBytes)),
  };
}

export type NetSeries = { down: Series; up: Series };

/** One more download/upload sample for each adapter in `ifIndexes` (null while no rate is known yet); adapters that are gone are dropped. */
export function pushNetSamples(prev: ReadonlyMap<number, NetSeries>, ifIndexes: number[], rates: ReadonlyMap<number, NetRates>): Map<number, NetSeries> {
  const next = new Map<number, NetSeries>();
  for (const id of ifIndexes) {
    const old = prev.get(id) ?? { down: [], up: [] };
    const r = rates.get(id);
    next.set(id, { down: pushSample(old.down, r === undefined ? null : r.down), up: pushSample(old.up, r === undefined ? null : r.up) });
  }
  return next;
}

/** Chart maximum for a bit-rate series: 1 / 2 / 5 × 10^n of the unit (Kbps, Mbps or Gbps) the highest sample falls in. */
export function rateChartMax(series: Series): number {
  let high = 0;
  for (const v of series) if (v !== null && Number.isFinite(v) && v > high) high = v;
  const unit = high >= 1e9 ? 1e9 : high >= 1e6 ? 1e6 : 1e3;
  return niceMax(series.map((v) => (v === null ? null : v / unit)), 1) * unit;
}

// --- CPU threads -------------------------------------------------------------------------------

/** Highest use of each of the `n` threads over the history; null where no sample has a number. */
export function threadPeaks(history: (number | null)[][], n: number): (number | null)[] {
  const peaks: (number | null)[] = Array.from({ length: n }, () => null);
  for (const sample of history) {
    if (sample.length !== n) continue;
    sample.forEach((v, t) => {
      if (v !== null && (peaks[t] === null || v > peaks[t]!)) peaks[t] = v;
    });
  }
  return peaks;
}

/** How many side-by-side blocks the thread table is cut into: 2 to 4 (1 for a single thread). */
export function threadBlockCount(n: number): number {
  if (n <= 1) return 1;
  return Math.min(4, Math.max(2, Math.ceil(n / 8)));
}

/** Thread indexes 0..n-1 cut into `threadBlockCount(n)` consecutive blocks. */
export function threadBlocks(n: number): number[][] {
  if (n <= 0) return [];
  const count = threadBlockCount(n);
  const size = Math.ceil(n / count);
  const blocks: number[][] = [];
  for (let from = 0; from < n; from += size) blocks.push(Array.from({ length: Math.min(size, n - from) }, (_, i) => from + i));
  return blocks;
}

// --- memory modules and disks ----------------------------------------------------------------

const MODULE_COLUMNS = ["Slot", "Size", "Manufacturer", "Part number", "Type", "Rated speed", "Configured speed", "Rank", "Data width", "Voltage"];

/** The module table: a column for every field some module reports (in the usual order), "—" where one module lacks it. */
export function moduleTable(modules: MemoryModule[]): { columns: string[]; rows: string[][] } {
  const perModule = modules.map((m) => new Map(moduleRows(m)));
  const columns = MODULE_COLUMNS.filter((c) => perModule.some((p) => p.has(c)));
  return { columns, rows: perModule.map((p) => columns.map((c) => p.get(c) ?? "—")) };
}

function sameDisk(a: DiskSpecs, b: DiskSpecs): boolean {
  return a.model === b.model && a.sizeBytes === b.sizeBytes && a.firmware === b.firmware && a.busType === b.busType && a.mediaType === b.mediaType;
}

/** The health entry of `disks[index]`: the one at the same position when it describes that disk, else the first entry that does. */
export function detailForDisk(details: DiskDetail[] | null, disks: DiskSpecs[], index: number): DiskDetail | null {
  const disk = disks[index];
  if (details === null || disk === undefined) return null;
  const same = details[index];
  if (same !== undefined && sameDisk(same.disk, disk)) return same;
  return details.find((d) => sameDisk(d.disk, disk)) ?? null;
}

// --- layout helpers --------------------------------------------------------------------------

/** Label/value pairs in the shape the shared KeyValue takes. */
export function kvRows(rows: Row[]): { label: string; value: string }[] {
  return rows.map(([label, value]) => ({ label, value }));
}

/** Consecutive slices of at most `size` items. */
export function chunk<T>(items: T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += Math.max(1, size)) out.push(items.slice(i, i + Math.max(1, size)));
  return out;
}
