import { useState, type ReactNode } from "react";
import { commands } from "../bindings";
import { describeError } from "../lib/errors";
import { Button, Dialog, Notice } from "./ui";

/** "Restart Explorer" and "Restart PC" buttons plus their confirm/status text. One call = one state. */
export function useRestartControls(opts: { disabled?: boolean; small?: boolean } = {}): {
  buttons: ReactNode;
  feedback: ReactNode;
} {
  const { disabled = false, small = false } = opts;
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

  const size = small ? "small" : "regular";
  const running = explorer === "running";

  const buttons = (
    <>
      <Button
        size={size}
        disabled={disabled || running}
        title="Open File Explorer windows will close."
        onClick={restartExplorer}
      >
        {running ? "Restarting…" : "Restart Explorer"}
      </Button>
      <Button size={size} disabled={disabled || running} onClick={openConfirm}>
        Restart PC&hellip;
      </Button>
    </>
  );

  const showAny = confirming || pcDone || explorer === "done" || error !== null;
  const feedback = showAny ? (
    <>
      {confirming && (
        <Dialog
          title="Restart the PC now?"
          onCancel={() => !pcCalling && setConfirming(false)}
          actions={
            <>
              <Button variant="primary" disabled={pcCalling} onClick={restartPc}>
                Restart now
              </Button>
              <Button onClick={() => setConfirming(false)}>Cancel</Button>
            </>
          }
        >
          <p>Save your work first. Apps with unsaved work can hold the restart up.</p>
        </Dialog>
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
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}
    </>
  ) : null;

  return { buttons, feedback };
}
