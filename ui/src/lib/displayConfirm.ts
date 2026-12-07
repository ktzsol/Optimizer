/** Sent by the backend after it put the previous refresh rate back (payload: the confirm token). */
export const DISPLAY_REVERTED_EVENT = "display-reverted";

/** Window CustomEvent: a refresh rate was kept or put back, so pages should reload their tweak status. */
export const TWEAKS_CHANGED_EVENT = "optimizer:tweaks-changed";

/** Whole seconds left until the deadline, rounded up, never below 0. */
export function secondsLeft(deadlineMs: number, nowMs: number): number {
  return Math.max(0, Math.ceil((deadlineMs - nowMs) / 1000));
}

/** What the dialog does with the answer to "Keep": close, say the rate was already put back, or nothing. */
export type ConfirmAction = "close" | "alreadyReverted" | "ignore";

/**
 * `keepCommand` returned `kept` for the confirm with `keepToken`. `false` means the backend no longer had
 * that confirm pending: time ran out and the previous rate is back. A newer confirm on screen is left alone.
 */
export function onKeepResult(shownToken: number | null, keepToken: number, kept: boolean): ConfirmAction {
  if (shownToken !== keepToken) return "ignore";
  return kept ? "close" : "alreadyReverted";
}

/**
 * The backend reported that it put the rate back for `eventToken`. While a Keep for that token is in flight
 * (or already answered `false`), the user pressed Keep too late: tell them instead of closing silently.
 */
export function onReverted(
  shownToken: number | null,
  eventToken: number,
  keepingToken: number | null,
  alreadyReverted: boolean,
): ConfirmAction {
  if (shownToken !== eventToken) return "ignore";
  return keepingToken === eventToken || alreadyReverted ? "alreadyReverted" : "close";
}
