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

export const HOME_LABEL = "Home";

export const GROUPS: { id: PageGroup; title: string }[] = [
  { id: "everyday", title: "Everyday" },
  { id: "system", title: "Your system" },
  { id: "advanced", title: "Advanced" },
  { id: "app", title: "App" },
];

// Order rule: most used / least technical first, most technical last; Settings always last. Home pins some tiles first (dashboardModel.homeLayout); the rest follow this order.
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
  if (p === "dashboard") return HOME_LABEL;
  return PAGES.find((m) => m.id === p)?.label ?? p;
}

export function pagesInGroup(g: PageGroup): PageMeta[] {
  return PAGES.filter((m) => m.group === g);
}
