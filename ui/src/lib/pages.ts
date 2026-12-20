export type Page = "dashboard" | "system" | "storage" | "network" | "tweaks" | "security" | "setup" | "settings";

/** Pages of the System hub, shown behind a second tab strip. */
export type SubPage = "processes" | "services" | "startup" | "drivers" | "usb" | "interrupts";

/** Pages of the Storage tab, shown behind the same second tab strip. */
export type StorageSub = "drives" | "cleanup";

export type TabItem = { id: Page; label: string; description: string };
export type SubTabItem<T extends string = SubPage> = { id: T; label: string; description: string };

export const OVERVIEW_LABEL = "Overview";
export const OVERVIEW_DESCRIPTION = "Your PC at a glance.";

// Order rule: order of use, most used first; Settings always last.
export const TABS: TabItem[] = [
  { id: "dashboard", label: OVERVIEW_LABEL, description: OVERVIEW_DESCRIPTION },
  { id: "system", label: "System", description: "Processes, services, startup items, drivers, USB and interrupts." },
  { id: "storage", label: "Storage", description: "See what is using space on each drive and free it up." },
  { id: "network", label: "Network", description: "Adapters, link speed, addresses and live traffic." },
  { id: "tweaks", label: "Tweaks", description: "Apply a preset, or apply and undo single Windows tweaks." },
  { id: "security", label: "Security", description: "Windows protections and whether they are on." },
  { id: "setup", label: "Setup", description: "Checklist for a fresh Windows install." },
  { id: "settings", label: "Settings", description: "App info, network hosts and legal documents." },
];

export const SUB_TABS: SubTabItem[] = [
  { id: "processes", label: "Processes", description: "What is running now, with suspicious items flagged." },
  { id: "services", label: "Services", description: "Every Windows service: start, stop or change how it starts." },
  { id: "startup", label: "Startup", description: "Control what runs when Windows starts." },
  { id: "drivers", label: "Drivers", description: "Installed device drivers, with the ones that need attention flagged." },
  { id: "usb", label: "USB", description: "USB controllers, devices and polling rates." },
  { id: "interrupts", label: "Interrupts", description: "Device interrupt modes and CPU affinity." },
];

export const DEFAULT_SUB: SubPage = "processes";

export const STORAGE_SUB_TABS: SubTabItem<StorageSub>[] = [
  { id: "drives", label: "Drives", description: "See what is using space on each drive." },
  { id: "cleanup", label: "Cleanup", description: "Free space by deleting temporary and cache files." },
];

export const DEFAULT_STORAGE_SUB: StorageSub = "drives";

/** The label of the page on screen; inside the System hub and the Storage tab it names the sub-page too. */
export function pageLabel(p: Page, sub?: SubPage | StorageSub): string {
  const tab = TABS.find((t) => t.id === p)?.label ?? p;
  if (sub === undefined) return tab;
  if (p === "system") return `${tab}: ${SUB_TABS.find((s) => s.id === sub)?.label ?? sub}`;
  if (p === "storage") {
    const label = STORAGE_SUB_TABS.find((s) => s.id === sub)?.label;
    if (label !== undefined) return `${tab}: ${label}`;
  }
  return tab;
}

/** Sub-pages whose root fills the content height and scrolls inside itself; USB and Interrupts scroll as a whole. */
const FILL_SUBS: ReadonlySet<SubPage> = new Set<SubPage>(["processes", "services", "startup", "drivers"]);

/** Pages whose root fills the content height and scrolls inside itself. */
export function isFillPage(p: Page, sub: SubPage): boolean {
  return p === "system" && FILL_SUBS.has(sub);
}

/**
 * How many leading tabs are shown in the bar. widths[i] is tab i's full width.
 * All tabs fit when sum(widths) + gap * (widths.length - 1) <= available: return widths.length (no More button).
 * Otherwise return the largest n >= 1 with sum(widths[0..n)) + gap * n + moreWidth <= available; never less than 1.
 */
export function fitTabs(widths: number[], available: number, moreWidth: number, gap: number): number {
  const count = widths.length;
  if (count === 0) return 0;
  let total = 0;
  for (const w of widths) total += w;
  if (total + gap * (count - 1) <= available) return count;
  let best = 1;
  let used = 0;
  for (let i = 0; i < count; i++) {
    used += widths[i];
    if (used + gap * (i + 1) + moreWidth <= available) best = i + 1;
    else break;
  }
  return best;
}
