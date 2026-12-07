import type { JournalEntry, StartupEntry } from "../bindings.ts";

export type SortKey = "risk" | "name" | "source" | "state" | "publisher";
export type SortDir = "asc" | "desc";

function keyOf(e: StartupEntry, key: SortKey): string {
  switch (key) {
    case "name":
      return e.name;
    case "source":
      return e.source;
    case "state":
      return e.state;
    case "publisher":
      return e.signature.publisher ?? "";
    default:
      return "";
  }
}

const collate = (a: string, b: string) => a.toLowerCase().localeCompare(b.toLowerCase());

/**
 * Sorted copy. "risk" descending is the backend order (most suspicious first); ascending is its
 * reverse. Other keys tie-break on name, and equal rows keep their incoming order (stable).
 */
export function sortEntries(entries: StartupEntry[], key: SortKey, dir: SortDir): StartupEntry[] {
  if (key === "risk") return dir === "desc" ? entries.slice() : entries.slice().reverse();
  const sign = dir === "asc" ? 1 : -1;
  return entries
    .map((e, i) => ({ e, i }))
    .sort((a, b) => {
      const primary = collate(keyOf(a.e, key), keyOf(b.e, key));
      if (primary !== 0) return sign * primary;
      const byName = collate(a.e.name, b.e.name);
      if (byName !== 0) return byName;
      return a.i - b.i;
    })
    .map((x) => x.e);
}

export function isWow64(e: Pick<StartupEntry, "location">): boolean {
  return /[\\]WOW6432Node[\\]/i.test(e.location);
}

/**
 * Journal row ids that can be undone: the newest "ok" enable/disable row per target. "Newest" is the highest
 * row id, not the timestamp (the backend undoes by journal order, `journal_recent ORDER BY id DESC`), so a
 * clock that went backwards can't make the wrong row look undoable.
 */
export function undoableIds(changes: JournalEntry[]): Set<number> {
  const newest = new Map<string, JournalEntry>();
  for (const c of changes) {
    if (c.status !== "ok" || (c.kind !== "startup.enable" && c.kind !== "startup.disable")) continue;
    const cur = newest.get(c.targetId);
    if (!cur || c.id > cur.id) newest.set(c.targetId, c);
  }
  return new Set([...newest.values()].map((c) => c.id));
}

export function selectableIds(visible: Pick<StartupEntry, "id" | "canToggle">[]): string[] {
  return visible.filter((e) => e.canToggle).map((e) => e.id);
}
