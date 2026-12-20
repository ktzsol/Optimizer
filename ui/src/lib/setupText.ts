import type { TweakAction, TweakStatus } from "../bindings";

export type SetupStepAction = { kind: "script"; toolId: string };

export interface SetupStep {
  id: string;
  title: string;
  detail: string;
  action: SetupStepAction;
  optional?: boolean;
}

export const SETUP_STEPS: SetupStep[] = [
  {
    id: "activate",
    title: "Activate Windows",
    detail:
      "Skip this if Windows is already activated. MAS opens a menu in a PowerShell window where you choose the activation method.",
    action: { kind: "script", toolId: "mas" },
    optional: true,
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
