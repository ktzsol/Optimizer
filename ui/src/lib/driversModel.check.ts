// Run with `node ui/src/lib/driversModel.check.ts` (Node strips the types).
import type { DeviceDriver } from "../bindings.ts";
import { NO_CLASS, driverClasses, driverRows, driversSummary, filterDrivers, sortDrivers, type DriverSortKey } from "./driversModel.ts";

function check(cond: boolean, msg: string) {
  if (!cond) throw new Error(msg);
}

function drv(p: Partial<DeviceDriver>): DeviceDriver {
  return {
    deviceName: "Device",
    deviceClass: "SYSTEM",
    driverVersion: "1.0.0.0",
    driverDate: "2025-01-01",
    provider: "Acme",
    manufacturer: "Acme Corp",
    isSigned: true,
    score: 0,
    risk: "low",
    reasons: [],
    problemCode: null,
    ...p,
  };
}

const drivers: DeviceDriver[] = [
  drv({ deviceName: "Wi-Fi 6E Adapter", deviceClass: "NET", provider: "Intel", manufacturer: "Intel Corporation", driverVersion: "23.40.0.4", driverDate: "2025-06-02", score: 10 }),
  drv({ deviceName: "Ethernet Controller", deviceClass: "NET", provider: "Realtek", manufacturer: "Realtek Semiconductor", driverVersion: "10.70.1.2", driverDate: "2024-12-14", score: 55, risk: "medium" }),
  drv({ deviceName: "High Definition Audio", deviceClass: "MEDIA", provider: "Microsoft", manufacturer: "Microsoft", driverVersion: "10.0.26100.1", driverDate: "2024-06-21", score: 0 }),
  drv({ deviceName: "RTX Display", deviceClass: "DISPLAY", provider: "NVIDIA", manufacturer: "NVIDIA", driverVersion: "32.0.15.7270", driverDate: "2025-10-02", score: 82, risk: "high", isSigned: false }),
  drv({ deviceName: "Mystery Device", deviceClass: null, provider: null, manufacturer: null, driverVersion: null, driverDate: null, score: 55, risk: "medium", isSigned: null }),
  drv({ deviceName: null, deviceClass: "SYSTEM", provider: "Acme", driverVersion: "2.0", driverDate: "2023-03-03", score: 55, risk: "medium" }),
  drv({ deviceName: "Another Unclassified", deviceClass: null, provider: "Acme", score: 3 }),
];
const rows = driverRows(drivers);
const names = (r: { d: DeviceDriver }[]) => r.map((x) => x.d.deviceName ?? "-").join("|");

// driverRows: key = index in the inventory.
check(rows.length === drivers.length && rows.every((r, i) => r.key === i && r.d === drivers[i]), "rows keep the inventory index as key");

// driverClasses: distinct, A-Z, NO_CLASS last when any row has none.
check(driverClasses(rows).join(",") === "DISPLAY,MEDIA,NET,SYSTEM,", `classes: ${driverClasses(rows).join(",")}`);
check(driverClasses(rows)[driverClasses(rows).length - 1] === NO_CLASS, "NO_CLASS is last");
check(driverClasses(rows.filter((r) => r.d.deviceClass !== null)).join(",") === "DISPLAY,MEDIA,NET,SYSTEM", "no NO_CLASS without classless rows");
check(driverClasses([]).length === 0, "no rows, no classes");

// filterDrivers: query over device, class, provider, manufacturer and version, case-insensitively.
check(filterDrivers(rows, "", null).length === rows.length, "empty query and no class shows everything");
check(filterDrivers(rows, "   ", null).length === rows.length, "blank query shows everything");
check(names(filterDrivers(rows, "wi-fi", null)) === "Wi-Fi 6E Adapter", "query matches the device name");
check(names(filterDrivers(rows, "DISPLAY", null)) === "RTX Display", "query matches the class (case-insensitive)");
check(names(filterDrivers(rows, "realtek", null)) === "Ethernet Controller", "query matches the provider or manufacturer");
check(names(filterDrivers(rows, "semiconductor", null)) === "Ethernet Controller", "query matches the manufacturer only");
check(names(filterDrivers(rows, "Corporation", null)) === "Wi-Fi 6E Adapter", "manufacturer-only text");
check(names(filterDrivers(rows, "15.7270", null)) === "RTX Display", "query matches the version");
check(filterDrivers(rows, "no such thing", null).length === 0, "nothing matches");

// Class filter, including NO_CLASS.
check(names(filterDrivers(rows, "", "NET")) === "Wi-Fi 6E Adapter|Ethernet Controller", "class filter");
check(names(filterDrivers(rows, "", NO_CLASS)) === "Mystery Device|Another Unclassified", "NO_CLASS filter shows the rows without a class");
check(names(filterDrivers(rows, "intel", "NET")) === "Wi-Fi 6E Adapter", "query and class combine");
check(filterDrivers(rows, "intel", "MEDIA").length === 0, "query and class both have to match");

// sortDrivers: the default view is risk, high first; ties by class, then device name, then key.
const byRisk = sortDrivers(rows, "risk", true);
check(names(byRisk) === "RTX Display|Ethernet Controller|-|Mystery Device|Wi-Fi 6E Adapter|Another Unclassified|High Definition Audio", `risk desc: ${names(byRisk)}`);
const byRiskAsc = sortDrivers(rows, "risk", false);
check(names(byRiskAsc) === "High Definition Audio|Another Unclassified|Wi-Fi 6E Adapter|Ethernet Controller|-|Mystery Device|RTX Display", `risk asc: ${names(byRiskAsc)}`);
check(sortDrivers(rows, "risk", true) !== rows, "a sorted copy");
check(names(rows) === names(driverRows(drivers)), "the input order is untouched");

// Every key, both directions: rows with a missing value come last either way.
const missing: Record<DriverSortKey, (d: DeviceDriver) => boolean> = {
  risk: () => false,
  class: (d) => d.deviceClass === null,
  device: (d) => d.deviceName === null,
  provider: (d) => d.provider === null,
  version: (d) => d.driverVersion === null,
  date: (d) => d.driverDate === null,
  signed: (d) => d.isSigned === null,
};
const value: Record<DriverSortKey, (d: DeviceDriver) => string | number> = {
  risk: (d) => d.score,
  class: (d) => d.deviceClass ?? "",
  device: (d) => d.deviceName ?? "",
  provider: (d) => d.provider ?? "",
  version: (d) => d.driverVersion ?? "",
  date: (d) => d.driverDate ?? "",
  signed: (d) => Number(d.isSigned),
};
for (const key of Object.keys(missing) as DriverSortKey[]) {
  for (const desc of [false, true]) {
    const out = sortDrivers(rows, key, desc);
    check(out.length === rows.length, `${key} keeps every row`);
    const firstMissing = out.findIndex((r) => missing[key](r.d));
    if (firstMissing >= 0) check(out.slice(firstMissing).every((r) => missing[key](r.d)), `${key} ${desc ? "desc" : "asc"}: missing values come last`);
    const real = out.filter((r) => !missing[key](r.d)).map((r) => value[key](r.d));
    for (let i = 1; i < real.length; i++) {
      const cmp = typeof real[i] === "number" ? (real[i - 1] as number) - (real[i] as number) : String(real[i - 1]).localeCompare(String(real[i]), undefined, { sensitivity: "base" });
      check(desc ? cmp >= 0 : cmp <= 0, `${key} ${desc ? "desc" : "asc"}: out of order at ${i}`);
    }
  }
}

// Ties are always class A-Z (classless last), then device name, whatever the direction (three rows score 55).
const tied = (desc: boolean) => names(sortDrivers(rows, "risk", desc).filter((r) => r.d.score === 55));
check(tied(true) === "Ethernet Controller|-|Mystery Device", `tie order desc: ${tied(true)}`);
check(tied(false) === tied(true), "tie order does not flip with the direction");
// Equal everything falls back to the inventory index.
const twins = driverRows([drv({ deviceName: "Same" }), drv({ deviceName: "Same" }), drv({ deviceName: "Same" })]);
check(sortDrivers(twins, "device", true).map((r) => r.key).join(",") === "0,1,2", "the key breaks full ties");

// driversSummary.
check(driversSummary(291, 4, 291, false) === "291 drivers, 4 need attention", "summary");
check(driversSummary(291, 4, 12, true) === "12 of 291 drivers shown, 4 need attention", "summary while filtering");
check(driversSummary(1, 0, 1, false) === "1 driver, 0 need attention", "singular");
check(driversSummary(1, 1, 0, true) === "0 of 1 driver shown, 1 need attention", "singular while filtering");
check(driversSummary(0, 0, 0, false) === "0 drivers, 0 need attention", "no drivers");

console.log("driversModel.check: ok");
