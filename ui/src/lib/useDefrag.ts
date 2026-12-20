import { useEffect, useRef, useState } from "react";
import { commands, type DefragStatus } from "../bindings";
import { describeError } from "./errors";
import { usePoll } from "./usePoll";

export type DefragError = { driveId: string; message: string };

/**
 * The Defragment job shared by whatever page lists drives. While `active` it picks up a job that is still running (or just finished),
 * polls it every 2 s, and calls `onDone` when a poll sees it finished. `ask` opens the confirmation for one drive, `start` begins the job.
 */
export function useDefrag(
  active: boolean,
  onDone: () => void,
): {
  status: DefragStatus | null;
  running: boolean;
  error: DefragError | null;
  confirmId: string | null;
  ask: (driveId: string) => void;
  cancel: () => void;
  start: (driveId: string) => void;
} {
  const [defrag, setDefrag] = useState<DefragStatus | null>(null);
  const [defragError, setDefragError] = useState<DefragError | null>(null);
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // Picks up a job that is still running (or just finished) when the user comes back to the page.
  useEffect(() => {
    if (!active) return;
    commands.defragStatus().then(
      (st) => {
        if (mounted.current) setDefrag(st);
      },
      () => {},
    );
  }, [active]);
  usePoll(
    async () => {
      try {
        const st = await commands.defragStatus();
        if (!mounted.current) return;
        setDefrag(st);
        if (st?.state === "done") onDone();
      } catch {
        // Keep the old state; the next tick tries again.
      }
    },
    { enabled: active && defrag?.state === "running", intervalMs: 2000, pauseWhenHidden: true, immediate: false },
  );

  function ask(driveId: string) {
    setConfirmId(driveId);
    setDefragError(null);
  }

  function start(driveId: string) {
    setConfirmId(null);
    setDefragError(null);
    commands.startDefrag(driveId).then(
      () => {
        if (!mounted.current) return;
        // Show the job at once, which also turns the status poll on; the real status replaces it below.
        setDefrag({ driveId, state: "running", percent: null, error: null });
        commands.defragStatus().then(
          (st) => {
            if (mounted.current && st !== null) setDefrag(st);
          },
          () => {
            // The poll retries.
          },
        );
      },
      (e: unknown) => {
        if (mounted.current) setDefragError({ driveId, message: describeError(e) });
      },
    );
  }

  return {
    status: defrag,
    running: defrag?.state === "running",
    error: defragError,
    confirmId,
    ask,
    cancel: () => setConfirmId(null),
    start,
  };
}
