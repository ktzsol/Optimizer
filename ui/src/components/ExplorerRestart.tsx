import { useState } from "react";
import { commands } from "../bindings";
import { describeError } from "../lib/errors";
import { EXPLORER_RESTART_TEXT } from "../lib/tweakText";

/** The "restart File Explorer" notice with its own busy/error/done state. */
export function ExplorerRestart() {
  const [state, setState] = useState<"idle" | "restarting" | "done">("idle");
  const [error, setError] = useState<string | null>(null);

  function restart() {
    setState("restarting");
    setError(null);
    commands
      .restartExplorer()
      .then(() => setState("done"))
      .catch((e: unknown) => {
        setState("idle");
        setError(describeError(e));
      });
  }

  return (
    <>
      {state === "done" ? (
        <p>Explorer restarted.</p>
      ) : (
        <p>
          {EXPLORER_RESTART_TEXT}{" "}
          <button type="button" className="button small" disabled={state === "restarting"} onClick={restart}>
            {state === "restarting" ? "Restarting..." : "Restart Explorer"}
          </button>
        </p>
      )}
      {error && <p className="result bad">{error}</p>}
    </>
  );
}
