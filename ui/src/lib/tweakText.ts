import type { RestartNeeds, TweakCategory, TweakRunResult, TweakStatus } from "../bindings";

export type ListedCategory = Exclude<TweakCategory, "security">;
// "security" tweaks are the Security page's switches and never show here.
export const CATEGORY_ORDER: ListedCategory[] = ["privacy", "ui", "performance", "gaming", "apps", "updates", "features", "network"];
export const CATEGORY_LABELS: Record<ListedCategory, string> = {
  privacy: "Privacy",
  ui: "UI",
  performance: "Performance",
  gaming: "Gaming",
  apps: "Apps",
  updates: "Windows Update",
  features: "Windows features",
  network: "Network",
};

export interface PresetGroupItem {
  id: string;
  title: string;
  /** null = not in the list (unknown id). */
  status: TweakStatus | null;
}
export interface PresetGroup {
  key: string;
  label: string;
  items: PresetGroupItem[];
}

/**
 * Groups a preset's ids by category in CATEGORY_ORDER; ids whose tweak is missing, or whose category is not in
 * CATEGORY_ORDER, go to a final "Other" group (key "other"). Duplicate ids are listed once; within a group,
 * preset order is kept. Empty groups are omitted.
 */
export function presetGroups(
  ids: string[],
  tweaks: { id: string; title: string; category: string; status: TweakStatus }[],
): PresetGroup[] {
  const byId = new Map(tweaks.map((t) => [t.id, t] as const));
  const buckets = new Map<string, PresetGroupItem[]>();
  const other: PresetGroupItem[] = [];
  const seen = new Set<string>();
  for (const id of ids) {
    if (seen.has(id)) continue;
    seen.add(id);
    const t = byId.get(id);
    if (!t) {
      other.push({ id, title: id, status: null });
    } else if ((CATEGORY_ORDER as string[]).includes(t.category)) {
      const items = buckets.get(t.category) ?? [];
      items.push({ id, title: t.title, status: t.status });
      buckets.set(t.category, items);
    } else {
      other.push({ id, title: t.title, status: t.status });
    }
  }
  const groups: PresetGroup[] = [];
  for (const cat of CATEGORY_ORDER) {
    const items = buckets.get(cat);
    if (items && items.length > 0) groups.push({ key: cat, label: CATEGORY_LABELS[cat], items });
  }
  if (other.length > 0) groups.push({ key: "other", label: "Other", items: other });
  return groups;
}

/** Whether Explorer was restarted for this run, or still needs a manual restart. */
export function explorerOutcome(
  r: Pick<TweakRunResult, "restart" | "explorerRestarted" | "explorerRestartError">,
): "restarted" | "needed" | null {
  if (r.explorerRestarted) return "restarted";
  return r.restart.explorer ? "needed" : null;
}

/** Text after the last `\` or `/`. */
export function basename(path: string): string {
  return path.slice(Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/")) + 1);
}

/** Journal kinds written by the tweak engine; `tweaks.restore_point` has no tweak id as its target. */
export function historyKindLabel(kind: string): string {
  if (kind === "tweaks.restore_point") return "Restore point";
  if (kind === "tweaks.revert") return "Revert";
  return "Apply";
}

export const EXPLORER_RESTART_TEXT = "Restart File Explorer to see some changes. Open File Explorer windows will close.";

export function restartText(r: RestartNeeds): string[] {
  const out: string[] = [];
  if (r.signOut) out.push("Sign out and back in to finish some changes.");
  if (r.reboot) out.push("Restart the PC to finish some changes.");
  return out;
}

export function restartSummary(r: RestartNeeds): string | null {
  const parts: string[] = [];
  if (r.explorer) parts.push("restart File Explorer");
  if (r.signOut) parts.push("sign out");
  if (r.reboot) parts.push("reboot");
  if (parts.length === 0) return null;
  const joined = parts.length === 1 ? parts[0] : `${parts.slice(0, -1).join(", ")} / ${parts[parts.length - 1]}`;
  return `Some changes need you to ${joined}.`;
}

/** Journal status shown on a history chip; an interrupted run needs its state checked. */
export function historyStatusLabel(status: string): string {
  return status === "interrupted" ? "check state" : status;
}
