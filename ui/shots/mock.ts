// Dev-only screenshot harness: a mocked Tauri backend, deterministic fixtures, a step driver and a
// horizontal-scroll audit. Loaded by ui/shots/index.html before the real UI (ui/src/main.tsx), so the
// app renders unchanged. Never imported by the app itself; the harness is outside tsconfig `include`.
//
// URL contract (see capture.mjs for the runner):
//   ?steps=<step>;<step>...  &scheme=light|dark  &elevated=0|1  &mcp=on|off (default on: MCP server running)
//   &fail=<command>,<command>...  those commands reject with "Simulated failure"
//   &install=none  no Windows install USB is connected (Setup's install-USB panel lists its tools instead of drives)
//   &gpu=none  no GPU reading at all (every live GPU value is null, gpuSupported false)
//   &sensors=<SensorAccess>  forces the processor and memory sensor status of cpu_details / memory_details
//              (ok | notElevated | pawnIoMissing | unsupported | busy | failed); every reading that needs it is null then,
//              as for elevated=0 (which implies notElevated when sensors is not given)
//   &live=<SensorAccess>  forces the sensorStatus of cpu_live / memory_live only (the snapshot handlers keep using sensors=/elevated=);
//              default = the same status as the snapshot. A status other than ok gives a sample shaped like the non-ok snapshot
//   &busyFirst=<n>  the first n calls of cpu_details and, counted separately, the first n calls of memory_details reply as for the
//              status busy; later calls use the status above (default 0). The live handlers are not affected
//   &fast=<n>  timers of 1000 ms or more run n times faster (the app's 2 s polls), so a short `wait` step fills the charts;
//              the harness's own waits stay real time
// Steps: nav:<pageId, System sub-page id or Storage sub-page id (drives | cleanup)> | click:<css> | context:<css> | scroll:<css|auto>:<px> | show:<css> | wait:<ms> | emit:displayConfirm
//   | type:<css>|<text> (sets a text field's value the way typing does; the preview of the install-USB form is debounced, so wait ~600 ms after)
//   | select:<css>|<value> (picks an option of a native select by its value, e.g. select:.irq-editor label:nth-child(2) select|1)
//   | css:<rule> (adds one CSS rule to the page, e.g. css:.sec-perf>.sec-tip{display:flex} to show a :hover-only tooltip; the rule may not contain ';')
// When done, <html> gets data-shots-ready="1", data-hscroll='<JSON>', data-tabs-more ("1" when the tab bar shows its More button)
// and, on a failed step, data-shots-error.

import type {
  AnswerFileOptions,
  AnswerFileWritten,
  AppSettings,
  CleanupCategoryInfo,
  CleanupCategoryResult,
  CleanupPlan,
  CleanupPreviewItem,
  CleanupProgress,
  CpuDetails,
  CpuLive,
  CpuTopology,
  DefragStatus,
  DeviceDriver,
  DiskDetail,
  DiskInfo,
  DiskLive,
  DramTimings,
  DriveInfo,
  EthernetSettings,
  GpuLive,
  GpuSensors,
  HardwareInventory,
  InstallDrive,
  InterruptField,
  InterruptInventory,
  InterruptPlan,
  InterruptRunResult,
  JournalEntry,
  McpActivityEntry,
  LargeFile,
  LocaleChoice,
  McpStatus,
  MemoryDetails,
  MemoryLive,
  NetAdapter,
  NodeChildren,
  NetworkStatus,
  OwnInstaller,
  PciDevice,
  PingResponse,
  PresetPlan,
  ProcessInfo,
  RecycleOutcome,
  ScanProgress,
  ScanSummary,
  SecurityGuideEntry,
  SecurityStatus,
  SensorAccess,
  ServiceInfo,
  ServiceStartType,
  ServiceStatus,
  ServicesList,
  SetupOverview,
  StartupScan,
  StoreHealth,
  SystemLoad,
  SystemSpecs,
  TweakInfo,
  TweakOpInfo,
  TreeNode,
  TweakList,
  TweakPlan,
  TweakRunResult,
  UsbDevice,
  UsbDeviceDetails,
  UsbTopology,
} from "../src/bindings";
import { STORAGE_SUB_TABS, SUB_TABS, TABS } from "../src/lib/pages";

// ---------------------------------------------------------------------------------------------
// Options from the URL
// ---------------------------------------------------------------------------------------------

const params = new URLSearchParams(window.location.search);
const STEPS_RAW = params.get("steps") ?? "";
const SCHEME = params.get("scheme") === "dark" ? "dark" : "light";
const ELEVATED = params.get("elevated") !== "0";
const MCP = params.get("mcp") !== "off";
const FAIL = new Set((params.get("fail") ?? "").split(",").map((c) => c.trim()).filter(Boolean));
const NO_GPU = params.get("gpu") === "none";
const NO_INSTALL_DRIVES = params.get("install") === "none";
const SENSORS_PARAM = params.get("sensors");
const SENSOR_STATUSES: SensorAccess[] = ["ok", "notElevated", "pawnIoMissing", "unsupported", "busy", "failed"];
/** Status of the processor and memory sensors: forced by &sensors=, else by the elevation. */
const SENSOR_STATUS: SensorAccess = SENSOR_STATUSES.find((x) => x === SENSORS_PARAM) ?? (ELEVATED ? "ok" : "notElevated");
/** Status of the live samples (cpu_live, memory_live): forced by &live=, else the snapshot's. */
const LIVE_STATUS: SensorAccess = SENSOR_STATUSES.find((x) => x === params.get("live")) ?? SENSOR_STATUS;
/** The first this-many calls of cpu_details and of memory_details (each counted on its own) reply as for the status busy. */
const BUSY_FIRST = Math.max(0, Math.floor(Number(params.get("busyFirst")) || 0));
let cpuDetailsCalls = 0;
let memoryDetailsCalls = 0;
const FAST = Math.max(1, Number(params.get("fast")) || 1);

// Timer acceleration lives here only: the real timers are kept for the harness's own waits, the app gets faster long timers.
const realSetTimeout = window.setTimeout.bind(window);
const realSetInterval = window.setInterval.bind(window);
if (FAST > 1) {
  const scale = (ms: number | undefined) => (typeof ms === "number" && ms >= 1000 ? ms / FAST : ms);
  window.setTimeout = ((handler: TimerHandler, ms?: number, ...rest: unknown[]) => realSetTimeout(handler, scale(ms), ...rest)) as typeof window.setTimeout;
  window.setInterval = ((handler: TimerHandler, ms?: number, ...rest: unknown[]) => realSetInterval(handler, scale(ms), ...rest)) as typeof window.setInterval;
}

// ---------------------------------------------------------------------------------------------
// Deterministic data helpers
// ---------------------------------------------------------------------------------------------

/** Fixed-seed PRNG (mulberry32): the only source of "random" values in the fixtures. */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const GB = 1024 ** 3;
/** 2026-03-14 10:30:00 UTC; every fixture date is relative to this. */
const BASE_TIME = 1773484200;

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

const THREADS = 16;

/** One reading of the live load; every value is a smooth function of the call counter (no randomness), so shots are repeatable. */
function buildLoad(n: number): SystemLoad {
  const wave = (period: number, phase = 0) => Math.sin(n / period + phase);
  const round1 = (v: number) => Math.round(v * 10) / 10;
  const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
  const base = Array.from({ length: THREADS }, (_, i) => (i < 4 ? 55 : i < 8 ? 30 : 8 + (i % 5) * 4));
  const history: number[][] = [];
  for (let step = Math.max(0, n - 29); step <= n; step++) {
    history.push(base.map((b, t) => round1(clamp(b + 28 * Math.sin(step / 3 + t * 0.9) + 8 * Math.sin(step / 1.7 + t), 0, 100))));
  }
  return {
    cpuPercent: round1(clamp(38 + 30 * wave(4) + 8 * wave(1.3), 2, 99)),
    memoryUsedBytes: Math.round((18.6 + 1.8 * wave(9)) * GB),
    memoryTotalBytes: 32 * GB,
    uptimeSecs: 3 * 86400 + 7 * 3600 + 22 * 60 + n * 2,
    gpuPercent: NO_GPU ? null : round1(clamp(46 + 38 * wave(5, 1) + 5 * wave(1.1), 1, 99)),
    gpuSupported: !NO_GPU,
    cpuMhz: Math.round(4300 + 350 * wave(4)),
    cpuTempC: ELEVATED ? round1(clamp(60 + 12 * wave(4, 0.5), 30, 95)) : null,
    gpuMhz: NO_GPU ? null : Math.round(2200 + 250 * wave(5, 1)),
    gpuTempC: NO_GPU ? null : round1(clamp(55 + 9 * wave(6, 2), 30, 90)),
    gpuVramUsedBytes: NO_GPU ? null : Math.round((6.2 + 2.4 * wave(7)) * GB),
    gpuVramTotalBytes: NO_GPU ? null : 16 * GB,
    cpuThreadHistory: history,
    gpuMemMhz: NO_GPU ? null : 1750,
    cpuPowerW: ELEVATED ? Math.round(clamp(90 + 55 * wave(4, 0.3), 20, 160)) : null,
    gpuPowerW: NO_GPU ? null : Math.round(clamp(150 + 90 * wave(5, 1.2), 30, 320)),
  };
}

/** ~120 characters: must truncate in the table and show whole in the open row. */
const LONG_PROCESS_NAME = "Contoso.Enterprise.Telemetry.Collector.BackgroundSynchronizationService.Host.Extended.Diagnostics.Worker.x64.exe";
const LONG_PROCESS_PATH =
  "C:\\Users\\player\\AppData\\Local\\Programs\\Contoso Enterprise Suite\\Telemetry Collector\\Background Synchronization\\Host\\Diagnostics\\helper_svc.exe";

function buildProcesses(): ProcessInfo[] {
  const names = [
    "System", "svchost.exe", "explorer.exe", "dwm.exe", "msedge.exe", "chrome.exe", "Code.exe", "steam.exe", "steamwebhelper.exe",
    "Discord.exe", "spoolsv.exe", "audiodg.exe", "RuntimeBroker.exe", "SearchHost.exe", "TextInputHost.exe", "ctfmon.exe",
    "OneDrive.exe", "nvcontainer.exe", "NVDisplay.Container.exe", "RtkAudUService64.exe", "WmiPrvSE.exe", "conhost.exe",
    "taskhostw.exe", "sihost.exe", "lsass.exe", "services.exe", "winlogon.exe", "csrss.exe", "smss.exe", "fontdrvhost.exe",
    "Spotify.exe", "obs64.exe", "Notepad.exe", "WindowsTerminal.exe", "powershell.exe", "node.exe", "cargo.exe", "rustc.exe",
    "SecurityHealthSystray.exe", "MsMpEng.exe", "NisSrv.exe", "ShellExperienceHost.exe", "StartMenuExperienceHost.exe",
    "ApplicationFrameHost.exe", "backgroundTaskHost.exe", "dllhost.exe", "WUDFHost.exe", "unsecapp.exe", "updater.exe",
    "helper_svc.exe", "gamebar.exe", "Widgets.exe", "PhoneExperienceHost.exe", "msiexec.exe", "SystemSettings.exe",
    "LockApp.exe", "CompPkgSrv.exe", "SgrmBroker.exe", "MicrosoftEdgeUpdate.exe", "jusched.exe",
    LONG_PROCESS_NAME,
  ];
  const r = rng(23);
  return names.map((name, i): ProcessInfo => {
    const flagged = name === "helper_svc.exe" ? "high" : name === "updater.exe" ? "medium" : "low";
    return {
      pid: 4 + i * 148,
      parentPid: i === 0 ? null : 4,
      parentName: i === 0 ? null : "System",
      name,
      exePath: name === "System" ? null : name === "helper_svc.exe" ? LONG_PROCESS_PATH : `C:\\Windows\\System32\\${name}`,
      user: i % 3 === 0 ? "NT AUTHORITY\\SYSTEM" : "DESKTOP-OPT\\player",
      startTime: BASE_TIME - 3 * 86400 + i * 600,
      cpuPercent: Math.round(r() * 60) / 10,
      cpuAvgPercent: Math.round(r() * 40) / 10,
      memoryBytes: Math.round((20 + r() * 700) * 1024 * 1024),
      ioBytesPerSec: Math.round(r() * 200000),
      signature:
        flagged === "low"
          ? { status: "signed", publisher: "Microsoft Windows", catalogSigned: false, microsoftRooted: true }
          : { status: "unsigned", publisher: null, catalogSigned: false, microsoftRooted: false },
      score: flagged === "high" ? 82 : flagged === "medium" ? 51 : Math.round(r() * 12),
      risk: flagged,
      reasons:
        flagged === "low"
          ? []
          : [
              { code: "unsigned", text: "The file is not signed.", weight: 25 },
              { code: "path", text: "Runs from a user-writable folder.", weight: 30 },
            ],
    };
  });
}

const SPECS: SystemSpecs = {
  collectedAt: BASE_TIME,
  cpu: {
    name: "AMD Ryzen 7 7800X3D 8-Core Processor",
    vendor: "AMD",
    codename: "Raphael",
    microarchitecture: "Zen 4",
    socket: "AM5",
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
    caches: [
      { level: 1, kind: "data", sizeBytes: 32768, count: 8 },
      { level: 2, kind: "unified", sizeBytes: 1048576, count: 8 },
      { level: 3, kind: "unified", sizeBytes: 100663296, count: 1 },
    ],
    baseMhz: 4200,
    currentMhz: 4650,
    busMhz: 100,
    instructions: ["AVX2", "AVX-512", "SSE4.2"],
  },
  board: {
    systemManufacturer: "Micro-Star International",
    systemProduct: "MS-7E24",
    boardManufacturer: "Micro-Star International Co., Ltd.",
    boardProduct: "MAG B650 TOMAHAWK WIFI",
    boardVersion: "1.0",
    biosVendor: "American Megatrends International, LLC.",
    biosVersion: "1.A30",
    biosDate: "2025-08-12",
    smbiosVersion: "3.7",
  },
  memory: {
    installedBytes: 32 * GB,
    usableBytes: 31.2 * GB,
    memoryType: "DDR5",
    ratedSpeedMts: 6000,
    configuredSpeedMts: 6000,
    slotsTotal: 4,
    slotsUsed: 4,
    modules: [0, 1, 2, 3].map((i) => ({
      locator: `DIMM ${["A1", "A2", "B1", "B2"][i]}`,
      bankLocator: `BANK ${i}`,
      manufacturer: i === 3 ? null : "G.Skill",
      partNumber: i === 3 ? null : "F5-6000J3038F16GX2-TZ5RK",
      sizeBytes: 8 * GB,
      memoryType: "DDR5",
      formFactor: "DIMM",
      speedMts: 6000,
      configuredSpeedMts: 6000,
      rank: 1,
      dataWidth: 64,
      minVoltageMv: 1100,
      maxVoltageMv: 1400,
      configuredVoltageMv: 1350,
    })),
  },
  gpus: [
    {
      name: "AMD Radeon(TM) Graphics",
      vendor: "AMD",
      vendorId: 0x1002,
      deviceId: 0x164e,
      subsysId: 0x7e241462,
      revision: 193,
      dedicatedVramBytes: 512 * 1024 ** 2,
      sharedMemoryBytes: 16 * GB,
      driverVersion: "32.0.13031.3015",
      driverDate: "2025-04-20",
      resolution: null,
      refreshHz: null,
    },
    {
      name: "NVIDIA GeForce RTX 4080 SUPER",
      vendor: "NVIDIA",
      vendorId: 0x10de,
      deviceId: 0x2702,
      subsysId: 0x40a41458,
      revision: 161,
      dedicatedVramBytes: 16 * GB,
      sharedMemoryBytes: 16 * GB,
      driverVersion: "32.0.15.7270",
      driverDate: "2025-10-02",
      resolution: "2560x1440",
      refreshHz: 165,
    },
  ],
  disks: [
    { model: "Samsung SSD 990 PRO 1TB", sizeBytes: 1000 * 1000 ** 3, mediaType: "SSD", busType: "NVMe", firmware: "4B2QJXD7" },
    { model: "WD_BLACK SN850X HS 2000GB Heatsink Edition NVMe PCIe Gen4 SSD", sizeBytes: 2000 * 1000 ** 3, mediaType: "SSD", busType: "NVMe", firmware: "620331WD" },
    { model: "WDC WD40EZAX-00C8UB0", sizeBytes: 4000 * 1000 ** 3, mediaType: "HDD", busType: "SATA", firmware: "01.01A01" },
  ],
  os: { name: "Microsoft Windows 11 Pro", version: "10.0.26300", build: "26300", architecture: "64-bit" },
  warnings: [],
};

const TOPOLOGY: CpuTopology = {
  logicalCount: THREADS,
  groupCount: 1,
  activeMask: 0xffff,
  supported: true,
  l3Groups: [{ mask: 0xffff, sizeBytes: 96 * 1024 * 1024, vCache: true }],
  cores: Array.from({ length: 8 }, (_, i) => ({ mask: 3 * 4 ** i, efficiencyClass: 0 })),
};

const DRAMTIMINGS: DramTimings = {
  status: "ok",
  detail: null,
  pawnioVersion: "2.0.1",
  ddr: "DDR5",
  dataRateMts: 6000,
  mclkMhz: 3000,
  channelsEnabled: 2,
  channelsDiffer: false,
  timings: {
    cl: 30, rcdRd: 38, rcdWr: 38, rp: 38, ras: 96, rc: 134, rrdS: 8, rrdL: 12, faw: 32, wtrS: 4, wtrL: 16, wr: 48, rtp: 12,
    cwl: 28, rdrdScl: 4, wrwrScl: 4, cke: 8, refi: 11700, rfc: 630, rfc2: 390, rfc4: null, rfcSb: 312, gdm: true, cmd2t: false,
    powerDown: false, bankGroupSwap: true,
  },
  controller: "AMD Zen 4 UMC",
  verified: true,
  rawRegisters: [],
};

/** Without administrator rights the driver refuses: no timings. */
const DRAMTIMINGS_NOT_ELEVATED: DramTimings = {
  ...DRAMTIMINGS,
  status: "notElevated",
  detail: null,
  ddr: null,
  dataRateMts: null,
  mclkMhz: null,
  channelsEnabled: 0,
  timings: null,
  controller: null,
  verified: false,
};

/** Drive health: two NVMe drives (the second one without the administrator-only DRAM verdict) and an HDD that reports nothing. */
function buildDiskDetails(): DiskDetail[] {
  const nvme = (i: number, usedPct: number, hours: number): DiskDetail => ({
    disk: SPECS.disks[i],
    dram: i === 0 ? { usesHmb: false, hmbPreferredKib: 0, hmbMinKib: 0 } : null,
    dramNeedsAdmin: i !== 0 && !ELEVATED,
    health: ELEVATED || i === 0
      ? {
          source: "nvme",
          temperatureC: 38 + i * 6,
          percentageUsed: usedPct,
          availableSparePct: 100,
          availableSpareThresholdPct: 10,
          powerOnHours: hours,
          dataReadBytes: 41 * 1024 * GB,
          dataWrittenBytes: 29 * 1024 * GB,
          mediaErrors: 0,
          unsafeShutdowns: 14,
          criticalWarning: 0,
          readErrors: null,
          writeErrors: null,
        }
      : null,
    healthStatus: ELEVATED || i === 0 ? "ok" : "needsAdmin",
  });
  return [
    nvme(0, 4, 5230),
    nvme(1, 11, 1844),
    { disk: SPECS.disks[2], dram: null, dramNeedsAdmin: false, health: null, healthStatus: "notReported" },
  ];
}

/** `disk_info`: disk 0 NVMe with the full log, disk 1 NVMe with gaps, disk 2 a SATA HDD with a SMART table. */
function buildDiskInfos(): DiskInfo[] {
  const d = SPECS.disks;
  const base = (i: number) => ({ diskNumber: i, model: d[i].model, sizeBytes: d[i].sizeBytes, firmware: d[i].firmware, interface: d[i].busType });
  const attr = (id: number, name: string | null, current: number, worst: number, threshold: number | null, raw: number, preFail = false) => ({
    id, name, preFail, flags: preFail ? 0x0b : 0x32, current, worst, threshold, raw,
  });
  return [
    {
      ...base(0),
      pcieGen: 4, pcieWidth: 4, pcieGenMax: 4, pcieWidthMax: 4,
      sataGbps: null, sataGbpsMax: null,
      logicalSectorBytes: 512, physicalSectorBytes: 4096,
      trimEnabled: true, writeCacheEnabled: true,
      volumes: [{ mountPoints: ["C:\\"], label: "Windows", fileSystem: "NTFS", sizeBytes: 930 * GB }],
      tempWarningC: 82, tempCriticalC: 85,
      nvmeLog: {
        criticalWarning: 0, compositeTempC: 38, availableSparePct: 100, spareThresholdPct: 10, percentageUsed: 4,
        dataUnitsRead: Math.round((41 * 1024 * GB) / 512000), dataUnitsWritten: Math.round((29 * 1024 * GB) / 512000),
        hostReadCommands: 1_284_551_903, hostWriteCommands: 702_118_447, controllerBusyMinutes: 3_912,
        powerCycles: 612, powerOnHours: 5230, unsafeShutdowns: 14, mediaErrors: 0, errorLogEntries: 0,
        warningTempMinutes: 0, criticalTempMinutes: 0,
        tempSensors: [{ index: 1, tempC: 38 }, { index: 2, tempC: 44 }],
        thermalTransitions1: 0, thermalTransitions2: 0, thermalTime1S: 0, thermalTime2S: 0,
      },
      smartStatus: "notApplicable", smartAttributes: [],
    },
    {
      ...base(1),
      pcieGen: 3, pcieWidth: 4, pcieGenMax: null, pcieWidthMax: null,
      sataGbps: null, sataGbpsMax: null,
      logicalSectorBytes: 512, physicalSectorBytes: null,
      trimEnabled: true, writeCacheEnabled: null,
      volumes: [{ mountPoints: [], label: "Games", fileSystem: "NTFS", sizeBytes: 1862 * GB }],
      tempWarningC: null, tempCriticalC: null,
      nvmeLog: ELEVATED
        ? {
            criticalWarning: 0, compositeTempC: 44, availableSparePct: 100, spareThresholdPct: 5, percentageUsed: 11,
            dataUnitsRead: Math.round((41 * 1024 * GB) / 512000), dataUnitsWritten: Math.round((29 * 1024 * GB) / 512000),
            hostReadCommands: 402_118_003, hostWriteCommands: 188_220_914, controllerBusyMinutes: 1_240,
            powerCycles: 231, powerOnHours: 1844, unsafeShutdowns: 14, mediaErrors: 0, errorLogEntries: 2,
            warningTempMinutes: 0, criticalTempMinutes: 0, tempSensors: [],
            thermalTransitions1: 0, thermalTransitions2: 0, thermalTime1S: 0, thermalTime2S: 0,
          }
        : null,
      smartStatus: ELEVATED ? "notApplicable" : "needsAdmin", smartAttributes: [],
    },
    {
      ...base(2),
      pcieGen: null, pcieWidth: null, pcieGenMax: null, pcieWidthMax: null,
      sataGbps: 6, sataGbpsMax: 6,
      logicalSectorBytes: 512, physicalSectorBytes: 4096,
      trimEnabled: false, writeCacheEnabled: true,
      volumes: [{ mountPoints: ["E:\\"], label: "Backup", fileSystem: "NTFS", sizeBytes: 3726 * GB }],
      tempWarningC: null, tempCriticalC: null,
      nvmeLog: null,
      smartStatus: ELEVATED ? "ok" : "needsAdmin",
      smartAttributes: ELEVATED
        ? [
            attr(1, "Read error rate", 200, 200, 51, 0, true),
            attr(3, "Spin-up time", 177, 175, 21, 6_141, true),
            attr(4, "Start/stop count", 98, 98, 0, 2_291),
            attr(5, "Reallocated sectors count", 36, 36, 36, 1_432, true),
            attr(7, "Seek error rate", 100, 253, 0, 0),
            attr(9, "Power-on hours", 74, 74, 0, 19_260),
            attr(12, "Power cycle count", 99, 99, 0, 1_880),
            attr(194, "Temperature", 112, 98, null, 38),
            attr(197, "Current pending sector count", 200, 200, 0, 0),
            attr(240, null, 100, 253, 0, 1_093),
          ]
        : [],
    },
  ];
}

/** `cpu_details`: 8 cores, one CCD, AMD internal sensors; without the elevated readings only clock and activity remain. */
function buildCpuDetails(status: SensorAccess = SENSOR_STATUS): CpuDetails {
  const full = status === "ok";
  const nullIf = <T,>(v: T): T | null => (full ? v : null);
  return {
    microcodeRevision: 0x0a601209,
    sensorStatus: status,
    cores: Array.from({ length: 8 }, (_, i) => ({
      core: i,
      logicalCpus: [2 * i, 2 * i + 1],
      clockMhz: 4200 + ((i * 37) % 5) * 90,
      effectiveClockMhz: nullIf(3900 + ((i * 53) % 7) * 80),
      activePct: Math.round((i < 4 ? 52 : 24) + (i % 3) * 7),
      tempC: nullIf(54 + ((i * 5) % 9)),
      powerW: nullIf(Math.round((3.2 + (i % 4) * 1.1) * 10) / 10),
      voltageV: nullIf(1.05 + (i % 3) * 0.045),
    })),
    ccdTemps: full ? [{ ccd: 0, tempC: 57.5 }] : [],
    pmTableVersion: 0x540004,
    smu: full
      ? {
          pptLimitW: 142, pptW: 71.3, tdcLimitA: 120, tdcA: 38.2, edcLimitA: 180, edcA: 61.7, thmLimitC: 89, thmC: 58.4,
          socPowerW: 12.6, vddVidV: 1.152, vddcrVddV: 1.128, vddcrSocV: 1.255, vddMiscV: 1.1, cldoVddpV: 0.8,
          vddgIodV: 0.8, vddgCcdV: null, fclkMhz: 2000, uclkMhz: 3000, mclkMhz: 3000, iodHotspotC: 51, ccdL3TempsC: [54.2],
        }
      : null,
    intelLimits: null,
  };
}

/** `memory_details`: four populated slots as in the specs, two module temperature sensors when they can be read. */
function buildMemoryDetails(status: SensorAccess = SENSOR_STATUS): MemoryDetails {
  return {
    slots: SPECS.memory.modules.map((m) => ({
      locator: m.locator,
      bankLocator: m.bankLocator,
      populated: true,
      sizeBytes: m.sizeBytes,
      totalWidthBits: 64,
      dataWidthBits: m.dataWidth,
    })),
    sensorStatus: status,
    moduleTemps: status === "ok" ? [{ smbusAddress: 0x18, tempC: 41.25 }, { smbusAddress: 0x1a, tempC: 43 }] : [],
  };
}

/** `gpu_details`: the integrated AMD graphics (everything read, fan stopped) and the NVIDIA card (no hot spot, no voltage). */
function buildGpuDetails(): GpuSensors[] {
  if (NO_GPU) return [];
  const [amd, nvidia] = SPECS.gpus;
  const ids = (g: (typeof SPECS.gpus)[number]) => ({
    name: g.name, vendorId: g.vendorId, deviceId: g.deviceId, subsysId: g.subsysId,
  });
  return [
    { ...ids(amd), pciBus: 12, pciDevice: 0, pciFunction: 0, tempC: 48.5, hotspotC: 52, powerW: 12.6, fanRpm: null, fanPct: 0, voltageMv: 1250 },
    { ...ids(nvidia), pciBus: 1, pciDevice: 0, pciFunction: 0, tempC: 55.4, hotspotC: null, powerW: 148.3, fanRpm: 1320, fanPct: 38, voltageMv: null },
  ];
}

// The live samples: each call moves the figures a little, as a smooth function of that command's own call counter (no randomness).
const wave = (n: number, period: number, phase = 0): number => Math.sin(((n + phase) / period) * 2 * Math.PI);
const round1 = (v: number): number => Math.round(v * 10) / 10;
const round3 = (v: number): number => Math.round(v * 1000) / 1000;

/** `cpu_live`: the same 8 cores and CCD as `cpu_details`; for a status other than ok only clock and activity remain. */
function buildCpuLive(n: number): CpuLive {
  const full = LIVE_STATUS === "ok";
  const nullIf = <T,>(v: T): T | null => (full ? v : null);
  return {
    sensorStatus: LIVE_STATUS,
    cores: Array.from({ length: 8 }, (_, i) => ({
      core: i,
      logicalCpus: [2 * i, 2 * i + 1],
      clockMhz: Math.round(4200 + ((i * 37) % 5) * 90 + 60 * wave(n, 9, i)),
      effectiveClockMhz: nullIf(Math.round(3900 + ((i * 53) % 7) * 80 + 50 * wave(n, 7, i))),
      activePct: Math.round((i < 4 ? 52 : 24) + (i % 3) * 7 + 12 * wave(n, 11, i * 2)),
      tempC: nullIf(Math.round(54 + ((i * 5) % 9) + 2 * wave(n, 15, i))),
      powerW: nullIf(round1(3.2 + (i % 4) * 1.1 + 0.6 * wave(n, 8, i))),
      voltageV: nullIf(round3(1.05 + (i % 3) * 0.045 + 0.01 * wave(n, 13, i))),
    })),
    ccdTemps: full ? [{ ccd: 0, tempC: round1(57.5 + 2 * wave(n, 17)) }] : [],
    smu: full
      ? {
          pptW: round1(71.3 + 6 * wave(n, 10)), tdcA: round1(38.2 + 3 * wave(n, 12, 2)), edcA: round1(61.7 + 5 * wave(n, 14, 4)),
          thmC: round1(58.4 + 1.5 * wave(n, 16)), socPowerW: round1(12.6 + 0.8 * wave(n, 9, 3)),
          vddVidV: 1.152, vddcrVddV: round3(1.128 + 0.012 * wave(n, 8)), vddcrSocV: 1.255, vddMiscV: 1.1, cldoVddpV: 0.8,
          vddgIodV: 0.8, vddgCcdV: null, iodHotspotC: round1(51 + wave(n, 18)), ccdL3TempsC: [round1(54.2 + 1.5 * wave(n, 13, 5))],
        }
      : null,
  };
}

/** `memory_live`: the two module temperature sensors of `memory_details`. */
function buildMemoryLive(n: number): MemoryLive {
  return {
    sensorStatus: LIVE_STATUS,
    moduleTemps: LIVE_STATUS === "ok"
      ? [{ smbusAddress: 0x18, tempC: round1(41.25 + 1.5 * wave(n, 10)) }, { smbusAddress: 0x1a, tempC: round1(43 + 1.2 * wave(n, 12, 3)) }]
      : [],
  };
}

/** `gpu_live`: the same adapters in the same order as `gpu_details`; `[]` without a GPU. */
function buildGpuLive(n: number): GpuLive[] {
  return buildGpuDetails().map((g, i) => ({
    vendorId: g.vendorId, deviceId: g.deviceId, pciBus: g.pciBus, pciDevice: g.pciDevice, pciFunction: g.pciFunction,
    tempC: g.tempC === null ? null : round1(g.tempC + 2.5 * wave(n, 11, i * 3)),
    hotspotC: g.hotspotC === null ? null : round1(g.hotspotC + 3 * wave(n, 11, i * 3)),
    powerW: g.powerW === null ? null : round1(g.powerW * (1 + 0.06 * wave(n, 9, i * 2))),
    fanRpm: g.fanRpm === null ? null : Math.round(g.fanRpm + 90 * wave(n, 14, i)),
    fanPct: g.fanPct === null ? null : Math.max(0, Math.round(g.fanPct + (g.fanPct > 0 ? 3 * wave(n, 14, i) : 0))),
    voltageMv: g.voltageMv === null ? null : Math.round(g.voltageMv + 10 * wave(n, 12, i)),
  }));
}

/** `disk_live`: the NVMe drives of `disk_info` only; `health` is null where that fixture's log is. */
function buildDiskLive(n: number): DiskLive[] {
  return buildDiskInfos()
    .filter((d) => d.interface === "NVMe" && d.diskNumber !== null)
    .map((d, i) => ({
      diskNumber: d.diskNumber as number,
      health:
        d.nvmeLog === null
          ? null
          : {
              ...d.nvmeLog,
              compositeTempC: d.nvmeLog.compositeTempC === null ? null : Math.round(d.nvmeLog.compositeTempC + 3 * wave(n, 10, i * 4)),
              tempSensors: d.nvmeLog.tempSensors.map((t, k) => ({ ...t, tempC: t.tempC === null ? null : Math.round(t.tempC + 3 * wave(n, 10, i * 4 + k + 1)) })),
            },
    }));
}

const DRIVES: DriveInfo[] = [
  {
    id: "C:", label: "Windows", fs: "NTFS", kind: "fixed", media: "ssd", total: 930 * GB, free: 352 * GB, used: 578 * GB,
    isSystem: true, scannable: true, notScannableReason: null,
  },
  {
    id: "D:", label: "Games", fs: "NTFS", kind: "fixed", media: "ssd", total: 1862 * GB, free: 111 * GB, used: 1751 * GB,
    isSystem: false, scannable: true, notScannableReason: null,
  },
  {
    id: "E:", label: "Backup", fs: "NTFS", kind: "fixed", media: "hdd", total: 3726 * GB, free: 1510 * GB, used: 2216 * GB,
    isSystem: false, scannable: true, notScannableReason: null,
  },
];

const GUIDE_TITLES: [string, string][] = [
  ["secure_boot", "Secure Boot"],
  ["tpm", "TPM 2.0"],
  ["vbs", "Memory integrity (VBS)"],
  ["defender", "Microsoft Defender real-time protection"],
  ["firewall", "Windows Firewall"],
  ["smartscreen", "SmartScreen"],
  ["cpu_mitigations", "CPU vulnerability mitigations"],
  ["uac", "User Account Control"],
];

const SECURITY_GUIDE: SecurityGuideEntry[] = GUIDE_TITLES.map(([id, title]) => ({
  id,
  title,
  whatItDoes: `${title} protects the PC from a class of attacks.`,
  whereToFind: "Settings > Privacy & security > Windows Security.",
  ifOffGain: "A small performance gain in some games.",
  ifOffCost: "The PC is easier to attack.",
  alternative: null,
  performance: id === "vbs" ? { estimate: "1-5% in some games", why: "Hypervisor overhead." } : null,
  anticheats: id === "secure_boot" ? [{ name: "Vanguard", wantsOn: true, note: null }] : [],
}));

const SECURITY_STATUS: SecurityStatus[] = GUIDE_TITLES.map(([id]) => ({
  id,
  state: id === "vbs" || id === "smartscreen" ? "off" : "on",
  detail: null,
  hardwareFix: id === "cpu_mitigations" ? { level: "full", summary: "Fixed in silicon." } : null,
}));

const OP_PATHS = [
  "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager\\SubscribedContent-338388Enabled",
  "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection\\AllowTelemetry",
  "HKCU\\System\\GameConfigStore\\GameDVR_FSEBehaviorMode",
  "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters\\EnablePrefetcher",
];

/** One or two registry settings per tweak; applied tweaks changed by this app keep the value they replaced. */
function tweakOps(i: number, applied: boolean, saved: boolean): TweakOpInfo[] {
  const op = (path: string, n: number): TweakOpInfo => ({
    kind: "registry",
    targetLabel: path,
    current: applied ? "0" : "1",
    applied: "0",
    windowsDefault: "1",
    savedOriginal: saved ? "1" : null,
    matches: applied,
    present: true,
    needsAdmin: path.startsWith("HKLM"),
    perUser: path.startsWith("HKCU"),
    error: i === 13 && n === 1 ? "Access is denied." : null,
  });
  const two = i % 4 === 1 || i === 12;
  const paths = two ? [OP_PATHS[i % OP_PATHS.length], OP_PATHS[(i + 1) % OP_PATHS.length]] : [OP_PATHS[i % OP_PATHS.length]];
  const ops = paths.map((path, n) => op(path, n));
  // One setting that exists on this PC only after a feature is installed.
  if (i === 5) ops[1] = { ...ops[1], present: false, current: "", applied: "", windowsDefault: "" };
  // Mixed: only the second setting has a saved original, so the row's button says "Revert".
  if (i === 12) ops[0] = { ...ops[0], savedOriginal: null };
  return ops;
}

function buildTweaks(): TweakInfo[] {
  const cats = ["privacy", "ui", "performance", "gaming", "apps", "updates", "features", "network"] as const;
  const out: TweakInfo[] = [];
  for (let i = 0; i < 40; i++) {
    const status = i % 3 === 0 ? "applied" : "notApplied";
    const partial = i === 7;
    const na = i === 39;
    // Tweak 9 was set outside this app: its row offers "Restore Windows default" in the open details.
    const outside = i === 9;
    const changed = status === "applied" && !outside;
    // A standard user cannot change every fourth tweak.
    const blocked = !ELEVATED && i % 4 === 1 ? "Needs administrator rights." : null;
    out.push({
      id: `tweak.t${String(i).padStart(2, "0")}`,
      category: cats[i % cats.length],
      title: `Sample tweak ${i + 1}`,
      effect: "Changes one Windows setting.",
      risk: i % 5 === 0 ? "moderate" : i === 14 ? "advanced" : "safe",
      tradeoff: i === 5 ? { text: "Windows stops suggesting related apps and settings in Start." } : null,
      note: i === 4 ? "Takes effect for apps started after the change." : null,
      restart: i === 2 ? "explorer" : i === 8 ? "reboot" : i === 14 ? "signOut" : "none",
      source: i % 6 === 5 ? "community" : "documented",
      status: na ? "notApplicable" : partial ? "partial" : status,
      notApplicableReason: na ? "Needs a newer Windows build." : null,
      changedByApp: changed,
      drifted: i === 12,
      setOutside: outside,
      policyOverride: i === 11 ? "AllowTelemetry = 3" : null,
      applyBlocked: blocked,
      revertBlocked: blocked,
      defaultDiffers: outside,
      restoredDefault: i === 20,
      setsPolicy: i === 10,
      conflictsWith: i === 21 ? ["tweak.t22"] : i === 22 ? ["tweak.t21"] : [],
      ops: tweakOps(i, status === "applied" && !na, changed && i !== 18),
    });
  }
  return out;
}

/** The switch tweaks behind the Security tiles that have one (category "security"; the Tweaks page filters them out). */
function securityTweak(tile: string, title: string, restart: "none" | "reboot"): TweakInfo {
  return {
    id: `security.${tile}`,
    category: "security",
    title,
    effect: `Turns ${title} off.`,
    risk: "advanced",
    tradeoff: null,
    note: null,
    restart,
    source: "documented",
    status: "notApplied",
    notApplicableReason: null,
    changedByApp: false,
    drifted: false,
    setOutside: false,
    policyOverride: null,
    applyBlocked: null,
    revertBlocked: null,
    defaultDiffers: false,
    restoredDefault: false,
    setsPolicy: false,
    conflictsWith: [],
    ops: [],
  };
}

const TWEAKS: TweakList = {
  tweaks: [
    ...buildTweaks(),
    securityTweak("vbs", "Memory integrity (VBS)", "reboot"),
    securityTweak("cpu_mitigations", "CPU vulnerability mitigations", "reboot"),
    securityTweak("uac", "User Account Control", "none"),
  ],
  build: 26300,
  elevated: ELEVATED,
  otherAccount: false,
  management: { domainJoined: false, mdmEnrolled: false },
};

function journal(kind: string, targetId: string, detail: string, daysAgo: number, id: number): JournalEntry {
  const at = BASE_TIME - daysAgo * 86400;
  return { id, at, kind, targetId, detail, status: "ok", finishedAt: at + 4, message: null };
}

const CLEANUPS: JournalEntry[] = [
  journal("cleanup.run", "plan-1", "Temporary files, Browser caches", 2, 1),
  journal("cleanup.run", "plan-2", "Windows Update cache", 9, 2),
];
const STARTUP_CHANGES: JournalEntry[] = [
  journal("startup.disable", "run-spotify", "Disabled Spotify (was enabled)", 4, 11),
  journal("startup.disable", "run-teams", "Disabled Teams (was enabled)", 11, 12),
  journal("startup.enable", "run-steam", "Enabled Steam (was disabled)", 13, 13),
  journal("startup.disable", "task-updater", "Disabled Adobe Updater (was enabled)", 17, 14),
  journal("startup.disable", "run-dropbox", "Disabled Dropbox (was enabled)", 25, 15),
  journal("startup.enable", "run-discord", "Enabled Discord (was disabled)", 31, 16),
];
const TWEAK_HISTORY: JournalEntry[] = [
  journal("tweaks.apply", "tweak.t00", "Applied Sample tweak 1", 1, 21),
  journal("tweaks.apply", "tweak.t03", "Applied Sample tweak 4", 1, 22),
  journal("tweaks.revert", "tweak.t06", "Reverted Sample tweak 7", 6, 23),
];
const INTERRUPT_HISTORY: JournalEntry[] = [
  journal("interrupts.set", "PCI\\VEN_10DE&DEV_2702", JSON.stringify({ name: "NVIDIA GeForce RTX 4080 SUPER", field: "devicePriority" }), 3, 31),
  journal("interrupts.restore_point", "restore-point", "Restore point before the change", 3, 32),
  journal("interrupts.undo", "PCI\\VEN_1022&DEV_15B6", JSON.stringify({ name: "AMD USB 3.10 eXtensible Host Controller (CPU)", field: "affinity" }), 9, 33),
];

function adapter(partial: Partial<NetAdapter> & { ifIndex: number; name: string }): NetAdapter {
  return {
    description: "Realtek Gaming 2.5GbE Family Controller",
    kind: "ethernet",
    hardware: true,
    connected: true,
    receiveBps: 1_000_000_000,
    transmitBps: 1_000_000_000,
    mac: "AA-BB-CC-DD-EE-01",
    mtu: 1500,
    ipv4: ["192.168.2.10/24"],
    ipv6: ["fe80::1/64"],
    gateways: ["192.168.2.1"],
    dnsServers: ["1.1.1.1", "1.0.0.1"],
    dnsDoh: ["1.1.1.1", "1.0.0.1"],
    dnsSuffix: null,
    dhcpEnabled: true,
    dhcpServer: "192.168.2.1",
    metric: 25,
    bytesReceived: 48_000_000_000,
    bytesSent: 6_000_000_000,
    errorsIn: 0,
    errorsOut: 0,
    discardsIn: 0,
    discardsOut: 0,
    wifi: null,
    wifiNote: null,
    ...partial,
  };
}

/** Counter growth per `network_status` call: a base plus a slow wave, summed in closed form so the counters only ever grow. */
function counter(base: number, perCall: number, amp: number, period: number, n: number): number {
  return Math.round(base + perCall * n + amp * period * (1 - Math.cos(n / period)));
}

/** One Ethernet and one Wi-Fi adapter that are connected, one that is not. The counters grow with every call. */
function buildNetwork(n: number): NetworkStatus {
  return {
    adapters: [
      adapter({
        ifIndex: 12,
        name: "Ethernet",
        bytesReceived: counter(48_000_000_000, 700_000, 500_000, 5, n),
        bytesSent: counter(6_000_000_000, 90_000, 60_000, 7, n),
      }),
      adapter({
        ifIndex: 7,
        name: "Wi-Fi",
        description: "Intel(R) Wi-Fi 6E AX211 160MHz",
        kind: "wifi",
        receiveBps: 866_700_000,
        transmitBps: 866_700_000,
        mac: "AA-BB-CC-DD-EE-02",
        ipv4: ["192.168.2.31/24"],
        ipv6: [],
        gateways: ["192.168.2.1"],
        metric: 35,
        bytesReceived: counter(9_000_000_000, 180_000, 120_000, 6, n),
        bytesSent: counter(1_200_000_000, 25_000, 15_000, 4, n),
        wifi: {
          ssid: "Home-5G",
          bssid: "aa:bb:cc:dd:ee:ff",
          signalPercent: 82,
          rssiDbm: -54,
          generation: "Wi-Fi 6E",
          standard: "802.11ax",
          channel: 36,
          band: "5 GHz",
          rxMbps: 866,
          txMbps: 866,
          security: "WPA3-Personal",
        },
      }),
      adapter({
        ifIndex: 3,
        name: "Bluetooth Network Connection",
        description: "Bluetooth Device (Personal Area Network)",
        hardware: true,
        connected: false,
        receiveBps: null,
        transmitBps: null,
        mac: "AA-BB-CC-DD-EE-03",
        mtu: null,
        ipv4: [],
        ipv6: [],
        gateways: [],
        dnsServers: [],
        dnsDoh: [],
        dhcpServer: null,
        metric: null,
        bytesReceived: 0,
        bytesSent: 0,
      }),
      // Software adapters (listed under "Virtual adapters"); not connected, so they get no Overview tab.
      adapter({
        ifIndex: 21,
        name: "vEthernet (Default Switch)",
        description: "Hyper-V Virtual Ethernet Adapter",
        hardware: false,
        connected: false,
        receiveBps: null,
        transmitBps: null,
        mac: "AA-BB-CC-DD-EE-21",
        ipv4: [],
        ipv6: [],
        gateways: [],
        dnsServers: [],
        dnsDoh: [],
        dhcpEnabled: false,
        dhcpServer: null,
        metric: null,
        bytesReceived: 0,
        bytesSent: 0,
      }),
      adapter({
        ifIndex: 22,
        name: "Local Area Connection* 1",
        description: "Microsoft Wi-Fi Direct Virtual Adapter",
        kind: "other",
        hardware: false,
        connected: false,
        receiveBps: null,
        transmitBps: null,
        mac: "AA-BB-CC-DD-EE-22",
        mtu: null,
        ipv4: [],
        ipv6: [],
        gateways: [],
        dnsServers: [],
        dnsDoh: [],
        dhcpServer: null,
        metric: null,
        bytesReceived: 0,
        bytesSent: 0,
        wifiNote: "notConnected",
      }),
    ],
    primaryIfIndex: 12,
    connectivity: "internetAccess",
    metered: false,
    uplinkIfIndex: 12,
    vpn: null,
  };
}

const CLEANUP_CATEGORIES: CleanupCategoryInfo[] = [
  ["temp", "Temporary files", "Files apps left in the temp folders.", false],
  ["browser", "Browser caches", "Cached pages and images of installed browsers.", false],
  ["thumbs", "Thumbnail cache", "Explorer's picture previews.", false],
  ["wu", "Windows Update cache", "Downloaded update files that are already installed.", true],
  ["logs", "Windows logs", "Old setup and error logs.", true],
  ["dumps", "Crash dumps", "Memory dumps written after a crash.", true],
  ["delivery", "Delivery Optimization", "Update files shared with other PCs.", true],
].map(([id, name, description, needsAdmin]) => ({
  id: id as string,
  name: name as string,
  description: description as string,
  needsAdmin: needsAdmin as boolean,
  available: !(needsAdmin as boolean) || ELEVATED,
  unavailableReason: !(needsAdmin as boolean) || ELEVATED ? null : "Needs administrator rights.",
  reportsFiles: true,
}));

const CLEANUP_IDLE: CleanupProgress = {
  state: "idle", planId: null, current: null, filesDeleted: 0, bytesFreed: 0, results: [], error: null,
};

// --- Cleanup and Storage scans -------------------------------------------------------------

const MB = 1024 ** 2;

/** What a dry run finds per category: one with a warning and young files, one that is blocked. */
const CLEANUP_PREVIEW: Record<string, Omit<CleanupPreviewItem, "id">> = {
  temp: { files: 1243, bytes: 2.1 * GB, youngBytes: 0, blockedReason: null, warning: null },
  browser: {
    files: 4120,
    bytes: 880 * MB,
    youngBytes: 120 * MB,
    blockedReason: null,
    warning: "Some cache files are held open by a running browser.",
  },
  thumbs: {
    files: 0,
    bytes: 0,
    youngBytes: 0,
    blockedReason: "Explorer is using the thumbnail cache right now. Close File Explorer windows and analyze again.",
    warning: null,
  },
  wu: { files: 310, bytes: 3.4 * GB, youngBytes: 0, blockedReason: null, warning: null },
  logs: { files: 2210, bytes: 410 * MB, youngBytes: 36 * MB, blockedReason: null, warning: null },
  dumps: { files: 4, bytes: 1.9 * GB, youngBytes: 0, blockedReason: null, warning: null },
  delivery: { files: 87, bytes: 1.2 * GB, youngBytes: 0, blockedReason: null, warning: null },
};

let cleanupPlanIds: string[] = [];
/** Polls of `cleanup_status` since `run_cleanup`; -1 = no run. */
let cleanupPolls = -1;
let cleanupStopped = false;

function cleanupResult(id: string): CleanupCategoryResult {
  const p = CLEANUP_PREVIEW[id];
  return {
    id,
    filesDeleted: Math.round(p.files * (id === "browser" ? 0.9 : 1)),
    bytesFreed: Math.round(p.bytes),
    skippedInUse: id === "browser" ? 38 : 0,
    skippedDenied: id === "browser" ? 3 : 0,
    skippedYoung: id === "browser" ? 12 : id === "logs" ? 8 : 0,
    skippedSpecial: id === "wu" ? 4 : 0,
    skippedOther: 0,
    stopped: id === "delivery" ? "Windows Update is busy; run it again later." : null,
  };
}

function analyzeCleanup(ids: string[]): CleanupPlan {
  cleanupPlanIds = ids.filter((id) => CLEANUP_PREVIEW[id] !== undefined);
  const items: CleanupPreviewItem[] = cleanupPlanIds.map((id) => ({ id, ...CLEANUP_PREVIEW[id] }));
  const runnable = items.filter((i) => i.blockedReason === null);
  return {
    planId: "plan-mock",
    items,
    totalBytes: runnable.reduce((n, i) => n + i.bytes, 0),
    totalFiles: runnable.reduce((n, i) => n + i.files, 0),
    expiresAt: BASE_TIME + 600,
  };
}

function cleanupStatus(): CleanupProgress {
  if (cleanupPolls < 0) return CLEANUP_IDLE;
  const run = cleanupPlanIds.filter((id) => CLEANUP_PREVIEW[id].blockedReason === null);
  const polls = ++cleanupPolls;
  const sum = (ids: string[]) => ({
    filesDeleted: ids.reduce((n, id) => n + cleanupResult(id).filesDeleted, 0),
    bytesFreed: ids.reduce((n, id) => n + cleanupResult(id).bytesFreed, 0),
  });
  if (cleanupStopped || polls > 2) {
    const done = cleanupStopped ? run.slice(0, 1) : run;
    return {
      state: cleanupStopped ? "cancelled" : "done",
      planId: "plan-mock",
      current: null,
      ...sum(done),
      results: done.map(cleanupResult),
      error: null,
    };
  }
  const finished = run.slice(0, polls - 1);
  return {
    state: "running",
    planId: "plan-mock",
    current: run[Math.min(polls - 1, run.length - 1)] ?? null,
    filesDeleted: sum(finished).filesDeleted + polls * 120,
    bytesFreed: sum(finished).bytesFreed + polls * 90 * MB,
    results: finished.map(cleanupResult),
    error: null,
  };
}

/** Node ids the Recycle Bin took, and indices of largest files it took (the scan tree keeps its sizes, as the app does). */
const SCAN_REMOVED_NODES = new Set<number>();
const SCAN_REMOVED_FILES = new Set<number>();
const SCAN_DRIVE = new Map<number, string>();
const SCAN_POLLS = new Map<number, number>();
let scanSeq = 0;

function treeNode(id: number, name: string, kind: TreeNode["kind"], gb: number, files: number, hasChildren = false): TreeNode {
  return { id, name, kind, size: Math.round(gb * GB), files, hasChildren, removed: SCAN_REMOVED_NODES.has(id) };
}

const LONG_FOLDER = "Nightly_Build_Artifacts_And_Intermediate_Output_Do_Not_Delete_2026-11-Archive_Of_Everything_Compiled_By_The_Job";

const ROOT_CHILDREN = (): TreeNode[] => [
  treeNode(1, "Users", "directory", 142, 412_000, true),
  treeNode(2, "Program Files", "directory", 64, 98_000, true),
  treeNode(3, "Program Files (x86)", "directory", 41, 71_000, true),
  treeNode(4, "Windows", "directory", 31, 210_000, true),
  treeNode(5, "ProgramData", "directory", 22.4, 33_000, true),
  treeNode(6, "pagefile.sys", "file", 16, 1),
  treeNode(7, LONG_FOLDER, "directory", 9.2, 5_200, true),
  treeNode(8, "hiberfil.sys", "file", 12.6, 1),
  treeNode(9, "$Recycle.Bin", "directory", 1.1, 320, true),
  treeNode(10, "OneDrive", "cloudFolder", 0.2, 0),
  treeNode(11, "Documents and Settings", "link", 0, 0),
  treeNode(12, "System Volume Information", "unreadable", 0, 0),
  treeNode(900, "Files in this folder", "filesLump", 3.4, 188),
];

const USERS_CHILDREN = (): TreeNode[] => [
  treeNode(21, "Alex", "directory", 118, 380_000, true),
  treeNode(22, "Public", "directory", 3.2, 1_800, true),
  treeNode(23, "Default", "directory", 0.4, 90),
  treeNode(24, "All Users", "link", 0, 0),
];

function buildChildren(scanId: number, nodeId: number): NodeChildren {
  const drive = SCAN_DRIVE.get(scanId) ?? "C:";
  const root = treeNode(0, drive, "directory", 570, 1_284_317, true);
  if (nodeId === 0) {
    const children = ROOT_CHILDREN();
    return { node: root, path: `${drive}\\`, breadcrumb: [root], children, hiddenCount: 214, hiddenBytes: Math.round(6.1 * GB) };
  }
  const users = ROOT_CHILDREN().find((c) => c.id === 1)!;
  if (nodeId === 21) {
    const alex = USERS_CHILDREN()[0];
    const children = [
      treeNode(31, "Games", "directory", 61, 90_000, true),
      treeNode(32, "Videos", "directory", 27.4, 1_100, true),
      treeNode(33, "AppData", "directory", 18.2, 240_000, true),
      treeNode(34, "Documents", "directory", 7.9, 14_000, true),
      treeNode(901, "Files in this folder", "filesLump", 0.3, 40),
    ];
    return { node: alex, path: `${drive}\\Users\\Alex`, breadcrumb: [root, users, alex], children, hiddenCount: 0, hiddenBytes: 0 };
  }
  return { node: users, path: `${drive}\\Users`, breadcrumb: [root, users], children: USERS_CHILDREN(), hiddenCount: 0, hiddenBytes: 0 };
}

function buildSummary(scanId: number): ScanSummary {
  const drive = SCAN_DRIVE.get(scanId) ?? "C:";
  const big: [string, string, number][] = [
    ["pagefile.sys", `${drive}\\`, 16],
    ["hiberfil.sys", `${drive}\\`, 12.6],
    ["Windows 11 25H2 Enterprise (x64) en-us Build 26300.5000 Dev Channel 2026-10-12.iso", `${drive}\\Users\\Alex\\Downloads\\Installers\\Windows`, 7.4],
    ["Game_Install_Data_Archive_Part_01_Of_14_Compressed_Content_Pack_2026.bin", `${drive}\\Users\\Alex\\Games\\Example Studio\\Big Open World Game Collector's Edition\\Content`, 6.8],
    ["ubuntu-lab-disk.vhdx", `${drive}\\Users\\Alex\\Documents\\Virtual Machines\\Ubuntu Lab`, 5.9],
    ["Recorded Session 2026-09-30 21-14-07 Raw Capture.mkv", `${drive}\\Users\\Alex\\Videos\\Captures`, 4.7],
    ["SwapFile.sys", `${drive}\\`, 4.2],
    ["Microsoft.WindowsStore_22610.1401.4.0_x64__8wekyb3d8bbwe.msixbundle", `${drive}\\ProgramData\\Microsoft\\Windows\\AppRepository\\Packages`, 3.8],
    ["MEMORY.DMP", `${drive}\\Windows`, 3.1],
    ["install.wim", `${drive}\\$WINDOWS.~BT\\Sources`, 2.9],
    ["shader_cache_v14.db", `${drive}\\Users\\Alex\\AppData\\Local\\Example Studio\\Big Open World Game\\Saved\\ShaderCache`, 2.4],
    ["Thumbs and previews export final (copy) (2).zip", `${drive}\\Users\\Alex\\Documents`, 2.1],
    ["backup-2026-08.tar", `${drive}\\Users\\Alex\\Documents\\Backups`, 1.9],
    ["CBS.log", `${drive}\\Windows\\Logs\\CBS`, 1.6],
    ["pagefile-old.sys.bak", `${drive}\\Windows\\Temp`, 1.4],
    ["extra-file-beyond-the-shown-fifteen.bin", `${drive}\\Temp`, 1.2],
  ];
  const largestFiles: LargeFile[] = big.map(([name, folder, gb], i) => ({
    name,
    folder,
    size: Math.round(gb * GB),
    modified: BASE_TIME - (i * 17 + 3) * 86400,
    removed: SCAN_REMOVED_FILES.has(i),
  }));
  const ext: [string, number, number][] = [
    ["vhdx", 118, 3],
    ["sys", 33, 6],
    ["iso", 28, 4],
    ["bin", 24, 9_800],
    ["", 12.4, 41_000],
    ["dll", 19.6, 212_000],
    ["mkv", 17.2, 90],
    ["exe", 9.9, 31_000],
    ["pak", 8.1, 410],
    ["log", 2.2, 18_000],
  ];
  return {
    scanId,
    driveId: drive,
    finishedAt: BASE_TIME,
    totalBytes: Math.round(570 * GB),
    totalFiles: 1_284_317,
    totalDirs: 189_022,
    cloudOnlyBytes: Math.round(12 * GB),
    driveUsed: Math.round(578 * GB),
    skippedCount: 37,
    skippedPaths: [
      `${drive}\\System Volume Information`,
      `${drive}\\Windows\\CSC`,
      `${drive}\\ProgramData\\Microsoft\\Windows\\Containers\\BaseImages`,
      `${drive}\\Users\\Default\\AppData\\Local\\Microsoft\\Windows`,
      `${drive}\\$Recycle.Bin\\S-1-5-18`,
      `${drive}\\Config.Msi`,
    ],
    largestFiles,
    extensions: ext.map(([e, gb, files]) => ({ ext: e, bytes: Math.round(gb * GB), files })),
    truncated: false,
  };
}

function scanStatus(scanId: number): ScanProgress {
  const calls = SCAN_POLLS.get(scanId) ?? 0;
  SCAN_POLLS.set(scanId, calls + 1);
  const driveId = SCAN_DRIVE.get(scanId) ?? "C:";
  if (calls === 0) {
    return {
      scanId,
      driveId,
      state: "running",
      files: 184_203,
      dirs: 22_416,
      bytes: Math.round(142 * GB),
      currentDir: `${driveId}\\Users\\Alex\\AppData\\Local\\Packages\\Microsoft.WindowsStore_8wekyb3d8bbwe\\LocalState\\Cache\\Very Long Folder Name`,
      skipped: 12,
      elapsedMs: 3400,
      error: null,
    };
  }
  return { scanId, driveId, state: "done", files: 1_284_317, dirs: 189_022, bytes: Math.round(570 * GB), currentDir: "", skipped: 37, elapsedMs: 41_800, error: null };
}

const SETTINGS: AppSettings = { allowedHosts: ["github.com", "release-assets.githubusercontent.com"] };
const STORE_HEALTH: StoreHealth = { kind: "ok" };
const PING: PingResponse = { message: "pong", appVersion: "0.8.3", isElevated: ELEVATED };
const DEFRAG_IDLE: DefragStatus | null = null;

// --- Drivers ---------------------------------------------------------------------------------

// [device name, class, provider, version, date]: every class Windows reports, two rows without a class, one very long name.
type DrvSeed = [string, string | null, string | null, string | null, string | null];
const DRV_SEEDS: DrvSeed[] = [
  ["ACPI Fixed Feature Button", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["ACPI Power Button", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft ACPI-Compliant Embedded Controller", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["High Precision Event Timer", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft Hyper-V Virtualization Infrastructure Driver", "SYSTEM", "Microsoft", "10.0.26100.4202", "2025-03-08"],
  ["PCI Express Root Complex", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Composite Bus Enumerator", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft Virtual Drive Enumerator", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["NDIS Virtual Network Adapter Enumerator", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["UMBus Root Bus Enumerator", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Programmable interrupt controller", "SYSTEM", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["AMD PSP 11.0 Device", "SYSTEM", "Advanced Micro Devices, Inc.", "5.39.0.0", "2025-02-11"],
  ["AMD SMBus", "SYSTEM", "Advanced Micro Devices, Inc.", "5.12.0.38", "2023-09-04"],
  ["AMD GPIO Controller", "SYSTEM", "Advanced Micro Devices, Inc.", "2.2.0.130", "2023-11-17"],
  ["HID-compliant mouse", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["HID-compliant keyboard", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["HID-compliant consumer control device", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["HID-compliant system controller", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["HID-compliant vendor-defined device", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["USB Input Device", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["HID-compliant game controller", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["I2C HID Device", "HIDCLASS", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["AMD Ryzen 7 7800X3D 8-Core Processor", "PROCESSOR", "Advanced Micro Devices, Inc.", "10.0.26100.1", "2024-06-21"],
  ["AMD Processor Power Management", "PROCESSOR", "Advanced Micro Devices, Inc.", "1.0.0.12", "2024-10-30"],
  ["USB Root Hub (USB 3.0)", "USB", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Generic USB Hub", "USB", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["USB Composite Device", "USB", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["AMD USB 3.20 eXtensible Host Controller - 1.10 (Microsoft)", "USB", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["USB Mass Storage Device", "USB", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Generic SuperSpeed USB Hub", "USB", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["USB Composite Device (Studio Audio Interface Pro Max with multichannel firmware loader v2.1)", "USB", "Focusrite Audio Engineering", "4.143.0.2", "2024-04-09"],
  ["Realtek PCIe 2.5GbE Family Controller", "NET", "Realtek", "1125.21.0309.2024", "2024-03-09"],
  ["Intel(R) Wi-Fi 6E AX210 160MHz", "NET", "Intel", "23.80.0.4", "2025-06-02"],
  ["Microsoft Wi-Fi Direct Virtual Adapter", "NET", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["WAN Miniport (IP)", "NET", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["WAN Miniport (IPv6)", "NET", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Bluetooth Device (Personal Area Network)", "NET", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["NVIDIA High Definition Audio", "MEDIA", "NVIDIA", "1.4.2.6", "2025-09-24"],
  ["Realtek High Definition Audio", "MEDIA", "Realtek Semiconductor Corp.", "6.0.9671.1", "2024-08-15"],
  ["NVIDIA Virtual Audio Device (Wave Extensible) (WDM)", "MEDIA", "NVIDIA", "4.48.0.4", "2025-09-24"],
  ["USB Audio Device", "MEDIA", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft Streaming Service Proxy", "MEDIA", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft Trusted Audio Drivers", "MEDIA", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["NVIDIA GeForce RTX 4080 SUPER", "DISPLAY", "NVIDIA", "32.0.15.7270", "2025-10-02"],
  ["AMD Radeon(TM) Graphics", "DISPLAY", "Advanced Micro Devices, Inc.", "32.0.12033.1030", "2025-04-11"],
  ["Microsoft Basic Display Adapter", "DISPLAY", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Generic PnP Monitor", "MONITOR", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Dell U2723QE (DisplayPort)", "MONITOR", "Dell Inc.", "10.0.26100.1", "2024-06-21"],
  ["LG ULTRAGEAR (HDMI)", "MONITOR", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Standard NVM Express Controller", "SCSIADAPTER", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft Storage Spaces Controller", "SCSIADAPTER", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["AMD SATA Controller", "SCSIADAPTER", "Advanced Micro Devices, Inc.", "9.3.2.280", "2023-02-14"],
  ["Intel(R) Wireless Bluetooth(R)", "BLUETOOTH", "Intel Corporation", "23.80.0.2", "2025-06-02"],
  ["Microsoft Bluetooth Enumerator", "BLUETOOTH", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Microsoft Bluetooth LE Enumerator", "BLUETOOTH", "Microsoft", "10.0.26100.1", "2024-06-21"],
  ["Legacy Fan Controller", "SYSTEM", null, "1.0.0.3", "2017-05-02"],
  ["PCI Data Acquisition and Signal Processing Controller", "SYSTEM", null, null, null],
  ["Unknown Device (vendor test board)", null, null, "0.9.1", "2019-11-20"],
  ["Software Device", null, "Microsoft", "10.0.26100.1", "2024-06-21"],
];

/** Hand-made risk: a few medium and high rows with reasons, one unsigned, one with a Device Manager problem code. */
const DRV_RISK: Record<string, Partial<DeviceDriver>> = {
  "Legacy Fan Controller": {
    isSigned: false, score: 78, risk: "high",
    reasons: [
      { code: "unsigned", text: "The driver is not signed.", weight: 45 },
      { code: "old_driver", text: "The driver is more than 5 years old.", weight: 25 },
      { code: "no_provider", text: "No provider is listed.", weight: 8 },
    ],
  },
  "PCI Data Acquisition and Signal Processing Controller": {
    problemCode: 28, score: 46, risk: "medium",
    reasons: [
      { code: "problem_code", text: "Windows reports a problem with this device (code 28: the drivers are not installed).", weight: 40 },
      { code: "no_version", text: "No driver version is listed.", weight: 6 },
    ],
  },
  "Microsoft Basic Display Adapter": {
    score: 52, risk: "medium",
    reasons: [{ code: "generic_display", text: "The generic Microsoft display driver is in use instead of the maker's driver.", weight: 52 }],
  },
  "AMD SATA Controller": {
    score: 34, risk: "medium",
    reasons: [{ code: "old_driver", text: "The driver is more than 3 years old.", weight: 34 }],
  },
  "Realtek PCIe 2.5GbE Family Controller": {
    score: 22, risk: "low",
    reasons: [{ code: "aging_driver", text: "The driver is about 2 years old.", weight: 22 }],
  },
  "Unknown Device (vendor test board)": {
    isSigned: null, score: 41, risk: "medium",
    reasons: [
      { code: "no_class", text: "The device reports no class.", weight: 15 },
      { code: "unknown_signature", text: "Whether the driver is signed could not be read.", weight: 26 },
    ],
  },
};

function buildDrivers(): DeviceDriver[] {
  return DRV_SEEDS.map(([deviceName, deviceClass, provider, driverVersion, driverDate]): DeviceDriver => ({
    deviceName,
    deviceClass,
    driverVersion,
    driverDate,
    provider,
    manufacturer: provider,
    isSigned: true,
    score: 0,
    risk: "low",
    reasons: [],
    problemCode: null,
    ...DRV_RISK[deviceName],
  }));
}

/** About 60 short lines of neutral placeholder licence text, two of them ~140 characters, for the legal dialog shots. */
function buildLegalText(): string {
  const lines: string[] = ["EXAMPLE LICENCE TEXT (placeholder for screenshots)", ""];
  for (let i = 1; i <= 19; i++) {
    lines.push(`${i}. Section ${i}`);
    lines.push(`   The licensee may use the example software for personal purposes under clause ${i}.`);
    if (i === 3) lines.push("   This sentence is deliberately long so that the dialog has to wrap it instead of scrolling sideways: the quick brown fox jumps over it.");
    if (i === 8) lines.push("   Another deliberately long line follows, with no hurry and no meaning, only to prove that wrapping works at every window width tested.");
    lines.push("");
  }
  lines.push("END OF EXAMPLE TEXT");
  return lines.join("\n");
}

const INVENTORY: HardwareInventory = {
  collectedAt: BASE_TIME,
  drivers: buildDrivers(),
  warnings: [],
};

// --- Interrupts -----------------------------------------------------------------------------

/** The registry values of a device nobody has touched. */
function pciDev(p: Partial<PciDevice> & { id: string; name: string }): PciDevice {
  return {
    class: null,
    service: null,
    manufacturer: null,
    location: null,
    problemCode: null,
    modeInUse: "msi",
    irqs: [-1],
    support: { lineBased: false, msi: true, msix: false },
    maxMessages: 1,
    settings: {
      registryPath: `HKLM\\SYSTEM\\CurrentControlSet\\Enum\\${p.id}\\Device Parameters\\Interrupt Management`,
      readable: true,
      msiSupported: null,
      messageNumberLimit: null,
      devicePolicy: null,
      devicePriority: null,
      assignmentSetOverride: null,
    },
    storageController: false,
    hints: [],
    savedOriginals: [],
    ...p,
  };
}

function buildInterruptDevices(): PciDevice[] {
  const msiSettings = (id: string, extra: Partial<PciDevice["settings"]> = {}): PciDevice["settings"] => ({
    ...pciDev({ id, name: "" }).settings,
    msiSupported: 1,
    ...extra,
  });
  const list: PciDevice[] = [
    pciDev({
      id: "PCI\\VEN_10DE&DEV_2702&SUBSYS_16231458&REV_A1\\4&1A2B3C4D&0&0008",
      name: "NVIDIA GeForce RTX 4080 SUPER",
      class: "Display",
      service: "nvlddmkm",
      manufacturer: "NVIDIA",
      location: "PCI bus 1, device 0, function 0",
      irqs: [-2147483648],
      support: { lineBased: false, msi: true, msix: false },
      maxMessages: 1,
      settings: msiSettings("PCI\\VEN_10DE&DEV_2702", { devicePriority: 3 }),
      savedOriginals: ["devicePriority"],
    }),
    pciDev({
      id: "PCI\\VEN_10DE&DEV_22BB&SUBSYS_16231458&REV_A1\\4&1A2B3C4D&0&0108",
      name: "NVIDIA High Definition Audio Controller",
      class: "MEDIA",
      service: "HDAudBus",
      manufacturer: "Microsoft",
      location: "PCI bus 1, device 0, function 1",
      irqs: [-2147483647],
    }),
    pciDev({
      id: "PCI\\VEN_144D&DEV_A80C&SUBSYS_A801144D&REV_00\\5&2F3A9B1C&0&0010",
      name: "Samsung NVMe Controller (990 PRO 1TB)",
      class: "SCSIAdapter",
      service: "stornvme",
      manufacturer: "Standard NVM Express Controller",
      location: "PCI bus 4, device 0, function 0",
      irqs: [-2147483646, -2147483645, -2147483644, -2147483643, -2147483642, -2147483641, -2147483640, -2147483639],
      support: { lineBased: false, msi: true, msix: true },
      maxMessages: 32,
      storageController: true,
      hints: [{ text: "A wrong setting on a storage controller can stop Windows from booting." }],
    }),
    pciDev({
      id: "PCI\\VEN_15B7&DEV_5030&SUBSYS_50301B4B&REV_01\\5&2F3A9B1C&0&0018",
      name: "WD_BLACK SN850X HS 2000GB NVMe Controller",
      class: "SCSIAdapter",
      service: "stornvme",
      manufacturer: "Standard NVM Express Controller",
      location: "PCI bus 5, device 0, function 0",
      irqs: [-2147483638, -2147483637, -2147483636, -2147483635],
      support: { lineBased: false, msi: true, msix: true },
      maxMessages: 16,
      storageController: true,
      hints: [{ text: "A wrong setting on a storage controller can stop Windows from booting." }],
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_43F7\\4&1",
      name: "AMD USB 3.10 eXtensible Host Controller",
      class: "USB",
      service: "USBXHCI",
      manufacturer: "Generic USB xHCI Host Controller",
      location: "PCI bus 4, device 0, function 0",
      irqs: [-2147483634],
      support: { lineBased: false, msi: true, msix: true },
      maxMessages: 8,
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_15B6\\4&2",
      name: "AMD USB 3.10 eXtensible Host Controller (CPU)",
      class: "USB",
      service: "USBXHCI",
      manufacturer: "Generic USB xHCI Host Controller",
      location: "PCI bus 12, device 0, function 3",
      irqs: [-2147483633],
      support: { lineBased: false, msi: true, msix: true },
      maxMessages: 8,
      // Pinned to CPUs 0-7 by this app: the affinity panel offers "Restore original".
      settings: msiSettings("PCI\\VEN_1022&DEV_15B6\\4&2", { devicePolicy: 4, assignmentSetOverride: 0xff }),
      savedOriginals: ["affinity"],
    }),
    pciDev({
      id: "PCI\\VEN_10EC&DEV_8125&SUBSYS_E0001458&REV_05\\4&3C9D1E2F&0&0020",
      name: "Realtek Gaming 2.5GbE Family Controller",
      class: "Net",
      service: "rt25cx21x64",
      manufacturer: "Realtek",
      location: "PCI bus 6, device 0, function 0",
      irqs: [-2147483632, -2147483631, -2147483630, -2147483629],
      support: { lineBased: true, msi: true, msix: true },
      maxMessages: 4,
      settings: msiSettings("PCI\\VEN_10EC&DEV_8125", { messageNumberLimit: 4, devicePriority: 2 }),
      savedOriginals: ["messageNumberLimit"],
    }),
    pciDev({
      id: "PCI\\VEN_8086&DEV_1539&SUBSYS_00008086&REV_03\\4&3C9D1E2F&0&0028",
      name: "Intel(R) I211 Gigabit Network Connection",
      class: "Net",
      service: "e1dexpress",
      manufacturer: "Intel",
      location: "PCI bus 7, device 0, function 0",
      modeInUse: "lineBased",
      irqs: [17],
      support: { lineBased: true, msi: true, msix: true },
      maxMessages: 5,
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_1487&SUBSYS_14871022&REV_00\\3&11583659&0&D1",
      name: "High Definition Audio Controller",
      class: "MEDIA",
      service: "HDAudBus",
      manufacturer: "Microsoft",
      location: "PCI bus 12, device 0, function 4",
      irqs: [-2147483628],
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_43EE&SUBSYS_00000000&REV_00\\4&2C71AB1E&0&0038",
      name: "Standard SATA AHCI Controller",
      class: "SCSIAdapter",
      service: "storahci",
      manufacturer: "Standard SATA AHCI Controller",
      location: "PCI bus 4, device 0, function 1",
      modeInUse: "lineBased",
      irqs: [16],
      support: { lineBased: true, msi: true, msix: false },
      maxMessages: 1,
      storageController: true,
      hints: [{ text: "A wrong setting on a storage controller can stop Windows from booting." }],
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_790B&SUBSYS_790B1022&REV_61\\3&11583659&0&A0",
      name: "SMBus Controller",
      class: "System",
      service: "SMBus",
      manufacturer: "AMD",
      location: "PCI bus 0, device 20, function 0",
      modeInUse: "none",
      irqs: [],
      support: null,
      maxMessages: null,
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_14D8&SUBSYS_00000000&REV_00\\3&11583659&0&08",
      name: "PCI Express Root Port (AMD, 4.0 GT/s x16)",
      class: "System",
      service: "pci",
      manufacturer: "(Standard system devices)",
      location: "PCI bus 0, device 1, function 1",
      irqs: [-2147483627],
    }),
    pciDev({
      id: "PCI\\VEN_1B21&DEV_1184&SUBSYS_11841B21&REV_00\\4&1E5D7A90&0&0000",
      name: "PCI Express Upstream Switch Port (ASMedia Technology ASM1184e 4-Port PCIe x1 Gen2 Packet Switch with a very long driver description)",
      class: "System",
      service: "pci",
      manufacturer: "ASMedia Technology Inc.",
      location: "PCI bus 2, device 0, function 0",
      irqs: [-2147483626],
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_1481&SUBSYS_00000000&REV_00\\3&11583659&0&00",
      name: "PCI Express Root Complex",
      class: "System",
      service: "pci",
      manufacturer: "(Standard system devices)",
      location: "PCI bus 0, device 0, function 0",
      modeInUse: "none",
      irqs: [],
      support: null,
      maxMessages: null,
    }),
    pciDev({
      id: "PCI\\VEN_14C3&DEV_0616&SUBSYS_E616105B&REV_00\\4&3C9D1E2F&0&0030",
      name: "MediaTek Wi-Fi 6E MT7922 (RZ616) Wireless LAN Card",
      class: "Net",
      service: "mtkwl6ex",
      manufacturer: "MediaTek",
      location: "PCI bus 8, device 0, function 0",
      irqs: [-2147483625, -2147483624],
      support: { lineBased: false, msi: true, msix: true },
      maxMessages: 2,
    }),
    pciDev({
      id: "PCI\\VEN_1022&DEV_1485&SUBSYS_14851022&REV_00\\3&11583659&0&FF",
      name: "PCI Device",
      class: null,
      service: null,
      manufacturer: null,
      location: "PCI bus 12, device 0, function 1",
      problemCode: 28,
      modeInUse: "unknown",
      irqs: [],
      support: null,
      maxMessages: null,
      settings: { ...pciDev({ id: "x", name: "" }).settings, readable: false, registryPath: "HKLM\\SYSTEM\\CurrentControlSet\\Enum\\PCI\\VEN_1022&DEV_1485\\Device Parameters\\Interrupt Management" },
    }),
  ];
  for (let i = 0; i < 8; i++) {
    list.push(
      pciDev({
        id: `PCI\\VEN_1022&DEV_14DA&SUBSYS_00000000&REV_00\\3&11583659&0&${(0x10 + i).toString(16).toUpperCase()}`,
        name: `PCI Express Root Port #${i + 1}`,
        class: "System",
        service: "pci",
        manufacturer: "(Standard system devices)",
        location: `PCI bus 0, device ${3 + i}, function 1`,
        irqs: [-2147483623 + i],
      }),
    );
  }
  return list;
}

const INTERRUPT_DEVICES = buildInterruptDevices();

/** A copy, so React sees a new inventory after a run changed a device. */
function interruptInventory(): InterruptInventory {
  return {
    devices: INTERRUPT_DEVICES.map((d) => ({ ...d, settings: { ...d.settings }, savedOriginals: [...d.savedOriginals] })),
    warnings: [],
    scannedAt: BASE_TIME,
    durationMs: 120,
    elevated: ELEVATED,
  };
}

const INTERRUPT_PLANS = new Map<string, InterruptPlan>();
let interruptPlanSeq = 0;

function interruptCurrent(d: PciDevice, field: InterruptField): number | null {
  const s = d.settings;
  if (field === "msiSupported") return s.msiSupported;
  if (field === "messageNumberLimit") return s.messageNumberLimit;
  if (field === "devicePriority") return s.devicePriority;
  return s.devicePolicy === 4 ? s.assignmentSetOverride : null;
}

function interruptPlan(items: { id: string; field: InterruptField; value: number | null; undo: boolean }[]): InterruptPlan {
  const plan: InterruptPlan = {
    planId: `irq-plan-${++interruptPlanSeq}`,
    items: items.map((c) => {
      const d = INTERRUPT_DEVICES.find((x) => x.id === c.id);
      return {
        id: c.id,
        name: d?.name ?? c.id,
        field: c.field,
        current: d ? interruptCurrent(d, c.field) : null,
        new: c.value,
        skipReason: null,
        hints: d?.storageController ? d.hints : [],
        undo: c.undo,
      };
    }),
    expiresAt: BASE_TIME + 600,
    restorePointAvailable: true,
    rebootRequired: true,
  };
  INTERRUPT_PLANS.set(plan.planId, plan);
  return plan;
}

function interruptUndoItems(only?: { id: string; field: InterruptField }) {
  return INTERRUPT_DEVICES.flatMap((d) =>
    d.savedOriginals
      .filter((f) => !only || (only.id === d.id && only.field === f))
      .map((field) => ({ id: d.id, field, value: null, undo: true })),
  );
}

function applyInterruptPlanMock(a: Record<string, unknown> | undefined): InterruptRunResult {
  const plan = INTERRUPT_PLANS.get(String(a?.planId));
  if (!plan) throw "This review has expired.";
  for (const i of plan.items) {
    const d = INTERRUPT_DEVICES.find((x) => x.id === i.id);
    if (!d) continue;
    if (i.field === "msiSupported") d.settings.msiSupported = i.new;
    else if (i.field === "messageNumberLimit") d.settings.messageNumberLimit = i.new;
    else if (i.field === "devicePriority") d.settings.devicePriority = i.new;
    else {
      d.settings.devicePolicy = i.new === null ? null : 4;
      d.settings.assignmentSetOverride = i.new;
    }
    if (i.undo) d.savedOriginals = d.savedOriginals.filter((f) => f !== i.field);
    else if (!d.savedOriginals.includes(i.field)) d.savedOriginals.push(i.field);
  }
  return {
    items: plan.items.map((i) => ({ id: i.id, name: i.name, field: i.field, ok: true, skipped: false, message: i.undo ? "Restored." : "Changed." })),
    rebootRequired: true,
    restorePoint: a?.restorePoint === true ? { ok: true, message: "Restore point created." } : null,
    backupFile: "C:\\Users\\Alex\\AppData\\Local\\Optimizer\\backups\\interrupts-20260314-103000.reg",
  };
}

// --- Services -------------------------------------------------------------------------------

const SVC_LONG =
  "Provides infrastructure support for applications that need to coordinate with other system components. If this service is stopped or disabled, several features may stop working and dependent services may fail to start.";

function buildServices(): ServiceInfo[] {
  const r = rng(77);
  const fixed: [string, string, string | null][] = [
    ["AudioEndpointBuilder", "Windows Audio Endpoint Builder", "Manages audio devices for the Windows Audio service."],
    ["Audiosrv", "Windows Audio", "Manages audio for Windows-based programs. " + SVC_LONG],
    ["BDESVC", "BitLocker Drive Encryption Service", "BDESVC hosts the BitLocker Drive Encryption service. BitLocker Drive Encryption provides secure startup for the operating system, as well as full volume encryption for OS, fixed or removable volumes."],
    ["BFE", "Base Filtering Engine", "The Base Filtering Engine (BFE) is a service that manages firewall and Internet Protocol security (IPsec) policies."],
    ["Dhcp", "DHCP Client", "Registers and updates IP addresses and DNS records for this computer."],
    ["Dnscache", "DNS Client", "The DNS Client service (dnscache) caches Domain Name System (DNS) names and registers the full computer name for this computer."],
    ["EventLog", "Windows Event Log", "This service manages events and event logs."],
    ["LanmanServer", "Server", "Supports file, print, and named-pipe sharing over the network for this computer."],
    ["LanmanWorkstation", "Workstation", "Creates and maintains client network connections to remote servers using the SMB protocol."],
    ["MpsSvc", "Windows Defender Firewall", "Windows Defender Firewall helps protect your computer by preventing unauthorized users from gaining access to your computer through the Internet or a network."],
    ["NlaSvc", "Network Location Awareness", "Collects and stores configuration information for the network and notifies programs when this information is modified."],
    ["PlugPlay", "Plug and Play", "Enables a computer to recognize and adapt to hardware changes with little or no user input."],
    ["Power", "Power", "Manages power policy and power policy notification delivery."],
    ["ProfSvc", "User Profile Service", "This service is responsible for loading and unloading user profiles."],
    ["RpcSs", "Remote Procedure Call (RPC)", "The RPCSS service is the Service Control Manager for COM and DCOM servers."],
    ["Spooler", "Print Spooler", "This service spools print jobs and handles interaction with the printer."],
    ["SysMain", "SysMain", "Maintains and improves system performance over time."],
    ["Themes", "Themes", "Provides user experience theme management."],
    ["W32Time", "Windows Time", "Maintains date and time synchronization on all clients and servers in the network."],
    ["WSearch", "Windows Search", "Provides content indexing, property caching, and search results for files, e-mail, and other content."],
    ["WinDefend", "Microsoft Defender Antivirus Service", "Helps protect users from malware and other potentially unwanted software."],
    ["wuauserv", "Windows Update", "Enables the detection, download, and installation of updates for Windows and other programs."],
    ["whesvc", "Windows Health and Optimized Experiences Service", "Provides support for Windows health and optimized experiences."],
    ["cbdhsvc_8cf16", "Clipboard User Service_8cf16", "This user service is used for Clipboard scenarios."],
    ["WpnUserService_8cf16", "Windows Push Notifications User Service_8cf16", "This service hosts Windows notification platform which provides support for local and push notifications."],
    ["NVDisplay.ContainerLocalSystem", "NVIDIA Display Container LS", "Container service for NVIDIA root features."],
    ["SteamClientService", "Steam Client Service", "Steam Client Service monitors and updates the Steam client."],
  ];
  const stems = ["Cert", "Net", "Sys", "Win", "Dev", "App", "Sec", "Data", "Disk", "Time", "Task", "Mobile", "Cloud", "Media", "Shell"];
  const tails = ["Broker", "Host", "Manager", "Provider", "Helper", "Monitor", "Agent", "Coordinator", "Gateway", "Service"];
  const statuses: ServiceStatus[] = ["running", "running", "running", "stopped", "stopped", "stopped", "startPending", "stopPending"];
  const starts: ServiceStartType[] = ["automatic", "automaticDelayed", "manual", "manual", "manual", "disabled"];
  const list: ServiceInfo[] = [];
  let pid = 1100;
  const add = (name: string, displayName: string, description: string | null) => {
    const status = r() < 0.4 ? "running" : statuses[Math.floor(r() * statuses.length)];
    const hasPid = status === "running" || status === "stopPending";
    if (hasPid) pid += 4 + Math.floor(r() * 90) * 4;
    list.push({
      name,
      displayName,
      description,
      status,
      pid: hasPid ? pid : null,
      startType: starts[Math.floor(r() * starts.length)],
      canStop: status === "running",
      userInstance: name.includes("_"),
      managedBy: null,
      startTypeBlockedReason: null,
    });
  };
  for (const [name, display, desc] of fixed) add(name, display, desc);
  let i = 0;
  while (list.length < 150) {
    const stem = stems[Math.floor(r() * stems.length)];
    const tail = tails[Math.floor(r() * tails.length)];
    const n = `${stem}${tail}${i % 7 === 0 ? "Svc" : ""}`;
    if (list.some((s) => s.name === n)) {
      i++;
      continue;
    }
    const long = i % 4 === 0;
    add(n, `${stem === "Win" ? "Windows" : stem} ${tail} Service`, i % 11 === 0 ? null : long ? SVC_LONG : `Handles ${stem.toLowerCase()} ${tail.toLowerCase()} requests.`);
    i++;
  }
  // Deterministic overrides for the cases a review wants to see.
  const by = (n: string) => list.find((s) => s.name === n)!;
  by("Audiosrv").status = "running";
  by("Audiosrv").startType = "automatic";
  by("Audiosrv").canStop = true;
  by("BDESVC").managedBy = "Turn off BitLocker background service";
  by("BDESVC").startType = "manual";
  by("BDESVC").actionsBlockedReason = "Windows needs this service, so Optimizer never changes it.";
  by("Spooler").managedBy = "Turn off Print Spooler";
  by("Spooler").startType = "disabled";
  by("Spooler").status = "stopped";
  by("Spooler").pid = null;
  by("Spooler").canStop = false;
  by("Spooler").startTypeBlockedReason = "The tweak \u201cTurn off Print Spooler\u201d is applied; revert it on the Tweaks page to change this.";
  by("whesvc").managedBy = "Turn off Windows Health and Optimized Experiences";
  by("SysMain").status = "running";
  by("SysMain").startType = "automatic";
  by("SysMain").canStop = true;
  by("W32Time").status = "startPending";
  by("wuauserv").status = "stopPending";
  by("wuauserv").pid = by("wuauserv").pid ?? 8812;
  list.sort((a, b) => a.displayName.localeCompare(b.displayName));
  return list;
}

const SERVICES = buildServices();

// --- MCP (Settings page) ----------------------------------------------------------------------

const MCP_STATUS: McpStatus = {
  enabled: MCP,
  writeEnabled: MCP,
  running: MCP,
  port: 47391,
  endpoint: "http://127.0.0.1:47391/mcp",
  token: "k3Jm9xQ2vT7bLp4WzR8nYc6HsD1fGa5uEoXiNqVtBhM",
  error: null,
  persisted: true,
};

// BASE_TIME is in seconds, like `McpActivityEntry.at`.
const MCP_ACTIVITY: McpActivityEntry[] = [
  { at: BASE_TIME - 120, tool: "control_service", target: "lmhosts: restart", outcome: "ok", message: null },
  { at: BASE_TIME - 900, tool: "set_service_start_type", target: "BDESVC: disabled", outcome: "refused", message: "Windows needs this service, so Optimizer never changes it." },
  { at: BASE_TIME - 3600, tool: "apply_tweaks", target: "tweak.t03, tweak.t06", outcome: "ok", message: null },
  {
    at: BASE_TIME - 7200,
    tool: "set_startup_enabled",
    target: "UpdaterHelper: off",
    outcome: "failed",
    message: "Couldn't turn off the scheduled task \\Vendor\\UpdaterHelper because Windows reported that access to C:\\ProgramData\\Vendor\\helper.exe was denied (0x80070005).",
  },
  { at: BASE_TIME - 86400, tool: "control_service", target: "Spooler: start", outcome: "ok", message: null },
];

// ---------------------------------------------------------------------------------------------
// Setup, Startup and USB fixtures (small: they only need to render the pages plausibly)
// ---------------------------------------------------------------------------------------------

const SETUP_OVERVIEW: SetupOverview = {
  profiles: [
    {
      id: "gaming",
      name: "Gaming",
      description: "Turns off background features that cost frame time. Nothing a game needs is removed.",
      notes: ["Game DVR recording stops working.", "Background app activity is reduced."],
      tweakIds: ["tweak.t01", "tweak.t03", "tweak.t04", "tweak.t05", "tweak.t13", "tweak.t39"],
    },
    {
      id: "privacy",
      name: "Privacy",
      description: "Reduces telemetry and advertising features that send data to Microsoft.",
      notes: ["Some personalised suggestions disappear."],
      tweakIds: ["tweak.t02", "tweak.t06", "tweak.t10", "tweak.t11", "tweak.t40"],
    },
    {
      id: "minimal",
      name: "Minimal",
      description: "Only the safest changes: nothing that affects how Windows behaves day to day.",
      notes: [],
      tweakIds: ["tweak.t00", "tweak.t03"],
    },
  ],
  tools: [
    { id: "rufus", name: "Rufus", purpose: "Creates a bootable Windows install USB.", url: "https://rufus.ie", group: "installMedia" },
    { id: "media-creation", name: "Media Creation Tool", purpose: "Downloads Windows and puts it on a USB stick.", url: "https://www.microsoft.com/software-download/windows11", group: "installMedia" },
    { id: "mas", name: "Microsoft Activation Scripts", purpose: "Opens a menu in PowerShell where you choose how to activate Windows.", url: "https://example.invalid/activation-scripts/with/a/rather/long/address/that/has/to/wrap", group: "activation" },
  ],
  activationCommand: "irm https://example.invalid/activate | iex",
};

// The install USB panel: two sticks (one with our answer file and installer, one with another tool's file) and the form's fixtures.
const INSTALL_DRIVES: InstallDrive[] = [
  { id: "E:", label: "ESD-USB", fs: "FAT32", removable: true, free: 3.2 * GB, answerFile: "ours", creatorAnswerFile: false, languages: ["en-US"], installer: true },
  { id: "F:", label: "WIN11_X64", fs: "NTFS", removable: true, free: 11 * GB, answerFile: "other", creatorAnswerFile: true, languages: ["en-US", "de-DE"], installer: false },
];

const ANSWER_LOCALES: LocaleChoice[] = [
  ["en-US", "English (United States)", true],
  ["en-GB", "English (United Kingdom)", true],
  ["de-DE", "German (Germany)", true],
  ["fr-FR", "French (France)", true],
  ["es-ES", "Spanish (Spain, International Sort)", true],
  ["hu-HU", "Hungarian (Hungary)", true],
  ["sv-SE", "Swedish (Sweden)", true],
  ["en-AU", "English (Australia)", false],
  ["de-AT", "German (Austria)", false],
].map(([tag, name, displayLanguage]) => ({ tag: String(tag), name: String(name), displayLanguage: displayLanguage === true }));

/** A preview with a few very long unbroken lines, so the wrapping inside the card can be seen. */
function answerFilePreview(options: AnswerFileOptions): string {
  const lines = [
    '<?xml version="1.0" encoding="utf-8"?>',
    '<unattend xmlns="urn:schemas-microsoft-com:unattend">',
    '  <settings pass="oobeSystem">',
    '    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">',
    "      <UserAccounts>",
    "        <LocalAccounts>",
    "          <LocalAccount>",
    `            <Name>${options.accountName}</Name>`,
    "            <Group>Administrators</Group>",
    "          </LocalAccount>",
    "        </LocalAccounts>",
    "      </UserAccounts>",
    "      <FirstLogonCommands>",
    "        <SynchronousCommand>",
    "          <CommandLine>powershell -NoProfile -ExecutionPolicy Bypass -File D:\\OptimizerSetup\\Install-Optimizer-With-A-Very-Long-File-Name-That-Cannot-Break-Anywhere-1.4.2-x64-setup.ps1</CommandLine>",
    "        </SynchronousCommand>",
    "      </FirstLogonCommands>",
    "    </component>",
    "  </settings>",
    "</unattend>",
  ];
  for (let i = 0; i < 24; i++) lines.push(`<!-- padding line ${i + 1} so the preview is taller than its bounded height -->`);
  return lines.join("\n");
}

// The write takes 30 s in the mock (shortened by fast=<n>), so a shot can be taken inside it.
let installDrives: InstallDrive[] = INSTALL_DRIVES.map((d) => ({ ...d }));
function writeAnswerFileMock(a: Record<string, unknown> | undefined): Promise<AnswerFileWritten> {
  const id = String(a?.driveId ?? "E:");
  return new Promise((resolve) =>
    realSetTimeout(() => {
      installDrives = installDrives.map((d) => (d.id === id ? { ...d, answerFile: "ours" } : d));
      resolve({
        paths: [`${id}\\autounattend.xml`, `${id}\\unattend.xml`],
        backupPaths: a?.replaceOther === true ? [`${id}\\autounattend.backup.xml`] : [],
        installerPath: (a?.options as AnswerFileOptions | undefined)?.installOptimizer ? `${id}\\OptimizerSetup\\Optimizer-1.4.2-setup.exe` : null,
      });
    }, 30000 / FAST),
  );
}

const STARTUP_HAND: StartupEntry[] = [
    {
      id: "a1b2c3d4e5f60718",
      name: "Steam",
      source: "run",
      scope: "user",
      location: "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
      command: "\"C:\\Program Files (x86)\\Steam\\steam.exe\" -silent",
      exePath: "C:\\Program Files (x86)\\Steam\\steam.exe",
      targetPath: null,
      state: "enabled",
      canToggle: true,
      toggleBlockedReason: null,
      signature: { status: "signed", publisher: "Valve Corp.", catalogSigned: false, microsoftRooted: false },
      score: 5,
      risk: "low",
      reasons: [{ code: "signed", text: "Signed by a known publisher.", weight: -5 }],
      isWindowsComponent: false,
      isNew: false,
      changed: false,
      firstSeen: BASE_TIME - 90 * 86400,
      note: null,
      dependents: [],
      fileMissing: false,
    },
    {
      id: "0f9e8d7c6b5a4130",
      name: "OneDrive",
      source: "run",
      scope: "user",
      location: "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
      command: "\"C:\\Users\\Alex\\AppData\\Local\\Microsoft\\OneDrive\\OneDrive.exe\" /background",
      exePath: "C:\\Users\\Alex\\AppData\\Local\\Microsoft\\OneDrive\\OneDrive.exe",
      targetPath: null,
      state: "disabled",
      canToggle: true,
      toggleBlockedReason: null,
      signature: { status: "signed", publisher: "Microsoft Corporation", catalogSigned: false, microsoftRooted: true },
      score: 0,
      risk: "low",
      reasons: [],
      isWindowsComponent: false,
      isNew: false,
      changed: true,
      firstSeen: BASE_TIME - 200 * 86400,
      note: "Turning this off stops OneDrive syncing at sign-in.",
      dependents: [],
      fileMissing: false,
    },
    {
      id: "5566aabbccdd7788",
      name: "UpdaterHelper",
      source: "scheduledTask",
      scope: "machine",
      location: "\\Vendor\\UpdaterHelper",
      command: "C:\\ProgramData\\Vendor\\helper.exe --check",
      exePath: "C:\\ProgramData\\Vendor\\helper.exe",
      targetPath: null,
      state: "enabled",
      canToggle: ELEVATED,
      toggleBlockedReason: ELEVATED ? null : "Needs administrator",
      signature: { status: "unsigned", publisher: null, catalogSigned: false, microsoftRooted: false },
      score: 62,
      risk: "high",
      reasons: [{ code: "unsigned", text: "The file is not signed.", weight: 40 }],
      isWindowsComponent: false,
      isNew: true,
      changed: false,
      firstSeen: BASE_TIME - 3600,
      note: null,
      dependents: [],
      fileMissing: false,
    },
];

/** ~120 characters: must truncate in the table and show whole in the open row. */
const LONG_STARTUP_NAME = "Contoso Enterprise Telemetry Collector Background Synchronization Service Launcher Extended Diagnostics Helper (all users)";

const STARTUP_APPS = [
  "Discord", "Spotify", "Teams", "Dropbox", "Adobe Updater", "Razer Synapse", "Logitech G HUB", "NVIDIA Broadcast", "Epic Games Launcher",
  "Battle.net", "Zoom", "Slack", "Google Update", "Java Update Scheduler", "Cortana", "Skype", "iTunes Helper", "Lenovo Vantage", "Realtek Audio",
  "Intel Graphics Command Center", "AMD Software", "Corsair iCUE", "SteelSeries GG", "OBS Studio", "TeamViewer", "Malwarebytes", "qBittorrent",
  "Notion", "Evernote", "Figma Agent", "Wacom Tablet", "HP Smart", "Dell SupportAssist", "Acrobat Reader Sync",
];

function buildStartup(): StartupEntry[] {
  const r = rng(41);
  const sources = ["run", "run", "runOnce", "startupFolder", "scheduledTask", "service", "packagedApp", "policyRun", "activeSetup"] as const;
  const extra = STARTUP_APPS.map((name, i): StartupEntry => {
    const source = sources[i % sources.length];
    const machine = source === "service" || source === "policyRun" || source === "activeSetup" || (source === "scheduledTask" && i % 2 === 0);
    const exe = `C:\\Program Files\\${name}\\${name.split(" ")[0].toLowerCase()}.exe`;
    const missing = i === 5;
    const blocked = !ELEVATED && machine;
    const risky = i === 9;
    return {
      id: `gen${String(i).padStart(13, "0")}`,
      name,
      source,
      scope: machine ? "machine" : "user",
      location: i === 3 ? "HKLM\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run" : "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
      command: `"${exe}" --background`,
      exePath: exe,
      targetPath: i === 7 ? "C:\\Scripts\\launch-broadcast.ps1" : null,
      state: i % 4 === 1 ? "disabled" : "enabled",
      canToggle: !blocked && i !== 12,
      toggleBlockedReason: blocked ? "Needs administrator" : i === 12 ? "Windows keeps this entry on." : null,
      signature: risky
        ? { status: "unsigned", publisher: null, catalogSigned: false, microsoftRooted: false }
        : { status: "signed", publisher: i % 5 === 0 ? "Contoso Software International Incorporated" : `${name.split(" ")[0]} Inc.`, catalogSigned: false, microsoftRooted: false },
      score: risky ? 35 + Math.round(r() * 5) : Math.round(r() * 10),
      risk: risky ? "medium" : "low",
      reasons: risky ? [{ code: "unsigned", text: "The file is not signed.", weight: 35 }] : [],
      isWindowsComponent: false,
      isNew: i === 2 || i === 9,
      changed: i === 6,
      firstSeen: BASE_TIME - (10 + i * 5) * 86400,
      note: null,
      dependents: i === 5 ? ["Print Spooler"] : [],
      fileMissing: missing,
      managedBy: i === 4 ? "Disable Adobe background updater" : null,
    };
  });
  const windows = ["SecurityHealth", "RtkAudUService", "WindowsDefender", "OneDriveSetup"].map(
    (name, i): StartupEntry => ({
      ...STARTUP_HAND[0],
      id: `win${String(i).padStart(13, "0")}`,
      name,
      source: "run",
      scope: "machine",
      command: `C:\\Windows\\System32\\${name}.exe`,
      exePath: `C:\\Windows\\System32\\${name}.exe`,
      signature: { status: "signed", publisher: "Microsoft Windows", catalogSigned: true, microsoftRooted: true },
      score: 0,
      reasons: [],
      isWindowsComponent: true,
      canToggle: ELEVATED,
      toggleBlockedReason: ELEVATED ? null : "Needs administrator",
    }),
  );
  const long: StartupEntry = {
    ...STARTUP_HAND[0],
    id: "longname0000000000",
    name: LONG_STARTUP_NAME,
    source: "scheduledTask",
    scope: "machine",
    location: "\\Contoso\\Enterprise\\Telemetry\\Background Synchronization Service Launcher",
    command: "C:\\ProgramData\\Contoso\\Enterprise Telemetry Collector\\Background Synchronization Service\\launcher.exe --silent --no-ui --diagnostics-extended",
    exePath: "C:\\ProgramData\\Contoso\\Enterprise Telemetry Collector\\Background Synchronization Service\\launcher.exe",
    score: 12,
    canToggle: ELEVATED,
    toggleBlockedReason: ELEVATED ? null : "Needs administrator",
  };
  // The backend order: most suspicious first (stable for equal scores).
  return [...STARTUP_HAND, long, ...extra, ...windows]
    .map((e, i) => ({ e, i }))
    .sort((a, b) => b.e.score - a.e.score || a.i - b.i)
    .map((x) => x.e);
}

const STARTUP_SCAN: StartupScan = {
  entries: buildStartup(),
  scannedAt: BASE_TIME,
  isBaseline: false,
  removedSinceLast: 0,
  elevated: ELEVATED,
  warnings: [],
};

function usbDev(p: Pick<UsbDevice, "name" | "vendorId" | "productId" | "speed"> & Partial<UsbDevice>): UsbDevice {
  return { manufacturer: null, isHub: false, hubId: null, instanceId: null, service: null, problemCode: null, powerState: "d0", functions: [], ...p };
}

function usbPort(
  number: number,
  connectorId: string,
  device: UsbDevice | null,
  extra: Partial<UsbTopology["hubs"][number]["ports"][number]> = {},
): UsbTopology["hubs"][number]["ports"][number] {
  return {
    number,
    connectorId,
    status: device ? "connected" : "noDevice",
    supportsUsb2: true,
    supportsUsb3: true,
    userConnectable: true,
    typeC: false,
    debugCapable: false,
    companion: null,
    device,
    ...extra,
  };
}

const USB_MOUSE = usbDev({
  name: "USB Gaming Mouse",
  manufacturer: "Example Peripherals",
  vendorId: 0x1234,
  productId: 0x5678,
  speed: "full",
  instanceId: "USB\\VID_1234&PID_5678\\6&1",
  service: "HidUsb",
  functions: ["HID-compliant mouse"],
});

const USB_TOPOLOGY: UsbTopology = {
  controllers: [
    {
      id: "PCI\\VEN_1022&DEV_43F7\\4&1",
      name: "AMD USB 3.10 eXtensible Host Controller",
      location: "PCI bus 4, device 0, function 0",
      rootHubId: "hub-root-0",
      error: null,
      attachment: "chipset",
      attachmentNote: "AMD 600 Series chipset",
      pciId: "1022:43F7",
    },
    {
      id: "PCI\\VEN_1022&DEV_15B6\\4&2",
      name: "AMD USB 3.10 eXtensible Host Controller (CPU)",
      location: "PCI bus 12, device 0, function 3",
      rootHubId: "hub-root-1",
      error: null,
      attachment: "cpu",
      attachmentNote: null,
      pciId: "1022:15B6",
    },
    {
      id: "PCI\\VEN_1B21&DEV_2142\\4&3",
      name: "ASMedia USB 3.1 eXtensible Host Controller",
      location: "PCI bus 2, device 0, function 0",
      rootHubId: null,
      error: "Couldn't open the root hub of this controller.",
      attachment: "addOn",
      attachmentNote: null,
      pciId: "1B21:2142",
    },
  ],
  hubs: [
    {
      id: "hub-root-0",
      controllerId: "PCI\\VEN_1022&DEV_43F7\\4&1",
      isRoot: true,
      ports: [
        usbPort(1, "c1", USB_MOUSE),
        usbPort(2, "c2", null, { typeC: true }),
        usbPort(
          3,
          "c4",
          usbDev({ name: "Intel(R) Wireless Bluetooth(R)", manufacturer: "Intel Corporation", vendorId: 0x8087, productId: 0x0033, speed: "full", service: "BTHUSB", functions: ["Bluetooth Radio"] }),
          { userConnectable: false, supportsUsb3: false },
        ),
        usbPort(
          4,
          "c5",
          usbDev({
            name: "USB3.0 Hub",
            manufacturer: "GenesysLogic",
            vendorId: 0x05e3,
            productId: 0x0626,
            speed: "super",
            isHub: true,
            hubId: "hub-ext-1",
            instanceId: "USB\\VID_05E3&PID_0626\\6&4",
            service: "USBHUB3",
            functions: [],
          }),
        ),
        usbPort(5, "c6", null, { supportsUsb3: false }),
      ],
    },
    {
      id: "hub-ext-1",
      controllerId: "PCI\\VEN_1022&DEV_43F7\\4&1",
      isRoot: false,
      ports: [
        usbPort(
          1,
          "d1",
          usbDev({
            name: "USB Composite Device (Studio Audio Interface Pro Max with multichannel firmware loader v2.1)",
            manufacturer: "Focusrite Audio Engineering",
            vendorId: 0x1235,
            productId: 0x8211,
            speed: "high",
            instanceId: "USB\\VID_1235&PID_8211\\6&5",
            service: "usbccgp",
            functions: ["Studio Audio Interface", "Studio MIDI"],
          }),
        ),
        usbPort(
          2,
          "d2",
          usbDev({
            name: "SanDisk Ultra USB 3.0",
            manufacturer: "SanDisk",
            vendorId: 0x0781,
            productId: 0x5581,
            speed: "super",
            instanceId: "USB\\VID_0781&PID_5581\\6&6",
            service: "USBSTOR",
            functions: ["USB Mass Storage Device"],
          }),
        ),
        usbPort(3, "d3", null),
      ],
    },
    {
      id: "hub-root-1",
      controllerId: "PCI\\VEN_1022&DEV_15B6\\4&2",
      isRoot: true,
      ports: [
        usbPort(
          1,
          "c3",
          usbDev({
            name: "USB Mechanical Keyboard",
            manufacturer: "Example Peripherals",
            vendorId: 0x4321,
            productId: 0x8765,
            speed: "high",
            instanceId: "USB\\VID_4321&PID_8765\\6&2",
            service: "HidUsb",
            functions: ["HID Keyboard Device"],
          }),
        ),
        usbPort(
          2,
          "c7",
          usbDev({ name: "Unknown USB Device (Device Descriptor Request Failed)", vendorId: 0x0000, productId: 0x0000, speed: "unknown", problemCode: 43, powerState: null }),
        ),
        usbPort(3, "c8", null, { status: "enumerating" }),
        usbPort(4, "c9", null, { typeC: true }),
      ],
    },
  ],
  warnings: [],
};

/** Descriptor details of the device on a hub port (the popup reads them on demand). */
function usbDeviceDetails(hubId: string, port: number): UsbDeviceDetails {
  const dev = USB_TOPOLOGY.hubs.find((h) => h.id === hubId)?.ports.find((p) => p.number === port)?.device;
  if (!dev) throw "No device on this port.";
  const input = (address: number, interval: number, iface = 0, cls = 3, sub = 1, proto = 2) => ({
    interface: iface,
    class: cls,
    subclass: sub,
    protocol: proto,
    address,
    attributes: 3,
    maxPacketRaw: 8,
    packetBytes: 8,
    bInterval: interval,
    intervalUs: interval * 1000,
    open: true,
    altSetting: 0,
    altSettings: [0],
    packetBytesMin: 8,
    packetBytesMax: 8,
    ssMaxBurst: null,
    ssBytesPerInterval: null,
  });
  const base: UsbDeviceDetails = {
    vendorId: dev.vendorId,
    productId: dev.productId,
    usbVersion: dev.isHub ? "3.0" : "2.0",
    maxPowerMa: 100,
    selfPowered: false,
    superspeedCapable: false,
    superspeedPlusCapable: false,
    pollIntervalUs: null,
    maxPacket0: 64,
    endpoints: [],
  };
  if (dev.vendorId === 0x1234) return { ...base, pollIntervalUs: 1000, endpoints: [input(0x81, 1)] };
  if (dev.vendorId === 0x4321) {
    return { ...base, superspeedCapable: true, pollIntervalUs: 1000, endpoints: [input(0x81, 1, 0, 3, 1, 1), input(0x82, 1, 1, 3, 0, 0), { ...input(0x03, 10, 1, 3, 0, 0), address: 0x03, open: false, altSetting: null }] };
  }
  if (dev.vendorId === 0x1235) return { ...base, maxPowerMa: 500, usbVersion: "2.0", endpoints: [{ ...input(0x01, 1, 1, 1, 2, 0), attributes: 5, packetBytes: 288, maxPacketRaw: 288, intervalUs: 1000 }] };
  return base;
}

// ---------------------------------------------------------------------------------------------
// IPC mock
// ---------------------------------------------------------------------------------------------

const ETHERNET_SETTINGS: EthernetSettings = {
  adapters: [
    {
      name: "Realtek Gaming 2.5GbE Family Controller",
      guid: "{11111111-2222-3333-4444-555555555555}",
      settings: [
        { keyword: "*FlowControl", label: "Flow Control", value: "Rx & Tx Enabled", isDefault: true },
        { keyword: "*InterruptModeration", label: "Interrupt Moderation", value: "Disabled", isDefault: false },
        { keyword: "*JumboPacket", label: "Jumbo Frame", value: "Disabled", isDefault: true },
        { keyword: "EEE", label: "Energy-Efficient Ethernet", value: "Disabled", isDefault: false },
        { keyword: "*SpeedDuplex", label: "Speed & Duplex", value: "Auto Negotiation", isDefault: true },
      ],
    },
    { name: "Intel(R) I211 Gigabit Network Connection", guid: "{66666666-7777-8888-9999-000000000000}", settings: [] },
  ],
};

/** What turning a Security tile's protection off (or back on) would do; the plan is the same for every switch. */
function securityPlan(changes: { id: string; action: "apply" | "revert" }[]): TweakPlan {
  const c = changes[0];
  const tile = c?.id.replace(/^security\./, "") ?? "";
  const title = GUIDE_TITLES.find(([id]) => id === tile)?.[1] ?? tile;
  const off = c?.action === "apply";
  return {
    planId: "plan-security",
    items: [
      {
        id: c?.id ?? "security",
        title,
        action: c?.action ?? "apply",
        ops: [{ targetLabel: "HKLM\\SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\Enabled", from: off ? "1" : "0", to: off ? "0" : "1" }],
        tradeoff: off ? { text: "Some games run a few percent faster, and the PC is easier to attack." } : null,
        restart: "reboot",
        revertSource: null,
        skipReason: null,
      },
    ],
    restart: { explorer: false, signOut: false, reboot: true },
    expiresAt: BASE_TIME + 600,
    restorePointAvailable: false,
  };
}

function securityRun(): TweakRunResult {
  return {
    items: [{ id: "security.vbs", action: "apply", ok: true, skipped: false, message: null, note: null }],
    restart: { explorer: false, signOut: false, reboot: true },
    restorePoint: null,
    backupFile: null,
    explorerRestarted: false,
    explorerRestartError: null,
    displayConfirm: null,
  };
}

// ---- Tweaks page: plans, runs and the preset flow ----

type TweakChangeArg = { id: string; action: "apply" | "revert" };
/** Plans handed out for the Tweaks page and the presets, by plan id (the Security plan is not kept: it has its own run). */
const PLANS = new Map<string, TweakPlan>();
const PRESET_PLAN_IDS = new Set<string>();
let planSeq = 0;

function tweakPlan(changes: TweakChangeArg[]): TweakPlan {
  if (changes.length === 1 && changes[0].id.startsWith("security.")) return securityPlan(changes);
  const items = changes.map((c) => {
    const t = TWEAKS.tweaks.find((x) => x.id === c.id);
    const skipReason = !t
      ? "Not available on this PC."
      : c.action === "apply" && t.status === "applied"
        ? "Already applied."
        : c.action === "revert" && !t.changedByApp && !t.defaultDiffers
          ? "Nothing to revert."
          : null;
    return {
      id: c.id,
      title: t?.title ?? c.id,
      action: c.action,
      ops:
        skipReason || !t
          ? []
          : t.ops
              .filter((o) => o.present)
              .map((o) => ({ targetLabel: o.targetLabel, from: o.current, to: c.action === "apply" ? o.applied : (o.savedOriginal ?? o.windowsDefault) })),
      tradeoff: c.action === "apply" ? (t?.tradeoff ?? null) : null,
      restart: t?.restart ?? "none",
      revertSource: c.action === "revert" ? (t?.changedByApp ? ("savedOriginal" as const) : ("windowsDefault" as const)) : null,
      skipReason,
    };
  });
  const run = items.filter((i) => i.skipReason === null);
  const plan: TweakPlan = {
    planId: `plan-${++planSeq}`,
    items,
    restart: {
      explorer: run.some((i) => i.restart === "explorer"),
      signOut: run.some((i) => i.restart === "signOut"),
      reboot: run.some((i) => i.restart === "reboot"),
    },
    expiresAt: BASE_TIME + 600,
    restorePointAvailable: ELEVATED && run.length > 0,
  };
  PLANS.set(plan.planId, plan);
  return plan;
}

/** Runs a kept plan: the fixture changes (so the reloaded list agrees with the results) and every result is a fresh object. */
function runTweakPlan(planId: string, restorePoint: boolean): TweakRunResult {
  const plan = PLANS.get(planId);
  if (!plan) return securityRun();
  const items = plan.items.map((i) => {
    if (i.skipReason !== null) return { id: i.id, action: i.action, ok: true, skipped: true, message: i.skipReason, note: null };
    // One tweak always fails, to show a failed row.
    if (i.id === "tweak.t31") return { id: i.id, action: i.action, ok: false, skipped: false, message: "The registry key is locked by another program.", note: null };
    const t = TWEAKS.tweaks.find((x) => x.id === i.id);
    if (t) {
      const apply = i.action === "apply";
      t.status = apply ? "applied" : "notApplied";
      t.changedByApp = apply;
      t.setOutside = false;
      t.defaultDiffers = false;
      t.ops = t.ops.map((o) => ({
        ...o,
        current: apply ? o.applied : (o.savedOriginal ?? o.windowsDefault),
        matches: apply,
        savedOriginal: apply ? o.current : null,
      }));
    }
    return { id: i.id, action: i.action, ok: true, skipped: false, message: null, note: i.restart === "signOut" ? "Some apps show the change only after you sign out." : null };
  });
  const ran = items.some((i) => !i.skipped);
  return {
    items,
    restart: plan.restart,
    restorePoint: restorePoint && ran ? { ok: true, message: "Restore point created." } : null,
    backupFile: ran ? "C:\\Users\\Alex\\AppData\\Local\\Optimizer\\backups\\tweaks-20260314-103000.reg" : null,
    explorerRestarted: false,
    explorerRestartError: null,
    displayConfirm: null,
  };
}

/** What a preset would change now: tweaks already applied, not applicable or unknown are skipped; none left = no plan. */
function presetPlan(profileId: string): PresetPlan {
  const ids = SETUP_OVERVIEW.profiles.find((p) => p.id === profileId)?.tweakIds ?? [];
  const todo: string[] = [];
  const skipped: string[] = [];
  for (const id of ids) {
    const t = TWEAKS.tweaks.find((x) => x.id === id);
    (t && t.status !== "applied" && t.status !== "notApplicable" ? todo : skipped).push(id);
  }
  if (todo.length === 0) return { profileId, plan: null, skipped };
  const plan = tweakPlan(todo.map((id) => ({ id, action: "apply" as const })));
  PRESET_PLAN_IDS.add(plan.planId);
  return { profileId, plan, skipped };
}

// ---- Events the mocked backend emits (the app's `listen` handlers are recorded here) ----

const LISTENERS = new Map<number, { event: string; handler: number }>();

function emitEvent(event: string, payload: unknown) {
  for (const l of LISTENERS.values()) if (l.event === event) callbacks.get(l.handler)?.({ event, id: 0, payload });
}

/** A preset run is slow on purpose, so a shot can catch its progress; `fast=<n>` shortens it for the shot of the result. */
function applyTweakPlanMock(args: Record<string, unknown> | undefined): unknown {
  const planId = String(args?.planId);
  const result = runTweakPlan(planId, args?.restorePoint === true);
  if (!PRESET_PLAN_IDS.has(planId)) return result;
  const plan = PLANS.get(planId);
  return new Promise((resolve) => {
    realSetTimeout(() => {
      if (plan) emitEvent("tweak-progress", { stage: "item", planId, index: 1, total: plan.items.length, id: plan.items[1]?.id ?? plan.items[0].id });
    }, 60);
    realSetTimeout(() => resolve(result), 4000 / FAST);
  });
}

type Handler = (args: Record<string, unknown> | undefined) => unknown;

const LEGAL_TEXT = buildLegalText();
let loadCalls = 0;
let networkCalls = 0;
let cpuLiveCalls = 0;
let memoryLiveCalls = 0;
let gpuLiveCalls = 0;
let diskLiveCalls = 0;
const PROCESSES = buildProcesses();

const HANDLERS: Record<string, Handler> = {
  ping: () => PING,
  store_health: () => STORE_HEALTH,
  get_settings: () => SETTINGS,
  system_load: () => buildLoad(loadCalls++),
  list_processes: () => PROCESSES,
  system_specs: () => SPECS,
  cpu_topology: () => TOPOLOGY,
  security_guide: () => SECURITY_GUIDE,
  security_status: () => SECURITY_STATUS,
  list_drives: () => DRIVES,
  // A copy, so React sees a new list after a run changed the fixture.
  list_tweaks: () => ({ ...TWEAKS, tweaks: TWEAKS.tweaks.map((t) => ({ ...t, ops: t.ops.map((o) => ({ ...o })) })) }),
  recent_cleanups: () => CLEANUPS,
  recent_startup_changes: () => STARTUP_CHANGES,
  tweak_history: () => TWEAK_HISTORY,
  interrupt_history: () => INTERRUPT_HISTORY,
  dram_timings: () => (ELEVATED ? DRAMTIMINGS : DRAMTIMINGS_NOT_ELEVATED),
  disk_health: () => buildDiskDetails(),
  disk_info: () => buildDiskInfos(),
  cpu_details: () => buildCpuDetails(cpuDetailsCalls++ < BUSY_FIRST ? "busy" : SENSOR_STATUS),
  memory_details: () => buildMemoryDetails(memoryDetailsCalls++ < BUSY_FIRST ? "busy" : SENSOR_STATUS),
  gpu_details: () => buildGpuDetails(),
  cpu_live: () => buildCpuLive(cpuLiveCalls++),
  memory_live: () => buildMemoryLive(memoryLiveCalls++),
  gpu_live: () => buildGpuLive(gpuLiveCalls++),
  disk_live: () => buildDiskLive(diskLiveCalls++),
  defrag_status: () => DEFRAG_IDLE,
  network_status: () => buildNetwork(networkCalls++),
  list_cleanup_categories: () => CLEANUP_CATEGORIES,
  cleanup_status: () => cleanupStatus(),
  analyze_cleanup: (a) => analyzeCleanup((a?.categoryIds as string[] | undefined) ?? []),
  run_cleanup: () => {
    cleanupPolls = 0;
    cleanupStopped = false;
    return null;
  },
  cancel_cleanup: () => {
    cleanupStopped = true;
    return null;
  },
  start_scan: (a) => {
    const id = ++scanSeq;
    SCAN_DRIVE.set(id, String(a?.driveId ?? "C:"));
    return id;
  },
  scan_status: (a) => scanStatus(Number(a?.scanId)),
  cancel_scan: () => null,
  scan_children: (a) => buildChildren(Number(a?.scanId), Number(a?.nodeId ?? 0)),
  scan_summary: (a) => buildSummary(Number(a?.scanId)),
  reveal_in_explorer: () => null,
  recycle_scan_item: (a): RecycleOutcome => {
    const t = a?.target as { kind: string; id?: number; index?: number };
    if (t.kind === "node" && t.id !== undefined) SCAN_REMOVED_NODES.add(t.id);
    if (t.kind === "largeFile" && t.index !== undefined) SCAN_REMOVED_FILES.add(t.index);
    return { path: "C:\\Users\\Alex\\Videos", bytes: 27 * GB, recycled: true };
  },
  hardware_inventory: () => INVENTORY,
  legal_doc: () => LEGAL_TEXT,
  list_interrupt_devices: () => interruptInventory(),
  plan_interrupt_changes: (a) =>
    interruptPlan(((a?.changes as { id: string; field: InterruptField; value: number | null }[] | undefined) ?? []).map((c) => ({ ...c, undo: false }))),
  plan_undo_interrupts: () => interruptPlan(interruptUndoItems()),
  plan_undo_interrupt: (a) => interruptPlan(interruptUndoItems({ id: String(a?.id), field: a?.field as InterruptField })),
  apply_interrupt_plan: (a) => applyInterruptPlanMock(a),
  reveal_interrupt_backup: () => null,
  usb_device_details: (a) => usbDeviceDetails(String(a?.hubId), Number(a?.port)),
  ethernet_settings: () => ETHERNET_SETTINGS,
  plan_tweaks: (a) => tweakPlan((a?.changes as TweakChangeArg[] | undefined) ?? []),
  plan_revert_all_tweaks: () =>
    tweakPlan(TWEAKS.tweaks.filter((t) => t.changedByApp).map((t) => ({ id: t.id, action: "revert" as const }))),
  apply_tweak_plan: (a) => applyTweakPlanMock(a),
  restart_explorer: () => null,
  restart_pc: () => null,
  reveal_tweak_backup: () => null,
  keep_display_mode: () => true,
  revert_display_mode: () => true,
  usb_watch_active: () => true,
  list_services: (): ServicesList => ({ services: SERVICES, elevated: ELEVATED }),
  get_setup_overview: () => SETUP_OVERVIEW,
  open_setup_tool: () => null,
  run_activation_script: () => null,
  list_install_drives: () => (NO_INSTALL_DRIVES ? [] : installDrives.map((d) => ({ ...d }))),
  list_answer_file_locales: () => ANSWER_LOCALES,
  own_installer: (): OwnInstaller => ({ version: "1.4.2", size: 38 * 1024 * 1024 }),
  preview_answer_file: (a) => answerFilePreview(a?.options as AnswerFileOptions),
  write_answer_file: (a) => writeAnswerFileMock(a),
  remove_answer_file: (a) => {
    installDrives = installDrives.map((d) => (d.id === a?.driveId ? { ...d, answerFile: d.answerFile === "ours" ? "none" : d.answerFile, installer: false } : d));
    return null;
  },
  scan_startup: () => STARTUP_SCAN,
  usb_topology: () => USB_TOPOLOGY,
  control_service: (a) => SERVICES.find((s) => s.name === a?.name) ?? Promise.reject("not found"),
  set_service_start_type: (a) => SERVICES.find((s) => s.name === a?.name) ?? Promise.reject("not found"),
  // Copies, so React sees a new object after a change.
  mcp_status: () => ({ ...MCP_STATUS }),
  mcp_activity: () => (MCP ? MCP_ACTIVITY : []),
  mcp_set_enabled: (a) => {
    MCP_STATUS.enabled = a?.enabled === true;
    MCP_STATUS.running = MCP_STATUS.enabled;
    return { ...MCP_STATUS };
  },
  mcp_set_write_enabled: (a) => {
    MCP_STATUS.writeEnabled = a?.enabled === true;
    return { ...MCP_STATUS };
  },
  mcp_regenerate_token: () => ({ ...MCP_STATUS }),
  plan_preset: (a) => presetPlan(String(a?.profileId)),
  // Event plugin.
  "plugin:event|listen": (a) => {
    const id = ++eventId;
    LISTENERS.set(id, { event: String(a?.event), handler: Number(a?.handler) });
    return id;
  },
  "plugin:event|unlisten": (a) => {
    LISTENERS.delete(Number(a?.eventId));
    return null;
  },
};

let eventId = 1000;
let callbackId = 1;
const callbacks = new Map<number, (data: unknown) => void>();
let inflight = 0;
let lastActivity = performance.now();

/** Under fast=<n> the live polls fire every ~100 ms and would keep the page from ever looking settled: they are not tracked. */
const UNTRACKED = FAST > 1 ? new Set(["system_load", "network_status", "cpu_live", "memory_live", "gpu_live", "disk_live"]) : new Set<string>();

/** Every invoked command and how often (read by the harness's snapshot-poll audit). */
const MOCK_CALLS: Record<string, number> = {};

function mockInvoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> {
  MOCK_CALLS[cmd] = (MOCK_CALLS[cmd] ?? 0) + 1;
  const handler = HANDLERS[cmd];
  const tracked = !UNTRACKED.has(cmd);
  if (tracked) {
    inflight++;
    lastActivity = performance.now();
  }
  return new Promise((resolve, reject) => {
    realSetTimeout(() => {
      try {
        if (FAIL.has(cmd)) {
          reject("Simulated failure");
        } else if (!handler) {
          console.warn(`not mocked: ${cmd}`);
          reject(`not mocked: ${cmd}`);
        } else {
          Promise.resolve(handler(args)).then(resolve, reject);
        }
      } catch (e) {
        reject(e);
      } finally {
        if (tracked) {
          inflight--;
          lastActivity = performance.now();
        }
      }
    }, cmd.length % 21); // 0-20 ms, deterministic per command
  });
}

type TauriWindow = Window & {
  __mockCalls?: Record<string, number>;
  __TAURI_INTERNALS__?: unknown;
  __TAURI_EVENT_PLUGIN_INTERNALS__?: unknown;
};
const w = window as TauriWindow;
w.__mockCalls = MOCK_CALLS;
w.__TAURI_INTERNALS__ = {
  invoke: mockInvoke,
  transformCallback(cb: (data: unknown) => void) {
    const id = callbackId++;
    callbacks.set(id, cb);
    return id;
  },
  unregisterCallback(id: number) {
    callbacks.delete(id);
  },
  convertFileSrc: (p: string) => p,
  metadata: { currentWindow: { label: "main" }, currentWebview: { windowLabel: "main", label: "main" } },
};
w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };

// ---------------------------------------------------------------------------------------------
// Step driver and audit
// ---------------------------------------------------------------------------------------------

const sleep = (ms: number) => new Promise<void>((r) => realSetTimeout(r, ms));
const frame = () => new Promise<void>((r) => window.requestAnimationFrame(() => r()));

/** Settled = no mocked call in flight for 150 ms (gives up after 5 s so a busy poll can't hang the run). */
async function settle(): Promise<void> {
  const start = performance.now();
  for (;;) {
    if (inflight === 0 && performance.now() - lastActivity >= 150) return;
    if (performance.now() - start > 5000) return;
    await sleep(25);
  }
}

async function afterAction(): Promise<void> {
  await frame();
  await frame();
  await sleep(0);
  await settle();
}

function visible(el: Element): boolean {
  return el.getClientRects().length > 0 && getComputedStyle(el).visibility !== "hidden";
}

function need<T extends Element>(selector: string, what = selector): T {
  const el = document.querySelector<T>(selector);
  if (!el) throw new Error(`selector not found: ${what}`);
  return el;
}

function labelOf(id: string): string {
  return TABS.find((t) => t.id === id)?.label ?? id;
}

/** Opens a top-level tab: its own button, or its entry in the More menu when the bar is too narrow. */
async function navTab(id: string): Promise<void> {
  const direct = document.querySelector<HTMLElement>(`[data-page="${id}"]`);
  if (direct && visible(direct)) {
    direct.click();
    return;
  }
  const more = document.querySelector<HTMLElement>("[data-tabs-more]");
  if (!more) throw new Error(`nav:${id}: no [data-page="${id}"] tab and no [data-tabs-more] button found`);
  more.click();
  await afterAction();
  const label = labelOf(id);
  const item = Array.from(document.querySelectorAll<HTMLElement>('.ctx-menu [role="menuitemradio"]')).find(
    (e) => (e.textContent ?? "").trim() === label,
  );
  if (!item) throw new Error(`nav:${id}: no "${label}" entry in the tabs overflow menu`);
  item.click();
}

/** A top-level page id, a System sub-page id or a Storage sub-page id (opens the hub's tab first, then the sub-page). */
async function navTo(id: string): Promise<void> {
  const hub = SUB_TABS.some((s) => s.id === id) ? "system" : STORAGE_SUB_TABS.some((s) => s.id === id) ? "storage" : null;
  if (hub !== null) {
    await navTab(hub);
    await afterAction();
    const sub = document.querySelector<HTMLElement>(`[data-subpage="${id}"]`);
    if (!sub) throw new Error(`nav:${id}: no [data-subpage="${id}"] button found`);
    sub.click();
    return;
  }
  await navTab(id);
}

function centre(el: Element): { x: number; y: number } {
  const r = el.getBoundingClientRect();
  return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
}

function scrollParent(): HTMLElement {
  let el: HTMLElement | null = Array.from(document.querySelectorAll("table thead")).find(visible)?.parentElement ?? null;
  while (el) {
    const oy = getComputedStyle(el).overflowY;
    if ((oy === "auto" || oy === "scroll") && el.scrollHeight > el.clientHeight) return el;
    el = el.parentElement;
  }
  return need<HTMLElement>("main.content", "main.content (fallback scroller)");
}

async function runStep(step: string): Promise<void> {
  const i = step.indexOf(":");
  const kind = i < 0 ? step : step.slice(0, i);
  const rest = i < 0 ? "" : step.slice(i + 1);
  switch (kind) {
    case "nav":
      await navTo(rest);
      break;
    case "click":
      need<HTMLElement>(rest).click();
      break;
    case "context": {
      const el = need<HTMLElement>(rest);
      const { x, y } = centre(el);
      el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: x, clientY: y }));
      break;
    }
    case "scroll": {
      const j = rest.lastIndexOf(":");
      if (j < 0) throw new Error(`bad scroll step: ${step}`);
      const sel = rest.slice(0, j);
      const px = Number(rest.slice(j + 1));
      if (!Number.isFinite(px)) throw new Error(`bad scroll offset: ${step}`);
      (sel === "auto" ? scrollParent() : need<HTMLElement>(sel)).scrollTop = px;
      break;
    }
    case "show":
      need<HTMLElement>(rest).scrollIntoView({ block: "start" });
      break;
    case "type": {
      const j = rest.indexOf("|");
      if (j < 0) throw new Error(`bad type step (type:<css>|<text>): ${step}`);
      const el = need<HTMLInputElement>(rest.slice(0, j));
      // React tracks the value itself: go through the native setter so its change event fires.
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(el, rest.slice(j + 1));
      el.dispatchEvent(new Event("input", { bubbles: true }));
      break;
    }
    case "select": {
      const j = rest.indexOf("|");
      if (j < 0) throw new Error(`bad select step (select:<css>|<value>): ${step}`);
      const el = need<HTMLSelectElement>(rest.slice(0, j));
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(el, rest.slice(j + 1));
      el.dispatchEvent(new Event("change", { bubbles: true }));
      break;
    }
    case "css": {
      const style = document.createElement("style");
      style.textContent = rest;
      document.head.appendChild(style);
      break;
    }
    case "emit": {
      // The refresh-rate question: the backend asks the app to keep or put back a changed rate.
      if (rest !== "displayConfirm") throw new Error(`unknown emit: ${rest}`);
      emitEvent("tweak-progress", { stage: "displayConfirm", planId: "plan-display", confirm: { token: 1, seconds: 15, tweakId: "tweak.t02" } });
      break;
    }
    case "wait":
      await sleep(Number(rest) || 0);
      return;
    default:
      throw new Error(`unknown step: ${step}`);
  }
  await afterAction();
}

function shortPath(el: Element): string {
  const parts: string[] = [];
  let cur: Element | null = el;
  for (let n = 0; cur && n < 4 && cur !== document.documentElement; n++, cur = cur.parentElement) {
    let p = cur.tagName.toLowerCase();
    if (cur.id) p += `#${cur.id}`;
    else if (cur.classList.length) p += `.${Array.from(cur.classList).slice(0, 2).join(".")}`;
    parts.unshift(p);
  }
  return cur === document.documentElement ? `html > ${parts.join(" > ")}` : parts.join(" > ");
}

type Offender = { sel: string; scrollWidth: number; clientWidth: number };

function audit(): Offender[] {
  const out: Offender[] = [];
  const check = (el: Element, label?: string) => {
    if (el.scrollWidth > el.clientWidth + 1) out.push({ sel: label ?? shortPath(el), scrollWidth: el.scrollWidth, clientWidth: el.clientWidth });
  };
  check(document.documentElement, "html");
  check(document.body, "body");
  for (const el of Array.from(document.body.querySelectorAll("*"))) {
    const ox = getComputedStyle(el).overflowX;
    if (ox === "auto" || ox === "scroll") check(el);
  }
  return out;
}

/** The shell is exactly one window tall, so the document itself must never scroll (1 px tolerance). */
function docScroll(): boolean {
  const d = document.documentElement;
  return d.scrollHeight > d.clientHeight + 1 || d.scrollWidth > d.clientWidth + 1;
}

/** Fill-layout pages scroll inside themselves: the page area (main.content) must not get a scroll bar of its own. */
function contentScroll(): boolean {
  const c = document.querySelector('main.content[data-layout="fill"]');
  return !!c && c.scrollHeight > c.clientHeight + 1;
}

async function drive(): Promise<void> {
  const root = document.documentElement;
  root.dataset.shotsScheme = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  root.dataset.shotsWantScheme = SCHEME;
  try {
    while (!document.getElementById("root")?.hasChildNodes()) await sleep(20);
    await afterAction();
    for (const step of STEPS_RAW.split(";").map((s) => s.trim()).filter(Boolean)) await runStep(step);
    await frame();
    await frame();
    root.dataset.hscroll = JSON.stringify(audit());
    root.dataset.docscroll = docScroll() ? "1" : "0";
    root.dataset.contentScroll = contentScroll() ? "1" : "0";
    root.dataset.tabsMore = document.querySelector("[data-tabs-more]") ? "1" : "0";
  } catch (e) {
    root.dataset.shotsError = e instanceof Error ? e.message : String(e);
    root.dataset.hscroll = JSON.stringify(audit());
    root.dataset.docscroll = docScroll() ? "1" : "0";
    root.dataset.tabsMore = document.querySelector("[data-tabs-more]") ? "1" : "0";
  }
  root.dataset.shotsReady = "1";
}

// Start once the app's own module has run (it is the next script) and React has had a chance to mount.
window.addEventListener("load", () => void drive());
