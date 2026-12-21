// Dev-only screenshot runner. From the worktree root:
//   node ui/shots/capture.mjs [--only <substring>] [--audit-only]
//
// Starts Vite for ui/ on its own port, drives headless Edge over CDP, loads /shots/index.html (the real UI
// with a mocked Tauri backend, see mock.ts), writes PNGs of exact size to ui/shots/out/ and audits every
// page for horizontal scroll bars (ui/shots/out/audit.json). Exit code 1 on any offender or error, and on a
// More button in the tab bar at 900 px or wider (MORE).
//
// --only <substring>   run only the SHOTS / AUDITS whose name contains the substring
// --audit-only         run only AUDITS (no PNGs written)
//
// Snapshot-poll audit: every job also reads window.__mockCalls (mock.ts counts each invoked command). A job fails with
// SNAPSHOTPOLL <command> <count> when cpu_details, gpu_details, memory_details or disk_info ran more than SNAPSHOT_LIMIT times
// (those four are requested on tab open, page re-open and Refresh only, never on a timer; a job may carry its own `snapshotLimit`),
// and with MEMLIVE <count> when an elevated:0 job called memory_live more than once (memory stops polling once it knows the sensors are unavailable),
// and with GPULIVE <count> when a gpu: "none" job (no graphics card in the snapshot) called gpu_live at all (no card, no poll).

import { spawn, spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

// ---------------------------------------------------------------------------------------------
// What to capture. Plain data: add pages or shots by adding lines. `fast: <n>` runs the page's timers of 1 s or more n times faster (see mock.ts).
//   steps: see mock.ts (nav:<pageId, System sub-page id or Storage sub-page id> | click:<css> | context:<css> | scroll:<css|auto>:<px> | show:<css> | type:<css>|<text> | select:<css>|<value> | wait:<ms> | emit:displayConfirm | css:<rule>)
// ---------------------------------------------------------------------------------------------

const SNAPSHOT_COMMANDS = ["cpu_details", "gpu_details", "memory_details", "disk_info"];
const SNAPSHOT_LIMIT = 3;

// Storage and Cleanup flows, shared by shots and audits. The scan mock reports "running" once, then "done" 500 ms later.
const SCAN = "click:.drive-card .button.primary";
const tick = (...ids) => ids.map((id) => `click:[data-cleanup="${id}"] input`).join(";");
const CLEANUP_ANALYZE = `nav:cleanup;${tick("browser", "thumbs")};click:.cleanup .actions .button.primary`;
const CLEANUP_RUN = `nav:cleanup;${tick("temp", "browser", "wu")};click:.cleanup .actions .button.primary;click:.cleanup .actions .button:not(.primary);click:.dialog .button.primary`;
const CLEANUP_DONE = `${CLEANUP_RUN};wait:2500`;

// Network and Security flows. Tile order of the mock: 1 secure_boot, 2 tpm, 3 vbs (off in Windows: its switch is disabled), 4 defender,
// 5 firewall, 6 smartscreen, 7 cpu_mitigations (switch), 8 uac (switch).
const tile = (n, rest = "") => `.sec-tiles > li:nth-child(${n}) ${rest}`.trim();
const NET = "nav:network;wait:1500";
const NET_VIRTUAL = `${NET};click:.net-virtual summary`;
const SEC_DIALOG = `nav:security;click:${tile(7, ".switch")};show:.dialog`;

// Tweaks flows. The mock's list has 40 tweaks over 8 categories; ids contain a dot, so rows are attribute selectors. Tweak 12 is
// applied by the app with a saved original on one of two settings (buttons "Show settings" and "Revert"); tweak 9 was set outside
// the app (its open details offer "Restore Windows default"); tweak 31 fails when applied; tweak 2 needs an Explorer restart.
const twId = (n) => `[id="tweak-tweak.t${String(n).padStart(2, "0")}"]`;
const twRow = (n) => `.tweak-row:has(${twId(n)})`;
const twShow = (n) => `${twRow(n)} .tweak-body .actions .button`;
const TW_LIST = 'nav:tweaks;click:.tweaks [aria-label="View"] button:nth-child(2)';
const TW_PICK = `${TW_LIST};click:${twId(0)};click:${twId(1)};click:${twId(2)};click:${twId(5)}`;
const TW_REVIEW = `${TW_PICK};click:.action-bar .button.primary;show:.dialog`;
const TW_RESULTS = `${TW_LIST};click:${twId(0)};click:${twId(1)};click:${twId(2)};click:${twId(31)};click:.action-bar .button.primary;click:.dialog .button.primary;show:.tw-results`;
const TW_OPEN = `${TW_LIST};click:${twShow(12)};click:${twShow(9)};show:${twRow(12)}`;
const preset = (id) => `[data-preset="${id}"]`;
const PRESET_CONFIRM = `nav:tweaks;click:${preset("gaming")} .button.primary;show:${preset("gaming")}`;
const PRESET_RUN = `${PRESET_CONFIRM};click:.dialog .button.primary;show:${preset("gaming")}`;

// Setup flows. The one step is a card with data-step (activate); the tool rows (install-USB panel) have data-tool.
// The mock offers one install USB stick that already holds our answer file and installer (E:) and one with another tool's file (F:);
// install=none lists no stick. Typing is the `type:<css>|<text>` step; the preview is debounced, hence the waits.
const stepCard = (id) => `[data-step="${id}"]`;
const SETUP_SCRIPT = `nav:setup;show:${stepCard("activate")}`;
const SETUP_CONFIRM = `${SETUP_SCRIPT};click:${stepCard("activate")} .actions .button:nth-child(2);show:.dialog`;
const IM_OPEN = "nav:setup;click:.install-media .actions .button;show:.install-media";
const IM_ACCOUNT = `${IM_OPEN};type:#install-account|Alex;wait:600`;
const IM_FILLED = `${IM_OPEN};type:#install-account|Alex;type:#install-computer|DESKTOP-ALEX;type:#install-password|secret;click:.install-media fieldset:nth-of-type(1) label:nth-child(4) input;click:#install-license;click:#install-optimizer;wait:600`;
const IM_PREVIEW = `${IM_FILLED};click:.install-media details summary;show:.install-xml`;
const IM_DRIVES = `${IM_FILLED};click:[data-drive="E:"] input;show:.install-drives`;
const IM_CONFIRM = `${IM_FILLED};click:[data-drive="F:"] input;click:.install-media .actions .button.primary;show:.dialog`;
const IM_WRITE_RUN = `${IM_FILLED};click:[data-drive="E:"] input;click:.install-media .actions .button.primary;click:.dialog .button.primary`;
const IM_WRITE = `${IM_WRITE_RUN};show:.install-progress`;

// USB and Interrupts flows. The mock's USB tree: the CPU controller (a keyboard, a failing device, an enumerating port, an empty Type-C port), the
// chipset controller (a mouse, an empty Type-C port, an internal Bluetooth radio, a hub with an audio interface and a flash drive) and an add-on
// controller whose root hub can't be opened. The first .usb-tile / .usb-device / .usb-controller-name belong to the CPU controller (its affinity is
// pinned to CPUs 0-7 by the app, so its affinity panel offers "Restore original"). Interrupts devices: ids contain a backslash, so rows are
// attribute-substring selectors; the GPU (DEV_2702) and the 2.5GbE adapter (DEV_8125) have editable settings.
const USB = "nav:usb";
const USB_INTERNAL = `${USB};click:.usb-page .page-actions input[type="checkbox"]`;
const USB_TREE = `${USB};click:.usb-page [aria-label="View"] button:nth-child(2)`;
const USB_CTRL = `${USB};click:.usb-controller-name`;
const USB_PORT = `${USB};click:.usb-tile`;
const USB_DEVICE = `${USB};click:.usb-device`;
const USB_ENDPOINTS = `${USB_DEVICE};click:.usb-popup .usb-linkbtn`;
const AFF_OPEN = `${USB_CTRL};click:.aff summary;show:.aff`;
const AFF_CONFIRM = `${AFF_OPEN};click:.aff-cpu[aria-label="CPU 8"];click:.aff .actions .button.primary;show:.aff .dialog`;
const AFF_RESULT = `${AFF_CONFIRM};click:.aff .dialog .button.primary;show:.aff .notice`;
const irqRow = (dev) => `[data-irq-row*="${dev}"]`;
const IRQ_GPU = irqRow("DEV_2702");
const IRQ_NIC = irqRow("DEV_8125");
const IRQ_OPEN = `nav:interrupts;click:${IRQ_GPU} .row-toggle`;
// Three staged edits: GPU MSI mode off, GPU message limit 4, 2.5GbE priority High.
const IRQ_SELECT = (n, v) => `select:.irq-editor label:nth-of-type(${n}) select|${v}`;
const IRQ_STAGED = `${IRQ_OPEN};${IRQ_SELECT(1, 0)};${IRQ_SELECT(2, "set")};type:.irq-editor input[aria-label="Message limit value"]|4;click:${IRQ_NIC} .row-toggle;select:.irq-editor label:nth-of-type(3) select|3`;
const IRQ_REVIEW = `${IRQ_STAGED};click:.irq-edit-bar .button.primary;show:.dialog`;
const IRQ_RESULTS = `${IRQ_REVIEW};click:.dialog .button.primary;show:.irq-results`;

export const SHOTS = [
  { name: "overview", steps: "nav:dashboard;wait:3500", width: 1400, height: 900, fast: 20 },
  { name: "overview", steps: "nav:dashboard;wait:3500", width: 900, height: 560, fast: 20 },
  { name: "overview", steps: "nav:dashboard;wait:3500", width: 900, height: 560, scheme: "dark", fast: 20 },
  { name: "overview-cpu-scrolled", steps: "nav:dashboard;wait:3500;scroll:auto:600", width: 900, height: 560, fast: 20 },
  { name: "overview-cpu-scrolled", steps: "nav:dashboard;wait:3500;scroll:auto:600", width: 900, height: 560, scheme: "dark", fast: 20 },
  { name: "overview-cpu-scrolled-standard-user", steps: "nav:dashboard;wait:3500;scroll:auto:600", width: 900, height: 560, elevated: 0, fast: 20 },
  { name: "overview-gpu", steps: 'nav:dashboard;wait:3500;click:[data-hw="gpu"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-gpu", steps: 'nav:dashboard;wait:3500;click:[data-hw="gpu"]', width: 900, height: 560, fast: 20 },
  { name: "overview-gpu-none", steps: 'nav:dashboard;wait:3500;click:[data-hw="gpu"];wait:400;show:[data-card="gpu-sensors"]', width: 900, height: 560, fast: 20, gpu: "none" },
  { name: "overview-memory", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-memory", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:0"];wait:1200', width: 1400, height: 900, fast: 20 },
  { name: "overview-disk", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:0"];wait:1200', width: 900, height: 560, fast: 20 },
  { name: "overview-net", steps: 'nav:dashboard;wait:3500;click:[data-hw="net:7"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-net", steps: 'nav:dashboard;wait:3500;click:[data-hw="net:7"]', width: 900, height: 560, fast: 20 },
  { name: "overview-memory-modules", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];show:.hw-table-wrap', width: 640, height: 720, fast: 20 },
  { name: "overview-memory-modules", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];show:.hw-table-wrap', width: 1100, height: 720, fast: 20 },
  { name: "overview-disk-nohealth", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:2"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk-failed", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:1"]', width: 1400, height: 900, fast: 20, fail: "disk_health,disk_info" },
  { name: "overview-disk-failed", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:1"]', width: 900, height: 560, fast: 20, fail: "disk_health,disk_info" },
  { name: "overview-cpu-sensors", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-cpu-sensors", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 900, height: 560, fast: 20 },
  { name: "overview-cpu-cores", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-cores"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-cpu-cores", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-cores"]', width: 900, height: 560, fast: 20 },
  { name: "overview-cpu-sensors-standard-user", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 900, height: 560, elevated: 0, fast: 20 },
  { name: "overview-cpu-sensors-nodriver", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 900, height: 560, sensors: "pawnIoMissing", fast: 20 },
  { name: "overview-gpu-sensors", steps: 'nav:dashboard;wait:3500;click:[data-hw="gpu"];wait:400;show:[data-card="gpu-sensors"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-gpu-sensors", steps: 'nav:dashboard;wait:3500;click:[data-hw="gpu"];wait:400;show:[data-card="gpu-sensors"]', width: 900, height: 560, fast: 20 },
  { name: "overview-memory-temps", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];wait:400;show:[data-card="memory-temps"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-memory-temps", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];wait:400;show:[data-card="memory-temps"]', width: 900, height: 560, fast: 20 },
  { name: "overview-memory-slots", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];show:[data-card="memory-slots"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-memory-slots", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];show:[data-card="memory-slots"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk-smart", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:0"];show:[data-card="disk-smart"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-disk-smart", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:0"];show:[data-card="disk-smart"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk-partial", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:1"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-disk-partial", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:1"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk-sata", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:2"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-disk-sata", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:2"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk-sata-smart", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:2"];show:[data-card="disk-smart"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-disk-sata-smart", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:2"];show:[data-card="disk-smart"]', width: 900, height: 560, fast: 20 },
  { name: "overview-disk-standard-user", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:1"]', width: 900, height: 560, elevated: 0, fast: 20 },
  { name: "overview-board", steps: 'nav:dashboard;wait:3500;click:[data-hw="board"]', width: 1400, height: 900, fast: 20 },
  { name: "overview-board", steps: 'nav:dashboard;wait:3500;click:[data-hw="board"]', width: 900, height: 560, fast: 20 },
  { name: "overview-standard-user", steps: "nav:dashboard;wait:3500", width: 900, height: 560, elevated: 0, fast: 20 },
  { name: "overview-memory-standard-user", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"]', width: 900, height: 560, elevated: 0, fast: 20 },
  // Live figures that never arrive: the snapshot's figures stay and the status keeps the snapshot's "Read at" time (busy / failed samples are held back, a rejected call counts as a held tick).
  { name: "overview-cpu-sensors-live-busy", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 1400, height: 900, fast: 20, live: "busy" },
  { name: "overview-cpu-sensors-live-failed", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 1400, height: 900, fast: 20, live: "failed" },
  { name: "overview-gpu-sensors-live-error", steps: 'nav:dashboard;wait:3500;click:[data-hw="gpu"];wait:1500;show:[data-card="gpu-sensors"]', width: 1400, height: 900, fast: 20, fail: "gpu_live" },
  { name: "overview-disk-live-error", steps: 'nav:dashboard;wait:3500;click:[data-hw="disk:0"];wait:2500', width: 1400, height: 900, fast: 20, fail: "disk_live" },
  // A busy CPU / memory snapshot is asked for again by itself (at most twice, 1500 ms after each busy reply).
  // The dev server runs React.StrictMode, which runs the CPU tab's mount effect twice: two explicit cpu_details requests (the first reply is
  // dropped as outdated). So the CPU jobs use busyFirst 2 to leave one busy reply that counts (one retry), and busy-stays makes 2 + 2 = 4 calls
  // (its own snapshotLimit); a production build makes 1 + 2. The memory tab opens by click, so one explicit request and busyFirst 1.
  { name: "overview-cpu-sensors-busy-retry", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 1400, height: 900, fast: 20, busyFirst: 2 },
  { name: "overview-cpu-sensors-busy-stays", steps: 'nav:dashboard;wait:3500;show:[data-card="cpu-sensors"]', width: 1400, height: 900, fast: 20, sensors: "busy", live: "ok", snapshotLimit: 4 },
  { name: "overview-memory-temps-busy-retry", steps: 'nav:dashboard;wait:3500;click:[data-hw="memory"];wait:400;show:[data-card="memory-temps"]', width: 1400, height: 900, fast: 20, busyFirst: 1 },
  { name: "overview-errors", steps: "nav:dashboard;wait:2600", width: 900, height: 560, fail: "system_specs,list_tweaks,recent_cleanups,recent_startup_changes,network_status" },
  { name: "storage", steps: "nav:storage", width: 1400, height: 900 },
  { name: "storage", steps: "nav:storage", width: 900, height: 560 },
  { name: "storage-drive-menu", steps: "nav:storage;context:[data-drive-menu]", width: 1400, height: 900 },
  { name: "storage-scanning", steps: `nav:storage;${SCAN}`, width: 900, height: 560 },
  { name: "storage-scan", steps: `nav:storage;${SCAN};wait:1500`, width: 1400, height: 900 },
  { name: "storage-scan", steps: `nav:storage;${SCAN};wait:1500`, width: 900, height: 560 },
  { name: "storage-scan-scrolled", steps: `nav:storage;${SCAN};wait:1500;scroll:main.content:99999`, width: 1400, height: 900 },
  { name: "storage-scan-scrolled", steps: `nav:storage;${SCAN};wait:1500;scroll:main.content:99999`, width: 900, height: 560 },
  { name: "storage-scan-panels", steps: `nav:storage;${SCAN};wait:1500;show:.panels`, width: 900, height: 560 },
  { name: "storage-row-menu", steps: `nav:storage;${SCAN};wait:1500;show:.sto-children;context:.sto-children tbody tr:nth-of-type(2)`, width: 900, height: 560 },
  { name: "storage-recycle-confirm", steps: `nav:storage;${SCAN};wait:1500;show:.sto-children;click:.sto-children tbody tr:nth-of-type(2) .row-actions button:nth-of-type(2);show:.dialog`, width: 900, height: 560 },
  { name: "cleanup", steps: "nav:cleanup", width: 1400, height: 900 },
  { name: "cleanup", steps: "nav:cleanup", width: 900, height: 560 },
  { name: "cleanup-analyzed", steps: CLEANUP_ANALYZE, width: 1400, height: 900 },
  { name: "cleanup-analyzed", steps: CLEANUP_ANALYZE, width: 900, height: 560 },
  { name: "cleanup-confirm", steps: `${CLEANUP_ANALYZE};click:.cleanup .actions .button:not(.primary);show:.dialog`, width: 1400, height: 900 },
  { name: "cleanup-confirm", steps: `${CLEANUP_ANALYZE};click:.cleanup .actions .button:not(.primary);show:.dialog`, width: 900, height: 560 },
  { name: "cleanup-running", steps: CLEANUP_RUN, width: 900, height: 560 },
  { name: "cleanup-done", steps: CLEANUP_DONE, width: 1400, height: 900 },
  { name: "cleanup-done", steps: CLEANUP_DONE, width: 900, height: 560 },
  { name: "cleanup-standard-user", steps: "nav:cleanup", width: 900, height: 560, elevated: 0 },
  { name: "services", steps: "nav:services", width: 1400, height: 900 },
  { name: "services", steps: "nav:services", width: 900, height: 560 },
  { name: "services-scrolled", steps: "nav:services;scroll:auto:900", width: 1400, height: 900 },
  { name: "services-scrolled", steps: "nav:services;scroll:auto:900", width: 900, height: 560 },
  { name: "services-scrolled", steps: "nav:services;scroll:auto:900", width: 900, height: 560, scheme: "dark" },
  { name: "services-menu", steps: "nav:services;context:.svc-row:nth-of-type(6)", width: 1400, height: 900 },
  { name: "services-filter", steps: "nav:services;click:.select-button", width: 900, height: 560 },
  { name: "services-standard-user", steps: "nav:services", width: 900, height: 560, elevated: 0 },
  { name: "services-blocked-menu", steps: 'nav:services;context:.svc-row[data-service="BDESVC"]', width: 1400, height: 900 },
  { name: "services-blocked-menu", steps: 'nav:services;context:.svc-row[data-service="BDESVC"]', width: 900, height: 560 },
  { name: "settings", steps: "nav:settings", width: 1400, height: 900 },
  { name: "settings", steps: "nav:settings", width: 900, height: 560 },
  { name: "settings-legal", steps: "nav:settings;click:[data-legal]", width: 1400, height: 900 },
  { name: "settings-legal", steps: "nav:settings;click:[data-legal]", width: 900, height: 560 },
  { name: "settings-mcp", steps: "nav:settings;show:.mcp-panel", width: 1400, height: 900 },
  { name: "settings-mcp", steps: "nav:settings;show:.mcp-panel", width: 900, height: 560 },
  { name: "settings-mcp", steps: "nav:settings;show:.mcp-panel", width: 900, height: 560, scheme: "dark" },
  { name: "settings-mcp-end", steps: "nav:settings;scroll:main.content:99999", width: 1400, height: 900 },
  { name: "settings-mcp-end", steps: "nav:settings;scroll:main.content:99999", width: 900, height: 560 },
  { name: "settings-mcp-off", steps: "nav:settings;show:.mcp-panel", width: 900, height: 560, mcp: "off" },
  { name: "settings-mcp-regenerate", steps: "nav:settings;show:.mcp-panel;click:[data-mcp-regenerate]", width: 900, height: 560 },
  { name: "network", steps: NET, width: 1400, height: 900, fast: 20 },
  { name: "network", steps: NET, width: 900, height: 560, fast: 20 },
  { name: "network-error", steps: "nav:network", width: 1400, height: 900, fail: "network_status" },
  { name: "network-error", steps: "nav:network", width: 900, height: 560, fail: "network_status" },
  { name: "network-virtual", steps: `${NET_VIRTUAL};show:.net-virtual`, width: 1400, height: 900, fast: 20 },
  { name: "network-virtual", steps: `${NET_VIRTUAL};show:.net-virtual`, width: 900, height: 560, fast: 20 },
  { name: "network-end", steps: `${NET_VIRTUAL};scroll:main.content:99999`, width: 1400, height: 900, fast: 20 },
  { name: "network-end", steps: `${NET_VIRTUAL};scroll:main.content:99999`, width: 900, height: 560, fast: 20 },
  { name: "network-end", steps: `${NET_VIRTUAL};scroll:main.content:99999`, width: 900, height: 560, scheme: "dark", fast: 20 },
  { name: "security", steps: "nav:security", width: 1400, height: 900 },
  { name: "security", steps: "nav:security", width: 900, height: 560 },
  { name: "security", steps: "nav:security", width: 900, height: 560, scheme: "dark" },
  { name: "security-standard-user", steps: "nav:security", width: 900, height: 560, elevated: 0 },
  { name: "security-errors", steps: "nav:security", width: 900, height: 560, fail: "security_guide,security_status,list_tweaks" },
  { name: "security-detail", steps: `nav:security;click:${tile(1, ".sec-tile-head")}`, width: 1400, height: 900 },
  { name: "security-detail", steps: `nav:security;click:${tile(1, ".sec-tile-head")}`, width: 900, height: 560 },
  { name: "security-detail-vbs", steps: `nav:security;click:${tile(3, ".sec-tile-head")}`, width: 900, height: 560, scheme: "dark" },
  { name: "security-dialog", steps: SEC_DIALOG, width: 1400, height: 900 },
  { name: "security-dialog", steps: SEC_DIALOG, width: 900, height: 560 },
  { name: "security-dialog", steps: SEC_DIALOG, width: 900, height: 560, scheme: "dark" },
  { name: "security-menu", steps: `nav:security;context:${tile(7, ".sec-tile")}`, width: 1400, height: 900 },
  { name: "security-menu", steps: `nav:security;context:${tile(7, ".sec-tile")}`, width: 900, height: 560 },
  { name: "security-menu-disabled", steps: `nav:security;context:${tile(3, ".sec-tile")}`, width: 900, height: 560 },
  // The tooltips show on hover only; the rule forces them open for the picture.
  { name: "security-tooltip", steps: "nav:security;css:.sec-tiles>li:nth-child(3) .sec-perf>.sec-tip{display:flex}", width: 1400, height: 900 },
  { name: "security-tooltip", steps: "nav:security;css:.sec-tiles>li:nth-child(3) .sec-perf>.sec-tip{display:flex}", width: 900, height: 560, scheme: "dark" },
  { name: "tweaks-presets", steps: "nav:tweaks", width: 1400, height: 900 },
  { name: "tweaks-presets", steps: "nav:tweaks", width: 900, height: 560 },
  { name: "tweaks-presets-details", steps: `nav:tweaks;click:${preset("gaming")} button[aria-controls]`, width: 1400, height: 900 },
  { name: "tweaks-presets-details", steps: `nav:tweaks;click:${preset("gaming")} button[aria-controls]`, width: 900, height: 560 },
  { name: "tweaks-preset-confirm", steps: PRESET_CONFIRM, width: 1400, height: 900 },
  { name: "tweaks-preset-confirm", steps: PRESET_CONFIRM, width: 900, height: 560 },
  { name: "tweaks-preset-menu", steps: `nav:tweaks;context:${preset("gaming")}`, width: 1400, height: 900 },
  { name: "tweaks-preset-menu", steps: `nav:tweaks;context:${preset("gaming")}`, width: 900, height: 560 },
  // The run takes 4 s in the mock (shortened by fast=<n>): the progress shot is taken inside it, the result shot after it.
  { name: "tweaks-preset-progress", steps: PRESET_RUN, width: 1400, height: 900 },
  { name: "tweaks-preset-progress", steps: PRESET_RUN, width: 900, height: 560 },
  { name: "tweaks-preset-result", steps: `${PRESET_RUN};wait:700;show:${preset("gaming")}`, width: 1400, height: 900, fast: 20 },
  { name: "tweaks-preset-result", steps: `${PRESET_RUN};wait:700;show:${preset("gaming")}`, width: 900, height: 560, fast: 20 },
  { name: "tweaks-preset-nothing", steps: `nav:tweaks;click:${preset("minimal")} .button.primary;show:${preset("minimal")}`, width: 900, height: 560 },
  { name: "tweaks-presets-error", steps: "nav:tweaks", width: 900, height: 560, fail: "get_setup_overview" },
  { name: "tweaks-presets-standard-user", steps: "nav:tweaks", width: 900, height: 560, elevated: 0 },
  { name: "tweaks-presets", steps: "nav:tweaks", width: 900, height: 560, scheme: "dark" },
  { name: "tweaks-list", steps: TW_LIST, width: 1400, height: 900 },
  { name: "tweaks-list", steps: TW_LIST, width: 900, height: 560 },
  { name: "tweaks-list", steps: TW_LIST, width: 900, height: 560, scheme: "dark" },
  { name: "tweaks-list-scrolled", steps: `${TW_PICK};scroll:main.content:900`, width: 1400, height: 900 },
  { name: "tweaks-list-scrolled", steps: `${TW_PICK};scroll:main.content:900`, width: 900, height: 560 },
  { name: "tweaks-list-scrolled", steps: `${TW_PICK};scroll:main.content:900`, width: 900, height: 560, scheme: "dark" },
  { name: "tweaks-list-settings", steps: TW_OPEN, width: 1400, height: 900 },
  { name: "tweaks-list-settings", steps: TW_OPEN, width: 900, height: 560 },
  { name: "tweaks-list-settings", steps: TW_OPEN, width: 640, height: 720 },
  { name: "tweaks-list-settings", steps: TW_OPEN, width: 900, height: 560, scheme: "dark" },
  { name: "tweaks-row-menu", steps: `${TW_LIST};click:${twShow(12)};show:${twRow(12)};context:${twRow(12)}`, width: 1400, height: 900 },
  { name: "tweaks-row-menu", steps: `${TW_LIST};click:${twShow(12)};show:${twRow(12)};context:${twRow(12)}`, width: 900, height: 560 },
  { name: "tweaks-row-menu-closed", steps: `${TW_LIST};show:${twRow(9)};context:${twRow(9)}`, width: 900, height: 560 },
  { name: "tweaks-review", steps: TW_REVIEW, width: 1400, height: 900 },
  { name: "tweaks-review", steps: TW_REVIEW, width: 900, height: 560 },
  { name: "tweaks-review", steps: TW_REVIEW, width: 900, height: 560, scheme: "dark" },
  { name: "tweaks-results", steps: TW_RESULTS, width: 1400, height: 900 },
  { name: "tweaks-results", steps: TW_RESULTS, width: 900, height: 560 },
  { name: "tweaks-history", steps: `${TW_LIST};click:.tw-history button;scroll:main.content:99999`, width: 1400, height: 900 },
  { name: "tweaks-history", steps: `${TW_LIST};click:.tw-history button;scroll:main.content:99999`, width: 900, height: 560 },
  { name: "tweaks-list-standard-user", steps: TW_LIST, width: 900, height: 560, elevated: 0 },
  { name: "tweaks-list-error", steps: TW_LIST, width: 1400, height: 900, fail: "list_tweaks" },
  { name: "tweaks-list-error", steps: TW_LIST, width: 900, height: 560, fail: "list_tweaks" },
  { name: "tweaks-restart-confirm", steps: 'nav:tweaks;click:.page-actions .button:nth-child(2);show:.dialog', width: 900, height: 560 },
  // The keep-or-revert question appears over whatever page is open; no fast=, so the countdown does not run out.
  { name: "tweaks-display-confirm", steps: "nav:tweaks;emit:displayConfirm", width: 1400, height: 900 },
  { name: "tweaks-display-confirm", steps: "nav:tweaks;emit:displayConfirm", width: 900, height: 560 },
  { name: "tweaks-display-confirm", steps: "nav:tweaks;emit:displayConfirm", width: 900, height: 560, scheme: "dark" },
  { name: "tabs", steps: "", width: 900, height: 560 },
  { name: "tabs", steps: "", width: 900, height: 560, scheme: "dark" },
  { name: "tabs-standard-user", steps: "", width: 900, height: 560, elevated: 0 },
  { name: "tabs", steps: "", width: 1400, height: 900, scheme: "dark" },
  { name: "hub-processes", steps: "nav:processes", width: 1400, height: 900 },
  { name: "hub-processes", steps: "nav:processes", width: 900, height: 560 },
  { name: "hub-processes", steps: "nav:processes", width: 900, height: 560, scheme: "dark" },
  { name: "hub-processes-scrolled", steps: "nav:processes;scroll:auto:600", width: 900, height: 560 },
  { name: "hub-processes-open", steps: "nav:processes;click:.proc-row .row-toggle", width: 900, height: 560 },
  { name: "hub-startup", steps: "nav:startup", width: 1400, height: 900 },
  { name: "hub-startup", steps: "nav:startup", width: 900, height: 560 },
  { name: "hub-startup", steps: "nav:startup", width: 900, height: 560, scheme: "dark" },
  { name: "hub-startup-scrolled", steps: "nav:startup;scroll:auto:600", width: 900, height: 560 },
  { name: "hub-startup-menu", steps: "nav:startup;context:[data-startup-row]", width: 1400, height: 900 },
  { name: "hub-startup-selected", steps: 'nav:startup;click:input[aria-label="Select UpdaterHelper"];click:input[aria-label="Select Battle.net"]', width: 900, height: 560 },
  { name: "hub-startup-journal", steps: "nav:startup;click:.su-changes button", width: 900, height: 560 },
  { name: "hub-startup-standard-user", steps: "nav:startup", width: 900, height: 560, elevated: 0 },
  { name: "hub-usb", steps: USB, width: 1400, height: 900 },
  { name: "hub-usb", steps: USB, width: 900, height: 560 },
  { name: "hub-usb", steps: USB, width: 640, height: 720 },
  { name: "hub-usb", steps: USB, width: 900, height: 560, scheme: "dark" },
  { name: "hub-usb-tree", steps: USB_TREE, width: 1400, height: 900 },
  { name: "hub-usb-tree", steps: USB_TREE, width: 900, height: 560 },
  { name: "hub-usb-tree", steps: USB_TREE, width: 640, height: 720 },
  { name: "hub-usb-internal", steps: USB_INTERNAL, width: 1400, height: 900 },
  { name: "hub-usb-internal", steps: USB_INTERNAL, width: 900, height: 560 },
  { name: "hub-usb-internal", steps: USB_INTERNAL, width: 640, height: 720 },
  { name: "hub-usb-popup-controller", steps: USB_CTRL, width: 1400, height: 900 },
  { name: "hub-usb-popup-controller", steps: USB_CTRL, width: 900, height: 560 },
  { name: "hub-usb-popup-controller", steps: USB_CTRL, width: 900, height: 560, scheme: "dark" },
  { name: "hub-usb-popup-port", steps: USB_PORT, width: 1400, height: 900 },
  { name: "hub-usb-popup-port", steps: USB_PORT, width: 900, height: 560 },
  { name: "hub-usb-popup-device", steps: USB_DEVICE, width: 1400, height: 900 },
  { name: "hub-usb-popup-device", steps: USB_DEVICE, width: 900, height: 560 },
  { name: "hub-usb-popup-device", steps: USB_DEVICE, width: 900, height: 560, scheme: "dark" },
  { name: "hub-usb-popup-endpoints", steps: USB_ENDPOINTS, width: 900, height: 560 },
  { name: "hub-usb-menu", steps: `${USB};context:.usb-tile`, width: 1400, height: 900 },
  { name: "hub-usb-menu", steps: `${USB};context:.usb-tile`, width: 900, height: 560 },
  { name: "hub-usb-menu-device", steps: `${USB};context:.usb-device`, width: 900, height: 560 },
  { name: "hub-usb-menu-tree", steps: `${USB_TREE};context:.usb-trow`, width: 900, height: 560 },
  { name: "hub-usb-error", steps: USB, width: 1400, height: 900, fail: "usb_topology" },
  { name: "hub-usb-error", steps: USB, width: 900, height: 560, fail: "usb_topology" },
  { name: "hub-usb-affinity", steps: AFF_OPEN, width: 1400, height: 900 },
  { name: "hub-usb-affinity", steps: AFF_OPEN, width: 900, height: 560 },
  { name: "hub-usb-affinity", steps: AFF_OPEN, width: 900, height: 560, scheme: "dark" },
  { name: "hub-usb-affinity-confirm", steps: AFF_CONFIRM, width: 1400, height: 900 },
  { name: "hub-usb-affinity-confirm", steps: AFF_CONFIRM, width: 900, height: 560 },
  { name: "hub-usb-affinity-confirm", steps: AFF_CONFIRM, width: 900, height: 560, scheme: "dark" },
  { name: "hub-usb-affinity-result", steps: AFF_RESULT, width: 900, height: 560 },
  { name: "hub-usb-affinity-error", steps: AFF_OPEN, width: 1400, height: 900, fail: "cpu_topology" },
  { name: "hub-usb-affinity-error", steps: AFF_OPEN, width: 900, height: 560, fail: "cpu_topology" },
  { name: "hub-usb-affinity-standard-user", steps: AFF_OPEN, width: 900, height: 560, elevated: 0 },
  { name: "hub-interrupts", steps: "nav:interrupts", width: 1400, height: 900 },
  { name: "hub-interrupts", steps: "nav:interrupts", width: 900, height: 560 },
  { name: "hub-interrupts", steps: "nav:interrupts", width: 900, height: 560, scheme: "dark" },
  { name: "hub-interrupts-scrolled", steps: "nav:interrupts;scroll:auto:500", width: 1400, height: 900 },
  { name: "hub-interrupts-scrolled", steps: "nav:interrupts;scroll:auto:500", width: 900, height: 560 },
  { name: "hub-interrupts-open", steps: IRQ_OPEN, width: 1400, height: 900 },
  { name: "hub-interrupts-open", steps: IRQ_OPEN, width: 900, height: 560 },
  { name: "hub-interrupts-staged", steps: IRQ_STAGED, width: 1400, height: 900 },
  { name: "hub-interrupts-staged", steps: IRQ_STAGED, width: 900, height: 560 },
  { name: "hub-interrupts-review", steps: IRQ_REVIEW, width: 1400, height: 900 },
  { name: "hub-interrupts-review", steps: IRQ_REVIEW, width: 900, height: 560 },
  { name: "hub-interrupts-review", steps: IRQ_REVIEW, width: 900, height: 560, scheme: "dark" },
  { name: "hub-interrupts-review-undo", steps: `${IRQ_STAGED};click:.irq-edit-bar .button:not(.primary);show:.dialog`, width: 900, height: 560 },
  { name: "hub-interrupts-results", steps: IRQ_RESULTS, width: 1400, height: 900 },
  { name: "hub-interrupts-results", steps: IRQ_RESULTS, width: 900, height: 560 },
  { name: "hub-interrupts-history", steps: "nav:interrupts;click:.irq-changes .button", width: 1400, height: 900 },
  { name: "hub-interrupts-history", steps: "nav:interrupts;click:.irq-changes .button", width: 900, height: 560 },
  { name: "hub-interrupts-menu", steps: `nav:interrupts;context:${IRQ_GPU}`, width: 1400, height: 900 },
  { name: "hub-interrupts-menu", steps: `nav:interrupts;context:${IRQ_GPU}`, width: 900, height: 560 },
  { name: "hub-interrupts-menu-open", steps: `${IRQ_OPEN};context:${IRQ_GPU}`, width: 900, height: 560 },
  { name: "hub-interrupts-standard-user", steps: IRQ_OPEN, width: 1400, height: 900, elevated: 0 },
  { name: "hub-interrupts-standard-user", steps: IRQ_OPEN, width: 900, height: 560, elevated: 0 },
  { name: "hub-interrupts-error", steps: "nav:interrupts", width: 900, height: 560, fail: "list_interrupt_devices" },
  { name: "drivers", steps: "nav:drivers", width: 1400, height: 900 },
  { name: "drivers", steps: "nav:drivers", width: 900, height: 560 },
  { name: "drivers", steps: "nav:drivers", width: 900, height: 560, scheme: "dark" },
  { name: "drivers-scrolled", steps: "nav:drivers;scroll:auto:600", width: 900, height: 560 },
  { name: "drivers-open", steps: "nav:drivers;click:.drv-row .row-toggle", width: 1400, height: 900 },
  { name: "setup", steps: "nav:setup", width: 1400, height: 900 },
  { name: "setup", steps: "nav:setup", width: 900, height: 560 },
  { name: "setup", steps: "nav:setup", width: 900, height: 560, scheme: "dark" },
  { name: "setup-script", steps: SETUP_SCRIPT, width: 1400, height: 900 },
  { name: "setup-script", steps: SETUP_SCRIPT, width: 900, height: 560 },
  { name: "setup-script-confirm", steps: SETUP_CONFIRM, width: 1400, height: 900 },
  { name: "setup-script-confirm", steps: SETUP_CONFIRM, width: 900, height: 560 },
  { name: "setup-script-confirm", steps: SETUP_CONFIRM, width: 900, height: 560, scheme: "dark" },
  { name: "setup-script-menu", steps: `${SETUP_SCRIPT};context:${stepCard("activate")} .actions`, width: 1400, height: 900 },
  { name: "setup-script-menu", steps: `${SETUP_SCRIPT};context:${stepCard("activate")} .actions`, width: 900, height: 560 },
  { name: "setup-script-error", steps: `${SETUP_SCRIPT};click:${stepCard("activate")} .actions .button:nth-child(1)`, width: 900, height: 560, fail: "open_setup_tool" },
  { name: "setup-error", steps: "nav:setup", width: 1400, height: 900, fail: "get_setup_overview" },
  { name: "setup-error", steps: "nav:setup", width: 900, height: 560, fail: "get_setup_overview" },
  { name: "setup-standard-user", steps: "nav:setup", width: 1400, height: 900, elevated: 0 },
  { name: "setup-standard-user", steps: "nav:setup", width: 900, height: 560, elevated: 0 },
  { name: "install-media", steps: "nav:setup;show:.install-media", width: 1400, height: 900 },
  { name: "install-media", steps: "nav:setup;show:.install-media", width: 900, height: 560 },
  { name: "install-form", steps: IM_OPEN, width: 1400, height: 900 },
  { name: "install-form", steps: IM_OPEN, width: 900, height: 560 },
  { name: "install-form", steps: IM_OPEN, width: 900, height: 560, scheme: "dark" },
  { name: "install-form-account", steps: `${IM_ACCOUNT};show:#install-account`, width: 1400, height: 900 },
  { name: "install-form-filled", steps: `${IM_FILLED};show:.install-media fieldset:nth-of-type(1)`, width: 1400, height: 900 },
  { name: "install-form-filled", steps: `${IM_FILLED};show:.install-media fieldset:nth-of-type(1)`, width: 900, height: 560 },
  { name: "install-form-filled-end", steps: `${IM_FILLED};show:#install-optimizer`, width: 900, height: 560 },
  { name: "install-preview", steps: IM_PREVIEW, width: 1400, height: 900 },
  { name: "install-preview", steps: IM_PREVIEW, width: 900, height: 560 },
  { name: "install-preview", steps: IM_PREVIEW, width: 640, height: 720 },
  { name: "install-drives", steps: IM_DRIVES, width: 1400, height: 900 },
  { name: "install-drives", steps: IM_DRIVES, width: 900, height: 560 },
  { name: "install-drives", steps: IM_DRIVES, width: 640, height: 720 },
  { name: "install-drives", steps: IM_DRIVES, width: 900, height: 560, scheme: "dark" },
  { name: "install-drive-menu", steps: `${IM_DRIVES};context:[data-drive="E:"]`, width: 1400, height: 900 },
  { name: "install-drive-menu", steps: `${IM_DRIVES};context:[data-drive="E:"]`, width: 900, height: 560 },
  { name: "install-nodrives", steps: `${IM_OPEN};show:.install-drives,.install-media .setup-tools`, width: 900, height: 560, install: "none" },
  { name: "install-nodrives-menu", steps: `${IM_OPEN};context:.install-media [data-tool="rufus"]`, width: 900, height: 560, install: "none" },
  { name: "install-tool-error", steps: `${IM_OPEN};click:.install-media [data-tool="rufus"] .button;show:.install-media [data-tool="rufus"]`, width: 1400, height: 900, install: "none", fail: "open_setup_tool" },
  { name: "install-tool-error", steps: `${IM_OPEN};click:.install-media [data-tool="rufus"] .button;show:.install-media [data-tool="rufus"]`, width: 900, height: 560, install: "none", fail: "open_setup_tool" },
  { name: "install-confirm", steps: IM_CONFIRM, width: 1400, height: 900 },
  { name: "install-confirm", steps: IM_CONFIRM, width: 900, height: 560 },
  { name: "install-confirm", steps: IM_CONFIRM, width: 900, height: 560, scheme: "dark" },
  // The write takes 30 s in the mock (shortened by fast=<n>, and not tracked as in flight): the progress shot is taken inside it, the result shot after a wait.
  { name: "install-writing", steps: IM_WRITE, width: 1400, height: 900 },
  { name: "install-writing", steps: IM_WRITE, width: 900, height: 560 },
  { name: "install-written", steps: `${IM_WRITE_RUN};wait:2000;show:.install-media .notice.success`, width: 1400, height: 900, fast: 20 },
  { name: "install-written", steps: `${IM_WRITE_RUN};wait:2000;show:.install-media .notice.success`, width: 900, height: 560, fast: 20 },
  { name: "install-removed", steps: `${IM_DRIVES};click:[data-drive="E:"] .button;show:.install-media .notice.success`, width: 900, height: 560 },
  { name: "install-error-drives", steps: IM_OPEN, width: 1400, height: 900, fail: "list_install_drives" },
  { name: "install-error-drives", steps: IM_OPEN, width: 900, height: 560, fail: "list_install_drives" },
  { name: "install-error-write", steps: `${IM_CONFIRM};click:.dialog .button.primary;show:.install-media .notice.error`, width: 1400, height: 900, fail: "write_answer_file" },
  { name: "install-error-write", steps: `${IM_CONFIRM};click:.dialog .button.primary;show:.install-media .notice.error`, width: 900, height: 560, fail: "write_answer_file" },
  { name: "install-error-preview", steps: `${IM_OPEN};type:#install-account|Alex;wait:600;show:#install-account`, width: 1400, height: 900, fail: "preview_answer_file" },
  { name: "install-error-preview", steps: `${IM_OPEN};type:#install-account|Alex;wait:600;show:#install-account`, width: 900, height: 560, fail: "preview_answer_file" },
];

export const AUDITS = [
  ...["cpu", "gpu", "memory", "disk:0", "disk:1", "disk:2", "net:12", "board"].map((tab) => ({
    page: "dashboard",
    // One name per tab: the first drive keeps the plain "disk" name, further drives get their index.
    name: `audit-overview-${tab.startsWith("disk:") && tab !== "disk:0" ? tab.replace(":", "-") : tab.split(":")[0]}`,
    steps: `nav:dashboard;wait:1500;click:[data-hw="${tab}"]`,
    fast: 20,
    widths: [1400, 1100, 900, 640],
    height: 720,
  })),
  { page: "processes", widths: [1400, 1100, 900, 640], height: 720 },
  { page: "services", widths: [1400, 1100, 900, 640], height: 720 },
  { page: "startup", widths: [1400, 1100, 900, 640], height: 720 },
  { page: "settings", widths: [1400, 1100, 900, 640], height: 720 },
  { page: "drivers", widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-storage", steps: "nav:storage", widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-storage-scan", steps: `nav:storage;${SCAN};wait:1500`, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-network", steps: NET, fast: 20, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-network-virtual", steps: NET_VIRTUAL, fast: 20, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-security", steps: "nav:security", widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-security-detail", steps: `nav:security;click:${tile(1, ".sec-tile-head")}`, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-security-dialog", steps: SEC_DIALOG, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-tweaks-presets", steps: "nav:tweaks", widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-tweaks-list", steps: TW_LIST, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-tweaks-settings", steps: TW_OPEN, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-tweaks-review", steps: TW_REVIEW, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-setup", steps: "nav:setup", widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-setup-dialog", steps: SETUP_CONFIRM, widths: [1400, 1100, 900, 640], height: 720 },
  // Everything expanded: the form filled in, the preview open, the drive list with a stick selected.
  { name: "audit-install-media", steps: `${IM_PREVIEW};click:[data-drive="E:"] input;wait:200`, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-usb", steps: USB, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-usb-internal", steps: USB_INTERNAL, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-usb-tree", steps: USB_TREE, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-usb-popup", steps: USB_DEVICE, widths: [1400, 1100, 900, 640], height: 720 },
  // The affinity panel lives in the controller popup (not in Interrupts): its widest state is the open panel with its review dialog.
  { name: "audit-usb-affinity", steps: AFF_CONFIRM, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-interrupts", steps: "nav:interrupts", widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-interrupts-open", steps: IRQ_STAGED, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-interrupts-review", steps: IRQ_REVIEW, widths: [1400, 1100, 900, 640], height: 720 },
  { name: "audit-cleanup", steps: "nav:cleanup", widths: [1400, 1100, 900, 640], height: 720 },
  {
    name: "audit-cleanup-analyzed",
    steps: `nav:cleanup;${tick("temp", "browser", "thumbs", "wu")};click:.cleanup .actions .button.primary`,
    widths: [1400, 1100, 900, 640],
    height: 720,
  },
];

// ---------------------------------------------------------------------------------------------

const PORT = 14311;
const EDGE = "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const here = path.dirname(fileURLToPath(import.meta.url));
const uiDir = path.resolve(here, "..");
const outDir = path.join(here, "out");
const origin = `http://127.0.0.1:${PORT}`;

const args = process.argv.slice(2);
const onlyIdx = args.indexOf("--only");
const only = onlyIdx >= 0 ? (args[onlyIdx + 1] ?? "") : "";
const auditOnly = args.includes("--audit-only");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function killTree(child) {
  if (!child || child.exitCode !== null || child.pid === undefined) return;
  if (process.platform === "win32") spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], { stdio: "ignore" });
  else child.kill("SIGKILL");
}

function portOpen(port) {
  return new Promise((resolve) => {
    const s = net.connect({ port, host: "127.0.0.1" });
    s.once("connect", () => (s.destroy(), resolve(true)));
    s.once("error", () => resolve(false));
  });
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

async function waitFor(fn, what, ms) {
  const end = Date.now() + ms;
  for (;;) {
    try {
      const v = await fn();
      if (v) return v;
    } catch {
      // keep trying
    }
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}

// --- Vite ----------------------------------------------------------------------------------

let vite = null;
let viteLog = "";

async function startVite() {
  if (await portOpen(PORT)) {
    throw new Error(`port ${PORT} is already in use; stop whatever is listening there and run again`);
  }
  let viteBin;
  try {
    const req = createRequire(path.join(uiDir, "package.json"));
    viteBin = path.join(path.dirname(req.resolve("vite/package.json")), "bin", "vite.js");
  } catch {
    throw new Error("vite is not installed (looked up from ui/); run npm install at the repo root");
  }
  vite = spawn(process.execPath, [viteBin, "--port", String(PORT), "--strictPort", "--host", "127.0.0.1"], {
    cwd: uiDir,
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  vite.stdout.on("data", (d) => (viteLog += d));
  vite.stderr.on("data", (d) => (viteLog += d));
  let exited = false;
  vite.once("exit", () => (exited = true));
  await waitFor(
    async () => {
      if (exited) throw new Error(`vite exited early:\n${viteLog.slice(-1500)}`);
      const r = await fetch(`${origin}/shots/index.html`);
      return r.ok;
    },
    "Vite to answer",
    60000,
  ).catch((e) => {
    if (exited) throw new Error(`vite exited early:\n${viteLog.slice(-1500)}`);
    throw e;
  });
}

// --- Edge + CDP ----------------------------------------------------------------------------

let edge = null;
let profileDir = null;
let debugPort = 0;

async function startEdge() {
  if (!existsSync(EDGE)) throw new Error(`Microsoft Edge not found at ${EDGE}`);
  debugPort = await freePort();
  profileDir = mkdtempSync(path.join(os.tmpdir(), "optimizer-shots-"));
  edge = spawn(
    EDGE,
    [
      "--headless=new",
      `--remote-debugging-port=${debugPort}`,
      "--remote-debugging-address=127.0.0.1",
      `--user-data-dir=${profileDir}`,
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-extensions",
      "--disable-background-networking",
      "--disable-sync",
      "--disable-features=msEdgeSidebarV2,Translate",
      "about:blank",
    ],
    { stdio: "ignore", windowsHide: true },
  );
  edge.once("error", () => {});
  await waitFor(async () => (await fetch(`http://127.0.0.1:${debugPort}/json/version`)).ok, "Edge's debugging port", 30000);
}

class Cdp {
  constructor(url) {
    this.ws = new WebSocket(url);
    this.nextId = 1;
    this.pending = new Map();
    this.listeners = [];
    this.ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id !== undefined) {
        const p = this.pending.get(msg.id);
        if (!p) return;
        this.pending.delete(msg.id);
        if (msg.error) p.reject(new Error(`${p.method}: ${msg.error.message}`));
        else p.resolve(msg.result);
      } else {
        for (const l of this.listeners) l(msg);
      }
    });
  }
  open() {
    return new Promise((resolve, reject) => {
      this.ws.addEventListener("open", () => resolve(), { once: true });
      this.ws.addEventListener("error", () => reject(new Error("CDP websocket error")), { once: true });
    });
  }
  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, method });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  on(fn) {
    this.listeners.push(fn);
  }
  close() {
    try {
      this.ws.close();
    } catch {
      // already closed
    }
  }
}

function pngSize(buf) {
  if (buf.length < 24 || buf.readUInt32BE(0) !== 0x89504e47) throw new Error("not a PNG");
  return { width: buf.readUInt32BE(16), height: buf.readUInt32BE(20) };
}

const unmocked = new Set();

/** Loads one harness URL at one size, waits for the driver, returns audit data and (optionally) a PNG. */
async function runJob({ steps, width, height, scheme = "light", elevated = 1, mcp = "on", fail = "", fast = 1, gpu = "", sensors = "", live = "", busyFirst = 0, install = "" }, wantPng) {
  const target = await (await fetch(`http://127.0.0.1:${debugPort}/json/new?about:blank`, { method: "PUT" })).json();
  const cdp = new Cdp(target.webSocketDebuggerUrl);
  const notes = [];
  try {
    await cdp.open();
    cdp.on((m) => {
      if (m.method === "Runtime.consoleAPICalled" && m.params.type === "warning") {
        const text = (m.params.args ?? []).map((a) => a.value ?? "").join(" ");
        const hit = /not mocked: (\S+)/.exec(text);
        if (hit) unmocked.add(hit[1]);
      }
      if (m.method === "Runtime.exceptionThrown") {
        notes.push(m.params.exceptionDetails?.exception?.description ?? m.params.exceptionDetails?.text ?? "page exception");
      }
    });
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    const url = `${origin}/shots/index.html?${new URLSearchParams({ steps, scheme, elevated: String(elevated), mcp, fail, fast: String(fast), gpu, sensors, live, busyFirst: String(busyFirst), install })}`;
    await cdp.send("Page.navigate", { url });
    const evalStr = async (expr) => (await cdp.send("Runtime.evaluate", { expression: expr, returnByValue: true })).result.value;
    await waitFor(async () => (await evalStr("document.documentElement.dataset.shotsReady")) === "1", "the page driver (data-shots-ready)", 30000);
    const data = JSON.parse(
      await evalStr(
        "JSON.stringify({h: document.documentElement.dataset.hscroll ?? '[]', d: document.documentElement.dataset.docscroll === '1', c: document.documentElement.dataset.contentScroll === '1', m: document.documentElement.dataset.tabsMore === '1', e: document.documentElement.dataset.shotsError ?? null, s: document.documentElement.dataset.shotsScheme ?? null})",
      ),
    );
    let error = data.e;
    if (!error && scheme === "dark" && data.s !== "dark") error = "prefers-color-scheme: dark did not apply";
    const calls = JSON.parse((await evalStr("JSON.stringify(window.__mockCalls ?? {})")) ?? "{}");
    const out = { hscroll: JSON.parse(data.h), docScroll: data.d, contentScroll: data.c, tabsMore: data.m, error, notes, calls };
    if (wantPng) {
      const shot = await cdp.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
      out.png = Buffer.from(shot.data, "base64");
    }
    return out;
  } finally {
    cdp.close();
    await fetch(`http://127.0.0.1:${debugPort}/json/close/${target.id}`).catch(() => {});
  }
}

// --- Main ----------------------------------------------------------------------------------

function entries() {
  const list = [];
  if (!auditOnly) {
    for (const s of SHOTS) {
      const name = s.name + (s.scheme === "dark" ? "-dark" : "");
      list.push({ label: `${name} ${s.width}x${s.height}`, name, job: s, png: true });
    }
  }
  for (const a of AUDITS) {
    for (const width of a.widths) {
      const name = a.name ?? `audit-${a.page}`;
      list.push({ label: `${name} ${width}x${a.height}`, name, job: { steps: a.steps ?? `nav:${a.page}`, width, height: a.height, fast: a.fast ?? 1 }, png: false });
    }
  }
  return only ? list.filter((e) => e.label.includes(only)) : list;
}

async function main() {
  mkdirSync(outDir, { recursive: true });
  const todo = entries();
  if (todo.length === 0) throw new Error(`nothing matches --only "${only}"`);
  await startVite();
  await startEdge();

  // Warm-up: the first load makes Vite pre-bundle dependencies and reload once; get that out of the way.
  for (let i = 0; i < 2; i++) {
    await runJob({ steps: "", width: 800, height: 600 }, false).catch(() => {});
    await sleep(500);
  }

  const results = [];
  for (const e of todo) {
    const { width, height } = e.job;
    const rec = { name: e.name, width, height, hscroll: [], docScroll: false, contentScroll: false, tabsMore: false, error: null, poll: null };
    let status = "ok";
    try {
      const r = await runJob(e.job, e.png);
      rec.hscroll = r.hscroll;
      rec.docScroll = r.docScroll;
      rec.tabsMore = r.tabsMore;
      rec.contentScroll = r.contentScroll;
      rec.error = r.error;
      const limit = e.job.snapshotLimit ?? SNAPSHOT_LIMIT;
      const over = SNAPSHOT_COMMANDS.find((c) => (r.calls[c] ?? 0) > limit);
      if (over) rec.poll = `SNAPSHOTPOLL ${over} ${r.calls[over]}`;
      else if (e.job.elevated === 0 && (r.calls.memory_live ?? 0) > 1) rec.poll = `MEMLIVE ${r.calls.memory_live}`;
      else if (e.job.gpu === "none" && (r.calls.gpu_live ?? 0) > 0) rec.poll = `GPULIVE ${r.calls.gpu_live}`;
      if (e.png && !r.error) {
        const size = pngSize(r.png);
        if (size.width !== width || size.height !== height) {
          rec.error = `PNG is ${size.width}x${size.height}, expected ${width}x${height}`;
        } else {
          const dark = e.job.scheme === "dark" ? "-dark" : "";
          writeFileSync(path.join(outDir, `${e.job.name}-${width}x${height}${dark}.png`), r.png);
        }
      }
      if (rec.error) status = "ERROR";
      else if (rec.hscroll.length > 0) status = "HSCROLL";
      else if (height >= 560 && rec.contentScroll) status = "FILLSCROLL";
      else if (rec.docScroll) status = "DOCSCROLL";
      else if (width >= 900 && rec.tabsMore) status = "MORE";
      else if (rec.poll) status = rec.poll.split(" ")[0];
      if (r.notes.length > 0 && status !== "ERROR") process.stdout.write(`  page exceptions: ${r.notes.slice(0, 2).join(" | ")}\n`);
    } catch (err) {
      rec.error = err instanceof Error ? err.message : String(err);
      status = "ERROR";
    }
    results.push(rec);
    const extra = rec.error ? `  ${rec.error}` : rec.hscroll.length ? `  ${rec.hscroll.map((o) => `${o.sel} ${o.scrollWidth}>${o.clientWidth}`).join("; ")}` : status === "FILLSCROLL" ? "  the page area (main.content) scrolls on a fill-layout page" : rec.docScroll ? "  the document scrolls (it must never: the shell is one window tall)" : status === "MORE" ? "  the tab bar shows its More button (all eight tabs must fit from 900 px up)" : rec.poll ? `  ${rec.poll}` : "";
    process.stdout.write(`${status.padEnd(7)} ${e.label}${extra}\n`);
  }

  writeFileSync(path.join(outDir, "audit.json"), JSON.stringify(results, null, 2) + "\n");
  if (unmocked.size > 0) process.stdout.write(`unmocked commands seen: ${[...unmocked].join(", ")}\n`);
  const bad = results.filter((r) => r.error || r.hscroll.length > 0 || (r.height >= 560 && r.contentScroll) || r.docScroll || (r.width >= 900 && r.tabsMore) || r.poll).length;
  process.stdout.write(`${results.length - bad} of ${results.length} clean; audit written to ${path.relative(process.cwd(), path.join(outDir, "audit.json"))}\n`);
  return bad > 0 ? 1 : 0;
}

/** Edge's launcher process exits at once and the real browser keeps running detached, so find it by its profile dir. */
function killEdge() {
  killTree(edge);
  if (!profileDir) return;
  if (process.platform === "win32") {
    const script = `Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" | Where-Object { $_.CommandLine -like '*${path.basename(profileDir)}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`;
    spawnSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", script], { stdio: "ignore", windowsHide: true });
  }
}

function cleanup() {
  killEdge();
  killTree(vite);
  if (profileDir) {
    // Edge needs a moment to release its files after being killed.
    for (let i = 0; i < 10; i++) {
      try {
        rmSync(profileDir, { recursive: true, force: true });
        break;
      } catch {
        spawnSync(process.execPath, ["-e", "setTimeout(()=>{},500)"]);
      }
    }
  }
}

process.on("SIGINT", () => {
  cleanup();
  process.exit(130);
});
process.on("SIGTERM", () => {
  cleanup();
  process.exit(143);
});

let code = 1;
try {
  code = await main();
} catch (err) {
  process.stderr.write(`capture failed: ${err instanceof Error ? err.message : err}\n`);
} finally {
  cleanup();
}
process.exit(code);
