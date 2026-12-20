// Run with `node ui/src/lib/servicesModel.check.ts` (Node strips the types).
import {
  errorMessage,
  filterServices,
  menuState,
  runningCount,
  sortServices,
  startTypeLabel,
  statusLabel,
  statusTone,
  summaryText,
} from "./servicesModel.ts";

function check(cond: boolean, msg: string) {
  if (!cond) throw new Error(msg);
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
const svc = (name: string, extra: Record<string, unknown> = {}): any => ({
  name,
  displayName: name.toUpperCase(),
  description: null,
  status: "stopped",
  pid: null,
  startType: "manual",
  canStop: true,
  userInstance: false,
  managedBy: null,
  startTypeBlockedReason: null,
  ...extra,
});

// labels
check(startTypeLabel("automaticDelayed") === "Automatic (Delayed Start)", "delayed label");
check(startTypeLabel("automatic") === "Automatic" && startTypeLabel("manual") === "Manual", "plain labels");
check(startTypeLabel("disabled") === "Disabled" && startTypeLabel("boot") === "Boot", "disabled/boot labels");
check(startTypeLabel("system") === "System" && startTypeLabel("unknown") === "Unknown", "system/unknown labels");
check(statusLabel("running") === "Running" && statusLabel("stopped") === "Stopped", "status labels");
check(statusTone("running") === "running", "running tone");
check(statusTone("startPending") === "pending" && statusTone("paused") === "pending", "pending tone");
check(statusTone("stopped") === "stopped" && statusTone("unknown") === "stopped", "stopped tone");

// filter
const list = [
  svc("Spooler", { displayName: "Print Spooler", description: "Loads files to memory for later printing", status: "running", pid: 4321 }),
  svc("EventLog", { displayName: "Windows Event Log", status: "running", pid: 1234 }),
  svc("Fax", { displayName: "Fax", description: "Send and receive faxes" }),
  svc("W32Time", { displayName: "Windows Time", status: "paused", pid: 99 }),
];
const names = (l: { name: string }[]) => l.map((s) => s.name).join(",");
check(names(filterServices(list, "", "all")) === "Spooler,EventLog,Fax,W32Time", "no needle keeps all");
check(names(filterServices(list, "  SPOOL ", "all")) === "Spooler", "case-insensitive, trimmed, display name");
check(names(filterServices(list, "eventlog", "all")) === "EventLog", "key name");
check(names(filterServices(list, "printing", "all")) === "Spooler", "description");
check(names(filterServices(list, "4321", "all")) === "Spooler", "pid as decimal string");
check(names(filterServices(list, "432", "all")) === "Spooler", "pid matches as a substring of its decimal text");
check(names(filterServices(list, "77777", "all")) === "", "no pid match");
check(names(filterServices(list, "", "running")) === "Spooler,EventLog", "running filter");
check(names(filterServices(list, "", "stopped")) === "Fax,W32Time", "stopped filter is everything not running");
check(names(filterServices(list, "windows", "running")) === "EventLog", "needle and status together");
check(runningCount(list) === 2, "running count");
check(summaryText(list, 4, false) === "2 of 4 running", "summary");
check(summaryText(list, 1, true) === "2 of 4 running · showing 1", "filtered summary");

// sort
const copy = JSON.stringify(list);
check(names(sortServices(list, "display", false)) === "Fax,Spooler,EventLog,W32Time", "display asc");
check(JSON.stringify(list) === copy, "sort does not mutate");
check(names(sortServices(list, "display", true)) === "W32Time,EventLog,Spooler,Fax", "display desc");
check(names(sortServices(list, "name", false)) === "EventLog,Fax,Spooler,W32Time", "name asc");
check(names(sortServices(list, "pid", false)) === "W32Time,EventLog,Spooler,Fax", "pid asc, nulls last");
check(names(sortServices(list, "pid", true)) === "Spooler,EventLog,W32Time,Fax", "pid desc, nulls still last");
check(names(sortServices(list, "status", false)) === "Spooler,EventLog,W32Time,Fax", "status: running, pending/paused, stopped");
check(names(sortServices(list, "status", true)) === "Fax,W32Time,Spooler,EventLog", "status desc, ties by display name");
const types = [
  svc("a", { startType: "disabled" }),
  svc("b", { startType: "automaticDelayed" }),
  svc("c", { startType: "system" }),
  svc("d", { startType: "automatic" }),
  svc("e", { startType: "manual" }),
  svc("f", { startType: "unknown" }),
  svc("g", { startType: "boot" }),
];
check(names(sortServices(types, "startType", false)) === "d,b,e,a,g,c,f", "start type rank");
check(names(sortServices(list, "description", false)) === "EventLog,W32Time,Spooler,Fax", "description asc, empty first");
check(
  names(sortServices([svc("b", { displayName: "same" }), svc("a", { displayName: "same" })], "display", false)) === "a,b",
  "ties fall back to the key name",
);
check(
  names(sortServices([svc("x", { displayName: "apple" }), svc("y", { displayName: "Banana" })], "display", false)) === "x,y",
  "case does not decide the order",
);

// menu
const running = svc("r", { status: "running", pid: 5, startType: "automatic" });
const stopped = svc("s", { status: "stopped", startType: "manual" });
let m = menuState(running, true, false);
check(!m.start && m.stop && m.restart && m.startTypes && m.current === "automatic" && m.note === null, "running service");
m = menuState(stopped, true, false);
check(m.start && !m.stop && !m.restart && m.startTypes && m.current === "manual", "stopped service");
m = menuState(svc("d", { startType: "disabled" }), true, false);
check(!m.start && m.current === "disabled" && m.startTypes, "disabled service can't start but may change type");
m = menuState(svc("p", { status: "paused", canStop: true }), true, false);
check(m.stop && !m.restart && !m.start, "paused service can stop");
m = menuState(svc("n", { status: "running", canStop: false }), true, false);
check(!m.stop && !m.restart, "can't stop a service that doesn't accept stop");
m = menuState(svc("w", { status: "startPending" }), true, false);
check(!m.start && !m.stop && !m.restart, "pending service offers nothing to start or stop");
m = menuState(svc("o", { managedBy: "Turn off SysMain", startTypeBlockedReason: "Managed by the tweak “Turn off SysMain”, which is applied." }), true, false);
check(m.start && !m.startTypes && m.note === "Managed by Turn off SysMain", "owned service: actions stay, type is blocked");
m = menuState(svc("o2", { managedBy: "X", startTypeBlockedReason: null }), true, false);
check(m.startTypes && m.note === null, "owner not applied: no block, no note");
m = menuState(svc("b1", { startType: "boot" }), true, false);
check(!m.startTypes && m.current === null, "boot services keep their type");
m = menuState(running, false, false);
check(!m.start && !m.stop && !m.restart && !m.startTypes, "not elevated: everything off");
check(m.note === "Needs administrator" && m.current === "automatic", "not elevated: note and current type");
m = menuState(running, null, false);
check(!m.stop && m.note === "Needs administrator", "elevation unknown counts as not elevated");
m = menuState(running, true, true);
check(!m.start && !m.stop && !m.restart && !m.startTypes && m.current === "automatic", "busy: everything off");

// backend refuses every action on the service
const REFUSED = "Windows needs this service, so Optimizer never changes it.";
const refusedSvc = svc("rf", { status: "running", pid: 7, startType: "automatic", actionsBlockedReason: REFUSED });
m = menuState(refusedSvc, true, false);
check(!m.start && !m.stop && !m.restart && !m.startTypes, "refused + elevated: everything off");
check(m.note === REFUSED && m.current === "automatic", "refused + elevated: note is the reason, current type kept");
m = menuState(refusedSvc, false, false);
check(m.note === "Needs administrator", "refused + not elevated: administrator note wins");
m = menuState(svc("rf2", { managedBy: "X", startTypeBlockedReason: "Managed by the tweak “X”.", actionsBlockedReason: REFUSED }), true, false);
check(m.note === REFUSED, "refused + start type blocked: the refusal reason wins");
m = menuState(svc("rf3", { status: "running", pid: 5, startType: "automatic" }), true, false);
check(!m.start && m.stop && m.restart && m.startTypes && m.current === "automatic" && m.note === null, "actionsBlockedReason omitted behaves as before");

// errors
check(errorMessage({ kind: "refused", message: "Couldn't stop “X”: nope." }) === "Couldn't stop “X”: nope.", "AppError message only");
check(errorMessage("plain string") === "plain string", "string error");
check(errorMessage(new Error("boom")).includes("boom"), "other errors are described");

console.log("servicesModel checks passed");
