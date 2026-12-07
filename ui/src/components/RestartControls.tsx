import { useId, useState, type ReactNode } from "react";
import { commands } from "../bindings";
import { describeError } from "../lib/errors";
import { AlertDialog } from "./AlertDialog";

/** "Restart Explorer" and "Restart PC" buttons plus their confirm/status text. One call = one state. */
export function useRestartControls(opts: { disabled?: boolean; small?: boolean } = {}): {
  buttons: ReactNode;
  feedback: ReactNode;
} {
  const { disabled = false, small = false } = opts;
  const confirmId = useId();
  const [explorer, setExplorer] = useState<"idle" | "running" | "done">("idle");
  const [confirming, setConfirming] = useState(false);
  const [pcCalling, setPcCalling] = useState(false);
  const [pcDone, setPcDone] = useState(false);
  const [error, setError] = useState<string | null>(null);

  function restartExplorer() {
    setExplorer("running");
    setError(null);
    setPcDone(false);
    commands
      .restartExplorer()
      .then(() => setExplorer("done"))
      .catch((e: unknown) => {
        setExplorer("idle");
        setError(describeError(e));
      });
  }

  function openConfirm() {
    setError(null);
    setPcDone(false);
    setExplorer("idle");
    setConfirming(true);
  }

  function restartPc() {
    setPcCalling(true);
    setError(null);
    commands
      .restartPc()
      .then(() => {
        setConfirming(false);
        setPcDone(true);
      })
      .catch((e: unknown) => {
        setConfirming(false);
        setError(describeError(e));
      })
      .finally(() => setPcCalling(false));
  }

  const cls = small ? "button small" : "button";
  const running = explorer === "running";

  const buttons = (
    <>
      <button
        type="button"
        className={cls}
        disabled={disabled || running}
        title="Open File Explorer windows will close."
        onClick={restartExplorer}
      >
        {running ? "Restarting…" : "Restart Explorer"}
      </button>
      <button type="button" className={cls} disabled={disabled || running} onClick={openConfirm}>
        Restart PC&hellip;
      </button>
    </>
  );

  const showAny = confirming || pcDone || explorer === "done" || error !== null;
  const feedback = showAny ? (
    <>
      {confirming && (
        <AlertDialog
          labelledBy={confirmId}
          onCancel={() => !pcCalling && setConfirming(false)}
          className="notice confirm"
        >
          <p id={confirmId}>
            Restart the PC now? Save your work first. Apps with unsaved work can hold the restart up.
          </p>
          <div className="actions">
            <button type="button" className="button primary" disabled={pcCalling} onClick={restartPc}>
              Restart now
            </button>
            <button type="button" className="button" onClick={() => setConfirming(false)}>
              Cancel
            </button>
          </div>
        </AlertDialog>
      )}
      {pcDone && (
        <p role="status" className="muted-inline">
          Windows is restarting&hellip;
        </p>
      )}
      {explorer === "done" && (
        <p role="status" className="muted-inline">
          Explorer restarted.
        </p>
      )}
      {error && (
        <p role="alert" className="notice error">
          {error}
        </p>
      )}
    </>
  ) : null;

  return { buttons, feedback };
}
