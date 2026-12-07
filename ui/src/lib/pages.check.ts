// Run with `node ui/src/lib/pages.check.ts` (Node strips the types).
import { GROUPS, PAGES, pageLabel, pagesInGroup } from "./pages.ts";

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

check(pageLabel("dashboard") === "Home", "dashboard label");
check(pageLabel("usb") === "USB", "usb label");

for (const p of PAGES) check(p.description.length > 0 && p.description.endsWith("."), `description for ${p.id}`);

console.log("pages.check: ok");
