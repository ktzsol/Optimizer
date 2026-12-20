// Run with `node ui/src/lib/specsText.check.ts` (Node strips the types).
import { cacheRows, cpuRows, criticalWarningText, diskDramText, diskHealthRows, formatBytes, formatSpecsText, hex, rawRegisterLines, timingRows, timingsHeader, xmpReminder } from "./specsText.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};

eq(formatBytes(0), "0 B");
eq(formatBytes(1023), "1023 B");
eq(formatBytes(1024), "1 KB");
eq(formatBytes(34359738368), "32 GB");
eq(formatBytes(1610612736), "1.5 GB");
eq(formatBytes(null), "—");

eq(hex(0x19, 2), "19");
eq(hex(0xa, 2), "0A");
eq(hex(0x2684, 4), "2684");
eq(hex(255), "FF");

const fixture = {
  collectedAt: 0,
  cpu: {
    name: "Test CPU 9000",
    vendor: "AMD",
    codename: null,
    microarchitecture: null,
    socket: null,
    family: 25,
    model: 97,
    stepping: 2,
    extFamily: 10,
    extModel: 6,
    cores: 8,
    threads: 16,
    performanceCores: null,
    efficiencyCores: null,
    l3Groups: 1,
    caches: [],
    baseMhz: null,
    currentMhz: null,
    busMhz: null,
    instructions: ["SSE2", "AVX2"],
  },
  board: {
    systemManufacturer: null,
    systemProduct: null,
    boardManufacturer: null,
    boardProduct: null,
    boardVersion: null,
    biosVendor: null,
    biosVersion: null,
    biosDate: null,
    smbiosVersion: null,
  },
  memory: {
    installedBytes: 34359738368,
    usableBytes: null,
    memoryType: "DDR5",
    ratedSpeedMts: null,
    configuredSpeedMts: 6000,
    slotsTotal: 4,
    slotsUsed: 2,
    modules: [],
  },
  gpus: [],
  disks: [],
  os: { name: null, version: null, build: null, architecture: null },
  warnings: [],
};

const text = formatSpecsText(fixture);
for (const part of ["Test CPU 9000", "== CPU ==", "== Memory ==", "== Storage ==", "Slots: 2 of 4", "6000 MT/s (DRAM 3000 MHz)"]) {
  if (!text.includes(part)) throw new Error(`missing ${part}`);
}
if (text.includes("null") || text.includes("undefined")) throw new Error("text leaks null/undefined");

const timingsFixture = {
  status: "ok" as const,
  detail: null,
  pawnioVersion: "2.0.0",
  ddr: "DDR5",
  dataRateMts: 6000,
  mclkMhz: 3000,
  channelsEnabled: 2,
  channelsDiffer: false,
  controller: "AMD Zen 5 UMC",
  verified: true,
  rawRegisters: [],
  timings: {
    cl: 30, rcdRd: 36, rcdWr: 36, rp: 36, ras: 76, rc: 112, rrdS: 8, rrdL: 12, faw: 32, wtrS: 8, wtrL: 24,
    wr: 48, rtp: 12, cwl: 28, rdrdScl: 5, wrwrScl: 6, cke: 1, refi: 11700, rfc: 884, rfc2: 480,
    rfc4: null, rfcSb: 500, gdm: true, cmd2t: false, powerDown: false, bankGroupSwap: true,
  },
};
eq(timingsHeader(timingsFixture), "DDR5-6000 · MCLK 3000 MHz · 2 channels");
eq(timingsHeader({ ...timingsFixture, channelsDiffer: true }).endsWith("channels differ, showing channel A"), true);
const rows = timingRows(timingsFixture);
eq(rows.find(([k]) => k === "tRFC")?.[1], "884 = 295 ns");
eq(rows.some(([k]) => k === "tRFC4"), false);
eq(rows.find(([k]) => k === "tRFCsb")?.[1], "500");
eq(rows.find(([k]) => k === "Cmd2T")?.[1], "1T");
eq(timingRows({ ...timingsFixture, timings: null }).length, 0);
const withTimings = formatSpecsText(fixture, timingsFixture);
for (const part of ["== Timings ==", "DDR5-6000", "tCL: 30"]) {
  if (!withTimings.includes(part)) throw new Error(`missing ${part}`);
}
if (text.includes("== Timings ==")) throw new Error("timings section without timings");

if (withTimings.includes("IMC registers") || withTimings.includes("Unverified")) throw new Error("AMD fixture shows the raw section");
eq(rawRegisterLines(timingsFixture).length, 0);
if (!withTimings.includes("Controller: AMD Zen 5 UMC")) throw new Error("missing controller line");

const intelFixture = {
  status: "ok" as const,
  detail: null,
  pawnioVersion: "2.0.0",
  ddr: "DDR4",
  dataRateMts: 3200,
  mclkMhz: 1600,
  channelsEnabled: 2,
  channelsDiffer: false,
  controller: "Intel Comet Lake IMC",
  verified: false,
  rawRegisters: [
    { offset: 0x4000, value: 0x12345678 },
    { offset: 0x5e00, value: 0xc },
  ],
  timings: {
    cl: 16, rcdRd: 18, rcdWr: null, rp: 18, ras: 36, rc: null, rrdS: null, rrdL: null, faw: null, wtrS: null, wtrL: null,
    wr: null, rtp: null, cwl: null, rdrdScl: null, wrwrScl: null, cke: null, refi: null, rfc: null, rfc2: null,
    rfc4: null, rfcSb: null, gdm: null, cmd2t: null, powerDown: null, bankGroupSwap: null,
  },
};
const intelRows = timingRows(intelFixture);
eq(intelRows.map(([k]) => k).join(","), "tCL,tRCDRD,tRP,tRAS");
eq(rawRegisterLines(intelFixture).join("|"), "0x4000 = 0x12345678|0x5E00 = 0x0000000C");
const intelText = formatSpecsText(fixture, intelFixture);
for (const part of ["Controller: Intel Comet Lake IMC", "== IMC registers (unverified) ==", "0x4000 = 0x12345678", "tCL: 16"]) {
  if (!intelText.includes(part)) throw new Error(`missing ${part}`);
}
if (intelText.includes("null") || intelText.includes("undefined")) throw new Error("intel text leaks null/undefined");

type Mem = { memoryType: string | null; ratedSpeedMts: number | null; configuredSpeedMts: number | null };
const withMem = (o: Partial<Mem>) => ({ ...fixture, memory: { ...fixture.memory, ...o } });
eq(xmpReminder(withMem({ memoryType: "DDR4", configuredSpeedMts: 2133 })).likelyOff, true);
eq(xmpReminder(withMem({ memoryType: "DDR5", configuredSpeedMts: 4800 })).likelyOff, true);
const ok6000 = xmpReminder(withMem({ memoryType: "DDR5", configuredSpeedMts: 6000, ratedSpeedMts: null }));
eq(ok6000.likelyOff, false);
eq(ok6000.text.includes("6000"), true);
const rated = xmpReminder(withMem({ memoryType: "DDR4", configuredSpeedMts: 3200, ratedSpeedMts: 3600 }));
eq(rated.likelyOff, true);
eq(rated.text.includes("3600"), true);
for (const [t, sp] of [["LPDDR5", 4800], ["LPDDR4", 2666], ["LPDDR5X", 7467]] as const) {
  const lp = xmpReminder(withMem({ memoryType: t, configuredSpeedMts: sp }));
  eq(lp.likelyOff, false);
  eq(lp.text.includes("LPDDR"), true);
}
eq(xmpReminder(withMem({ memoryType: "LPDDR5", configuredSpeedMts: 4800, ratedSpeedMts: 6400 })).likelyOff, false);
const unknown = xmpReminder(withMem({ configuredSpeedMts: null }));
eq(unknown.likelyOff, false);
eq(unknown.text.includes("Currently running"), false);

const MB = 1048576;
const cc = (level: number, kind: "data" | "instruction" | "unified" | "trace", sizeBytes: number, count: number) => ({
  level, kind, sizeBytes, count,
});
eq(JSON.stringify(cacheRows([cc(3, "unified", 32 * MB, 1)])), JSON.stringify([["L3 cache", "32 MB"]]));
eq(JSON.stringify(cacheRows([cc(3, "unified", 32 * MB, 2)])), JSON.stringify([["L3 cache", "2 × 32 MB"]]));
eq(
  JSON.stringify(cacheRows([cc(1, "data", 49152, 8), cc(1, "instruction", 32768, 8)])),
  JSON.stringify([["L1 data cache", "8 × 48 KB"], ["L1 instruction cache", "8 × 32 KB"]]),
);
eq(JSON.stringify(cacheRows([cc(2, "unified", 4 * MB, 3), cc(2, "unified", 2 * MB, 8)])), JSON.stringify([["L2 cache", "3 × 4 MB + 8 × 2 MB"]]));
eq(JSON.stringify(cacheRows([cc(2, "data", MB, 1), cc(4, "trace", MB, 1)])), JSON.stringify([["L2 data cache", "1 MB"], ["L4 trace cache", "1 MB"]]));
eq(cacheRows([]).length, 0);
eq(cpuRows(fixture).some(([k]) => k.includes("cache")), false);
const cachedRows = cpuRows({ ...fixture, cpu: { ...fixture.cpu, caches: [cc(3, "unified", 32 * MB, 1)] } }).map(([k]) => k);
eq(cachedRows[cachedRows.indexOf("Threads") + 1], "L3 cache");

const disk = { model: "Test SSD", sizeBytes: 1, mediaType: "SSD", busType: "NVMe", firmware: null };
const detail = { disk, dram: null, dramNeedsAdmin: false, health: null, healthStatus: "notReported" as const };
eq(diskDramText({ ...detail, disk: { ...disk, mediaType: "HDD" } }), null);
eq(
  diskDramText({ ...detail, dram: { usesHmb: true, hmbPreferredKib: 65536, hmbMinKib: 1024 } }),
  "Likely DRAM-less (requests 64 MB host memory buffer)",
);
eq(diskDramText({ ...detail, dram: { usesHmb: false, hmbPreferredKib: 0, hmbMinKib: 0 } }), "Likely has DRAM (no host memory buffer)");
eq(diskDramText({ ...detail, dramNeedsAdmin: true, healthStatus: "needsAdmin" }), "Needs administrator");
eq(diskDramText({ ...detail, healthStatus: "ok" }), "Not reported");
eq(diskDramText({ ...detail, healthStatus: "needsAdmin" }), "Not reported");
eq(diskDramText(detail), "Not reported");
eq(diskDramText({ ...detail, disk: { ...disk, busType: "SATA" } }), "Not detectable on SATA drives");
eq(diskDramText({ ...detail, disk: { ...disk, busType: null } }), "Not detectable on this drive");
eq(criticalWarningText(0), "None");
eq(criticalWarningText(0b10011), "Spare low, Temperature, Backup failed");
eq(criticalWarningText(0x01), "Spare low");
eq(criticalWarningText(0x20), "Unknown (0x20)");
eq(criticalWarningText(0x21), "Spare low, Unknown (0x20)");
const healthDetail = {
  ...detail,
  health: {
    source: "nvme" as const, temperatureC: 41, percentageUsed: 3, availableSparePct: 100, availableSpareThresholdPct: 10,
    powerOnHours: 1234, dataReadBytes: 1073741824, dataWrittenBytes: 2147483648, mediaErrors: 0, unsafeShutdowns: null,
    criticalWarning: 0, readErrors: null, writeErrors: null,
  },
  healthStatus: "ok" as const,
};
const hr = diskHealthRows(healthDetail);
eq(hr.find(([k]) => k === "Temperature")?.[1], "41 °C");
eq(hr.find(([k]) => k === "Available spare")?.[1], "100% (threshold 10%)");
eq(hr.find(([k]) => k === "Critical warning")?.[1], "None");
eq(hr.find(([k]) => k === "Data written")?.[1], "2 GB");
eq(hr.some(([k]) => k === "Unsafe shutdowns"), false);
eq(hr[hr.length - 1][1], "NVMe SMART log");
eq(hr.some(([k]) => k === "Health"), true);
const unknownMedia = { ...healthDetail, disk: { ...disk, mediaType: null } };
eq(diskHealthRows(unknownMedia).some(([k]) => k === "Health"), true);
const wmiUnknownMedia = { ...unknownMedia, health: { ...healthDetail.health, source: "wmi" as const } };
eq(diskHealthRows(wmiUnknownMedia).some(([k]) => k === "Health"), false);
eq(diskHealthRows({ ...wmiUnknownMedia, disk: { ...disk, mediaType: "SSD" } }).some(([k]) => k === "Health"), true);
eq(hr.some(([, v]) => v === "" || v === "—"), false);
const driveText = formatSpecsText(fixture, null, [healthDetail]);
for (const part of ["== Drive health ==", "Test SSD:", "  Temperature: 41 °C"]) {
  if (!driveText.includes(part)) throw new Error(`missing ${part}`);
}
if (formatSpecsText(fixture, null, []).includes("Drive health")) throw new Error("drive health section without details");
