// Run with `node ui/src/lib/setupText.check.ts` (Node strips the types).
import { presetSelection, SETUP_STEPS } from "./setupText.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};

const tweaks = [
  { id: "a", status: "notApplied" },
  { id: "b", status: "applied" },
  { id: "c", status: "notApplicable" },
  { id: "d", status: "partial" },
];
const mixed = presetSelection(tweaks, ["a", "b", "c", "d", "zzz"]);
eq([...mixed.selection.keys()].join(","), "a,d");
eq(mixed.selection.get("a"), "apply");
eq(mixed.skipped.join(","), "b,c,zzz");

const dup = presetSelection(tweaks, ["a", "a", "b", "b", "zzz", "zzz"]);
eq(dup.selection.size, 1);
eq(dup.skipped.join(","), "b,zzz");

const empty = presetSelection(tweaks, []);
eq(empty.selection.size, 0);
eq(empty.skipped.length, 0);
eq(presetSelection([], ["a"]).skipped.join(","), "a");

eq(new Set(SETUP_STEPS.map((s) => s.id)).size, SETUP_STEPS.length);
const linkGroups = SETUP_STEPS.flatMap((s) => (s.action.kind === "links" ? [s.action.group] : []));
eq(linkGroups.join(","), "chipset,apps");
const tweaksStep = SETUP_STEPS.find((s) => s.id === "tweaks");
eq(tweaksStep?.action.kind, "page");
eq(tweaksStep?.action.kind === "page" ? tweaksStep.action.page : "", "tweaks");
eq(SETUP_STEPS.every((s) => (s.action.kind as string) !== "profiles"), true);
const updatesStep = SETUP_STEPS[0];
eq(updatesStep.id, "updates");
eq(updatesStep.title, "Install Windows updates and drivers");
eq(updatesStep.detail, "Open Windows Update to install pending updates, then review your installed drivers.");
eq(updatesStep.action.kind, "updates");
eq(SETUP_STEPS.flatMap((s) => (s.action.kind === "page" ? [s.action.page] : [])).join(","), "tweaks,interrupts");
console.log("setupText checks passed");
