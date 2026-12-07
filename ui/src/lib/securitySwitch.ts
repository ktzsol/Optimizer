import type { ProtectionState, TweakAction, TweakInfo } from "../bindings";

/** The id of the tweak behind a Security tile's switch. */
export const switchTweakId = (tileId: string) => `security.${tileId}`;

/** Tiles that have a switch. Must match the `security.<id>` tweaks in crates/tweaks/src/catalog/security.rs. */
export const SWITCH_TILE_IDS: readonly string[] = [
  "smartscreen_apps",
  "smartscreen_edge",
  "smartscreen_store",
  "uac",
  "vbs",
  "memory_integrity",
  "cpu_mitigations",
];

export const hasSwitch = (tileId: string): boolean => SWITCH_TILE_IDS.includes(tileId);

export type SwitchView = {
  /** The switch shows "on": the protection is on and not set to turn off. */
  checked: boolean;
  /** What a click would plan. Applying the tweak turns the protection off. */
  action: TweakAction;
  disabled: boolean;
  hint: string | null;
};

type SwitchTweak = Pick<
  TweakInfo,
  "status" | "changedByApp" | "restart" | "notApplicableReason" | "policyOverride" | "applyBlocked" | "revertBlocked"
>;

/**
 * How a tile's switch looks and what it may do. The app only turns a protection back on by undoing its
 * own change, so anything that is off for another reason is left to Windows.
 */
export function switchView(t: SwitchTweak, state: ProtectionState | null, whereToFind: string): SwitchView {
  const configuredOff = t.status === "applied" || (t.status === "partial" && t.changedByApp);
  const inWindows = `Turn it on in Windows: ${whereToFind}`;
  // The switch always shows what Windows reports; the setting is only a fallback when that can't be read.
  const checked = state === "on" || ((state === null || state === "unknown") && !configuredOff);
  const blocked = (hint: string | null): SwitchView => ({
    checked,
    action: configuredOff ? "revert" : "apply",
    disabled: true,
    hint,
  });

  if (t.status === "notApplicable") return blocked(t.notApplicableReason);

  if (configuredOff) {
    if (t.revertBlocked) return blocked(t.revertBlocked);
    if (!t.changedByApp) {
      // The setting already says off, so there is nothing left for the switch to write.
      return blocked(
        state === "on"
          ? "On, although its setting is already off: another protection (such as memory integrity), firmware or policy is keeping it on."
          : `Turned off outside this app. ${inWindows}`,
      );
    }
    const pending =
      state === "on"
        ? t.restart === "reboot"
          ? "Set to turn off at the next restart; use the switch to undo. If it is still on afterwards, another protection, firmware or policy is keeping it on."
          : "Set to off here, but Windows still reports it on. Use the switch to undo."
        : null;
    return { checked, action: "revert", disabled: false, hint: pending };
  }

  if (state === null || state === "unknown") return blocked(null);
  if (t.policyOverride) return blocked(`Managed by policy: ${t.policyOverride}`);
  if (state === "off") {
    return blocked(
      t.restart === "reboot"
        ? `Off in Windows. If you just turned it on here, restart the PC. Otherwise: ${inWindows}`
        : `Turned off outside this app. ${inWindows}`,
    );
  }
  if (t.applyBlocked) return blocked(t.applyBlocked);
  return { checked: true, action: "apply", disabled: false, hint: null };
}
