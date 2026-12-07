// Run with `node ui/src/lib/displayConfirm.check.ts` (Node strips the types).
import { onKeepResult, onReverted, secondsLeft } from "./displayConfirm.ts";

function check(cond: boolean, msg: string) {
  if (!cond) throw new Error(msg);
}

check(secondsLeft(15_000, 0) === 15, "full time");
check(secondsLeft(15_000, 1) === 15, "rounds up");
check(secondsLeft(15_000, 999) === 15, "rounds up near a second");
check(secondsLeft(15_000, 1_000) === 14, "exact second");
check(secondsLeft(15_000, 14_001) === 1, "last partial second shows 1");
check(secondsLeft(15_000, 15_000) === 0, "zero at the deadline");
check(secondsLeft(15_000, 20_000) === 0, "clamped at 0");

// Keep answered in time.
check(onKeepResult(7, 7, true) === "close", "kept: close");
// Keep lost the race: the rate is already back.
check(onKeepResult(7, 7, false) === "alreadyReverted", "not kept: say so");
// A newer (chained) confirm is on screen, or none: the old answer is ignored.
check(onKeepResult(8, 7, true) === "ignore", "keep for an old confirm ignored");
check(onKeepResult(8, 7, false) === "ignore", "failed keep for an old confirm ignored");
check(onKeepResult(null, 7, false) === "ignore", "nothing shown");

// Plain timeout, no Keep pressed: close as before.
check(onReverted(7, 7, null, false) === "close", "timeout closes");
// The event for another confirm does not touch this one.
check(onReverted(8, 7, null, false) === "ignore", "event for an old confirm ignored");
check(onReverted(null, 7, null, false) === "ignore", "event with nothing shown");
// Order 1: the event arrives while Keep is in flight, then Keep answers false.
check(onReverted(7, 7, 7, false) === "alreadyReverted", "event during Keep");
check(onKeepResult(7, 7, false) === "alreadyReverted", "then Keep answers false");
// Order 2: Keep answers false first, then the event arrives.
check(onReverted(7, 7, null, true) === "alreadyReverted", "event after a false Keep");
// Keep in flight for a different token does not count.
check(onReverted(8, 8, 7, false) === "close", "keep for an old token");
