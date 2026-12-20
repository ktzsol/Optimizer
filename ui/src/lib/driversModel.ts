import type { DeviceDriver } from "../bindings.ts";

/** One installed driver; `key` is its index in the inventory, so it stays the same however the table is sorted or filtered. */
export type DriverRow = { key: number; d: DeviceDriver };

export type DriverSortKey = "risk" | "class" | "device" | "provider" | "version" | "date" | "signed";

/** Class filter value for the rows that have no class. */
export const NO_CLASS = "";

export function driverRows(drivers: DeviceDriver[]): DriverRow[] {
  return drivers.map((d, key) => ({ key, d }));
}

function text(a: string, b: string): number {
  return a.localeCompare(b, undefined, { sensitivity: "base" });
}

/** Distinct classes A-Z; NO_CLASS comes last when any row has none. */
export function driverClasses(rows: DriverRow[]): string[] {
  const set = new Set<string>();
  let none = false;
  for (const { d } of rows) {
    if (d.deviceClass === null || d.deviceClass === "") none = true;
    else set.add(d.deviceClass);
  }
  const out = [...set].sort(text);
  if (none) out.push(NO_CLASS);
  return out;
}

/** `cls` null shows every class; the query is a case-insensitive substring over device, class, provider, manufacturer and version. */
export function filterDrivers(rows: DriverRow[], query: string, cls: string | null): DriverRow[] {
  const needle = query.trim().toLowerCase();
  return rows.filter(({ d }) => {
    if (cls !== null) {
      const own = d.deviceClass === null || d.deviceClass === "" ? NO_CLASS : d.deviceClass;
      if (own !== cls) return false;
    }
    if (needle === "") return true;
    return [d.deviceName, d.deviceClass, d.provider, d.manufacturer, d.driverVersion].some((f) => (f ?? "").toLowerCase().includes(needle));
  });
}

/** Missing (null or empty) values sort after every real one; `sign` flips only the real ones. */
function compareText(a: string | null, b: string | null, sign: 1 | -1): number {
  const x = a === null || a === "" ? null : a;
  const y = b === null || b === "" ? null : b;
  if (x === null && y === null) return 0;
  if (x === null) return 1;
  if (y === null) return -1;
  return sign * text(x, y);
}

/** A sorted copy. "risk" is the score. Missing values sort last in both directions; ties fall back to class, device name, then key (always ascending). */
export function sortDrivers(rows: DriverRow[], key: DriverSortKey, descending: boolean): DriverRow[] {
  const sign = descending ? -1 : 1;
  const primary = (a: DriverRow, b: DriverRow): number => {
    switch (key) {
      case "risk":
        return sign * (a.d.score - b.d.score);
      case "class":
        return compareText(a.d.deviceClass, b.d.deviceClass, sign);
      case "device":
        return compareText(a.d.deviceName, b.d.deviceName, sign);
      case "provider":
        return compareText(a.d.provider, b.d.provider, sign);
      case "version":
        return compareText(a.d.driverVersion, b.d.driverVersion, sign);
      case "date":
        return compareText(a.d.driverDate, b.d.driverDate, sign);
      case "signed": {
        if (a.d.isSigned === null && b.d.isSigned === null) return 0;
        if (a.d.isSigned === null) return 1;
        if (b.d.isSigned === null) return -1;
        return sign * (Number(a.d.isSigned) - Number(b.d.isSigned));
      }
    }
  };
  const tie = (a: DriverRow, b: DriverRow): number =>
    compareText(a.d.deviceClass, b.d.deviceClass, 1) || compareText(a.d.deviceName, b.d.deviceName, 1) || a.key - b.key;
  return [...rows].sort((a, b) => primary(a, b) || tie(a, b));
}

/** "291 drivers, 4 need attention"; while filtering "12 of 291 drivers shown, 4 need attention". */
export function driversSummary(total: number, attention: number, shown: number, filtering: boolean): string {
  const noun = total === 1 ? "driver" : "drivers";
  return filtering ? `${shown} of ${total} ${noun} shown, ${attention} need attention` : `${total} ${noun}, ${attention} need attention`;
}
