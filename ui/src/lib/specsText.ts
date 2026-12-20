import type { DiskDetail, DramTimings, GpuSpecs, MemoryModule, SystemSpecs } from "../bindings";

export type Row = [label: string, value: string];

const DASH = "—";
const UNITS = ["B", "KB", "MB", "GB", "TB"];

/** Drive health in percent from the reported percentage used (which may exceed 100): never below 0. */
export function healthPercent(percentageUsed: number): number {
  return Math.max(0, 100 - percentageUsed);
}

/** Binary units; no decimals when the value is whole, else one. */
export function formatBytes(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n) || n < 0) return DASH;
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const text = Number.isInteger(value) ? String(value) : value.toFixed(1);
  return `${text} ${UNITS[unit]}`;
}

/** Uppercase hex, zero padded to `width`. */
export function hex(n: number, width = 0): string {
  return n.toString(16).toUpperCase().padStart(width, "0");
}

function has(v: string | null | undefined): v is string {
  return v !== null && v !== undefined && v.trim() !== "";
}

/** Keeps only rows that have a value. */
function present(rows: [string, string | null | undefined][]): Row[] {
  return rows.filter((r): r is Row => has(r[1]));
}

function mhz(v: number | null): string | null {
  return v === null ? null : `${v} MHz`;
}

type CacheLike = { level: number; kind: "data" | "instruction" | "unified" | "trace"; sizeBytes: number; count: number };

function cacheLabel(level: number, kind: CacheLike["kind"]): string {
  if (kind === "unified") return `L${level} cache`;
  if (kind === "trace") return `L${level} trace cache`;
  return `L${level} ${kind} cache`;
}

/** One row per (level, kind), in input order; entries of one row joined with " + ". */
export function cacheRows(caches: CacheLike[]): Row[] {
  const rows: Row[] = [];
  const index = new Map<string, number>();
  for (const c of caches) {
    const label = cacheLabel(c.level, c.kind);
    const value = c.count > 1 ? `${c.count} × ${formatBytes(c.sizeBytes)}` : formatBytes(c.sizeBytes);
    const at = index.get(label);
    if (at === undefined) {
      index.set(label, rows.length);
      rows.push([label, value]);
    } else {
      rows[at][1] += ` + ${value}`;
    }
  }
  return rows;
}

export function cpuRows(s: SystemSpecs): Row[] {
  const c = s.cpu;
  const sig =
    c.family !== null && c.model !== null && c.stepping !== null
      ? `${hex(c.family)}h / ${hex(c.model)}h / ${c.stepping}`
      : null;
  const ext = c.extFamily !== null && c.extModel !== null ? `${hex(c.extFamily)}h / ${hex(c.extModel)}h` : null;
  let cores: string | null = c.cores === null ? null : String(c.cores);
  if (cores !== null && c.performanceCores !== null && c.efficiencyCores !== null) {
    cores += ` (${c.performanceCores}P + ${c.efficiencyCores}E)`;
  }
  const head = present([
    ["Name", has(c.name) ? c.name : DASH],
    ["Vendor", has(c.vendor) ? c.vendor : DASH],
    ["Codename", c.codename],
    ["Microarchitecture", c.microarchitecture],
    ["Socket", c.socket],
    ["Family / Model / Stepping", sig],
    ["Ext. Family / Ext. Model", ext],
    ["Cores", cores],
    ["Threads", c.threads === null ? null : String(c.threads)],
  ]);
  const tail = present([
    ["L3 complexes", c.l3Groups !== null && c.l3Groups > 1 ? String(c.l3Groups) : null],
    ["Base clock", mhz(c.baseMhz)],
    ["Current clock", mhz(c.currentMhz)],
    ["Bus clock", mhz(c.busMhz)],
    ["Instructions", c.instructions.length > 0 ? c.instructions.join(", ") : null],
  ]);
  return [...head, ...cacheRows(c.caches), ...tail];
}

export function boardRows(s: SystemSpecs): Row[] {
  const b = s.board;
  return present([
    ["System manufacturer", b.systemManufacturer],
    ["System product", b.systemProduct],
    ["Board manufacturer", b.boardManufacturer],
    ["Board product", b.boardProduct],
    ["Board version", b.boardVersion],
    ["BIOS vendor", b.biosVendor],
    ["BIOS version", b.biosVersion],
    ["BIOS date", b.biosDate],
    ["SMBIOS version", b.smbiosVersion],
  ]);
}

function rankText(rank: number | null): string | null {
  if (rank === null) return null;
  return { 1: "Single", 2: "Dual", 4: "Quad" }[rank] ?? String(rank);
}

/** "6000 MT/s (DRAM 3000 MHz)". */
function speedText(mts: number | null): string | null {
  return mts === null ? null : `${mts} MT/s (DRAM ${mts / 2} MHz)`;
}

function volts(mv: number): string {
  return `${(mv / 1000).toFixed(2)} V`;
}

function voltageText(m: MemoryModule): string | null {
  const parts: string[] = [];
  if (m.configuredVoltageMv !== null) parts.push(volts(m.configuredVoltageMv));
  if (m.minVoltageMv !== null && m.maxVoltageMv !== null) {
    parts.push(`range ${volts(m.minVoltageMv)} – ${volts(m.maxVoltageMv)}`);
  }
  return parts.length > 0 ? parts.join(", ") : null;
}

export function memorySummaryRows(s: SystemSpecs): Row[] {
  const m = s.memory;
  const speed = speedText(m.configuredSpeedMts ?? m.ratedSpeedMts);
  const slots =
    m.slotsTotal !== null ? `${m.slotsUsed} of ${m.slotsTotal}` : m.slotsUsed > 0 ? String(m.slotsUsed) : null;
  return present([
    ["Type", m.memoryType],
    ["Installed", m.installedBytes === null ? null : formatBytes(m.installedBytes)],
    ["Usable", m.usableBytes === null ? null : formatBytes(m.usableBytes)],
    ["Speed", speed],
    ["Slots", slots],
  ]);
}

export type XmpReminder = { likelyOff: boolean; text: string };

export function xmpReminder(s: SystemSpecs): XmpReminder {
  const speed = s.memory.configuredSpeedMts;
  const rated = s.memory.ratedSpeedMts;
  const ddr = s.memory.memoryType?.toUpperCase() ?? "";
  const lp = ddr.includes("LPDDR");
  if (lp) {
    return {
      likelyOff: false,
      text: "This PC uses LPDDR memory, which is soldered and has no XMP / EXPO setting." + (speed !== null ? ` It is running at ${speed} MT/s.` : ""),
    };
  }
  const jedec = speed !== null && ((ddr.includes("DDR4") && speed <= 2666) || (ddr.includes("DDR5") && speed <= 4800));
  const ratedFaster = speed !== null && rated !== null && rated > speed * 1.03;
  const tail = " Most laptops don't offer this setting.";
  if (ratedFaster) {
    return {
      likelyOff: true,
      text: `Memory is running at ${speed} MT/s but the modules report ${rated} MT/s. Enable XMP (Intel) or EXPO / DOCP (AMD) in the BIOS so it runs at its rated speed.${tail}`,
    };
  }
  if (jedec) {
    return {
      likelyOff: true,
      text: `Memory is running at ${speed} MT/s, a JEDEC default speed. If your kit is rated faster (check its label or product page), enable XMP (Intel) or EXPO / DOCP (AMD) in the BIOS so it runs at its rated speed.${tail}`,
    };
  }
  const base = "Reminder: memory kits only reach their advertised speed with XMP (Intel) or EXPO / DOCP (AMD) enabled in the BIOS.";
  const running = speed !== null ? ` Currently running at ${speed} MT/s; compare it with the speed on the kit's label.` : "";
  return { likelyOff: false, text: `${base}${running}${tail}` };
}

export function moduleTitle(m: MemoryModule): string {
  return [m.locator, m.bankLocator].filter(has).join(" / ") || "Module";
}

export function moduleRows(m: MemoryModule): Row[] {
  const type = [m.memoryType, m.formFactor].filter(has).join(" ");
  return present([
    ["Slot", moduleTitle(m)],
    ["Size", formatBytes(m.sizeBytes)],
    ["Manufacturer", m.manufacturer],
    ["Part number", m.partNumber],
    ["Type", type],
    ["Rated speed", speedText(m.speedMts)],
    ["Configured speed", speedText(m.configuredSpeedMts)],
    ["Rank", rankText(m.rank)],
    ["Data width", m.dataWidth === null ? null : `${m.dataWidth} bit`],
    ["Voltage", voltageText(m)],
  ]);
}

/** "10DE:2684 (subsys XXXXXXXX, rev A1)". */
function pciText(g: GpuSpecs): string | null {
  if (g.vendorId === null || g.deviceId === null) return null;
  const extra: string[] = [];
  if (g.subsysId !== null) extra.push(`subsys ${hex(g.subsysId, 8)}`);
  if (g.revision !== null) extra.push(`rev ${hex(g.revision, 2)}`);
  return `${hex(g.vendorId, 4)}:${hex(g.deviceId, 4)}${extra.length > 0 ? ` (${extra.join(", ")})` : ""}`;
}

export function gpuRows(g: GpuSpecs): Row[] {
  const driver = [g.driverVersion, g.driverDate ? `(${g.driverDate})` : null].filter(has).join(" ");
  const mode = g.resolution ? `${g.resolution}${g.refreshHz !== null ? ` @ ${g.refreshHz} Hz` : ""}` : null;
  return present([
    ["Name", g.name],
    ["Vendor", g.vendor],
    ["PCI IDs", pciText(g)],
    ["Dedicated VRAM", g.dedicatedVramBytes === null ? null : formatBytes(g.dedicatedVramBytes)],
    ["Shared memory", g.sharedMemoryBytes === null ? null : formatBytes(g.sharedMemoryBytes)],
    ["Driver", driver],
    ["Mode", mode],
  ]);
}

export function osRows(s: SystemSpecs): Row[] {
  const o = s.os;
  return present([
    ["OS", o.name],
    ["Version", o.version],
    ["Build", o.build],
    ["Architecture", o.architecture],
  ]);
}

function section(title: string, lines: string[]): string {
  return `== ${title} ==\n${lines.join("\n")}`;
}

/** Nanoseconds for `clocks` memory-controller clocks at `mts` MT/s (two data transfers per clock). */
function clocksToNs(clocks: number, mts: number | null): number | null {
  return mts === null || mts <= 0 ? null : Math.round((clocks * 2000) / mts);
}

/** Headline such as "DDR5-6000 · MCLK 3000 MHz · 2 channels". */
export function timingsHeader(t: DramTimings): string {
  const parts = [`${t.ddr ?? "DRAM"}${t.dataRateMts === null ? "" : `-${t.dataRateMts}`}`];
  if (t.mclkMhz !== null) parts.push(`MCLK ${t.mclkMhz} MHz`);
  parts.push(`${t.channelsEnabled} channel${t.channelsEnabled === 1 ? "" : "s"}`);
  if (t.channelsDiffer) parts.push("channels differ, showing channel A");
  return parts.join(" · ");
}

/** ZenTimings-style rows; unavailable (null) values are skipped. Empty when no timings were read. */
export function timingRows(t: DramTimings): Row[] {
  const s = t.timings;
  if (s === null) return [];
  const rows: Row[] = [];
  const num = (label: string, v: number | null) => {
    if (v !== null) rows.push([label, String(v)]);
  };
  const flag = (label: string, v: boolean | null, on: string, off: string) => {
    if (v !== null) rows.push([label, v ? on : off]);
  };
  num("tCL", s.cl);
  num("tRCDRD", s.rcdRd);
  num("tRCDWR", s.rcdWr);
  num("tRP", s.rp);
  num("tRAS", s.ras);
  num("tRC", s.rc);
  num("tRRDS", s.rrdS);
  num("tRRDL", s.rrdL);
  num("tFAW", s.faw);
  num("tWTRS", s.wtrS);
  num("tWTRL", s.wtrL);
  num("tWR", s.wr);
  num("tRTP", s.rtp);
  num("tCWL", s.cwl);
  num("tRDRDSCL", s.rdrdScl);
  num("tWRWRSCL", s.wrwrScl);
  num("tCKE", s.cke);
  num("tREFI", s.refi);
  if (s.rfc !== null) {
    const rfcNs = clocksToNs(s.rfc, t.dataRateMts);
    rows.push(["tRFC", rfcNs === null ? String(s.rfc) : `${s.rfc} = ${rfcNs} ns`]);
  }
  num("tRFC2", s.rfc2);
  num("tRFC4", s.rfc4);
  num("tRFCsb", s.rfcSb);
  flag("GDM", s.gdm, "Enabled", "Disabled");
  flag("Cmd2T", s.cmd2t, "2T", "1T");
  flag("Power down", s.powerDown, "Enabled", "Disabled");
  flag("Bank group swap", s.bankGroupSwap, "Enabled", "Disabled");
  return rows;
}

/** Raw IMC dwords such as `0x4000 = 0x12345678`; empty for verified controllers. */
export function rawRegisterLines(t: DramTimings): string[] {
  if (t.verified) return [];
  return t.rawRegisters.map((r) => `0x${hex(r.offset, 4)} = 0x${hex(r.value, 8)}`);
}

const CRITICAL_WARNINGS = ["Spare low", "Temperature", "Reliability degraded", "Read-only", "Backup failed"];

/** "None" for 0, else the set bits of the NVMe Critical Warning byte as a comma list; undefined bits show as Unknown. */
export function criticalWarningText(mask: number): string {
  const names = CRITICAL_WARNINGS.filter((_, bit) => (mask >> bit) & 1);
  const rest = (mask & ~0x1f) >>> 0;
  if (names.length === 0) return mask === 0 ? "None" : `Unknown (0x${hex(rest, 2)})`;
  if (rest !== 0) names.push(`Unknown (0x${hex(rest, 2)})`);
  return names.join(", ");
}

/** The DRAM verdict row text for a disk; null = omit the row. */
export function diskDramText(d: DiskDetail): string | null {
  if (d.disk.mediaType === "HDD") return null;
  if (d.dram !== null) {
    return d.dram.usesHmb
      ? `Likely DRAM-less (requests ${formatBytes(d.dram.hmbPreferredKib * 1024)} host memory buffer)`
      : "Likely has DRAM (no host memory buffer)";
  }
  if (d.disk.busType === "NVMe") return d.dramNeedsAdmin ? "Needs administrator" : "Not reported";
  return d.disk.busType === null ? "Not detectable on this drive" : `Not detectable on ${d.disk.busType} drives`;
}

/** DRAM verdict first, then the drive-health fields that are known. Never contains empty or "—" values. */
export function diskHealthRows(d: DiskDetail): Row[] {
  const rows: Row[] = [];
  const dram = diskDramText(d);
  if (dram !== null) rows.push(["DRAM", dram]);
  const h = d.health;
  if (h === null) return rows;
  if (h.temperatureC !== null) rows.push(["Temperature", `${h.temperatureC} °C`]);
  // SSD wear only (NVMe log, or a disk known to be an SSD / SCM): HDDs and disks of unknown media type
  // report a meaningless 0 through the Windows counters.
  const wearKnown = h.source === "nvme" || d.disk.mediaType === "SSD" || d.disk.mediaType === "SCM";
  if (h.percentageUsed !== null && wearKnown) rows.push(["Health", `${healthPercent(h.percentageUsed)}%`]);
  if (h.availableSparePct !== null) {
    const threshold = h.availableSpareThresholdPct !== null ? ` (threshold ${h.availableSpareThresholdPct}%)` : "";
    rows.push(["Available spare", `${h.availableSparePct}%${threshold}`]);
  }
  if (h.powerOnHours !== null) rows.push(["Power-on hours", `${h.powerOnHours.toLocaleString()} h`]);
  if (h.dataWrittenBytes !== null) rows.push(["Data written", formatBytes(h.dataWrittenBytes)]);
  if (h.dataReadBytes !== null) rows.push(["Data read", formatBytes(h.dataReadBytes)]);
  if (h.mediaErrors !== null) rows.push(["Media errors", h.mediaErrors.toLocaleString()]);
  if (h.unsafeShutdowns !== null) rows.push(["Unsafe shutdowns", h.unsafeShutdowns.toLocaleString()]);
  if (h.readErrors !== null) rows.push(["Read errors", h.readErrors.toLocaleString()]);
  if (h.writeErrors !== null) rows.push(["Write errors", h.writeErrors.toLocaleString()]);
  if (h.criticalWarning !== null) rows.push(["Critical warning", criticalWarningText(h.criticalWarning)]);
  rows.push(["Source", h.source === "nvme" ? "NVMe SMART log" : "Windows storage counters"]);
  return rows;
}

function rowLines(rows: Row[]): string[] {
  return rows.map(([k, v]) => `${k}: ${v}`);
}

/** Plain-text report; null values are skipped and no serial numbers are ever included. */
export function formatSpecsText(s: SystemSpecs, timings?: DramTimings | null, diskDetails?: DiskDetail[] | null): string {
  const memLines = rowLines(memorySummaryRows(s));
  s.memory.modules.forEach((m, i) => {
    memLines.push(`Module ${i + 1}:`);
    memLines.push(...rowLines(moduleRows(m)).map((l) => `  ${l}`));
  });
  const gpuLines: string[] = [];
  s.gpus.forEach((g, i) => {
    if (i > 0) gpuLines.push("");
    gpuLines.push(...rowLines(gpuRows(g)));
  });
  const diskLines = s.disks.map((d) =>
    [d.model, d.sizeBytes === null ? null : formatBytes(d.sizeBytes), d.mediaType, d.busType, d.firmware ? `fw ${d.firmware}` : null]
      .filter(has)
      .join(", "),
  );
  const sections = [
    section("CPU", rowLines(cpuRows(s))),
    section("Mainboard", rowLines(boardRows(s))),
    section("Memory", memLines),
    section("Graphics", gpuLines),
    section("Storage", diskLines),
    section("System", rowLines(osRows(s))),
  ];
  if (diskDetails && diskDetails.length > 0) {
    const lines: string[] = [];
    diskDetails.forEach((d, i) => {
      lines.push(`${d.disk.model ?? `Disk ${i + 1}`}:`);
      const rows = diskHealthRows(d);
      const status = { ok: "not reported", needsAdmin: "needs administrator", notReported: "not reported", failed: "could not be read" }[d.healthStatus];
      lines.push(...(rows.length > 0 ? rowLines(rows) : [`Health: ${status}`]).map((l) => `  ${l}`));
    });
    sections.push(section("Drive health", lines));
  }
  if (timings && timings.status === "ok" && timings.timings !== null) {
    const lines = [timingsHeader(timings)];
    if (timings.controller !== null) lines.push(`Controller: ${timings.controller}`);
    if (!timings.verified) lines.push("Unverified on this CPU generation");
    lines.push(...rowLines(timingRows(timings)));
    sections.push(section("Timings", lines));
  }
  if (timings && !timings.verified && timings.rawRegisters.length > 0) {
    sections.push(section("IMC registers (unverified)", rawRegisterLines(timings)));
  }
  return sections.join("\n\n");
}
