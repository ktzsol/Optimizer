import type { DisplayConfirm } from "../bindings";

/** Emitted by the backend while a tweak plan runs (see TweakProgress in crates/tweaks). */
export type TweakProgress =
  | { stage: "restorePoint"; planId: string }
  | { stage: "item"; planId: string; index: number; total: number; id: string }
  | { stage: "displayConfirm"; planId: string; confirm: DisplayConfirm };

/** The stages that say how far a run is (everything except the refresh-rate question). */
export type StepProgress = Exclude<TweakProgress, { stage: "displayConfirm" }>;

export const TWEAK_PROGRESS_EVENT = "tweak-progress";
