import type { CpuTopology, DefragStatus, DramTimings, DriveInfo, GpuSpecs, JournalEntry, ProcessInfo, SecurityStatus, TweakList } from "../bindings";
import type { PageMeta } from "./pages.ts";

/** "under a minute", "Xm", "Xh Ym" or "Xd Yh". */
export function formatUptime(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return "under a minute";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
  return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
}

/** Share of `total` that `used` is, clamped to 0..100; null when it can't be computed. */
export function percentOf(used: number, total: number): number | null {
  if (!Number.isFinite(used) || !Number.isFinite(total) || total <= 0) return null;
  return Math.min(100, Math.max(0, (used / total) * 100));
}

export function isLowSpace(d: Pick<DriveInfo, "free" | "total" | "kind">): boolean {
  return d.kind === "fixed" && d.total > 0 && d.free / d.total < 0.1;
}

/** Only NTFS hard disk drives get a Defragment button. */
export function canDefrag(d: Pick<DriveInfo, "kind" | "media" | "fs">): boolean {
  return d.kind === "fixed" && d.media === "hdd" && d.fs.toUpperCase() === "NTFS";
}

export function defragText(s: DefragStatus): string {
  if (s.state === "running") return s.percent === null ? "Defragmenting…" : `Defragmenting… ${s.percent}%`;
  if (s.state === "done") return "Defragmentation finished";
  return s.error ?? "Defragmentation failed";
}

export type ActivityItem = {
  id: number;
  at: number;
  area: "Cleanup" | "Startup" | "Tweaks" | "Interrupts";
  kind: string;
  targetId: string;
  detail: string;
  status: string;
};

export function mergeActivity(
  cleanups: JournalEntry[],
  startup: JournalEntry[],
  tweaks: JournalEntry[],
  interrupts: JournalEntry[],
  limit: number,
): ActivityItem[] {
  const tag = (list: JournalEntry[], area: ActivityItem["area"]): ActivityItem[] =>
    list.map((e) => ({ id: e.id, at: e.at, area, kind: e.kind, targetId: e.targetId, detail: e.detail, status: e.status }));
  return [...tag(cleanups, "Cleanup"), ...tag(startup, "Startup"), ...tag(tweaks, "Tweaks"), ...tag(interrupts, "Interrupts")]
    .sort((a, b) => b.at - a.at || b.id - a.id)
    .slice(0, Math.max(0, limit));
}

/** Most recent `at` among entries that finished OK. */
export function lastCompleted(entries: JournalEntry[]): number | null {
  let best: number | null = null;
  for (const e of entries) {
    if (e.status === "ok" && (best === null || e.at > best)) best = e.at;
  }
  return best;
}

export type ProcessSummary = { total: number; flagged: number; high: number };

export function summarizeProcesses(list: ProcessInfo[]): ProcessSummary {
  return {
    total: list.length,
    flagged: list.filter((p) => p.risk !== "low").length,
    high: list.filter((p) => p.risk === "high").length,
  };
}

export type SecuritySummary = { on: number; off: number; unknown: number; offIds: string[] };

export function summarizeSecurity(list: SecurityStatus[]): SecuritySummary {
  const out: SecuritySummary = { on: 0, off: 0, unknown: 0, offIds: [] };
  for (const s of list) {
    if (s.state === "on") out.on += 1;
    else if (s.state === "off") {
      out.off += 1;
      out.offIds.push(s.id);
    } else out.unknown += 1;
  }
  return out;
}

export type CardStatus = { tone: "bad" | "warn"; text: string } | null;

/** Header pill for the Processes card: only when something is flagged. */
export function processCardStatus(s: ProcessSummary | null): CardStatus {
  if (s === null) return null;
  if (s.high > 0) return { tone: "bad", text: `${s.flagged} flagged · ${s.high} high risk` };
  if (s.flagged > 0) return { tone: "warn", text: `${s.flagged} flagged` };
  return null;
}

/** Header pill for the Storage card: only when a fixed drive is low on space. */
export function storageCardStatus(drives: DriveInfo[] | null): CardStatus {
  if (drives === null || drives.length === 0) return null;
  return drives.some((d) => isLowSpace(d)) ? { tone: "bad", text: "Low space" } : null;
}

/** Header pill for the Security card: only when something is off or unknown. */
export function securityCardStatus(s: SecuritySummary | null): CardStatus {
  if (s === null) return null;
  if (s.off > 0) return { tone: "bad", text: `${s.off} off` };
  if (s.unknown > 0) return { tone: "warn", text: `${s.unknown} unknown` };
  return null;
}

export type TweakSummary = { applied: number; partial: number; applicable: number };

export function summarizeTweaks(tweaks: TweakList["tweaks"]): TweakSummary {
  const rel = tweaks.filter((t) => t.category !== "security" && t.status !== "notApplicable");
  return {
    applicable: rel.length,
    applied: rel.filter((t) => t.status === "applied").length,
    partial: rel.filter((t) => t.status === "partial").length,
  };
}

export type GpuLine = { name: string; vramBytes: number | null; count: number };

type GpuLike = Pick<GpuSpecs, "name" | "dedicatedVramBytes" | "vendorId" | "deviceId" | "subsysId" | "revision">;

/** Identity of an adapter: PCI ids when known (vendor, device, subsystem, revision), else the trimmed lowercase name. */
function gpuKey(g: GpuLike, name: string): string {
  if (g.vendorId !== null && g.deviceId !== null) return `pci:${g.vendorId}:${g.deviceId}:${g.subsysId ?? ""}:${g.revision ?? ""}`;
  return `name:${name.toLowerCase()}`;
}

/** Collapse GPU entries that are the same adapter (same PCI ids, or same name when ids are missing), keeping first-seen order.
 *  Skips entries with an empty/null name. vramBytes = the largest positive dedicatedVramBytes seen, else null. count = entries merged. */
export function uniqueGpuLines(gpus: GpuLike[]): GpuLine[] {
  const out: GpuLine[] = [];
  const index = new Map<string, GpuLine>();
  for (const g of gpus) {
    const name = g.name?.trim() ?? "";
    if (name === "") continue;
    const vram = g.dedicatedVramBytes !== null && g.dedicatedVramBytes > 0 ? g.dedicatedVramBytes : null;
    const key = gpuKey(g, name);
    const hit = index.get(key);
    if (hit) {
      hit.count += 1;
      if (vram !== null && (hit.vramBytes === null || vram > hit.vramBytes)) hit.vramBytes = vram;
    } else {
      const line: GpuLine = { name, vramBytes: vram, count: 1 };
      index.set(key, line);
      out.push(line);
    }
  }
  return out;
}

/** Whole-percent text for a gauge value; "…" while the reading is missing. */
export function usageText(p: number | null): string {
  return p === null ? "…" : `${Math.round(p)}%`;
}

export function formatGhz(mhz: number | null): string {
  return mhz === null ? "—" : `${(mhz / 1000).toFixed(2)} GHz`;
}

export function formatWatts(w: number | null): string {
  return w === null || Number.isNaN(w) ? "—" : `${Math.round(w)} W`;
}

export function formatTempC(c: number | null): string {
  return c === null ? "—" : `${Math.round(c)} °C`;
}

const SIZE_UNITS = ["B", "KB", "MB", "GB", "TB"];

/** "10.1 / 16.0 GB": one shared unit chosen from `total` (same 1024 convention as formatBytes). */
export function formatUsedOf(used: number | null, total: number | null): string {
  if (used === null || total === null) return "—";
  let unit = 0;
  let scale = 1;
  while (total / scale >= 1024 && unit < SIZE_UNITS.length - 1) {
    scale *= 1024;
    unit += 1;
  }
  return `${(used / scale).toFixed(1)} / ${(total / scale).toFixed(1)} ${SIZE_UNITS[unit]}`;
}

/** One-line primary DRAM timings for the Home gauge, or the reason they're unavailable. */
export function timingsText(t: DramTimings | null): string {
  if (t === null) return "…";
  switch (t.status) {
    case "ok":
      if (t.timings === null) return "Timings n/a";
      return `CL${t.timings.cl}-${t.timings.rcdRd}-${t.timings.rp}-${t.timings.ras}${t.verified ? "" : " (unverified)"}`;
    case "pawnIoMissing":
      return "Timings need PawnIO";
    case "notElevated":
      return "Timings need admin";
    case "busy":
      return "Timings busy";
    default:
      return "Timings n/a";
  }
}

/** Second RAM detail column for Home: refresh and secondary timings, in clocks (full ns values are on the Specs page). "…" while loading; empty when the load failed or no timings were read (the column is then not rendered). Null values are skipped. */
export function ramTimingsDetails(t: DramTimings | null, failed: boolean): string[] {
  if (t === null) return failed ? [] : ["…"];
  if (t.status !== "ok" || t.timings === null) return [];
  const { rfc, refi, rc, faw } = t.timings;
  const lines: string[] = [];
  if (rfc !== null) lines.push(`tRFC ${rfc}`);
  if (refi !== null) lines.push(`tREFI ${refi}`);
  if (rc !== null) lines.push(`tRC ${rc}`);
  if (faw !== null) lines.push(`tFAW ${faw}`);
  return lines;
}

/** Home tile size in grid units (width x height). */
export type HomeTileSize = "2x2" | "1x2" | "1x1";
export type HomeSlot =
  | { kind: "page"; page: PageMeta; size: HomeTileSize }
  | { kind: "monitor"; id: "monitor"; label: "Monitor"; size: "2x2" };

/** Home grid order: the Monitor tile and Storage first, then Specs, Network, Security, then the rest. */
export function homeLayout(pages: PageMeta[]): HomeSlot[] {
  const find = (id: string) => pages.find((p) => p.id === id);
  const lead: HomeSlot[] = [{ kind: "monitor", id: "monitor", label: "Monitor", size: "2x2" }];
  const add = (id: string, size: HomeTileSize) => {
    const page = find(id);
    if (page) lead.push({ kind: "page", page, size });
  };
  add("storage", "1x2");
  add("specs", "1x1");
  add("network", "1x1");
  add("security", "1x1");
  const used = new Set(["storage", "specs", "network", "security"]);
  const rest: HomeSlot[] = pages.filter((p) => !used.has(p.id)).map((page) => ({ kind: "page", page, size: "1x1" }));
  return [...lead, ...rest];
}

/** Columns (samples) in the per-thread CPU heatmap; mirrors CPU_THREAD_HISTORY in sysinfo-proc monitor.rs (2 s samples → 60 s). */
export const HEATMAP_COLUMNS = 30;

export function formatMhz(mhz: number | null): string {
  return mhz === null ? "—" : `${Math.round(mhz)} MHz`;
}

/** Heatmap cell colour: blue (idle, faint) to red (busy, solid). */
export function heatFill(pct: number): string {
  const p = Number.isNaN(pct) ? 0 : Math.min(100, Math.max(0, pct)) / 100;
  const hue = Math.round(210 - 210 * p);
  const alpha = Math.round((0.12 + 0.88 * p) * 100) / 100;
  return `hsl(${hue} 85% 50% / ${alpha})`;
}

/** Heatmap height in px for `threads` rows. */
export function heatmapHeight(threads: number): number {
  return Math.min(160, Math.max(64, threads * 4));
}

/** Newest per-thread sample (nulls -> 0), or null when there is none. */
export function latestThreads(history: (number | null)[][]): number[] | null {
  if (history.length === 0) return null;
  return history[history.length - 1].map((v) => v ?? 0);
}

/** Columns of the per-thread grid: balanced rows of at most 8 (<=32 threads) or 16 (more). 0 -> 1. */
export function heatGridColumns(n: number): number {
  if (n <= 0) return 1;
  const cap = n <= 32 ? 8 : 16;
  return Math.ceil(n / Math.ceil(n / cap));
}

export type ThreadGroup = { label: string; threads: number[] };

/** Splits threads 0..n-1 into display groups (CCD / P-E cores). Every thread appears exactly once, ascending within a group. */
export function threadGroups(t: CpuTopology | null, n: number): ThreadGroup[] {
  if (n <= 0) return [];
  const all = Array.from({ length: n }, (_, i) => i);
  const fallback: ThreadGroup[] = [{ label: "", threads: all }];
  if (t === null || !t.supported || t.logicalCount !== n) return fallback;
  const has = (mask: number, i: number) => Math.floor(mask / 2 ** i) % 2 === 1;
  const raw: ThreadGroup[] = [];
  const classes = t.cores.map((c) => c.efficiencyClass);
  const top = Math.max(...classes);
  if (classes.some((c) => c !== top)) {
    const p = all.filter((i) => t.cores.some((c) => c.efficiencyClass === top && has(c.mask, i)));
    const e = all.filter((i) => t.cores.some((c) => c.efficiencyClass !== top && has(c.mask, i)));
    raw.push({ label: "P-cores", threads: p }, { label: "E-cores", threads: e });
  } else if (t.l3Groups.length > 1) {
    const allV = t.l3Groups.every((g) => g.vCache);
    t.l3Groups.forEach((g, k) => {
      raw.push({
        label: `CCD ${k}${g.vCache && !allV ? " · 3D V-Cache" : ""}`,
        threads: all.filter((i) => has(g.mask, i)),
      });
    });
  } else {
    return fallback;
  }
  const seen = new Set<number>();
  const groups: ThreadGroup[] = [];
  for (const g of raw) {
    const threads = g.threads.filter((i) => !seen.has(i));
    threads.forEach((i) => seen.add(i));
    if (threads.length > 0) groups.push({ label: g.label, threads });
  }
  const other = all.filter((i) => !seen.has(i));
  if (other.length > 0) groups.push({ label: "Other", threads: other });
  if (groups.length === 1) return [{ label: "", threads: groups[0].threads }];
  return groups;
}

/** Text colour on a heat cell: dark on strong fills, theme text otherwise. */
export function heatText(pct: number): string {
  return pct >= 45 ? "#111" : "var(--text)";
}

/** DRAM Gear-Down Mode / Command Rate line for the Memory gauge. */
export function gdmCmdText(t: DramTimings | null, failed: boolean): string {
  if (t === null) return failed ? "GDM n/a" : "…";
  if (t.timings === null) return "GDM n/a";
  const flag = (v: boolean | null | undefined) => (v === true ? "on" : v === false ? "off" : "—");
  return `GDM ${flag(t.timings.gdm)} · Cmd2T ${flag(t.timings.cmd2t)}`;
}
