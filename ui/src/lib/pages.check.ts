// Run with `node ui/src/lib/pages.check.ts` (Node strips the types).
import { GROUPS, PAGES, TABS, fitTabs, isFillPage, pageLabel, pagesInGroup } from "./pages.ts";

function check(cond: boolean, msg: string) {
  if (!cond) throw new Error(msg);
}

const ids = PAGES.map((p) => p.id);
check(new Set(ids).size === ids.length, "page ids must be unique");

const groupIds = new Set<string>(GROUPS.map((g) => g.id));
for (const p of PAGES) check(groupIds.has(p.group), `unknown group for ${p.id}`);

const concat = GROUPS.flatMap((g) => pagesInGroup(g.id)).map((p) => p.id);
check(concat.length === ids.length && concat.every((id, i) => id === ids[i]), "groups must cover PAGES exactly, in order");
const app = pagesInGroup("app").map((p) => p.id);
check(app.length === 1 && app[0] === "settings", "settings must be the only app page");

check(pageLabel("dashboard") === "Overview", "dashboard label");
check(pageLabel("usb") === "USB", "usb label");

for (const p of PAGES) check(p.description.length > 0 && p.description.endsWith("."), `description for ${p.id}`);

// Tabs: Overview first, then every page in PAGES order.
check(TABS[0].id === "dashboard", "Overview is the first tab");
check(
  TABS.slice(1).length === PAGES.length && TABS.slice(1).every((t, i) => t.id === PAGES[i].id),
  "tabs after Overview must equal PAGES in order",
);
check(isFillPage("dashboard") === false, "no fill pages yet");

// fitTabs: widths[i] already includes the separator drawn before tab i.
const widths = [100, 80, 60, 90, 70];
const gap = 2;
const total = widths.reduce((a, b) => a + b, 0) + gap * (widths.length - 1); // 400 + 8 = 408
const more = 116;
function inequality(n: number, available: number): boolean {
  const used = widths.slice(0, n).reduce((a, b) => a + b, 0);
  return used + gap * n + more <= available;
}
check(fitTabs(widths, total, more, gap) === widths.length, "all tabs fit exactly at the boundary");
check(fitTabs(widths, total + 500, more, gap) === widths.length, "all tabs fit with room to spare");
const short = fitTabs(widths, total - 1, more, gap);
check(short < widths.length, "one pixel short must drop at least one tab");
check(short === 1 || inequality(short, total - 1), "result for 1px short satisfies the inequality");
check(!inequality(short + 1, total - 1) || short + 1 > widths.length, "result for 1px short is the largest such n");
check(fitTabs(widths, 0, more, gap) === 1, "never fewer than one tab");
check(fitTabs(widths, 10, more, gap) === 1, "tiny widths still show one tab");
// moreWidth can force n to drop by more than one: all fit minus 1px, but the More button needs 116px.
const dropped = fitTabs(widths, total - 1, more, gap);
check(dropped <= widths.length - 2, "moreWidth must be able to drop several tabs at once");
check(inequality(dropped, total - 1), "multi-drop result satisfies the inequality");
// Exact boundary for n = 3: 100 + 80 + 60 + 2 * 3 + 116 = 362.
check(fitTabs(widths, 362, more, gap) === 3, "boundary for three tabs");
check(fitTabs(widths, 361, more, gap) === 2, "one pixel under the three-tab boundary");
let threw = false;
try {
  fitTabs([], 0, more, gap);
} catch {
  threw = true;
}
check(!threw, "empty widths must not throw");

console.log("pages.check: ok");
