// Run with `node ui/src/lib/tweakText.check.ts` (Node strips the types).
import { basename, explorerOutcome, historyKindLabel, historyStatusLabel, presetGroups } from "./tweakText.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};
eq(basename("C:\\Users\\me\\backups\\tweaks-1.reg"), "tweaks-1.reg");
eq(basename("/home/me/tweaks-1.reg"), "tweaks-1.reg");
eq(basename("plain.reg"), "plain.reg");
eq(historyKindLabel("tweaks.restore_point"), "Restore point");
eq(historyKindLabel("tweaks.revert"), "Revert");
eq(historyKindLabel("tweaks.apply"), "Apply");
eq(historyStatusLabel("interrupted"), "check state");
eq(historyStatusLabel("ok"), "ok");
const needs = (explorer: boolean) => ({ explorer, signOut: false, reboot: false });
eq(explorerOutcome({ restart: needs(true), explorerRestarted: true, explorerRestartError: null }), "restarted");
eq(explorerOutcome({ restart: needs(true), explorerRestarted: false, explorerRestartError: "x" }), "needed");
eq(explorerOutcome({ restart: needs(false), explorerRestarted: false, explorerRestartError: null }), null);
const pt = (id: string, category: string, status: "applied" | "notApplied" = "notApplied") => ({ id, title: `T ${id}`, category, status });
const groups = presetGroups(
  ["n1", "p1", "zzz", "s1", "p1", "p2", "n2"],
  [pt("p1", "privacy"), pt("p2", "privacy", "applied"), pt("n1", "network"), pt("n2", "network"), pt("s1", "security")],
);
eq(groups.map((g) => g.key).join(","), "privacy,network,other");
eq(groups[0].items.map((i) => i.id).join(","), "p1,p2");
eq(groups[0].label, "Privacy");
eq(groups[0].items[1].status, "applied");
eq(groups[1].items.map((i) => i.id).join(","), "n1,n2");
eq(groups[2].items.map((i) => i.id).join(","), "zzz,s1");
eq(groups[2].items[0].title, "zzz");
eq(groups[2].items[0].status, null);
eq(groups[2].items[1].title, "T s1");
eq(groups[2].items[1].status, "notApplied");
eq(groups[2].label, "Other");
eq(presetGroups([], [pt("p1", "privacy")]).length, 0);
console.log("tweakText checks passed");
