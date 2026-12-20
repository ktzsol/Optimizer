// Run with `node ui/src/lib/pages.check.ts` (Node strips the types).
import { DEFAULT_STORAGE_SUB, DEFAULT_SUB, STORAGE_SUB_TABS, SUB_TABS, TABS, fitTabs, isFillPage, pageLabel } from "./pages.ts";

function check(cond: boolean, msg: string) {
  if (!cond) throw new Error(msg);
}

const tabIds = TABS.map((t) => t.id).join(",");
check(new Set(TABS.map((t) => t.id)).size === TABS.length, "tab ids must be unique");
check(
  tabIds === "dashboard,system,storage,network,tweaks,security,setup,settings",
  `tabs must be in the exact order of use, got ${tabIds}`,
);
check(TABS[0].id === "dashboard" && TABS[TABS.length - 1].id === "settings", "Overview first, Settings last");

const subIds = SUB_TABS.map((s) => s.id).join(",");
check(new Set(SUB_TABS.map((s) => s.id)).size === SUB_TABS.length, "sub-page ids must be unique");
check(subIds === "processes,services,startup,drivers,usb,interrupts", `sub-pages must be in the exact order, got ${subIds}`);
check(SUB_TABS.some((s) => s.id === DEFAULT_SUB), "the default sub-page exists");

const storageSubIds = STORAGE_SUB_TABS.map((s) => s.id).join(",");
check(storageSubIds === "drives,cleanup", `Storage sub-pages must be exactly Drives, Cleanup in that order, got ${storageSubIds}`);
check(DEFAULT_STORAGE_SUB === "drives", "Drives is the default Storage sub-page");
check(!STORAGE_SUB_TABS.some((s) => SUB_TABS.some((t) => t.id === (s.id as string))), "no id is shared between the System and Storage sub-pages");

for (const t of [...TABS, ...SUB_TABS, ...STORAGE_SUB_TABS]) check(t.label.length > 0 && t.description.length > 0 && t.description.endsWith("."), `label and description for ${t.id}`);

check(pageLabel("dashboard") === "Overview", "dashboard label");
check(pageLabel("storage") === "Storage", "storage label");
check(pageLabel("system") === "System", "system without a sub-page is just the tab label");
check(pageLabel("system", "drivers") === "System: Drivers", "system with a sub-page");
check(pageLabel("system", "usb") === "System: USB", "system with the USB sub-page");
check(pageLabel("storage", "drivers") === "Storage", "a sub-page only counts inside the hub");
check(pageLabel("storage", "cleanup") === "Storage: Cleanup", "storage with the Cleanup sub-page");
check(pageLabel("storage", "drives") === "Storage: Drives", "storage with the Drives sub-page");

// isFillPage truth table: only System with Processes, Services, Startup, Drivers or Interrupts (USB scrolls as a whole).
for (const t of TABS) {
  for (const s of SUB_TABS) {
    const expected =
      t.id === "system" && (s.id === "processes" || s.id === "services" || s.id === "startup" || s.id === "drivers" || s.id === "interrupts");
    check(isFillPage(t.id, s.id) === expected, `isFillPage(${t.id}, ${s.id}) must be ${expected}`);
  }
}

// fitTabs: widths[i] is the full width of tab i.
const widths = [100, 80, 60, 90, 70];
const gap = 2;
const total = widths.reduce((a, b) => a + b, 0) + gap * (widths.length - 1); // 400 + 8 = 408
const more = 116;
function inequality(n: number, available: number): boolean {
  const used = widths.slice(0, n).reduce((a, b) => a + b, 0);
  return used + gap * n + more <= available;
}
check(fitTabs(widths, total, more, gap) === widths.length, "all tabs fit exactly at the boundary");
check(fitTabs(widths, total + 500, more, gap) === widths.length, "all tabs fit with room to spare");
const short = fitTabs(widths, total - 1, more, gap);
check(short < widths.length, "one pixel short must drop at least one tab");
check(short === 1 || inequality(short, total - 1), "result for 1px short satisfies the inequality");
check(!inequality(short + 1, total - 1) || short + 1 > widths.length, "result for 1px short is the largest such n");
check(fitTabs(widths, 0, more, gap) === 1, "never fewer than one tab");
check(fitTabs(widths, 10, more, gap) === 1, "tiny widths still show one tab");
// moreWidth can force n to drop by more than one: all fit minus 1px, but the More button needs 116px.
const dropped = fitTabs(widths, total - 1, more, gap);
check(dropped <= widths.length - 2, "moreWidth must be able to drop several tabs at once");
check(inequality(dropped, total - 1), "multi-drop result satisfies the inequality");
// Exact boundary for n = 3: 100 + 80 + 60 + 2 * 3 + 116 = 362.
check(fitTabs(widths, 362, more, gap) === 3, "boundary for three tabs");
check(fitTabs(widths, 361, more, gap) === 2, "one pixel under the three-tab boundary");
// Nine tabs whose widths and gaps sum to exactly the available room all fit: no More button.
const nine = [64, 70, 66, 62, 70, 58, 66, 52, 66];
const nineTotal = nine.reduce((a, b) => a + b, 0) + gap * (nine.length - 1);
check(fitTabs(nine, nineTotal, more, gap) === 9, "nine tabs that sum exactly to the available width return 9");
check(fitTabs(nine, nineTotal - 1, more, gap) < 9, "nine tabs one pixel short drop at least one");
let threw = false;
try {
  fitTabs([], 0, more, gap);
} catch {
  threw = true;
}
check(!threw, "empty widths must not throw");

console.log("pages.check: ok");
