// Run with `node ui/src/lib/hwLiveModel.check.ts` (Node strips the types).
import type { CpuDetails, CpuLive, DiskInfo, DiskLive, GpuLive, GpuSensors, MemoryDetails, MemoryLive, NvmeHealthLog, SensorAccess, SmuLive, SmuReadings } from "../bindings";
import { readAtText } from "./hwDetailsModel.ts";
import {
  LIVE_HOLD_TICKS,
  applyDiskRejected,
  applyDiskSample,
  applyRejected,
  applySample,
  applyStatusSample,
  createLiveGate,
  emptyLive,
  isLive,
  isNvmeDisk,
  liveStatusText,
  mergeCpu,
  mergeDisk,
  mergeGpus,
  mergeMemory,
  mergeSmu,
  memoryPollStops,
  gpuLivePolls,
  SNAPSHOT_BUSY_RETRY,
  snapshotRetryDue,
  staleDiskLive,
  type DiskLiveMap,
  type LiveState,
} from "./hwLiveModel.ts";

const assert = {
  equal(a: unknown, b: unknown) {
    if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
  },
  deepEqual(a: unknown, b: unknown) {
    const x = JSON.stringify(a);
    const y = JSON.stringify(b);
    if (x !== y) throw new Error(`expected ${y}, got ${x}`);
  },
};

// --- fixtures
const core = (n: number, clockMhz: number | null = 4500) => ({
  core: n, logicalCpus: [n * 2, n * 2 + 1], clockMhz, effectiveClockMhz: null, activePct: 10, tempC: null, powerW: null, voltageV: null,
});
const smuLive = (over: Partial<SmuLive> = {}): SmuLive => ({
  pptW: 80, tdcA: 50, edcA: 90, thmC: 60, socPowerW: 20, vddVidV: 1.2, vddcrVddV: 1.1, vddcrSocV: 1.0, vddMiscV: 0.9, cldoVddpV: 0.8,
  vddgIodV: 0.95, vddgCcdV: 0.9, iodHotspotC: 55, ccdL3TempsC: [50, null], ...over,
});
const smuSnap = (over: Partial<SmuReadings> = {}): SmuReadings => ({
  pptLimitW: 142, pptW: 1, tdcLimitA: 95, tdcA: 1, edcLimitA: 140, edcA: 1, thmLimitC: 95, thmC: 1, socPowerW: 1,
  vddVidV: 1, vddcrVddV: 1, vddcrSocV: 1, vddMiscV: 1, cldoVddpV: 1, vddgIodV: 1, vddgCcdV: 1,
  fclkMhz: 2000, uclkMhz: 3000, mclkMhz: 3000, iodHotspotC: 1, ccdL3TempsC: [1], ...over,
});
const cpuSnap = (over: Partial<CpuDetails> = {}): CpuDetails => ({
  microcodeRevision: 0xa601203, sensorStatus: "ok", cores: [core(0, 1)], ccdTemps: [{ ccd: 0, tempC: 1 }], pmTableVersion: 0x540004,
  smu: smuSnap(), intelLimits: { pl1W: 125, pl2W: null, pl1Enabled: true, pl2Enabled: false, pl1WindowS: 28, pl2WindowS: null, locked: false }, ...over,
});
const cpuLive = (over: Partial<CpuLive> = {}): CpuLive => ({
  sensorStatus: "ok", cores: [core(0), core(1)], ccdTemps: [{ ccd: 0, tempC: 66 }], smu: smuLive(), ...over,
});
const status = (sensorStatus: SensorAccess): CpuLive => cpuLive({ sensorStatus });

// --- applyStatusSample
{
  const t0 = 1000;
  const s0: LiveState<CpuLive> = emptyLive();
  assert.deepEqual(s0, { data: null, at: null, held: 0, error: null });
  const ok1 = applyStatusSample(s0, status("ok"), t0);
  assert.equal(ok1.data?.sensorStatus, "ok");
  assert.equal(ok1.at, t0);
  assert.equal(ok1.held, 0);
  // busy keeps the last good values and counts
  const b1 = applyStatusSample(ok1, status("busy"), 2000);
  assert.equal(b1.data, ok1.data);
  assert.equal(b1.at, t0);
  assert.equal(b1.held, 1);
  const b2 = applyStatusSample(b1, status("busy"), 3000);
  assert.equal(b2.held, 2);
  // a later ok replaces it and resets held
  const ok2 = applyStatusSample(b2, status("ok"), 4000);
  assert.equal(ok2.at, 4000);
  assert.equal(ok2.held, 0);
  // busy with no previous data: nothing shown yet, but counted
  const nb = applyStatusSample(s0, status("busy"), 1000);
  assert.equal(nb.data, null);
  assert.equal(nb.at, null);
  assert.equal(nb.held, 1);
  // busy clears an earlier error
  assert.equal(applyStatusSample(applyRejected(ok1, "boom"), status("busy"), 5000).error, null);

  // failed is held for LIVE_HOLD_TICKS ticks, with previous data ...
  let s = ok1;
  for (let i = 1; i <= LIVE_HOLD_TICKS; i++) {
    s = applyStatusSample(s, status("failed"), 10_000 + i);
    assert.equal(s.data, ok1.data);
    assert.equal(s.at, t0);
    assert.equal(s.held, i);
  }
  // ... and then shown
  s = applyStatusSample(s, status("failed"), 20_000);
  assert.equal(s.data?.sensorStatus, "failed");
  assert.equal(s.at, 20_000);
  assert.equal(s.held, 0);
  // a failed sample on screen is replaced by the next failed sample at once (no endless hold)
  const f2 = applyStatusSample(s, status("failed"), 21_000);
  assert.equal(f2.at, 21_000);
  assert.equal(f2.held, 0);
  // ... and without previous data
  let n: LiveState<CpuLive> = s0;
  for (let i = 1; i <= LIVE_HOLD_TICKS; i++) {
    n = applyStatusSample(n, status("failed"), 30_000 + i);
    assert.equal(n.data, null);
    assert.equal(n.at, null);
    assert.equal(n.held, i);
  }
  n = applyStatusSample(n, status("failed"), 40_000);
  assert.equal(n.data?.sensorStatus, "failed");
  assert.equal(n.at, 40_000);
  // notElevated, pawnIoMissing and unsupported are shown at once
  for (const st of ["notElevated", "pawnIoMissing", "unsupported"] as const) {
    const x = applyStatusSample(ok1, status(st), 50_000);
    assert.equal(x.data?.sensorStatus, st);
    assert.equal(x.at, 50_000);
    assert.equal(x.held, 0);
  }
  // an ok sample after a held failure resets the count
  assert.equal(applyStatusSample(applyStatusSample(ok1, status("failed"), 1), status("ok"), 2).held, 0);
}

// --- applySample / applyRejected
{
  const g = applySample(emptyLive<GpuLive[]>(), [], 7);
  assert.deepEqual(g, { data: [], at: 7, held: 0, error: null });
  const rej = applyRejected(g, "gpu_live failed");
  assert.equal(rej.data, g.data);
  assert.equal(rej.at, 7);
  assert.equal(rej.held, 1);
  assert.equal(rej.error, "gpu_live failed");
  assert.equal(applyRejected(rej, "again").held, 2);
  const back = applySample(rej, [], 9);
  assert.equal(back.error, null);
  assert.equal(back.held, 0);
  const rejEmpty = applyRejected(emptyLive<GpuLive[]>(), "x");
  assert.equal(rejEmpty.data, null);
  assert.equal(rejEmpty.at, null);
}

// --- isLive / liveStatusText
{
  assert.equal(isLive({ at: 1, held: LIVE_HOLD_TICKS }), true);
  assert.equal(isLive({ at: 1, held: LIVE_HOLD_TICKS + 1 }), false);
  assert.equal(isLive({ at: null, held: 0 }), false);
  assert.equal(liveStatusText(null, true), null);
  assert.equal(liveStatusText(undefined, true), null);
  assert.equal(liveStatusText({ at: null, held: 2 }, true), null);
  assert.equal(liveStatusText({ at: 5000, held: 0 }, true), "Live");
  assert.equal(liveStatusText({ at: 5000, held: LIVE_HOLD_TICKS }, true), "Live");
  assert.equal(liveStatusText({ at: 5000, held: LIVE_HOLD_TICKS + 1 }, true), readAtText(5000));
  assert.equal(liveStatusText({ at: 5000, held: 0 }, false), readAtText(5000));
  assert.equal(readAtText(5000)?.startsWith("Read at "), true);
}

// --- mergeSmu / mergeCpu
{
  const m = mergeSmu(smuSnap(), smuLive());
  assert.deepEqual(m, {
    pptLimitW: 142, tdcLimitA: 95, edcLimitA: 140, thmLimitC: 95, fclkMhz: 2000, uclkMhz: 3000, mclkMhz: 3000,
    pptW: 80, tdcA: 50, edcA: 90, thmC: 60, socPowerW: 20, vddVidV: 1.2, vddcrVddV: 1.1, vddcrSocV: 1.0, vddMiscV: 0.9, cldoVddpV: 0.8,
    vddgIodV: 0.95, vddgCcdV: 0.9, iodHotspotC: 55, ccdL3TempsC: [50, null],
  });
  // every SmuReadings field is accounted for
  assert.deepEqual(Object.keys(m ?? {}).sort(), Object.keys(smuSnap()).sort());
  assert.equal(mergeSmu(null, null), null);
  // live smu null with a snapshot smu: limits and clocks stay, every live field is null
  const lim = mergeSmu(smuSnap(), null);
  assert.equal(lim?.pptLimitW, 142);
  assert.equal(lim?.fclkMhz, 2000);
  assert.equal(lim?.pptW, null);
  assert.equal(lim?.vddgCcdV, null);
  assert.deepEqual(lim?.ccdL3TempsC, []);
  // no snapshot smu, a live one: limits and clocks null
  const noSnap = mergeSmu(null, smuLive());
  assert.equal(noSnap?.pptLimitW, null);
  assert.equal(noSnap?.mclkMhz, null);
  assert.equal(noSnap?.pptW, 80);

  const snap = cpuSnap();
  const c = mergeCpu(snap, cpuLive());
  assert.equal(c?.microcodeRevision, snap.microcodeRevision);
  assert.equal(c?.pmTableVersion, snap.pmTableVersion);
  assert.equal(c?.intelLimits, snap.intelLimits);
  assert.equal(c?.cores.length, 2);
  assert.deepEqual(c?.ccdTemps, [{ ccd: 0, tempC: 66 }]);
  assert.equal(c?.smu?.pptLimitW, 142);
  assert.equal(c?.smu?.pptW, 80);
  assert.equal(c?.smu?.fclkMhz, 2000);
  assert.equal(snap.smu?.pptW, 1); // the snapshot is not modified
  assert.equal(mergeCpu(null, cpuLive()), null);
  assert.equal(mergeCpu(snap, null), snap);
  // a live sample without smu keeps limits and clocks
  const noSmu = mergeCpu(snap, cpuLive({ smu: null }));
  assert.equal(noSmu?.smu?.pptLimitW, 142);
  assert.equal(noSmu?.smu?.mclkMhz, 3000);
  assert.equal(noSmu?.smu?.pptW, null);
  // no smu anywhere: stays null
  assert.equal(mergeCpu(cpuSnap({ smu: null }), cpuLive({ smu: null }))?.smu, null);
  // a non-ok live status wins
  const failed = mergeCpu(snap, cpuLive({ sensorStatus: "notElevated", ccdTemps: [], smu: null }));
  assert.equal(failed?.sensorStatus, "notElevated");
  assert.deepEqual(failed?.ccdTemps, []);
}

// --- mergeMemory
{
  const snap: MemoryDetails = { slots: [], sensorStatus: "ok", moduleTemps: [{ address: 0x18, tempC: 30 }] } as unknown as MemoryDetails;
  const live: MemoryLive = { sensorStatus: "ok", moduleTemps: [{ address: 0x18, tempC: 41 }] } as unknown as MemoryLive;
  const m = mergeMemory(snap, live);
  assert.deepEqual(m?.moduleTemps, live.moduleTemps);
  assert.equal(m?.slots, snap.slots);
  assert.equal(mergeMemory(snap, null), snap);
  assert.equal(mergeMemory(null, live), null);
  assert.equal(mergeMemory(snap, { sensorStatus: "notElevated", moduleTemps: [] })?.sensorStatus, "notElevated");
}

// --- mergeGpus
{
  const gs = (over: Partial<GpuSensors>): GpuSensors => ({
    name: "GPU", vendorId: 0x10de, deviceId: 0x2684, subsysId: null, pciBus: 1, pciDevice: 0, pciFunction: 0,
    tempC: 1, hotspotC: 2, powerW: 3, fanRpm: 4, fanPct: 5, voltageMv: 6, ...over,
  });
  const gl = (over: Partial<GpuLive>): GpuLive => ({
    vendorId: 0x10de, deviceId: 0x2684, pciBus: 1, pciDevice: 0, pciFunction: 0,
    tempC: 50, hotspotC: 60, powerW: 100, fanRpm: 1200, fanPct: 40, voltageMv: 900, ...over,
  });
  // PCI match with swapped order
  const snap = [gs({ name: "A", pciBus: 1 }), gs({ name: "B", vendorId: 0x1002, deviceId: 0x744c, pciBus: 3 })];
  const live = [gl({ vendorId: 0x1002, deviceId: 0x744c, pciBus: 3, tempC: 70 }), gl({ pciBus: 1, tempC: 55 })];
  const m = mergeGpus(snap, live);
  assert.equal(m?.[0].name, "A");
  assert.equal(m?.[0].tempC, 55);
  assert.equal(m?.[1].name, "B");
  assert.equal(m?.[1].tempC, 70);
  assert.equal(m?.[1].vendorId, 0x1002);
  // index fallback (no PCI location) needs equal vendor and device ids
  const noPci = [gs({ pciBus: null, pciDevice: null, pciFunction: null })];
  assert.equal(mergeGpus(noPci, [gl({ pciBus: null, pciDevice: null, pciFunction: null, tempC: 61 })])?.[0].tempC, 61);
  assert.equal(mergeGpus(noPci, [gl({ pciBus: null, pciDevice: null, pciFunction: null, deviceId: 1, tempC: 61 })])?.[0].tempC, null);
  // no match: six nulls, identity untouched
  const none = mergeGpus([gs({ pciBus: 9 })], [gl({ pciBus: 1, deviceId: 5 })]);
  assert.deepEqual(
    [none?.[0].tempC, none?.[0].hotspotC, none?.[0].powerW, none?.[0].fanRpm, none?.[0].fanPct, none?.[0].voltageMv],
    [null, null, null, null, null, null],
  );
  assert.equal(none?.[0].name, "GPU");
  assert.deepEqual(mergeGpus([gs({})], [])?.[0].tempC, null);
  // null stays null, 0 RPM stays 0
  const fan = mergeGpus([gs({})], [gl({ fanRpm: 0, fanPct: 0, hotspotC: null })]);
  assert.equal(fan?.[0].fanRpm, 0);
  assert.equal(fan?.[0].fanPct, 0);
  assert.equal(fan?.[0].hotspotC, null);
  // live entries without a snapshot entry are ignored
  assert.equal(mergeGpus([gs({})], [gl({}), gl({ pciBus: 7 })])?.length, 1);
  assert.equal(mergeGpus(null, [gl({})]), null);
  assert.equal(mergeGpus(snap, null), snap);
}

// --- drives
{
  const log = (temp: number | null): NvmeHealthLog => ({ compositeTempC: temp } as unknown as NvmeHealthLog);
  const info = (over: Partial<DiskInfo> = {}): DiskInfo => ({ diskNumber: 0, interface: "NVMe", nvmeLog: log(30), ...over }) as unknown as DiskInfo;
  const empty: DiskLiveMap = new Map();
  const s1 = applyDiskSample(empty, [{ diskNumber: 0, health: log(41) }, { diskNumber: 2, health: null }] as DiskLive[], 100);
  assert.equal(s1.size, 1); // a drive that never had a log stays absent
  assert.equal(s1.get(0)?.health.compositeTempC, 41);
  assert.equal(s1.get(0)?.at, 100);
  assert.equal(s1.get(0)?.held, 0);
  // null health keeps the last log and counts
  const s2 = applyDiskSample(s1, [{ diskNumber: 0, health: null }], 200);
  assert.equal(s2.get(0)?.health.compositeTempC, 41);
  assert.equal(s2.get(0)?.at, 100);
  assert.equal(s2.get(0)?.held, 1);
  // a drive the sample does not list is kept and counted
  const s3 = applyDiskSample(s2, [], 300);
  assert.equal(s3.get(0)?.held, 2);
  // a new log resets it
  const s4 = applyDiskSample(s3, [{ diskNumber: 0, health: log(43) }], 400);
  assert.equal(s4.get(0)?.held, 0);
  assert.equal(s4.get(0)?.health.compositeTempC, 43);
  assert.equal(s1.get(0)?.held, 0); // earlier maps are not modified
  // rejected counts every entry
  const r = applyDiskRejected(s4);
  assert.equal(r.get(0)?.held, 1);
  assert.equal(r.get(0)?.at, 400);
  assert.equal(applyDiskRejected(empty).size, 0);

  // mergeDisk
  const i0 = info();
  assert.equal(mergeDisk(i0, empty), i0);
  assert.equal(mergeDisk(null, s4), null);
  assert.equal(mergeDisk(info({ diskNumber: null }), s4)?.nvmeLog?.compositeTempC, 30);
  assert.equal(mergeDisk(info({ diskNumber: 5 }), s4)?.nvmeLog?.compositeTempC, 30);
  const merged = mergeDisk(i0, s4);
  assert.equal(merged?.nvmeLog?.compositeTempC, 43);
  assert.equal(merged?.interface, "NVMe");
  assert.equal(i0.nvmeLog?.compositeTempC, 30);

  // isNvmeDisk
  assert.equal(isNvmeDisk(info()), true);
  assert.equal(isNvmeDisk(info({ interface: " nvme " })), true);
  assert.equal(isNvmeDisk(info({ interface: "SATA" })), false);
  assert.equal(isNvmeDisk(info({ interface: null })), false);
  assert.equal(isNvmeDisk(info({ diskNumber: null })), false);
  assert.equal(isNvmeDisk(null), false);

  // staleDiskLive: an empty map is returned as it is
  assert.equal(staleDiskLive(empty), empty);
  // a live entry stops counting as live while its poll is off, and says "Read at"
  const stale = staleDiskLive(s4);
  assert.equal(stale === s4, false);
  const e0 = stale.get(0);
  assert.equal(e0?.held, LIVE_HOLD_TICKS + 1);
  assert.equal(e0 !== undefined && isLive(e0), false);
  assert.equal(liveStatusText(e0, true), readAtText(400));
  assert.equal(s4.get(0)?.held, 0); // the earlier map is not modified
  assert.equal(stale.get(0)?.health.compositeTempC, 43); // the kept log stays
  // an already-stale map is returned as it is
  assert.equal(staleDiskLive(stale), stale);
  // the next delivered sample with a health log makes the drive live again
  const back = applyDiskSample(stale, [{ diskNumber: 0, health: log(44) }] as DiskLive[], 500);
  const eb = back.get(0);
  assert.equal(eb?.held, 0);
  assert.equal(eb !== undefined && isLive(eb), true);
  assert.equal(liveStatusText(eb, true), "Live");
}

// --- memoryPollStops
{
  const stops: [SensorAccess | null | undefined, boolean][] = [
    ["ok", false],
    ["busy", false],
    ["failed", false],
    ["pawnIoMissing", false],
    ["unsupported", true],
    ["notElevated", true],
    [null, false],
    [undefined, false],
  ];
  for (const [st, want] of stops) assert.equal(memoryPollStops(st), want);
}

// --- gpuLivePolls
{
  assert.equal(gpuLivePolls(null), false);
  assert.equal(gpuLivePolls(undefined), false);
  assert.equal(gpuLivePolls([]), false);
  assert.equal(gpuLivePolls([{}]), true);
  assert.equal(gpuLivePolls([{}, {}]), true);
}

// --- snapshotRetryDue
{
  const src = (over: { data?: { sensorStatus: SensorAccess } | null; error?: string | null; loading?: boolean } = {}) => ({
    data: { sensorStatus: "busy" as SensorAccess },
    error: null as string | null,
    loading: false,
    ...over,
  });
  assert.equal(SNAPSHOT_BUSY_RETRY.max, 2);
  assert.equal(snapshotRetryDue(src(), true, 2), true);
  assert.equal(snapshotRetryDue(src(), true, 1), true);
  for (const st of ["ok", "failed", "notElevated", "unsupported", "pawnIoMissing"] as const) {
    assert.equal(snapshotRetryDue(src({ data: { sensorStatus: st } }), true, 2), false);
  }
  assert.equal(snapshotRetryDue(src({ data: null }), true, 2), false);
  assert.equal(snapshotRetryDue(src({ loading: true }), true, 2), false);
  assert.equal(snapshotRetryDue(src({ error: "boom" }), true, 2), false);
  assert.equal(snapshotRetryDue(src(), false, 2), false);
  assert.equal(snapshotRetryDue(src(), true, 0), false);
}

// --- createLiveGate (async: top-level await, so a failed assert exits non-zero)
{
  const timers: (() => void)[] = [];
  const gate = createLiveGate(1000, (fn) => {
    timers.push(fn);
  });
  let calls = 0;
  let release: (v: number) => void = () => {};
  const first = gate(() => {
    calls++;
    return new Promise<number>((resolve) => {
      release = resolve;
    });
  });
  assert.equal(calls, 1);
  assert.equal(timers.length, 1);
  // a second call while the first is pending: not started
  const second = await gate(() => {
    calls++;
    return Promise.resolve(2);
  });
  assert.equal(second, null);
  assert.equal(calls, 1);
  release(7);
  assert.deepEqual(await first, { status: "fulfilled", value: 7 });
  // settled, but the timer has not run yet: not started
  const tooSoon = await gate(() => {
    calls++;
    return Promise.resolve(3);
  });
  assert.equal(tooSoon, null);
  assert.equal(calls, 1);
  // after the timer ran: started
  timers.shift()?.();
  const third = await gate(() => {
    calls++;
    return Promise.resolve(4);
  });
  assert.deepEqual(third, { status: "fulfilled", value: 4 });
  assert.equal(calls, 2);
  assert.equal(timers.length, 1);

  // a rejecting call: reported as rejected, the gate reopens after the timer
  timers.shift()?.();
  const rej = await gate(() => Promise.reject(new Error("boom")));
  assert.equal(rej?.status, "rejected");
  assert.equal(await gate(() => Promise.resolve(5)), null);
  timers.shift()?.();
  assert.deepEqual(await gate(() => Promise.resolve(6)), { status: "fulfilled", value: 6 });

  // a synchronously throwing call: reported as rejected, no throw, the gate reopens after the timer
  timers.shift()?.();
  const thrown = await gate((): Promise<number> => {
    throw new Error("sync");
  });
  assert.equal(thrown?.status, "rejected");
  assert.equal(await gate(() => Promise.resolve(8)), null);
  timers.shift()?.();
  assert.deepEqual(await gate(() => Promise.resolve(9)), { status: "fulfilled", value: 9 });
}

console.log("hwLiveModel checks passed");
