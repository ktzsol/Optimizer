import { useEffect, useRef } from "react";

interface PollOptions {
  enabled: boolean;
  intervalMs: number;
  pauseWhenHidden?: boolean;
  /** Run the first tick right away (default true). */
  immediate?: boolean;
}

/**
 * Chained-timeout polling: the next tick is scheduled only after the previous one finished, so ticks
 * never overlap. A tick that throws stops the loop; callers should catch and set state themselves.
 */
export function usePoll(tick: () => Promise<void>, opts: PollOptions): void {
  const { enabled, intervalMs, pauseWhenHidden = false, immediate = true } = opts;
  const tickRef = useRef(tick);
  tickRef.current = tick;

  useEffect(() => {
    if (!enabled) return;
    let alive = true;
    let timer: number | undefined;
    let running = false;

    const clear = () => {
      if (timer !== undefined) {
        window.clearTimeout(timer);
        timer = undefined;
      }
    };
    const schedule = () => {
      clear();
      if (!alive || (pauseWhenHidden && document.hidden)) return;
      timer = window.setTimeout(run, intervalMs);
    };
    const run = () => {
      clear();
      if (!alive || running) return;
      running = true;
      tickRef.current().then(
        () => {
          running = false;
          if (alive) schedule();
        },
        () => {
          running = false;
        },
      );
    };
    const onVisibility = () => {
      if (!document.hidden && alive && !running) run();
    };

    if (pauseWhenHidden) document.addEventListener("visibilitychange", onVisibility);
    if (immediate) run();
    else schedule();
    return () => {
      alive = false;
      clear();
      if (pauseWhenHidden) document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [enabled, intervalMs, pauseWhenHidden, immediate]);
}
