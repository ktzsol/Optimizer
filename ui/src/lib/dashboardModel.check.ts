// Run with `node ui/src/lib/dashboardModel.check.ts` (Node strips the types).
import type { CpuTopology, JournalEntry, ProcessInfo, SecurityStatus, TweakList } from "../bindings";
import {
  HEATMAP_COLUMNS,
  canDefrag,
  defragText,
  formatGhz,
  formatMhz,
  gdmCmdText,
  heatFill,
  heatGridColumns,
  threadGroups,
  heatText,
  latestThreads,
  heatmapHeight,
  formatTempC,
  formatUptime,
  formatUsedOf,
  formatWatts,
  homeLayout,
  isLowSpace,
  lastCompleted,
  mergeActivity,
  percentOf,
  processCardStatus,
  ramTimingsDetails,
  securityCardStatus,
  storageCardStatus,
  summarizeProcesses,
  summarizeSecurity,
  summarizeTweaks,
  timingsText,
  uniqueGpuLines,
  usageText,
} from "./dashboardModel.ts";
import { PAGES } from "./pages.ts";

// No @types/node in the UI project, so the checks use tiny local assertions instead of node:assert.
const assert = {
  equal(a: unknown, b: unknown) {
    if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
  },
  deepEqual(a: unknown, b: unknown) {
    const canon = (v: unknown) =>
      JSON.stringify(v, (_k, val: unknown) =>
        val && typeof val === "object" && !Array.isArray(val)
          ? Object.fromEntries(Object.entries(val).sort(([p], [q]) => (p < q ? -1 : 1)))
          : val,
      );
    const x = canon(a);
    const y = canon(b);
    if (x !== y) throw new Error(`expected ${y}, got ${x}`);
  },
};

// formatUptime
assert.equal(formatUptime(0), "under a minute");
assert.equal(formatUptime(59), "under a minute");
assert.equal(formatUptime(60), "1m");
assert.equal(formatUptime(3599), "59m");
assert.equal(formatUptime(3600), "1h 0m");
assert.equal(formatUptime(86399), "23h 59m");
assert.equal(formatUptime(86400), "1d 0h");
assert.equal(formatUptime(90061), "1d 1h");

// percentOf
assert.equal(percentOf(5, 0), null);
assert.equal(percentOf(5, Number.NaN), null);
assert.equal(percentOf(5, Number.POSITIVE_INFINITY), null);
assert.equal(percentOf(200, 100), 100);
assert.equal(percentOf(25, 100), 25);

// isLowSpace
assert.equal(isLowSpace({ free: 0, total: 0, kind: "fixed" }), false);
assert.equal(isLowSpace({ free: 5, total: 100, kind: "fixed" }), true);
assert.equal(isLowSpace({ free: 50, total: 100, kind: "fixed" }), false);
assert.equal(isLowSpace({ free: 5, total: 100, kind: "optical" }), false);
assert.equal(isLowSpace({ free: 5, total: 100, kind: "removable" }), false);

// journal helpers
function je(id: number, at: number, status = "ok", kind = "k", detail = "d"): JournalEntry {
  return { id, at, kind, targetId: `t${id}`, detail, status, finishedAt: null, message: null };
}
assert.deepEqual(mergeActivity([], [], [], [], 5), []);
const merged = mergeActivity([je(1, 100), je(2, 40)], [je(3, 90)], [je(4, 100, "ok", "tweaks.apply", "x")], [je(5, 95)], 10);
assert.deepEqual(
  merged.map((m) => [m.area, m.id]),
  [["Tweaks", 4], ["Cleanup", 1], ["Interrupts", 5], ["Startup", 3], ["Cleanup", 2]],
);
assert.equal(merged[0].kind, "tweaks.apply");
assert.equal(merged[0].detail, "x");
assert.equal(merged[0].targetId, "t4");
assert.equal(mergeActivity([je(1, 100), je(2, 40)], [je(3, 90)], [], [], 2).length, 2);

assert.equal(lastCompleted([]), null);
assert.equal(lastCompleted([je(1, 500, "pending"), je(2, 400, "failed")]), null);
assert.equal(lastCompleted([je(1, 500, "pending"), je(2, 300), je(3, 200)]), 300);

// summarizeProcesses
function pi(name: string, cpu: number | null, risk: "low" | "medium" | "high"): ProcessInfo {
  return { name, cpuPercent: cpu, risk } as unknown as ProcessInfo;
}
assert.deepEqual(summarizeProcesses([]), { total: 0, flagged: 0, high: 0 });
const ps = summarizeProcesses([
  pi("a", null, "low"),
  pi("b", 5, "medium"),
  pi("c", 5, "high"),
  pi("d", 0.05, "low"),
  pi("e", 9, "low"),
  pi("f", 1, "low"),
  pi("g", 0.1, "low"),
]);
assert.equal(ps.total, 7);
assert.equal(ps.flagged, 2);
assert.equal(ps.high, 1);

// summarizeSecurity
const sec = (id: string, state: "on" | "off" | "unknown"): SecurityStatus => ({ id, state, detail: null, hardwareFix: null });
assert.deepEqual(summarizeSecurity([sec("z", "off"), sec("a", "on"), sec("m", "off"), sec("q", "unknown")]), {
  on: 1,
  off: 2,
  unknown: 1,
  offIds: ["z", "m"],
});
assert.deepEqual(summarizeSecurity([]), { on: 0, off: 0, unknown: 0, offIds: [] });

// summarizeTweaks
const tw = (category: string, status: string) => ({ category, status }) as unknown as TweakList["tweaks"][number];
assert.deepEqual(
  summarizeTweaks([
    tw("privacy", "applied"),
    tw("ui", "partial"),
    tw("gaming", "notApplied"),
    tw("security", "applied"),
    tw("network", "notApplicable"),
  ]),
  { applied: 1, partial: 1, applicable: 3 },
);

// uniqueGpuLines
const gpu = (name: string | null, vram: number | null, ids: [number, number, number, number] | null = [0x10de, 0x2c02, 1, 1]) => ({
  name,
  dedicatedVramBytes: vram,
  vendorId: ids ? ids[0] : null,
  deviceId: ids ? ids[1] : null,
  subsysId: ids ? ids[2] : null,
  revision: ids ? ids[3] : null,
});
assert.deepEqual(uniqueGpuLines([gpu("RTX 5080", 100), gpu("RTX 5080", 100)]), [{ name: "RTX 5080", vramBytes: 100, count: 2 }]);
assert.deepEqual(uniqueGpuLines([gpu("RTX 5080", 5, null), gpu("  rtx 5080 ", 9, null)]), [{ name: "RTX 5080", vramBytes: 9, count: 2 }]);
assert.deepEqual(uniqueGpuLines([gpu("", 5), gpu(null, 5), gpu("   ", 5)]), []);
assert.equal(uniqueGpuLines([gpu("A", 0), gpu("A", null)])[0].vramBytes, null);
assert.equal(uniqueGpuLines([gpu("A", 0), gpu("A", 7), gpu("A", 3)])[0].vramBytes, 7);
// same ids but a differently spelled name still collapse (identity wins over the name)
assert.equal(uniqueGpuLines([gpu("NVIDIA RTX 5080", 1), gpu("RTX 5080", 1)]).length, 1);
// first-seen order and distinct GPUs stay separate
assert.deepEqual(
  uniqueGpuLines([gpu("iGPU", 1, [0x1002, 0x164e, 1, 1]), gpu("dGPU", 2), gpu("iGPU", 1, [0x1002, 0x164e, 1, 1])]).map((g) => [g.name, g.count]),
  [["iGPU", 2], ["dGPU", 1]],
);
assert.equal(uniqueGpuLines([gpu("A", 1, [1, 2, 3, 4]), gpu("A", 1, [1, 2, 3, 5])]).length, 2);

// card header statuses: only bad/warn, healthy and unknown-data cards get none
const procSum = (flagged: number, high: number) => ({ total: 10, flagged, high });
assert.equal(processCardStatus(null), null);
assert.equal(processCardStatus(procSum(0, 0)), null);
assert.deepEqual(processCardStatus(procSum(3, 0)), { tone: "warn", text: "3 flagged" });
assert.deepEqual(processCardStatus(procSum(3, 1)), { tone: "bad", text: "3 flagged · 1 high risk" });
const mkDrive = (free: number, total: number, kind = "fixed") => ({ id: "C:", label: "", kind, total, free, used: total - free, isSystem: true }) as never;
assert.equal(storageCardStatus(null), null);
assert.equal(storageCardStatus([]), null);
assert.equal(storageCardStatus([mkDrive(50, 100)]), null);
assert.deepEqual(storageCardStatus([mkDrive(50, 100), mkDrive(5, 100)]), { tone: "bad", text: "Low space" });
assert.equal(storageCardStatus([mkDrive(1, 100, "removable")]), null);
const secSum = (on: number, off: number, unknown: number) => ({ on, off, unknown, offIds: [] });
assert.equal(securityCardStatus(null), null);
assert.equal(securityCardStatus(secSum(5, 0, 0)), null);
assert.deepEqual(securityCardStatus(secSum(5, 0, 2)), { tone: "warn", text: "2 unknown" });
assert.deepEqual(securityCardStatus(secSum(5, 1, 2)), { tone: "bad", text: "1 off" });

// gauge formatters
assert.equal(usageText(null), "…");
assert.equal(usageText(41.6), "42%");
assert.equal(formatGhz(null), "—");
assert.equal(formatGhz(4920), "4.92 GHz");
assert.equal(formatTempC(null), "—");
assert.equal(formatTempC(54.4), "54 °C");
assert.equal(formatWatts(null), "—");
assert.equal(formatWatts(NaN), "—");
assert.equal(formatWatts(84.6), "85 W");
assert.equal(formatWatts(0), "0 W");
const GB = 1024 ** 3;
assert.equal(formatUsedOf(10.1 * GB, 16 * GB), "10.1 / 16.0 GB");
assert.equal(formatUsedOf(0.4 * GB, 16 * GB), "0.4 / 16.0 GB");
assert.equal(formatUsedOf(null, 16 * GB), "—");
assert.equal(formatUsedOf(1 * GB, null), "—");
assert.equal(formatUsedOf(null, null), "—");
assert.equal(formatUsedOf(512 * 1024 ** 2, 768 * 1024 ** 2), "512.0 / 768.0 MB");

// timingsText
const dram = (status: string, extra: Record<string, unknown> = {}) => ({ status, timings: null, verified: true, ...extra }) as never;
const set = { cl: 16, rcdRd: 18, rp: 18, ras: 36 };
assert.equal(timingsText(null), "…");
assert.equal(timingsText(dram("ok", { timings: set })), "CL16-18-18-36");
assert.equal(timingsText(dram("ok", { timings: set, verified: false })), "CL16-18-18-36 (unverified)");
assert.equal(timingsText(dram("ok")), "Timings n/a");
assert.equal(timingsText(dram("pawnIoMissing")), "Timings need PawnIO");
assert.equal(timingsText(dram("notElevated")), "Timings need admin");
assert.equal(timingsText(dram("busy")), "Timings busy");
assert.equal(timingsText(dram("unsupported")), "Timings n/a");
assert.equal(timingsText(dram("failed")), "Timings n/a");

// ramTimingsDetails
assert.deepEqual(ramTimingsDetails(null, false), ["…"]);
assert.deepEqual(ramTimingsDetails(null, true), []);
assert.deepEqual(ramTimingsDetails(dram("busy"), false), []);
assert.deepEqual(ramTimingsDetails(dram("ok"), false), []);
assert.deepEqual(
  ramTimingsDetails(dram("ok", { dataRateMts: 6000, timings: { ...set, rfc: 884, refi: 65535, rc: 84, faw: 32 } }), false),
  ["tRFC 884", "tREFI 65535", "tRC 84", "tFAW 32"],
);
assert.deepEqual(
  ramTimingsDetails(dram("ok", { dataRateMts: null, timings: { ...set, rfc: 884, refi: 65535, rc: null, faw: null } }), false),
  ["tRFC 884", "tREFI 65535"],
);
assert.deepEqual(
  ramTimingsDetails(dram("ok", { dataRateMts: 4800, timings: { ...set, rfc: null, refi: null, rc: null, faw: null } }), false),
  [],
);

// homeLayout
const layout = homeLayout(PAGES);
const slotKey = (s: ReturnType<typeof homeLayout>[number]) => `${s.kind === "page" ? s.page.id : s.id}/${s.size}`;
assert.deepEqual(layout.slice(0, 5).map(slotKey), ["monitor/2x2", "storage/1x2", "specs/1x1", "network/1x1", "security/1x1"]);
assert.equal(layout[0].kind, "monitor");
assert.equal(layout[3].kind, "page");
assert.deepEqual(
  layout.slice(5).map(slotKey),
  ["setup", "updates", "cleanup", "startup", "processes", "tweaks", "services", "usb", "interrupts", "settings"].map((id) => `${id}/1x1`),
);
assert.deepEqual(
  layout.flatMap((s) => (s.kind === "page" ? [s.page.id] : [])).sort(),
  PAGES.map((p) => p.id).sort(),
);
assert.equal(layout.length, PAGES.length + 1);
const noStorage = homeLayout(PAGES.filter((p) => p.id !== "storage"));
assert.equal(noStorage[2].kind, "page");
assert.equal(noStorage[2].kind === "page" && noStorage[2].page.id, "network");
assert.equal(noStorage.some((s) => s.kind === "page" && s.page.id === "storage"), false);

// monitor helpers
assert.equal(HEATMAP_COLUMNS, 30);
assert.equal(formatMhz(null), "—");
assert.equal(formatMhz(18001), "18001 MHz");
assert.equal(formatMhz(405.4), "405 MHz");
assert.equal(heatFill(0), "hsl(210 85% 50% / 0.12)");
assert.equal(heatFill(100), "hsl(0 85% 50% / 1)");
assert.equal(heatFill(150), heatFill(100));
assert.equal(heatFill(-1), heatFill(0));
assert.equal(heatFill(Number.NaN), heatFill(0));
assert.equal(heatmapHeight(0), 64);
assert.equal(heatmapHeight(32), 128);
assert.equal(heatmapHeight(64), 160);
const gdmDram = (timings: unknown) => ({ status: "ok", timings, verified: true }) as never;
assert.equal(gdmCmdText(null, false), "…");
assert.equal(gdmCmdText(null, true), "GDM n/a");
assert.equal(gdmCmdText(gdmDram(null), false), "GDM n/a");
assert.equal(gdmCmdText(gdmDram({ gdm: false, cmd2t: false }), false), "GDM off · Cmd2T off");
assert.equal(gdmCmdText(gdmDram({ gdm: true, cmd2t: null }), false), "GDM on · Cmd2T —");
assert.equal(gdmCmdText(gdmDram({}), false), "GDM — · Cmd2T —");

assert.equal(latestThreads([]), null);
assert.deepEqual(latestThreads([[1, null], [50, 60]]), [50, 60]);
assert.deepEqual(latestThreads([[null, 7]]), [0, 7]);
for (const [n, c] of [[0, 1], [4, 4], [12, 6], [16, 8], [24, 8], [32, 8], [48, 16], [64, 16], [128, 16]]) {
  assert.equal(heatGridColumns(n), c);
}
const rng = (a: number, b: number) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
const topo = (n: number, l3: [number, boolean][], cores: [number, number][]): CpuTopology => ({
  logicalCount: n,
  groupCount: 1,
  activeMask: 0,
  supported: true,
  l3Groups: l3.map(([mask, vCache]) => ({ mask, sizeBytes: 0, vCache })),
  cores: cores.map(([mask, efficiencyClass]) => ({ mask, efficiencyClass })),
});
const pairs = (k: number): [number, number][] => rng(0, k - 1).map((i) => [3 * 2 ** (2 * i), 0]);
const x3d = topo(32, [[0xffff, true], [0xffff0000, false]], pairs(16));
const x3dGroups = [{ label: "CCD 0 · 3D V-Cache", threads: rng(0, 15) }, { label: "CCD 1", threads: rng(16, 31) }];
assert.deepEqual(threadGroups(x3d, 32), x3dGroups);
// Real values probed on the Ryzen 9 9950X3D (masks 65535 / 4294901760, 16 cores of 2 threads).
assert.deepEqual(
  threadGroups(topo(32, [[65535, true], [4294901760, false]], pairs(16)), 32),
  x3dGroups,
);
assert.deepEqual(threadGroups(topo(32, [[0xffff, true], [0xffff0000, true]], pairs(16)), 32), [
  { label: "CCD 0", threads: rng(0, 15) },
  { label: "CCD 1", threads: rng(16, 31) },
]);
const hybridCores: [number, number][] = [
  ...rng(0, 7).map((k): [number, number] => [3 * 2 ** (2 * k), 1]),
  ...rng(0, 7).map((k): [number, number] => [2 ** (16 + k), 0]),
];
assert.deepEqual(threadGroups(topo(24, [[0xffffff, false]], hybridCores), 24), [
  { label: "P-cores", threads: rng(0, 15) },
  { label: "E-cores", threads: rng(16, 23) },
]);
assert.deepEqual(threadGroups(topo(40, [[2 ** 20 - 1, false], [2 ** 40 - 1 - (2 ** 20 - 1), false]], pairs(20)), 40), [
  { label: "CCD 0", threads: rng(0, 19) },
  { label: "CCD 1", threads: rng(20, 39) },
]);
assert.deepEqual(threadGroups(topo(16, [[0xffff, false]], pairs(8)), 16), [{ label: "", threads: rng(0, 15) }]);
assert.deepEqual(threadGroups(null, 16), [{ label: "", threads: rng(0, 15) }]);
assert.deepEqual(threadGroups({ ...x3d, supported: false }, 32), [{ label: "", threads: rng(0, 31) }]);
assert.deepEqual(threadGroups(topo(8, [[0xf, false], [0xf0, false]], pairs(4)), 16), [{ label: "", threads: rng(0, 15) }]);
assert.deepEqual(threadGroups(topo(4, [[0b0011, false], [0b0100, false]], pairs(2)), 4), [
  { label: "CCD 0", threads: [0, 1] },
  { label: "CCD 1", threads: [2] },
  { label: "Other", threads: [3] },
]);
assert.deepEqual(threadGroups(x3d, 0), []);
assert.equal(heatText(0), "var(--text)");
assert.equal(heatText(44), "var(--text)");
assert.equal(heatText(45), "#111");
assert.equal(heatText(100), "#111");

// canDefrag
assert.equal(canDefrag({ kind: "fixed", media: "hdd", fs: "NTFS" }), true);
assert.equal(canDefrag({ kind: "fixed", media: "hdd", fs: "ntfs" }), true);
assert.equal(canDefrag({ kind: "fixed", media: "hdd", fs: "exFAT" }), false);
assert.equal(canDefrag({ kind: "fixed", media: "ssd", fs: "NTFS" }), false);
assert.equal(canDefrag({ kind: "fixed", media: "unknown", fs: "NTFS" }), false);
assert.equal(canDefrag({ kind: "removable", media: "hdd", fs: "NTFS" }), false);
assert.equal(canDefrag({ kind: "network", media: "unknown", fs: "NTFS" }), false);

// defragText
assert.equal(defragText({ driveId: "E:", state: "running", percent: null, error: null }), "Defragmenting…");
assert.equal(defragText({ driveId: "E:", state: "running", percent: 42, error: null }), "Defragmenting… 42%");
assert.equal(defragText({ driveId: "E:", state: "done", percent: 100, error: null }), "Defragmentation finished");
assert.equal(defragText({ driveId: "E:", state: "failed", percent: null, error: "boom" }), "boom");
assert.equal(defragText({ driveId: "E:", state: "failed", percent: null, error: null }), "Defragmentation failed");

console.log("dashboardModel checks passed");
