import type { SetupToolGroup, TweakAction, TweakStatus } from "../bindings";

export type SetupStepAction =
  | { kind: "page"; page: "updates" | "interrupts" | "tweaks"; label: string }
  | { kind: "links"; group: SetupToolGroup }
  | { kind: "script"; toolId: string }
  | { kind: "restart" };

export interface SetupStep {
  id: string;
  title: string;
  detail: string;
  action: SetupStepAction;
  optional?: boolean;
}

export const SETUP_STEPS: SetupStep[] = [
  {
    id: "updates",
    title: "Install Windows updates and drivers",
    detail: "Check for pending Windows updates and review driver and vendor update links.",
    action: { kind: "page", page: "updates", label: "Open Updates" },
  },
  {
    id: "chipset",
    title: "Install chipset drivers",
    detail: "Get the latest chipset driver from your CPU maker. Use the one that matches your motherboard.",
    action: { kind: "links", group: "chipset" },
  },
  {
    id: "activate",
    title: "Activate Windows",
    detail:
      "Skip this if Windows is already activated. MAS opens a menu in a PowerShell window where you choose the activation method.",
    action: { kind: "script", toolId: "mas" },
    optional: true,
  },
  {
    id: "tools",
    title: "Get your tools",
    detail: "Official download pages for the tools you set up on every PC.",
    action: { kind: "links", group: "apps" },
  },
  {
    id: "tweaks",
    title: "Apply a tweak preset",
    detail:
      "Pick a preset on the Tweaks page: Normal suits most PCs, Advanced adds tweaks with bigger tradeoffs. Each preset lists the tweaks it changes before you apply it.",
    action: { kind: "page", page: "tweaks", label: "Choose a preset" },
  },
  {
    id: "interrupts",
    title: "Review device interrupt settings",
    detail: "Advanced. Changes need a reboot to take effect.",
    action: { kind: "page", page: "interrupts", label: "Open Interrupts" },
    optional: true,
  },
  {
    id: "reboot",
    title: "Restart",
    detail:
      "Restart File Explorer to show shell changes right away, or restart the PC once everything above is done so all changes take effect.",
    action: { kind: "restart" },
  },
];

/**
 * Selects (with Apply) every id that exists and can still be changed. Everything else
 * (missing, already applied, not applicable) is returned in `skipped`, in input order.
 */
export function presetSelection(
  tweaks: { id: string; status: string }[],
  ids: string[],
): { selection: Map<string, TweakAction>; skipped: string[] } {
  const byId = new Map(tweaks.map((t) => [t.id, t.status] as const));
  const selection = new Map<string, TweakAction>();
  const skipped: string[] = [];
  const seen = new Set<string>();
  for (const id of ids) {
    if (seen.has(id)) continue;
    seen.add(id);
    const status = byId.get(id) as TweakStatus | undefined;
    if (status === undefined || status === "applied" || status === "notApplicable") skipped.push(id);
    else selection.set(id, "apply");
  }
  return { selection, skipped };
}
