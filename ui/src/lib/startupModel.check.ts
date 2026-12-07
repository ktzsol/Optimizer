// Run with `node ui/src/lib/startupModel.check.ts` (Node strips the types).
import { isWow64, selectableIds, sortEntries, undoableIds } from "./startupModel.ts";

function check(cond: boolean, msg: string) {
  if (!cond) throw new Error(msg);
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
const e = (id: string, name: string, extra: Record<string, unknown> = {}): any => ({
  id,
  name,
  source: "run",
  state: "enabled",
  canToggle: true,
  location: "HKCU\\Software",
  signature: { publisher: null },
  ...extra,
});
const ids = (xs: { id: string }[]) => xs.map((x) => x.id).join(",");

// risk desc = backend order; asc = reverse; input untouched
const backend = [e("a", "Zed"), e("b", "Alpha"), e("c", "Mid")];
check(ids(sortEntries(backend, "risk", "desc")) === "a,b,c", "risk desc is backend order");
check(ids(sortEntries(backend, "risk", "asc")) === "c,b,a", "risk asc reverses");
check(ids(backend) === "a,b,c", "input not mutated");
check(sortEntries(backend, "risk", "desc") !== backend, "returns a copy");

// name asc/desc, case-insensitive
const names = [e("1", "beta"), e("2", "Alpha"), e("3", "gamma")];
check(ids(sortEntries(names, "name", "asc")) === "2,1,3", "name asc");
check(ids(sortEntries(names, "name", "desc")) === "3,1,2", "name desc");

// ties fall back to name (ascending regardless of dir)
const tied = [
  e("1", "Charlie", { state: "disabled" }),
  e("2", "Alpha", { state: "disabled" }),
  e("3", "Bravo", { state: "enabled" }),
];
check(ids(sortEntries(tied, "state", "asc")) === "2,1,3", "state asc, ties by name");
check(ids(sortEntries(tied, "state", "desc")) === "3,2,1", "state desc, ties by name");

// stable: identical key and name keep incoming order
const same = [e("x1", "Same"), e("x2", "Same"), e("x3", "Same")];
check(ids(sortEntries(same, "name", "asc")) === "x1,x2,x3", "stable asc");
check(ids(sortEntries(same, "name", "desc")) === "x1,x2,x3", "stable desc");

// publisher: null sorts as empty
const pubs = [
  e("1", "A", { signature: { publisher: "Zeta" } }),
  e("2", "B", { signature: { publisher: null } }),
  e("3", "C", { signature: { publisher: "Acme" } }),
];
check(ids(sortEntries(pubs, "publisher", "asc")) === "2,3,1", "publisher asc");

// source key
const srcs = [e("1", "A", { source: "service" }), e("2", "B", { source: "run" })];
check(ids(sortEntries(srcs, "source", "asc")) === "2,1", "source asc");

// isWow64
check(isWow64({ location: "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\Run" }), "wow64 true");
check(isWow64({ location: "hklm\\software\\wow6432node\\microsoft" }), "wow64 case-insensitive");
check(!isWow64({ location: "HKLM\\SOFTWARE\\Microsoft\\Windows\\Run" }), "wow64 false");
check(!isWow64({ location: "HKLM\\SOFTWARE\\WOW6432Node" }), "needs trailing separator");

// undoableIds
const j = (id: number, at: number, kind: string, targetId: string, status = "ok"): any => ({
  id,
  at,
  kind,
  targetId,
  status,
  detail: "",
  finishedAt: null,
  message: null,
});
const changes = [
  j(1, 100, "startup.disable", "t1"),
  j(2, 200, "startup.enable", "t1"), // newest ok for t1
  j(3, 300, "startup.disable", "t1", "failed"), // newer but failed
  j(4, 150, "startup.disable", "t2"),
  j(5, 400, "other.kind", "t2"), // other kind ignored
  j(6, 500, "startup.enable", "t3", "pending"), // pending ignored
  j(7, 120, "startup.toggle", "t4"), // legacy kind ignored
];
const u = undoableIds(changes);
check(u.size === 2 && u.has(2) && u.has(4), "newest ok per target, ignoring failed/other/pending");
check(undoableIds([]).size === 0, "empty");
// order-independent
check(undoableIds([...changes].reverse()).has(2), "order independent");
// newest means the highest row id, even when its timestamp is older (the clock went backwards)
const skewed = undoableIds([j(10, 900, "startup.disable", "t5"), j(11, 800, "startup.enable", "t5")]);
check(skewed.size === 1 && skewed.has(11), "highest id wins over a later timestamp");

// selectableIds
check(
  selectableIds([e("a", "A"), e("b", "B", { canToggle: false }), e("c", "C")]).join(",") === "a,c",
  "selectable skips non-toggleable",
);
check(selectableIds([]).length === 0, "selectable empty");
