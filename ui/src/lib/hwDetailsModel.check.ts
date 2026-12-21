// Run with `node ui/src/lib/hwDetailsModel.check.ts` (Node strips the types).
import type { CpuDetails, DiskDetail, DiskHealth, DiskInfo, DiskSpecs, GpuSensors, NvmeHealthLog, SmartAttribute } from "../bindings";
import {
  NOT_REPORTED,
  coreTable,
  deviceInfoRows,
  diskOverview,
  diskStatus,
  gpuIdentityRows,
  gpuSensorReadings,
  healthPercent,
  infoForDisk,
  isPending,
  moduleTempReadings,
  nvmeAttributeGroups,
  readAtText,
  sataAttributeRows,
  sensorNoteText,
  slotTable,
  smuGroups,
  transferModeText,
} from "./hwDetailsModel.ts";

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

const log = (over: Partial<NvmeHealthLog> = {}): NvmeHealthLog => ({
  criticalWarning: 0,
  compositeTempC: 41,
  availableSparePct: 100,
  spareThresholdPct: 10,
  percentageUsed: 4,
  dataUnitsRead: 1000,
  dataUnitsWritten: 2000,
  hostReadCommands: 1_234_567,
  hostWriteCommands: 7,
  controllerBusyMinutes: 90,
  powerCycles: 0,
  powerOnHours: 5230,
  unsafeShutdowns: 0,
  mediaErrors: 0,
  errorLogEntries: 3,
  warningTempMinutes: 0,
  criticalTempMinutes: 0,
  tempSensors: [{ index: 1, tempC: 44 }],
  thermalTransitions1: 0,
  thermalTransitions2: 0,
  thermalTime1S: 0,
  thermalTime2S: 0,
  ...over,
});

const attr = (over: Partial<SmartAttribute> = {}): SmartAttribute => ({
  id: 5,
  name: "Reallocated sectors",
  preFail: true,
  flags: 0,
  current: 100,
  worst: 100,
  threshold: 36,
  raw: 0,
  ...over,
});

const info = (over: Partial<DiskInfo> = {}): DiskInfo => ({
  diskNumber: 0,
  model: "A",
  sizeBytes: 1000,
  firmware: "f1",
  interface: "NVMe",
  pcieGen: null,
  pcieWidth: null,
  pcieGenMax: null,
  pcieWidthMax: null,
  sataGbps: null,
  sataGbpsMax: null,
  logicalSectorBytes: null,
  physicalSectorBytes: null,
  trimEnabled: null,
  writeCacheEnabled: null,
  volumes: [],
  tempWarningC: null,
  tempCriticalC: null,
  nvmeLog: null,
  smartStatus: "notApplicable",
  smartAttributes: [],
  ...over,
});

const health = (over: Partial<DiskHealth> = {}): DiskHealth => ({
  source: "wmi",
  temperatureC: null,
  percentageUsed: null,
  availableSparePct: null,
  availableSpareThresholdPct: null,
  powerOnHours: null,
  dataReadBytes: null,
  dataWrittenBytes: null,
  mediaErrors: null,
  unsafeShutdowns: null,
  criticalWarning: null,
  readErrors: null,
  writeErrors: null,
  ...over,
});

// --- diskStatus
assert.deepEqual(diskStatus(info({ nvmeLog: log() }), null), { text: "Good", tone: "ok", note: null });
assert.deepEqual(diskStatus(info({ nvmeLog: log({ criticalWarning: 0b101 }) }), null), { text: "Attention", tone: "warn", note: "Spare low, Reliability degraded" });
assert.equal(diskStatus(info({ nvmeLog: log() }), health({ criticalWarning: 1 })).text, "Good"); // the NVMe log wins
assert.equal(diskStatus(info({ smartAttributes: [attr(), attr({ id: 9, threshold: null })] }), null).text, "Good");
assert.equal(diskStatus(info({ smartAttributes: [attr({ threshold: 0, current: 0 })] }), null).text, "Good"); // threshold 0 never fails
assert.deepEqual(diskStatus(info({ smartAttributes: [attr({ current: 36 }), attr({ id: 9, current: 1 })] }), null), {
  text: "Attention",
  tone: "warn",
  note: "2 attributes at or below threshold",
});
assert.equal(diskStatus(info({ smartAttributes: [attr({ current: 30 })] }), null).note, "1 attribute at or below threshold");
assert.equal(diskStatus(null, health({ criticalWarning: 0 })).text, "Good");
assert.equal(diskStatus(null, health({ criticalWarning: 2 })).text, "Attention");
assert.deepEqual(diskStatus(null, health()), { text: NOT_REPORTED, tone: "none", note: null });
assert.deepEqual(diskStatus(null, null), { text: NOT_REPORTED, tone: "none", note: null });

// --- diskOverview
const nothing = diskOverview(null, null);
assert.equal(nothing.empty, true);
assert.equal(nothing.headline.length, 0);
assert.equal(diskOverview(info(), null).empty, true);
const bare = diskOverview(null, health());
assert.equal(bare.empty, false);
assert.deepEqual(bare.headline.map((t) => t.value), [NOT_REPORTED, NOT_REPORTED, NOT_REPORTED]);
assert.equal(bare.totals.length, 0); // unknown totals are left out, never 0
assert.equal(bare.source, "Windows storage counters");
const full = diskOverview(
  info({ nvmeLog: log({ percentageUsed: 4, mediaErrors: 0 }), tempWarningC: 70, tempCriticalC: 80 }),
  null,
);
assert.equal(full.source, "NVMe SMART log");
assert.deepEqual(full.headline[0], { label: "Status", value: "Good", pill: "ok", note: "Health 96%", bar: 0.96 });
assert.equal(full.headline[1].value, "41 °C");
assert.equal(full.headline[1].note, "Warning at 70 °C · critical at 80 °C");
assert.equal(full.headline[1].bar, 41 / 80);
assert.equal(full.headline[1].warn, undefined);
assert.equal(full.headline[2].value, "100%");
assert.equal(full.headline[2].note, "Threshold 10%");
const byLabel = (t: { label: string; value: string }[], l: string) => t.find((x) => x.label === l)?.value;
assert.equal(byLabel(full.totals, "Power cycles"), "0"); // a genuine 0 stays
assert.equal(byLabel(full.totals, "Media errors"), "0");
assert.equal(byLabel(full.totals, "Unsafe shutdowns"), "0");
assert.equal(byLabel(full.totals, "Power-on time"), "5,230 h");
assert.equal(byLabel(full.totals, "Read errors"), undefined);
// nvme byte maths: units x 512 000 bytes
assert.equal(byLabel(full.totals, "Data read"), "488.3 MB"); // 1000 x 512 000 B = 488.28 MiB
assert.equal(byLabel(diskOverview(info({ nvmeLog: log({ dataUnitsWritten: 2048 }) }), null).totals, "Data written"), "1000 MB"); // 2048 x 512 000 B = exactly 1000 MiB
// hot drive
const hot = diskOverview(info({ nvmeLog: log({ compositeTempC: 75 }), tempWarningC: 70 }), null);
assert.equal(hot.headline[1].warn, true);
assert.equal(hot.headline[1].note, "Warning at 70 °C");
assert.equal(hot.headline[1].bar, 75 / 70 > 1 ? 1 : 0);
// thresholds unknown: no bar
assert.equal(diskOverview(info({ nvmeLog: log() }), null).headline[1].bar, undefined);
// the Windows counters: bytes as they are, wear can be switched off
const counters = health({ temperatureC: 38, percentageUsed: 0, dataReadBytes: 2048, dataWrittenBytes: 0, readErrors: 0, writeErrors: 2 });
const c1 = diskOverview(null, counters);
assert.equal(c1.headline[0].note, "Health 100%");
assert.equal(diskOverview(null, counters, { wear: false }).headline[0].note, undefined);
assert.equal(diskOverview(null, counters, { wear: false }).headline[0].bar, undefined);
// a percentage used above 100 gives 0% health, never a negative figure
const over = diskOverview(info({ nvmeLog: log({ percentageUsed: 120 }) }), null).headline[0];
assert.equal(over.note, "Health 0%");
assert.equal(over.bar, 0);
// an SSD that reports no figure says so; the bar is left out
const noFigure = diskOverview(null, health({ temperatureC: 38 })).headline[0];
assert.equal(noFigure.note, "Health not reported");
assert.equal(noFigure.bar, undefined);
assert.equal(healthPercent(3), 97);
assert.equal(healthPercent(150), 0);
assert.equal(byLabel(c1.totals, "Data read"), "2 KB");
assert.equal(byLabel(c1.totals, "Data written"), "0 B");
assert.equal(byLabel(c1.totals, "Read errors"), "0");
assert.equal(byLabel(c1.totals, "Write errors"), "2");
// SATA only
const sata = diskOverview(info({ smartAttributes: [attr()] }), null);
assert.equal(sata.source, "SMART attributes");
assert.equal(sata.headline[0].value, "Good");

// --- transferModeText
assert.equal(transferModeText(info()), null);
assert.equal(transferModeText(info({ pcieGen: 4, pcieWidth: 4 })), "PCIe 4.0 ×4");
assert.equal(transferModeText(info({ pcieGen: 4, pcieWidth: 4, pcieGenMax: 4, pcieWidthMax: 4 })), "PCIe 4.0 ×4");
assert.equal(transferModeText(info({ pcieGen: 3, pcieWidth: 4, pcieGenMax: 4, pcieWidthMax: 4 })), "PCIe 3.0 ×4 (drive supports PCIe 4.0 ×4)");
assert.equal(transferModeText(info({ pcieGen: 4, pcieWidth: 2, pcieGenMax: 4, pcieWidthMax: 4 })), "PCIe 4.0 ×2 (drive supports PCIe 4.0 ×4)");
assert.equal(transferModeText(info({ sataGbps: 6, sataGbpsMax: 6 })), "SATA 6 Gb/s");
assert.equal(transferModeText(info({ sataGbps: 3, sataGbpsMax: 6 })), "SATA 3 Gb/s (drive supports 6 Gb/s)");
assert.equal(transferModeText(info({ sataGbps: 1.5 })), "SATA 1.5 Gb/s");

// --- deviceInfoRows
const spec: DiskSpecs = { model: "A", sizeBytes: 2_000_398_934_016, mediaType: "SSD", busType: "NVMe", firmware: "f1" };
const detail: DiskDetail = { disk: spec, dram: { usesHmb: false, hmbPreferredKib: 0, hmbMinKib: 0 }, dramNeedsAdmin: false, health: null, healthStatus: "ok" };
const rows = deviceInfoRows(
  spec,
  info({
    volumes: [
      { mountPoints: ["C:\\", "D:\\"], label: "Windows", fileSystem: "NTFS", sizeBytes: 1024 ** 3 },
      { mountPoints: [], label: null, fileSystem: "NTFS", sizeBytes: null },
    ],
    logicalSectorBytes: 512,
    physicalSectorBytes: 4096,
    trimEnabled: true,
    writeCacheEnabled: false,
  }),
  detail,
);
const row = (l: string) => rows.find((r) => r.label === l)?.value;
assert.equal(row("Capacity"), "1.8 TB (2,000,398,934,016 bytes)");
assert.deepEqual(row("Volumes"), ["C:\\, D:\\ · Windows · NTFS · 1 GB", "No drive letter · NTFS"]);
assert.equal(row("Disk number"), "Disk 0");
assert.equal(row("Sector size"), "512 B logical, 4 KB physical");
assert.equal(row("TRIM"), "On");
assert.equal(row("Write cache"), "Off");
assert.equal(row("Transfer mode"), NOT_REPORTED);
assert.equal(row("DRAM"), "Likely has DRAM (no host memory buffer)");
assert.equal(rows.findIndex((r) => r.label === "Interface"), 7);
const bareRows = deviceInfoRows(spec, null, null);
assert.equal(bareRows.find((r) => r.label === "Volumes")?.value, NOT_REPORTED);
assert.equal(bareRows.some((r) => r.label === "DRAM"), false); // arrives with the health entry
assert.equal(bareRows.find((r) => r.label === "Write cache")?.value, NOT_REPORTED);
assert.equal(deviceInfoRows({ ...spec, mediaType: "HDD" }, info(), { ...detail, disk: { ...spec, mediaType: "HDD" } }).some((r) => r.label === "DRAM"), false);
assert.equal(deviceInfoRows(spec, info({ volumes: [] }), null).find((r) => r.label === "Volumes")?.value, "None");

// --- NVMe attribute groups
const groups = nvmeAttributeGroups(log({ dataUnitsRead: 2048, criticalWarning: 0 }));
assert.deepEqual(groups.map((g) => g.title), ["Health", "Usage", "Temperature"]);
assert.deepEqual(groups[0].rows[0], { name: "Critical warning", value: "None", raw: "0x00" });
assert.deepEqual(groups[1].rows[0], { name: "Data units read", value: "1000 MB", raw: "2048" });
assert.deepEqual(groups[1].rows[2], { name: "Host read commands", value: "1,234,567", raw: "1234567" });
assert.equal(groups[1].rows[4].value, "90 min");
assert.deepEqual(groups[2].rows[0], { name: "Composite temperature", value: "41 °C", raw: "314 K" });
assert.equal(groups[2].rows[1].name, "Sensor 1");
assert.equal(groups[2].rows.length, 8);
assert.deepEqual(nvmeAttributeGroups(log({ compositeTempC: null, tempSensors: [] }))[2].rows[0], { name: "Composite temperature", value: NOT_REPORTED, raw: "—" });

// --- SATA rows
const sataRows = sataAttributeRows([attr(), attr({ id: 197, name: null, current: 10, threshold: 20, raw: 12345 }), attr({ id: 9, threshold: null })]);
assert.deepEqual(sataRows[0], { id: "5", name: "Reallocated sectors", current: "100", worst: "100", threshold: "36", raw: "0", failing: false });
assert.deepEqual(sataRows[1], { id: "197", name: "Attribute 197", current: "10", worst: "100", threshold: "20", raw: "12,345", failing: true });
assert.equal(sataRows[2].threshold, "—");
assert.equal(sataRows[2].failing, false);

// --- processor
const emptyCpu: CpuDetails = { microcodeRevision: null, sensorStatus: "ok", cores: [], ccdTemps: [], pmTableVersion: null, smu: null, intelLimits: null };
const smuNone = {
  pptLimitW: null, pptW: null, tdcLimitA: null, tdcA: null, edcLimitA: null, edcA: null, thmLimitC: null, thmC: null, socPowerW: null,
  vddVidV: null, vddcrVddV: null, vddcrSocV: null, vddMiscV: null, cldoVddpV: null, vddgIodV: null, vddgCcdV: null,
  fclkMhz: null, uclkMhz: null, mclkMhz: null, iodHotspotC: null, ccdL3TempsC: [],
};
assert.deepEqual(smuGroups(emptyCpu), []);
assert.deepEqual(smuGroups({ ...emptyCpu, smu: smuNone }), []);
const g1 = smuGroups({
  ...emptyCpu,
  smu: { ...smuNone, pptW: 87.44, pptLimitW: 142, tdcLimitA: 120, vddVidV: 1.2, fclkMhz: 2000.4, thmC: 61.4, thmLimitC: 95, ccdL3TempsC: [null, 55] },
  ccdTemps: [{ ccd: 0, tempC: 62 }, { ccd: 1, tempC: null }],
});
assert.deepEqual(g1.map((g) => g.title), ["Power and limits", "Voltage", "Clocks", "Temperatures"]);
assert.deepEqual(g1[0].items, [
  { label: "Package power (PPT)", value: "87.4 W", note: "limit 142.0 W" },
  { label: "Sustained current (TDC)", value: "—", note: "limit 120.0 A" }, // limit only
]);
assert.deepEqual(g1[1].items, [{ label: "Core voltage (VID)", value: "1.200 V" }]);
assert.deepEqual(g1[2].items, [{ label: "Fabric clock (FCLK)", value: "2000 MHz" }]);
assert.deepEqual(g1[3].items.map((t) => t.label), ["Control temperature", "CCD 1", "CCD 2 L3"]);
assert.equal(g1[3].items[0].note, "limit 95 °C");
const intel = smuGroups({ ...emptyCpu, intelLimits: { pl1W: 125, pl2W: null, pl1Enabled: true, pl2Enabled: false, pl1WindowS: 28, pl2WindowS: null, locked: false } });
assert.deepEqual(intel, [
  {
    title: "Power and limits",
    items: [
      { label: "Long-term limit (PL1)", value: "125.0 W", note: "enabled · 28 s window" },
      { label: "Limits locked", value: "No" },
    ],
    snapshot: true,
  },
]);
// Only the fixed-at-runtime groups carry the snapshot flag: Clocks, and the limit tiles of a processor without SMU readings.
assert.deepEqual(g1.map((g) => g.snapshot === true), [false, false, true, false]);

const coreOf = (core: number, over: Partial<CpuDetails["cores"][number]> = {}): CpuDetails["cores"][number] => ({
  core, logicalCpus: [core * 2, core * 2 + 1], clockMhz: 4500, effectiveClockMhz: null, activePct: 12.4, tempC: null, powerW: null, voltageV: null, ...over,
});
const t1 = coreTable({ ...emptyCpu, cores: [coreOf(0), coreOf(1, { clockMhz: null })] });
assert.deepEqual(t1.columns, ["Core", "Clock", "Active (%)"]); // all-null columns are dropped
assert.deepEqual(t1.rows, [["Core 1", "4.50 GHz", "12%"], ["Core 2", "—", "12%"]]);
const t2 = coreTable({ ...emptyCpu, cores: [coreOf(0, { tempC: 61, powerW: 4.2, voltageV: 1.1, effectiveClockMhz: 4400 })] });
assert.deepEqual(t2.columns, ["Core", "Clock", "Effective clock", "Active (%)", "Temperature", "Power", "Voltage"]);
assert.deepEqual(t2.rows[0], ["Core 1", "4.50 GHz", "4.40 GHz", "12%", "61 °C", "4.2 W", "1.100 V"]);
assert.deepEqual(coreTable(emptyCpu), { columns: ["Core"], rows: [] });

// --- sensor notes
assert.equal(sensorNoteText("ok", "cpu"), null);
assert.equal(sensorNoteText("ok", "memory"), null);
assert.equal(sensorNoteText("pawnIoMissing", "cpu"), null);
assert.equal(sensorNoteText("notElevated", "cpu"), "Run Optimizer as administrator to read per-core temperature, power and voltage.");
assert.equal(sensorNoteText("notElevated", "memory"), "Run Optimizer as administrator to read module temperatures.");
assert.equal(sensorNoteText("unsupported", "cpu"), "This processor's internal sensors are not supported.");
assert.equal(sensorNoteText("unsupported", "memory"), "This memory does not report temperatures (only DDR5 modules with a sensor do).");
assert.equal(sensorNoteText("busy", "cpu"), "The sensors were busy. Refresh to try again.");
assert.equal(sensorNoteText("busy", "memory"), "The sensors were busy. Refresh to try again.");
assert.equal(sensorNoteText("failed", "cpu"), "The processor's sensors could not be read.");
assert.equal(sensorNoteText("failed", "memory"), "Module temperatures could not be read.");

// --- graphics card
const gpu = (over: Partial<GpuSensors> = {}): GpuSensors => ({
  name: " NVIDIA GeForce RTX 4080 ", vendorId: 0x10de, deviceId: 0x2684, subsysId: 0x1234abcd, pciBus: 1, pciDevice: 0, pciFunction: 0,
  tempC: 55.4, hotspotC: null, powerW: 120.04, fanRpm: 1200, fanPct: 30, voltageMv: null, ...over,
});
const gr = gpuSensorReadings(gpu());
assert.deepEqual(gr.map((r) => r.value), ["55 °C", NOT_REPORTED, "120.0 W", "1,200 RPM", NOT_REPORTED]);
assert.equal(gr[3].note, "30%");
assert.equal(gpuSensorReadings(gpu({ fanRpm: null, fanPct: 0 }))[3].value, "Stopped");
assert.equal(gpuSensorReadings(gpu({ fanRpm: null, fanPct: null }))[3].value, NOT_REPORTED);
assert.equal(gpuSensorReadings(gpu({ voltageMv: 1075 }))[4].value, "1.075 V");
assert.deepEqual(gpuIdentityRows("nvidia geforce rtx 4080", [gpu()]), [
  { label: "Hardware ID", value: "VEN_10DE&DEV_2684&SUBSYS_1234ABCD" },
  { label: "PCI location", value: "bus 1, device 0, function 0" },
]);
assert.deepEqual(gpuIdentityRows("NVIDIA GeForce RTX 4080", [gpu({ subsysId: null, pciBus: null })]), [
  { label: "Hardware ID", value: "VEN_10DE&DEV_2684" },
  { label: "PCI location", value: "device 0, function 0" },
]);
assert.deepEqual(gpuIdentityRows("NVIDIA GeForce RTX 4080", [gpu(), gpu()]), []); // not unique
assert.deepEqual(gpuIdentityRows("Other", [gpu()]), []);
assert.deepEqual(gpuIdentityRows(null, [gpu({ name: null })]), []);
assert.deepEqual(gpuIdentityRows("NVIDIA GeForce RTX 4080", null), []);

// --- memory
assert.deepEqual(
  slotTable([
    { locator: "DIMM_A1", bankLocator: "BANK 0", populated: true, sizeBytes: 16 * 1024 ** 3, totalWidthBits: 64, dataWidthBits: 64 },
    { locator: "DIMM_A2", bankLocator: null, populated: false, sizeBytes: null, totalWidthBits: null, dataWidthBits: null },
  ]),
  { columns: ["Slot", "Bank", "Size", "Width"], rows: [["DIMM_A1", "BANK 0", "16 GB", "64 / 64 bit"], ["DIMM_A2", "—", "Empty", "—"]] },
);
assert.deepEqual(moduleTempReadings([{ smbusAddress: 0x18, tempC: 41.256 }, { smbusAddress: 0x1a, tempC: null }, { smbusAddress: 9, tempC: 40 }]), [
  { label: "Sensor 0x18", value: "41.26 °C" },
  { label: "Sensor 0x1A", value: NOT_REPORTED },
  { label: "Sensor 0x09", value: "40 °C" },
]);

// --- matching
const dA: DiskSpecs = { model: "A", sizeBytes: 1000, mediaType: "SSD", busType: "NVMe", firmware: "f1" };
const dB: DiskSpecs = { model: "B", sizeBytes: 2000, mediaType: "HDD", busType: "SATA", firmware: "f2" };
const iA = info();
const iB = info({ model: "B", sizeBytes: 2000, firmware: "f2", interface: "SATA" });
assert.equal(infoForDisk([iA, iB], [dA, dB], 1)?.model, "B");
assert.equal(infoForDisk([iB, iA], [dA, dB], 0)?.model, "A"); // different order: found by content
assert.equal(infoForDisk(null, [dA], 0), null);
assert.equal(infoForDisk([iA, iB], [dA, dB, { ...dA, model: "C" }], 2), null);
assert.equal(infoForDisk([iA], [dA], 3), null);
assert.equal(infoForDisk([{ ...iA, interface: null }], [dA], 0)?.model, "A");

// --- read state
assert.equal(isPending({ data: null, error: null }), true);
assert.equal(isPending({ data: null, error: "x" }), false);
assert.equal(isPending({ data: 1, error: null }), false);
assert.equal(readAtText(null), null);
assert.equal(/^Read at \d\d:\d\d:\d\d$/.test(readAtText(Date.now()) ?? ""), true);

console.log("hwDetailsModel checks passed");
