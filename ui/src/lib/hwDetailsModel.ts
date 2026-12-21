import type {
  CpuDetails,
  DiskDetail,
  DiskHealth,
  DiskInfo,
  DiskSpecs,
  GpuSensors,
  MemorySlot,
  ModuleTemp,
  NvmeHealthLog,
  SensorAccess,
  SmartAttribute,
} from "../bindings";
import { formatGhz, formatTempC } from "./dashboardModel.ts";
import { criticalWarningText, diskDramText, formatBytes, healthPercent, hex } from "./specsText.ts";

/** Shown for a value the drive, driver or sensor does not report (never "0" and never an empty cell). */
export const NOT_REPORTED = "Not reported";

const DASH = "—";

/** One tile of a Readings grid. `value` is already formatted. */
export type Reading = {
  label: string;
  value: string;
  /** Small muted line under the value (limits, thresholds). */
  note?: string;
  /** Value in the warning colour. */
  warn?: boolean;
  /** 0..1: a progress bar under the value. */
  bar?: number;
  /** Value shown as a status pill with a dot in this tone. */
  pill?: "ok" | "warn" | "none";
};

/** The last reply of an on-demand reading: kept while a reload runs or fails; `at` = Date.now() of the last good reply. */
export type LiveRead<T> = { data: T | null; error: string | null; loading: boolean; at: number | null };

/** The first request has neither answered nor failed yet. */
export function isPending(r: Pick<LiveRead<unknown>, "data" | "error">): boolean {
  return r.data === null && r.error === null;
}

/** "Read at 14:03:22" (local time, 24 h); null before the first good reply. */
export function readAtText(at: number | null): string | null {
  if (at === null) return null;
  const d = new Date(at);
  const p = (n: number) => String(n).padStart(2, "0");
  return `Read at ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

const int = (n: number): string => n.toLocaleString("en-US");
const clamp01 = (n: number): number => Math.min(1, Math.max(0, n));
const NVME_UNIT_BYTES = 512_000;
const nvmeBytes = (units: number): string => formatBytes(units * NVME_UNIT_BYTES);
const dec1 = (n: number): string => n.toFixed(1);
const volts = (v: number): string => `${v.toFixed(3)} V`;

// --- drives -------------------------------------------------------------------------------------

function sameDisk(info: DiskInfo, disk: DiskSpecs): boolean {
  return (
    info.model === disk.model &&
    info.sizeBytes === disk.sizeBytes &&
    info.firmware === disk.firmware &&
    (info.interface === null || disk.busType === null || info.interface === disk.busType)
  );
}

/** The info entry of `disks[index]`: the one at the same position when it describes that disk, else the first entry that does. */
export function infoForDisk(infos: DiskInfo[] | null, disks: DiskSpecs[], index: number): DiskInfo | null {
  const disk = disks[index];
  if (infos === null || disk === undefined) return null;
  const same = infos[index];
  if (same !== undefined && sameDisk(same, disk)) return same;
  return infos.find((i) => sameDisk(i, disk)) ?? null;
}

export type DiskStatus = { text: "Good" | "Attention" | typeof NOT_REPORTED; tone: "ok" | "warn" | "none"; note: string | null };

/** SATA rule: an attribute with a threshold above 0 whose current value fell to or below it. */
function isFailing(a: SmartAttribute): boolean {
  return a.threshold !== null && a.threshold > 0 && a.current <= a.threshold;
}

function warningStatus(mask: number): DiskStatus {
  return mask === 0 ? { text: "Good", tone: "ok", note: null } : { text: "Attention", tone: "warn", note: criticalWarningText(mask) };
}

/** NVMe log critical warning, else the SATA attribute rule, else the critical warning of the Windows counters. */
export function diskStatus(info: DiskInfo | null, health: DiskHealth | null): DiskStatus {
  const log = info?.nvmeLog ?? null;
  if (log !== null) return warningStatus(log.criticalWarning);
  const attrs = info?.smartAttributes ?? [];
  if (attrs.length > 0) {
    const failing = attrs.filter(isFailing).length;
    return failing > 0
      ? { text: "Attention", tone: "warn", note: `${failing} ${failing === 1 ? "attribute" : "attributes"} at or below threshold` }
      : { text: "Good", tone: "ok", note: null };
  }
  if (health !== null && health.criticalWarning !== null) return warningStatus(health.criticalWarning);
  return { text: NOT_REPORTED, tone: "none", note: null };
}

export { healthPercent };

export type DiskOverview = { headline: Reading[]; totals: Reading[]; source: string | null; empty: boolean };

/**
 * The drive overview: three headline tiles (status, temperature, spare) and the totals that are known.
 * `wear: false` ignores the Windows counters' wear value (HDDs and disks of unknown type report a meaningless 0 there).
 */
export function diskOverview(info: DiskInfo | null, health: DiskHealth | null, opts: { wear?: boolean } = {}): DiskOverview {
  const log = info?.nvmeLog ?? null;
  const attrs = info?.smartAttributes ?? [];
  if (log === null && health === null && attrs.length === 0) return { headline: [], totals: [], source: null, empty: true };

  const source =
    log !== null || health?.source === "nvme" ? "NVMe SMART log" : health !== null ? "Windows storage counters" : "SMART attributes";

  // Status, with the health figure (100 minus the percentage used) as its second line.
  const status = diskStatus(info, health);
  const used = log !== null ? log.percentageUsed : opts.wear === false || health === null ? null : health.percentageUsed;
  const healthNote = used !== null ? `Health ${healthPercent(used)}%` : opts.wear !== false ? "Health not reported" : null;
  const statusNote = [status.note, healthNote].filter((x): x is string => x !== null).join(" · ");
  const statusTile: Reading = { label: "Status", value: status.text, pill: status.tone };
  if (statusNote !== "") statusTile.note = statusNote;
  if (used !== null) statusTile.bar = clamp01(healthPercent(used) / 100);

  // Temperature against the drive's thresholds.
  const temp = log?.compositeTempC ?? health?.temperatureC ?? null;
  const warnAt = info?.tempWarningC ?? null;
  const critAt = info?.tempCriticalC ?? null;
  const tempTile: Reading = { label: "Temperature", value: temp === null ? NOT_REPORTED : `${temp} °C` };
  if (warnAt !== null && critAt !== null) tempTile.note = `Warning at ${warnAt} °C · critical at ${critAt} °C`;
  else if (warnAt !== null) tempTile.note = `Warning at ${warnAt} °C`;
  else if (critAt !== null) tempTile.note = `Critical at ${critAt} °C`;
  const limit = critAt ?? warnAt;
  if (temp !== null) {
    if (limit !== null && limit > 0) tempTile.bar = clamp01(temp / limit);
    if (warnAt !== null && temp >= warnAt) tempTile.warn = true;
  }

  // Spare capacity.
  const spare = log?.availableSparePct ?? health?.availableSparePct ?? null;
  const spareAt = log?.spareThresholdPct ?? health?.availableSpareThresholdPct ?? null;
  const spareTile: Reading = { label: "Available spare", value: spare === null ? NOT_REPORTED : `${spare}%` };
  if (spare !== null) spareTile.bar = clamp01(spare / 100);
  if (spareAt !== null) spareTile.note = `Threshold ${spareAt}%`;

  const totals: Reading[] = [];
  const add = (label: string, value: string | null) => {
    if (value !== null) totals.push({ label, value });
  };
  const num = (n: number | null | undefined) => (n === null || n === undefined ? null : int(n));
  add("Data read", log !== null ? nvmeBytes(log.dataUnitsRead) : health?.dataReadBytes == null ? null : formatBytes(health.dataReadBytes));
  add("Data written", log !== null ? nvmeBytes(log.dataUnitsWritten) : health?.dataWrittenBytes == null ? null : formatBytes(health.dataWrittenBytes));
  const hours = log?.powerOnHours ?? health?.powerOnHours ?? null;
  add("Power-on time", hours === null ? null : `${int(hours)} h`);
  add("Power cycles", num(log?.powerCycles));
  add("Unsafe shutdowns", num(log?.unsafeShutdowns ?? health?.unsafeShutdowns));
  add("Media errors", num(log?.mediaErrors ?? health?.mediaErrors));
  add("Read errors", num(health?.readErrors));
  add("Write errors", num(health?.writeErrors));

  return { headline: [statusTile, tempTile, spareTile], totals, source, empty: false };
}

/** `PCIe 4.0 ×4 (drive supports PCIe 5.0 ×4)` or `SATA 6 Gb/s`; null when the link is unknown. */
export function transferModeText(info: DiskInfo): string | null {
  if (info.pcieGen !== null) {
    const now = `PCIe ${info.pcieGen}.0${info.pcieWidth !== null ? ` ×${info.pcieWidth}` : ""}`;
    const maxKnown = info.pcieGenMax !== null && info.pcieWidthMax !== null;
    const differs = maxKnown && (info.pcieGenMax !== info.pcieGen || (info.pcieWidth !== null && info.pcieWidthMax !== info.pcieWidth));
    return differs ? `${now} (drive supports PCIe ${info.pcieGenMax}.0 ×${info.pcieWidthMax})` : now;
  }
  if (info.sataGbps !== null) {
    const now = `SATA ${info.sataGbps} Gb/s`;
    return info.sataGbpsMax !== null && info.sataGbpsMax !== info.sataGbps ? `${now} (drive supports ${info.sataGbpsMax} Gb/s)` : now;
  }
  return null;
}

function volumeLine(v: DiskInfo["volumes"][number]): string {
  const where = v.mountPoints.length > 0 ? v.mountPoints.join(", ") : "No drive letter";
  const rest = [v.label, v.fileSystem, v.sizeBytes === null ? null : formatBytes(v.sizeBytes)].filter((x): x is string => x !== null && x.trim() !== "");
  return [where, ...rest].join(" · ");
}

function onOff(v: boolean | null): string {
  return v === null ? NOT_REPORTED : v ? "On" : "Off";
}

function sectorText(info: DiskInfo | null): string {
  const logical = info?.logicalSectorBytes ?? null;
  const physical = info?.physicalSectorBytes ?? null;
  const parts = [logical === null ? null : `${formatBytes(logical)} logical`, physical === null ? null : `${formatBytes(physical)} physical`].filter(
    (x): x is string => x !== null,
  );
  return parts.length === 0 ? NOT_REPORTED : parts.join(", ");
}

/**
 * The Device information rows, left block first and the right block from the "Interface" row on.
 * Unknown values read NOT_REPORTED; the DRAM row is left out for HDDs and until the health entry arrived.
 */
export function deviceInfoRows(disk: DiskSpecs | null, info: DiskInfo | null, detail: DiskDetail | null): { label: string; value: string | string[] }[] {
  const size = disk?.sizeBytes ?? info?.sizeBytes ?? null;
  const rows: { label: string; value: string | string[] }[] = [
    { label: "Model", value: disk?.model ?? info?.model ?? NOT_REPORTED },
    { label: "Firmware", value: disk?.firmware ?? info?.firmware ?? NOT_REPORTED },
    { label: "Capacity", value: size === null ? NOT_REPORTED : `${formatBytes(size)} (${int(size)} bytes)` },
    { label: "Volumes", value: info === null ? NOT_REPORTED : info.volumes.length === 0 ? "None" : info.volumes.map(volumeLine) },
    { label: "Type", value: disk?.mediaType ?? NOT_REPORTED },
    { label: "Disk number", value: info?.diskNumber == null ? NOT_REPORTED : `Disk ${info.diskNumber}` },
  ];
  const dram = detail === null ? null : diskDramText(detail);
  if (dram !== null) rows.push({ label: "DRAM", value: dram });
  rows.push(
    { label: "Interface", value: info?.interface ?? disk?.busType ?? NOT_REPORTED },
    { label: "Transfer mode", value: (info === null ? null : transferModeText(info)) ?? NOT_REPORTED },
    { label: "Sector size", value: sectorText(info) },
    { label: "TRIM", value: onOff(info?.trimEnabled ?? null) },
    { label: "Write cache", value: onOff(info?.writeCacheEnabled ?? null) },
  );
  return rows;
}

type AttrRow = { name: string; value: string; raw: string };

/** NVMe health log as three groups of Attribute / Value / Raw rows. */
export function nvmeAttributeGroups(log: NvmeHealthLog): { title: "Health" | "Usage" | "Temperature"; rows: AttrRow[] }[] {
  const plain = (name: string, n: number, unit = ""): AttrRow => ({ name, value: `${int(n)}${unit}`, raw: String(n) });
  const kelvin = (c: number) => `${c + 273} K`;
  const temps: AttrRow[] = [
    log.compositeTempC === null
      ? { name: "Composite temperature", value: NOT_REPORTED, raw: DASH }
      : { name: "Composite temperature", value: `${log.compositeTempC} °C`, raw: kelvin(log.compositeTempC) },
    ...log.tempSensors.map((s) => ({ name: `Sensor ${s.index}`, value: `${s.tempC} °C`, raw: kelvin(s.tempC) })),
    plain("Time above warning temperature", log.warningTempMinutes, " min"),
    plain("Time above critical temperature", log.criticalTempMinutes, " min"),
    plain("Thermal throttle 1 count", log.thermalTransitions1),
    plain("Thermal throttle 2 count", log.thermalTransitions2),
    plain("Thermal throttle 1 time", log.thermalTime1S, " s"),
    plain("Thermal throttle 2 time", log.thermalTime2S, " s"),
  ];
  return [
    {
      title: "Health",
      rows: [
        { name: "Critical warning", value: criticalWarningText(log.criticalWarning), raw: `0x${hex(log.criticalWarning, 2)}` },
        plain("Available spare", log.availableSparePct, "%"),
        plain("Available spare threshold", log.spareThresholdPct, "%"),
        plain("Percentage used", log.percentageUsed, "%"),
        plain("Media and data integrity errors", log.mediaErrors),
      ],
    },
    {
      title: "Usage",
      rows: [
        { name: "Data units read", value: nvmeBytes(log.dataUnitsRead), raw: String(log.dataUnitsRead) },
        { name: "Data units written", value: nvmeBytes(log.dataUnitsWritten), raw: String(log.dataUnitsWritten) },
        plain("Host read commands", log.hostReadCommands),
        plain("Host write commands", log.hostWriteCommands),
        plain("Controller busy time", log.controllerBusyMinutes, " min"),
        plain("Power cycles", log.powerCycles),
        plain("Power-on hours", log.powerOnHours),
        plain("Unsafe shutdowns", log.unsafeShutdowns),
        plain("Error log entries", log.errorLogEntries),
      ],
    },
    { title: "Temperature", rows: temps },
  ];
}

/** SATA SMART table rows; a missing threshold reads "—", an unnamed attribute "Attribute <id>". */
export function sataAttributeRows(
  attrs: SmartAttribute[],
): { id: string; name: string; current: string; worst: string; threshold: string; raw: string; failing: boolean }[] {
  return attrs.map((a) => ({
    id: String(a.id),
    name: a.name ?? `Attribute ${a.id}`,
    current: String(a.current),
    worst: String(a.worst),
    threshold: a.threshold === null ? DASH : String(a.threshold),
    raw: int(a.raw),
    failing: isFailing(a),
  }));
}

// --- processor ----------------------------------------------------------------------------------

/** A tile with a value and/or a limit; null when it has neither. */
function limited(label: string, value: number | null, limit: number | null, fmt: (n: number) => string): Reading | null {
  if (value === null && limit === null) return null;
  const tile: Reading = { label, value: value === null ? DASH : fmt(value) };
  if (limit !== null) tile.note = `limit ${fmt(limit)}`;
  return tile;
}

function plainTile(label: string, value: number | null, fmt: (n: number) => string): Reading | null {
  return value === null ? null : { label, value: fmt(value) };
}

const watts1 = (n: number) => `${dec1(n)} W`;
const amps1 = (n: number) => `${dec1(n)} A`;
const mhzText = (n: number) => `${Math.round(n)} MHz`;
const celsius = (n: number) => `${Math.round(n)} °C`;

function intelLimitTile(label: string, w: number | null, enabled: boolean, windowS: number | null): Reading | null {
  if (w === null) return null;
  const parts = [enabled ? "enabled" : "disabled", windowS === null ? null : `${windowS} s window`].filter((x): x is string => x !== null);
  return { label, value: watts1(w), note: parts.join(" · ") };
}

/** The internal-sensor tiles of the processor in titled groups; tiles without a value or limit and empty groups are dropped. */
export function smuGroups(d: CpuDetails): { title: string; items: Reading[]; snapshot?: true }[] {
  const s = d.smu;
  const il = d.intelLimits;
  const keep = (items: (Reading | null)[]): Reading[] => items.filter((x): x is Reading => x !== null);

  const power = keep([
    s && limited("Package power (PPT)", s.pptW, s.pptLimitW, watts1),
    s && limited("Sustained current (TDC)", s.tdcA, s.tdcLimitA, amps1),
    s && limited("Peak current (EDC)", s.edcA, s.edcLimitA, amps1),
    s && plainTile("SoC power", s.socPowerW, watts1),
    il && intelLimitTile("Long-term limit (PL1)", il.pl1W, il.pl1Enabled, il.pl1WindowS),
    il && intelLimitTile("Short-term limit (PL2)", il.pl2W, il.pl2Enabled, il.pl2WindowS),
    il && { label: "Limits locked", value: il.locked ? "Yes" : "No" },
  ]);
  const voltage = !s
    ? []
    : keep([
        plainTile("Core voltage (VID)", s.vddVidV, volts),
        plainTile("Core rail (VDDCR_VDD)", s.vddcrVddV, volts),
        plainTile("SoC rail (VDDCR_SOC)", s.vddcrSocV, volts),
        plainTile("VDD_MISC", s.vddMiscV, volts),
        plainTile("CLDO_VDDP", s.cldoVddpV, volts),
        plainTile("VDDG IOD", s.vddgIodV, volts),
        plainTile("VDDG CCD", s.vddgCcdV, volts),
      ]);
  const clocks = !s
    ? []
    : keep([
        plainTile("Fabric clock (FCLK)", s.fclkMhz, mhzText),
        plainTile("Memory controller clock (UCLK)", s.uclkMhz, mhzText),
        plainTile("Memory clock (MCLK)", s.mclkMhz, mhzText),
      ]);
  const temps = keep([
    s && limited("Control temperature", s.thmC, s.thmLimitC, celsius),
    s && plainTile("IO die hot spot", s.iodHotspotC, celsius),
    ...d.ccdTemps.map((c) => plainTile(`CCD ${c.ccd + 1}`, c.tempC, celsius)),
    ...(s ? s.ccdL3TempsC.map((t, i) => plainTile(`CCD ${i + 1} L3`, t, celsius)) : []),
  ]);
  // `snapshot`: the tiles are fixed at runtime (clocks, Intel limits), so a live view keeps their "Read at" time next to the title.
  return [
    { title: "Power and limits", items: power, ...(s ? {} : { snapshot: true as const }) },
    { title: "Voltage", items: voltage },
    { title: "Clocks", items: clocks, snapshot: true as const },
    { title: "Temperatures", items: temps },
  ].filter((g) => g.items.length > 0);
}

/** The per-core table; a column in which every row is empty is left out, a single empty cell reads "—". */
export function coreTable(d: CpuDetails): { columns: string[]; rows: string[][] } {
  const optional: { column: string; cell: (c: CpuDetails["cores"][number]) => string | null }[] = [
    { column: "Clock", cell: (c) => (c.clockMhz === null ? null : formatGhz(c.clockMhz)) },
    { column: "Effective clock", cell: (c) => (c.effectiveClockMhz === null ? null : formatGhz(c.effectiveClockMhz)) },
    { column: "Active (%)", cell: (c) => (c.activePct === null ? null : `${Math.round(c.activePct)}%`) },
    { column: "Temperature", cell: (c) => (c.tempC === null ? null : formatTempC(c.tempC)) },
    { column: "Power", cell: (c) => (c.powerW === null ? null : watts1(c.powerW)) },
    { column: "Voltage", cell: (c) => (c.voltageV === null ? null : volts(c.voltageV)) },
  ];
  const kept = optional.filter((o) => d.cores.some((c) => o.cell(c) !== null));
  return {
    columns: ["Core", ...kept.map((o) => o.column)],
    rows: d.cores.map((c) => [`Core ${c.core + 1}`, ...kept.map((o) => o.cell(c) ?? DASH)]),
  };
}

/**
 * Why a sensor group is empty. null for "ok" and for "pawnIoMissing" (that one is the PawnIO instructions block, not a sentence).
 */
export function sensorNoteText(status: SensorAccess, what: "cpu" | "memory"): string | null {
  switch (status) {
    case "ok":
    case "pawnIoMissing":
      return null;
    case "notElevated":
      return what === "cpu"
        ? "Run Optimizer as administrator to read per-core temperature, power and voltage."
        : "Run Optimizer as administrator to read module temperatures.";
    case "unsupported":
      return what === "cpu"
        ? "This processor's internal sensors are not supported."
        : "This memory does not report temperatures (only DDR5 modules with a sensor do).";
    case "busy":
      return "The sensors were busy. Refresh to try again.";
    case "failed":
      return what === "cpu" ? "The processor's sensors could not be read." : "Module temperatures could not be read.";
  }
}

// --- graphics card ------------------------------------------------------------------------------

/** Temperature, hot spot, power, fan and voltage of one graphics card; every missing value reads NOT_REPORTED. */
export function gpuSensorReadings(g: GpuSensors): Reading[] {
  const or = (v: number | null, fmt: (n: number) => string) => (v === null ? NOT_REPORTED : fmt(v));
  const fan: Reading = { label: "Fan", value: NOT_REPORTED };
  if (g.fanRpm !== null) {
    fan.value = g.fanRpm === 0 ? "Stopped" : `${int(g.fanRpm)} RPM`;
    if (g.fanPct !== null && g.fanRpm !== 0) fan.note = `${g.fanPct}%`;
  } else if (g.fanPct !== null) {
    fan.value = g.fanPct === 0 ? "Stopped" : `${g.fanPct}%`;
  }
  return [
    { label: "Temperature", value: or(g.tempC, celsius) },
    { label: "Hot spot", value: or(g.hotspotC, celsius) },
    { label: "Power", value: or(g.powerW, watts1) },
    fan,
    { label: "Voltage", value: or(g.voltageMv, (mv) => volts(mv / 1000)) },
  ];
}

const sameName = (a: string | null, b: string | null): boolean => a !== null && b !== null && a.trim().toLowerCase() === b.trim().toLowerCase();

/** Hardware ID and PCI location of the graphics card called `name`, when exactly one sensor entry carries that name. */
export function gpuIdentityRows(name: string | null, entries: GpuSensors[] | null): { label: string; value: string }[] {
  if (entries === null) return [];
  const hits = entries.filter((e) => sameName(e.name, name));
  if (hits.length !== 1) return [];
  const g = hits[0];
  const rows: { label: string; value: string }[] = [];
  const id = [
    g.vendorId === null ? null : `VEN_${hex(g.vendorId, 4)}`,
    g.deviceId === null ? null : `DEV_${hex(g.deviceId, 4)}`,
    g.subsysId === null ? null : `SUBSYS_${hex(g.subsysId, 8)}`,
  ].filter((x): x is string => x !== null);
  if (id.length > 0) rows.push({ label: "Hardware ID", value: id.join("&") });
  const where = [
    g.pciBus === null ? null : `bus ${g.pciBus}`,
    g.pciDevice === null ? null : `device ${g.pciDevice}`,
    g.pciFunction === null ? null : `function ${g.pciFunction}`,
  ].filter((x): x is string => x !== null);
  if (where.length > 0) rows.push({ label: "PCI location", value: where.join(", ") });
  return rows;
}

// --- memory -------------------------------------------------------------------------------------

/** One row per slot: locator, bank, size ("Empty" for a free slot) and data / total width. */
export function slotTable(slots: MemorySlot[]): { columns: string[]; rows: string[][] } {
  return {
    columns: ["Slot", "Bank", "Size", "Width"],
    rows: slots.map((s) => [
      s.locator ?? DASH,
      s.bankLocator ?? DASH,
      !s.populated ? "Empty" : s.sizeBytes === null ? DASH : formatBytes(s.sizeBytes),
      s.dataWidthBits === null || s.totalWidthBits === null ? DASH : `${s.dataWidthBits} / ${s.totalWidthBits} bit`,
    ]),
  };
}

/** Module temperature tiles labelled by SMBus address (the slot a sensor belongs to cannot be read). */
export function moduleTempReadings(temps: ModuleTemp[]): Reading[] {
  return temps.map((t) => ({
    label: `Sensor 0x${hex(t.smbusAddress, 2)}`,
    value: t.tempC === null ? NOT_REPORTED : `${Number(t.tempC.toFixed(2))} °C`,
  }));
}
