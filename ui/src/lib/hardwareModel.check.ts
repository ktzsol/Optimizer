// Run with `node ui/src/lib/hardwareModel.check.ts` (Node strips the types).
import type { DiskDetail, MemoryModule, NetAdapter, SystemLoad, SystemSpecs } from "../bindings";
import {
  EMPTY_LOAD_SERIES,
  chunk,
  connectedAdapters,
  detailForDisk,
  hardwareTabs,
  kvRows,
  moduleTable,
  pushLoadSample,
  pushNetSamples,
  rateChartMax,
  resolveTab,
  threadBlockCount,
  threadBlocks,
  threadPeaks,
} from "./hardwareModel.ts";
import { formatBitRate, linkSpeedText, ratesText } from "./networkModel.ts";
import { formatUsedOf } from "./dashboardModel.ts";
import { formatBytes } from "./specsText.ts";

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

const GB = 1024 ** 3;

const load: SystemLoad = {
  cpuPercent: 31.4,
  memoryUsedBytes: Math.round(18.6 * GB),
  memoryTotalBytes: 32 * GB,
  uptimeSecs: 100,
  gpuPercent: 42,
  gpuSupported: true,
  cpuMhz: 4650,
  cpuTempC: 61,
  gpuMhz: 2310,
  gpuTempC: 54,
  gpuVramUsedBytes: 6 * GB,
  gpuVramTotalBytes: 16 * GB,
  cpuThreadHistory: [],
  gpuMemMhz: null,
  cpuPowerW: null,
  gpuPowerW: null,
};

function specs(disks: { model: string | null; sizeBytes: number | null }[]): SystemSpecs {
  return {
    collectedAt: 0,
    cpu: {
      name: "Test CPU", vendor: null, codename: null, microarchitecture: null, socket: null, family: null, model: null, stepping: null,
      extFamily: null, extModel: null, cores: null, threads: null, performanceCores: null, efficiencyCores: null, l3Groups: null,
      caches: [], baseMhz: null, currentMhz: null, busMhz: null, instructions: [],
    },
    board: {
      systemManufacturer: null, systemProduct: "Sys 1", boardManufacturer: "Acme", boardProduct: "B650 Board", boardVersion: null,
      biosVendor: null, biosVersion: null, biosDate: null, smbiosVersion: null,
    },
    memory: { installedBytes: 32 * GB, usableBytes: null, memoryType: "DDR5", ratedSpeedMts: null, configuredSpeedMts: null, slotsTotal: null, slotsUsed: 0, modules: [] },
    gpus: [],
    disks: disks.map((d) => ({ ...d, mediaType: null, busType: null, firmware: null })),
    os: { name: null, version: null, build: null, architecture: null },
    warnings: [],
  };
}

function adapter(ifIndex: number, name: string, connected: boolean, bps: number | null = 1_000_000_000): NetAdapter {
  return {
    ifIndex, name, description: `${name} adapter`, kind: "ethernet", hardware: true, connected, receiveBps: bps, transmitBps: bps, mac: null, mtu: null,
    ipv4: [], ipv6: [], gateways: [], dnsServers: [], dnsDoh: [], dnsSuffix: null, dhcpEnabled: true, dhcpServer: null, metric: null,
    bytesReceived: 0, bytesSent: 0, errorsIn: 0, errorsOut: 0, discardsIn: 0, discardsOut: 0, wifi: null, wifiNote: null,
  };
}

// connectedAdapters
const eth = adapter(12, "Ethernet", true);
const wifi = adapter(7, "Wi-Fi", true, 866_700_000);
const down = adapter(3, "Bluetooth", false, null);
assert.deepEqual(connectedAdapters([eth, down, wifi]).map((a) => a.ifIndex), [12, 7]);
assert.deepEqual(connectedAdapters([down]), []);

// order and ids
const full = specs([
  { model: "Samsung SSD 990 PRO 1TB", sizeBytes: 1_000_000_000_000 },
  { model: null, sizeBytes: 2_000_000_000_000 },
]);
const rates = new Map([[12, { down: 1_200_000, up: 80_000 }]]);
const tabs = hardwareTabs(full, load, [eth, down, wifi], rates);
assert.deepEqual(tabs.map((t) => t.id), ["cpu", "gpu", "memory", "disk:0", "disk:1", "net:12", "net:7", "board"]);
assert.deepEqual(tabs.map((t) => t.kind), ["cpu", "gpu", "memory", "disk", "disk", "net", "net", "board"]);
assert.deepEqual(tabs.map((t) => t.label), ["CPU", "GPU", "Memory", "Samsung SSD 990 PRO 1TB", "Disk 2", "Ethernet", "Wi-Fi", "Motherboard"]);
assert.equal(tabs[3].index, 0);
assert.equal(tabs[4].index, 1);

// summaries
assert.equal(tabs[0].summary, "31% · 61 °C");
assert.equal(tabs[1].summary, "42% · 54 °C");
assert.equal(tabs[2].summary, formatUsedOf(load.memoryUsedBytes, load.memoryTotalBytes));
assert.equal(tabs[2].summary, "18.6 / 32.0 GB");
assert.equal(tabs[3].summary, formatBytes(1_000_000_000_000));
assert.equal(tabs[5].summary, ratesText({ down: 1_200_000, up: 80_000 }));
assert.equal(tabs[5].summary, "↓ 1.2 Mbps · ↑ 80 Kbps");
assert.equal(tabs[6].summary, linkSpeedText(wifi));
assert.equal(tabs[7].summary, "B650 Board");
assert.equal(tabs[0].title, "Test CPU");
assert.equal(tabs[7].title, "Acme B650 Board");
assert.equal(tabs[5].title, "Ethernet adapter");

// the GPU tab is named after the adapter with the most dedicated memory
const gpu = (name: string, vram: number | null) => ({
  name, vendor: null, vendorId: null, deviceId: null, subsysId: null, revision: null, dedicatedVramBytes: vram,
  sharedMemoryBytes: null, driverVersion: null, driverDate: null, resolution: null, refreshHz: null,
});
assert.equal(hardwareTabs({ ...full, gpus: [gpu("iGPU", 512), gpu("dGPU", 16 * GB)] }, load, [], new Map())[1].title, "dGPU");
assert.equal(hardwareTabs({ ...full, gpus: [gpu("first", null), gpu("second", null)] }, load, [], new Map())[1].title, "first");
assert.equal(hardwareTabs(full, load, [], new Map())[1].title, "GPU");

// missing parts are left out
const partial = hardwareTabs(full, { ...load, cpuTempC: null, gpuPercent: null }, [], new Map());
assert.equal(partial[0].summary, "31%");
assert.equal(partial[1].summary, "54 °C");
const none = hardwareTabs(full, { ...load, cpuPercent: null, cpuTempC: null }, [], new Map());
assert.equal(none[0].summary, "…");
assert.equal(hardwareTabs(full, null, [], new Map())[0].summary, "…");
assert.equal(hardwareTabs(full, null, [], new Map())[2].summary, "…");
const noSize = hardwareTabs(specs([{ model: "X", sizeBytes: null }]), load, [], new Map());
assert.equal(noSize[3].summary, "…");
assert.equal(hardwareTabs({ ...full, board: { ...full.board, boardProduct: null, systemProduct: null } }, load, [], new Map())[5].summary, "…");

// no specs: the four fixed tabs, even when adapters exist
const bare = hardwareTabs(null, null, [eth], rates);
assert.deepEqual(bare.map((t) => t.id), ["cpu", "gpu", "memory", "board"]);
assert.equal(bare[3].summary, "…");

// zero disks, zero connected adapters
assert.deepEqual(hardwareTabs(specs([]), load, [down], new Map()).map((t) => t.id), ["cpu", "gpu", "memory", "board"]);

// a connected adapter without a rate shows the link speed; a known rate of 0 still wins
const noRate = hardwareTabs(full, load, [wifi], new Map());
assert.equal(noRate[5].summary, linkSpeedText(wifi));
assert.equal(hardwareTabs(full, load, [eth], new Map([[12, { down: 0, up: 0 }]]))[5].summary, ratesText({ down: 0, up: 0 }));
assert.equal(hardwareTabs(full, load, [adapter(5, "X", true, null)], new Map())[5].summary, "…");

// a disk without a model is "Disk 1" (1-based)
const unnamed = hardwareTabs(specs([{ model: null, sizeBytes: null }]), load, [], new Map());
assert.equal(unnamed[3].label, "Disk 1");
assert.equal(unnamed[3].id, "disk:0");

// resolveTab
assert.equal(resolveTab(tabs, "disk:1"), "disk:1");
assert.equal(resolveTab(tabs, "disk:5"), "cpu");
assert.equal(resolveTab(tabs, "net:99"), "cpu");
assert.equal(resolveTab(tabs, ""), "cpu");

// history pushes
let s = EMPTY_LOAD_SERIES;
s = pushLoadSample(s, load);
s = pushLoadSample(s, load);
assert.equal(s.cpu.length, 2);
assert.deepEqual(s.cpuPower, [null, null]);
assert.deepEqual(s.gpuVram, [6, 6]);
assert.equal(Math.round(s.mem[0]!), 58);
assert.equal(EMPTY_LOAD_SERIES.cpu.length, 0);
let n = pushNetSamples(new Map(), [12, 7], new Map([[12, { down: 5, up: 1 }]]));
assert.deepEqual(n.get(12), { down: [5], up: [1] });
assert.deepEqual(n.get(7), { down: [null], up: [null] });
n = pushNetSamples(n, [12], new Map([[12, { down: 6, up: 2 }]]));
assert.deepEqual(n.get(12), { down: [5, 6], up: [1, 2] });
assert.equal(n.has(7), false);

// rateChartMax: 1 / 2 / 5 of the unit the highest sample falls in
assert.equal(rateChartMax([]), 1000);
assert.equal(rateChartMax([0, null]), 1000);
assert.equal(rateChartMax([1_200_000]), 2_000_000);
assert.equal(formatBitRate(rateChartMax([1_200_000])), "2 Mbps");
assert.equal(rateChartMax([300]), 1000);
assert.equal(rateChartMax([870_000]), 1_000_000);
assert.equal(rateChartMax([3_400_000_000]), 5_000_000_000);
assert.equal(rateChartMax([9_000_000]), 10_000_000);

// threads
assert.deepEqual(threadPeaks([[10, 20], [30, null], [5, 5, 5]], 2), [30, 20]);
assert.deepEqual(threadPeaks([], 3), [null, null, null]);
assert.deepEqual(threadPeaks([[null, 1]], 2), [null, 1]);
assert.equal(threadBlockCount(1), 1);
assert.equal(threadBlockCount(4), 2);
assert.equal(threadBlockCount(16), 2);
assert.equal(threadBlockCount(17), 3);
assert.equal(threadBlockCount(32), 4);
assert.equal(threadBlockCount(128), 4);
assert.deepEqual(threadBlocks(0), []);
assert.deepEqual(threadBlocks(5), [[0, 1, 2], [3, 4]]);
assert.equal(threadBlocks(32).length, 4);
assert.deepEqual(threadBlocks(32).flat(), Array.from({ length: 32 }, (_, i) => i));
assert.deepEqual(threadBlocks(7).flat(), [0, 1, 2, 3, 4, 5, 6]);

// module table: a column per reported field, in the usual order
function mod(partial: Partial<MemoryModule>): MemoryModule {
  return {
    locator: "DIMM A2", bankLocator: null, manufacturer: null, partNumber: null, sizeBytes: 16 * GB, memoryType: "DDR5", formFactor: "DIMM",
    speedMts: null, configuredSpeedMts: null, rank: null, dataWidth: null, minVoltageMv: null, maxVoltageMv: null, configuredVoltageMv: null, ...partial,
  };
}
const table = moduleTable([mod({ manufacturer: "G.Skill" }), mod({ locator: "DIMM B2", rank: 2 })]);
assert.deepEqual(table.columns, ["Slot", "Size", "Manufacturer", "Type", "Rank"]);
assert.deepEqual(table.rows[0], ["DIMM A2", "16 GB", "G.Skill", "DDR5 DIMM", "—"]);
assert.deepEqual(table.rows[1], ["DIMM B2", "16 GB", "—", "DDR5 DIMM", "Dual"]);
assert.deepEqual(moduleTable([]), { columns: [], rows: [] });

// disk health lookup
const dA = { model: "A", sizeBytes: 1, mediaType: null, busType: null, firmware: "1" };
const dB = { model: "B", sizeBytes: 2, mediaType: null, busType: null, firmware: "1" };
const detail = (disk: typeof dA): DiskDetail => ({ disk, dram: null, dramNeedsAdmin: false, health: null, healthStatus: "notReported" });
const details = [detail(dA), detail(dB)];
assert.equal(detailForDisk(details, [dA, dB], 1)?.disk.model, "B");
assert.equal(detailForDisk([detail(dB), detail(dA)], [dA, dB], 0)?.disk.model, "A");
assert.equal(detailForDisk(null, [dA], 0), null);
assert.equal(detailForDisk(details, [dA, dB, { ...dA, model: "C" }], 2), null);
assert.equal(detailForDisk(details, [dA], 3), null);

// layout helpers
assert.deepEqual(kvRows([["A", "1"], ["B", "2"]]), [{ label: "A", value: "1" }, { label: "B", value: "2" }]);
assert.deepEqual(chunk([1, 2, 3, 4, 5], 2), [[1, 2], [3, 4], [5]]);
assert.deepEqual(chunk([], 3), []);
assert.deepEqual(chunk([1, 2], 0), [[1], [2]]);

console.log("hardwareModel checks passed");
