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

eq(SETUP_STEPS.length, 1);
const activate = SETUP_STEPS[0];
eq(activate.id, "activate");
eq(activate.action.kind, "script");
eq(activate.action.toolId, "mas");
eq(activate.optional, true);
console.log("setupText checks passed");
