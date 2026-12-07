// Run with `node ui/src/lib/securitySwitch.check.ts` (Node strips the types).
import { SWITCH_TILE_IDS, hasSwitch, switchTweakId, switchView } from "./securitySwitch.ts";

const eq = (a: unknown, b: unknown) => {
  if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
};
const base = {
  status: "notApplied" as const,
  changedByApp: false,
  restart: "none" as const,
  notApplicableReason: null,
  policyOverride: null,
  applyBlocked: null,
  revertBlocked: null,
};
const WHERE = "Settings > Somewhere";

eq(switchTweakId("uac"), "security.uac");
eq(hasSwitch("uac"), true);
eq(hasSwitch("tpm"), false);
eq(SWITCH_TILE_IDS.length, 7);
eq(new Set(SWITCH_TILE_IDS).size, 7);
for (const id of SWITCH_TILE_IDS) eq(switchTweakId(id).endsWith(id), true);

// On and untouched: can be turned off.
let v = switchView(base, "on", WHERE);
eq(v.checked, true);
eq(v.disabled, false);
eq(v.action, "apply");
eq(v.hint, null);

// Turned off by the app: can be turned back on.
v = switchView({ ...base, status: "applied", changedByApp: true }, "off", WHERE);
eq(v.checked, false);
eq(v.disabled, false);
eq(v.action, "revert");
eq(v.hint, null);

// Turned off by the app, waiting for a restart.
v = switchView({ ...base, status: "applied", changedByApp: true, restart: "reboot" }, "on", WHERE);
eq(v.checked, true); // still running until the restart
eq(v.disabled, false);
eq(v.action, "revert");
eq(v.hint?.startsWith("Set to turn off at the next restart"), true);

// The setting says off (not by the app) but Windows reports it running, e.g. VBS kept on by memory integrity.
v = switchView({ ...base, status: "applied", restart: "reboot" }, "on", WHERE);
eq(v.checked, true);
eq(v.disabled, true);
eq(v.hint?.startsWith("On, although its setting is already off"), true);

// Still reversible when the state can't be read.
eq(switchView({ ...base, status: "applied", changedByApp: true }, null, WHERE).disabled, false);

// Matches the off values but the app didn't set them: never turned on from here.
v = switchView({ ...base, status: "applied" }, "off", WHERE);
eq(v.disabled, true);
eq(v.hint, `Turned off outside this app. Turn it on in Windows: ${WHERE}`);

// Off for a reason the switch doesn't cover (e.g. EnableLUA = 0).
v = switchView(base, "off", WHERE);
eq(v.disabled, true);
eq(v.checked, false);
eq(v.hint, `Turned off outside this app. Turn it on in Windows: ${WHERE}`);
eq(switchView({ ...base, restart: "reboot" }, "off", WHERE).hint?.startsWith("Off in Windows."), true);

// A partial match the app didn't make is not "off by the app".
eq(switchView({ ...base, status: "partial" }, "on", WHERE).action, "apply");
eq(switchView({ ...base, status: "partial", changedByApp: true }, "on", WHERE).action, "revert");

// Blocked cases.
v = switchView({ ...base, policyOverride: "HKLM\\X = 1" }, "on", WHERE);
eq(v.disabled, true);
eq(v.hint, "Managed by policy: HKLM\\X = 1");
v = switchView({ ...base, applyBlocked: "Needs your own account." }, "on", WHERE);
eq(v.disabled, true);
eq(v.hint, "Needs your own account.");
v = switchView({ ...base, status: "applied", changedByApp: true, revertBlocked: "No." }, "off", WHERE);
eq(v.disabled, true);
eq(v.hint, "No.");
v = switchView({ ...base, status: "notApplicable", notApplicableReason: "Not on this build." }, "on", WHERE);
eq(v.disabled, true);
eq(v.hint, "Not on this build.");
eq(switchView(base, "unknown", WHERE).disabled, true);
eq(switchView(base, null, WHERE).disabled, true);

console.log("securitySwitch checks passed");
