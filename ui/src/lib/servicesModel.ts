import type { ServiceInfo, ServiceStartType, ServiceStatus, StartTypeChoice } from "../bindings.ts";
import { describeError } from "./errors.ts";

export type SortKey = "display" | "name" | "pid" | "status" | "startType" | "description";
export type StatusFilter = "all" | "running" | "stopped";
export type StatusTone = "running" | "pending" | "stopped";

const STATUS_LABELS: Record<ServiceStatus, string> = {
  stopped: "Stopped",
  startPending: "Starting",
  stopPending: "Stopping",
  running: "Running",
  continuePending: "Resuming",
  pausePending: "Pausing",
  paused: "Paused",
  unknown: "Unknown",
};

const START_TYPE_LABELS: Record<ServiceStartType, string> = {
  automatic: "Automatic",
  automaticDelayed: "Automatic (Delayed Start)",
  manual: "Manual",
  disabled: "Disabled",
  boot: "Boot",
  system: "System",
  unknown: "Unknown",
};

export const START_TYPE_CHOICES: { choice: StartTypeChoice; label: string }[] = [
  { choice: "automatic", label: START_TYPE_LABELS.automatic },
  { choice: "automaticDelayed", label: START_TYPE_LABELS.automaticDelayed },
  { choice: "manual", label: START_TYPE_LABELS.manual },
  { choice: "disabled", label: START_TYPE_LABELS.disabled },
];

export function statusLabel(status: ServiceStatus): string {
  return STATUS_LABELS[status];
}

export function startTypeLabel(type: ServiceStartType): string {
  return START_TYPE_LABELS[type];
}

/** Colour family of the status dot: running, in transition (or paused), or stopped / unknown. */
export function statusTone(status: ServiceStatus): StatusTone {
  if (status === "running") return "running";
  if (status === "stopped" || status === "unknown") return "stopped";
  return "pending";
}

export function runningCount(list: ServiceInfo[]): number {
  return list.filter((s) => s.status === "running").length;
}

/** "N of M running", plus "· showing K" while a filter is narrowing the list. */
export function summaryText(all: ServiceInfo[], shown: number, filtered: boolean): string {
  const base = `${runningCount(all)} of ${all.length} running`;
  return filtered ? `${base} · showing ${shown}` : base;
}

/** Case-insensitive text match on name, key name and description; the PID matches as decimal text. */
export function filterServices(list: ServiceInfo[], needle: string, statusFilter: StatusFilter): ServiceInfo[] {
  const text = needle.trim().toLowerCase();
  return list.filter((s) => {
    if (statusFilter === "running" && s.status !== "running") return false;
    if (statusFilter === "stopped" && s.status === "running") return false;
    if (text === "") return true;
    return (
      s.displayName.toLowerCase().includes(text) ||
      s.name.toLowerCase().includes(text) ||
      (s.description ?? "").toLowerCase().includes(text) ||
      (s.pid !== null && String(s.pid).includes(text))
    );
  });
}

const STATUS_RANK: Record<ServiceStatus, number> = {
  running: 0,
  startPending: 1,
  stopPending: 1,
  continuePending: 1,
  pausePending: 1,
  paused: 1,
  stopped: 2,
  unknown: 3,
};

const START_RANK: Record<ServiceStartType, number> = {
  automatic: 0,
  automaticDelayed: 1,
  manual: 2,
  disabled: 3,
  boot: 4,
  system: 5,
  unknown: 6,
};

function text(a: string, b: string): number {
  return a.localeCompare(b, undefined, { sensitivity: "base" });
}

/** A sorted copy. PIDs that are missing always sort last, whichever way the column is ordered. */
export function sortServices(list: ServiceInfo[], key: SortKey, desc: boolean): ServiceInfo[] {
  const sign = desc ? -1 : 1;
  const tie = (a: ServiceInfo, b: ServiceInfo) => text(a.displayName, b.displayName) || text(a.name, b.name);
  const primary = (a: ServiceInfo, b: ServiceInfo): number => {
    switch (key) {
      case "display":
        return sign * text(a.displayName, b.displayName);
      case "name":
        return sign * text(a.name, b.name);
      case "description":
        return sign * text(a.description ?? "", b.description ?? "");
      case "status":
        return sign * (STATUS_RANK[a.status] - STATUS_RANK[b.status]);
      case "startType":
        return sign * (START_RANK[a.startType] - START_RANK[b.startType]);
      case "pid": {
        if (a.pid === null && b.pid === null) return 0;
        if (a.pid === null) return 1;
        if (b.pid === null) return -1;
        return sign * (a.pid - b.pid);
      }
    }
  };
  return [...list].sort((a, b) => primary(a, b) || tie(a, b));
}

export type MenuState = {
  start: boolean;
  stop: boolean;
  restart: boolean;
  /** The four startup type choices may be picked. */
  startTypes: boolean;
  /** The startup type to show as checked, when it is one of the four. */
  current: StartTypeChoice | null;
  note: string | null;
};

const CHOICE_OF: Partial<Record<ServiceStartType, StartTypeChoice>> = {
  automatic: "automatic",
  automaticDelayed: "automaticDelayed",
  manual: "manual",
  disabled: "disabled",
};

/** What the right-click menu of one service may do right now. Everything is off without administrator rights, while busy, or when the backend refuses every action on the service (its sentence becomes the note). */
export function menuState(svc: ServiceInfo, elevated: boolean | null, busy: boolean): MenuState {
  const current = CHOICE_OF[svc.startType] ?? null;
  const blocked = svc.startTypeBlockedReason !== null;
  const refused = svc.actionsBlockedReason ?? null;
  const note =
    elevated !== true
      ? "Needs administrator"
      : refused !== null
        ? refused
        : blocked
          ? svc.managedBy
            ? `Managed by ${svc.managedBy}`
            : "Managed by a tweak"
          : null;
  if (elevated !== true || busy || refused !== null) {
    return { start: false, stop: false, restart: false, startTypes: false, current, note };
  }
  const running = svc.status === "running";
  return {
    start: svc.status === "stopped" && svc.startType !== "disabled",
    stop: (running || svc.status === "paused") && svc.canStop,
    restart: running && svc.canStop,
    startTypes: !blocked && svc.startType !== "boot" && svc.startType !== "system",
    current,
    note,
  };
}

/** The message of an `AppError` (without its kind); anything else is described as usual. */
export function errorMessage(e: unknown): string {
  if (typeof e === "object" && e !== null && "kind" in e && "message" in e && typeof e.message === "string") {
    return e.message;
  }
  return describeError(e);
}
