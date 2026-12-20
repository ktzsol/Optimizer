export type Page =
  | "dashboard"
  | "setup"
  | "updates"
  | "cleanup"
  | "storage"
  | "startup"
  | "specs"
  | "network"
  | "processes"
  | "security"
  | "tweaks"
  | "services"
  | "usb"
  | "interrupts"
  | "settings";

export type PageGroup = "everyday" | "system" | "advanced" | "app";

export type PageMeta = { id: Exclude<Page, "dashboard">; label: string; description: string; group: PageGroup };

export const OVERVIEW_LABEL = "Overview";
export const OVERVIEW_DESCRIPTION = "Your PC at a glance.";

export type TabItem = { id: Page; label: string; description: string; group: PageGroup | "overview" };

export const GROUPS: { id: PageGroup; title: string }[] = [
  { id: "everyday", title: "Everyday" },
  { id: "system", title: "Your system" },
  { id: "advanced", title: "Advanced" },
  { id: "app", title: "App" },
];

// Order rule: most used / least technical first, most technical last; Settings always last. Overview pins some tiles first (dashboardModel.homeLayout); the rest follow this order.
export const PAGES: PageMeta[] = [
  { id: "setup", group: "everyday", label: "Setup", description: "Checklist for a fresh Windows install." },
  { id: "updates", group: "everyday", label: "Updates", description: "Check Windows Update and driver updates." },
  { id: "cleanup", group: "everyday", label: "Cleanup", description: "Free space by deleting temporary and cache files." },
  { id: "storage", group: "everyday", label: "Storage", description: "See what is using space on each drive." },
  { id: "startup", group: "everyday", label: "Startup", description: "Control what runs when Windows starts." },
  { id: "processes", group: "everyday", label: "Processes", description: "What is running now, with suspicious items flagged." },
  { id: "specs", group: "system", label: "System", description: "Detailed hardware and Windows information." },
  { id: "network", group: "system", label: "Network", description: "Adapters, link speed, addresses and live traffic." },
  { id: "security", group: "system", label: "Security", description: "Windows protections and whether they are on." },
  { id: "tweaks", group: "system", label: "Tweaks", description: "Apply a preset, or apply and undo single Windows tweaks." },
  { id: "services", group: "advanced", label: "Services", description: "Every Windows service: start, stop or change how it starts." },
  { id: "usb", group: "advanced", label: "USB", description: "USB controllers, devices and polling rates." },
  { id: "interrupts", group: "advanced", label: "Interrupts", description: "Device interrupt modes and CPU affinity." },
  { id: "settings", group: "app", label: "Settings", description: "App info, network hosts and legal documents." },
];

export function pageLabel(p: Page): string {
  if (p === "dashboard") return OVERVIEW_LABEL;
  return PAGES.find((m) => m.id === p)?.label ?? p;
}

export function pagesInGroup(g: PageGroup): PageMeta[] {
  return PAGES.filter((m) => m.group === g);
}

/** Overview first, then PAGES in their existing order. */
export const TABS: TabItem[] = [
  { id: "dashboard", label: OVERVIEW_LABEL, description: OVERVIEW_DESCRIPTION, group: "overview" },
  ...PAGES.map((m): TabItem => ({ id: m.id, label: m.label, description: m.description, group: m.group })),
];

/** Pages whose root fills the content height and scrolls inside itself. Empty for now. */
export const FILL_PAGES: ReadonlySet<Page> = new Set<Page>();

export function isFillPage(p: Page): boolean {
  return FILL_PAGES.has(p);
}

/**
 * How many leading tabs are shown in the bar. widths[i] is tab i's full width including the group separator drawn before it.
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
