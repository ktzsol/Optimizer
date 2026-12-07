import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { AlertDialog } from "./AlertDialog";
import { commands, type DisplayConfirm } from "../bindings";
import { DISPLAY_REVERTED_EVENT, TWEAKS_CHANGED_EVENT, onKeepResult, onReverted, secondsLeft } from "../lib/displayConfirm";
import { describeError } from "../lib/errors";
import { TWEAK_PROGRESS_EVENT, type TweakProgress } from "../lib/tweakProgress";

/** How long after the countdown ends the dialog waits for the backend before offering a manual revert. */
const STUCK_AFTER_MS = 10_000;

interface Shown {
  confirm: DisplayConfirm;
  deadline: number;
}

/** Asks "Keep this refresh rate?" after a run changed a monitor's rate. Mounted once in the app root. */
export function DisplayConfirmHost() {
  const [shown, setShown] = useState<Shown | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Keep was pressed too late: time ran out first and the previous rate is already back.
  const [alreadyReverted, setAlreadyReverted] = useState(false);
  const alreadyRevertedRef = useRef(false);
  // Keep worked on screen but the backend could not save it; the confirm is already cleared there.
  const [keptUnsaved, setKeptUnsaved] = useState(false);
  const keptUnsavedRef = useRef(false);
  // The token of a Keep that has been sent and not answered yet.
  const keepingTokenRef = useRef<number | null>(null);
  const shownRef = useRef<Shown | null>(null);
  const revertRef = useRef<HTMLButtonElement | null>(null);
  shownRef.current = shown;

  function markReverted(value: boolean) {
    alreadyRevertedRef.current = value;
    setAlreadyReverted(value);
  }

  function markKeptUnsaved(value: boolean) {
    keptUnsavedRef.current = value;
    setKeptUnsaved(value);
  }

  function close() {
    setShown(null);
    setBusy(false);
    setError(null);
    markReverted(false);
    markKeptUnsaved(false);
    window.dispatchEvent(new CustomEvent(TWEAKS_CHANGED_EVENT));
  }

  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    const track = (p: Promise<() => void>) => {
      p.then((un) => {
        if (disposed) un();
        else unlisteners.push(un);
      }).catch(() => {});
    };
    track(
      listen<TweakProgress>(TWEAK_PROGRESS_EVENT, (e) => {
        const p = e.payload;
        if (p.stage !== "displayConfirm") return;
        setShown({ confirm: p.confirm, deadline: Date.now() + p.confirm.seconds * 1000 });
        setNow(Date.now());
        setBusy(false);
        setError(null);
        markReverted(false);
        markKeptUnsaved(false);
        keepingTokenRef.current = null;
      }),
    );
    track(
      listen<number>(DISPLAY_REVERTED_EVENT, (e) => {
        if (keptUnsavedRef.current) return;
        const action = onReverted(
          shownRef.current?.confirm.token ?? null,
          e.payload,
          keepingTokenRef.current,
          alreadyRevertedRef.current,
        );
        if (action === "close") close();
        else if (action === "alreadyReverted") {
          markReverted(true);
          setBusy(false);
        }
      }),
    );
    return () => {
      disposed = true;
      for (const un of unlisteners) un();
    };
  }, []);

  const token = shown?.confirm.token;
  useEffect(() => {
    if (token === undefined) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    // Never "Keep": a stray Enter on a black screen must not keep the mode.
    revertRef.current?.focus();
    return () => window.clearInterval(timer);
  }, [token]);

  useEffect(() => {
    if (alreadyReverted || keptUnsaved) revertRef.current?.focus();
  }, [alreadyReverted, keptUnsaved]);

  if (!shown) return null;
  const left = secondsLeft(shown.deadline, now);
  const expired = left === 0;
  const stuck = expired && now - shown.deadline >= STUCK_AFTER_MS;

  function keep() {
    if (!shown) return;
    const keepToken = shown.confirm.token;
    keepingTokenRef.current = keepToken;
    setBusy(true);
    setError(null);
    const settle = () => {
      if (keepingTokenRef.current === keepToken) keepingTokenRef.current = null;
    };
    commands
      .keepDisplayMode(keepToken)
      .then((kept) => {
        settle();
        const action = onKeepResult(shownRef.current?.confirm.token ?? null, keepToken, kept);
        if (action === "close") close();
        else if (action === "alreadyReverted") {
          setBusy(false);
          markReverted(true);
        }
      })
      .catch((e: unknown) => {
        settle();
        setBusy(false);
        setError(describeError(e));
        if (shownRef.current?.confirm.token === keepToken) markKeptUnsaved(true);
      });
  }

  function revert() {
    if (!shown) return;
    setBusy(true);
    setError(null);
    commands
      .revertDisplayMode(shown.confirm.token)
      .then(close)
      .catch((e: unknown) => {
        setBusy(false);
        setError(describeError(e));
      });
  }

  return (
    <div
      style={{ position: "fixed", right: 16, bottom: 16, zIndex: 1000, width: 420, maxWidth: "calc(100vw - 32px)", boxSizing: "border-box" }}
    >
      <AlertDialog labelledBy="display-confirm-title" describedBy="display-confirm-body" onCancel={alreadyReverted || keptUnsaved ? close : revert} className="notice info">
        <h2 id="display-confirm-title" style={{ margin: "0 0 8px", fontSize: "1rem" }}>
          {keptUnsaved ? "Refresh rate kept" : alreadyReverted ? "Refresh rate put back" : "Keep this refresh rate?"}
        </h2>
        <p id="display-confirm-body" style={{ margin: "0 0 8px", overflowWrap: "anywhere" }}>
          {keptUnsaved
            ? "The new refresh rate stays on for now."
            : alreadyReverted
            ? "Time ran out, so the previous refresh rate was already put back."
            : expired
            ? stuck
              ? "Couldn't put the previous rate back automatically."
              : "Putting the previous rate back…"
            : `Your display goes back to its previous refresh rate in ${left} s.`}
        </p>
        {error && (
          <p role="alert" className="notice error" style={{ overflowWrap: "anywhere" }}>
            {error}
          </p>
        )}
        <div className="actions" style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
          {alreadyReverted || keptUnsaved ? (
            <button type="button" className="button primary" ref={revertRef} onClick={close}>
              OK
            </button>
          ) : (
            <>
              <button type="button" className="button" ref={revertRef} disabled={busy || (expired && !stuck)} onClick={revert}>
                Revert
              </button>
              <button type="button" className="button primary" disabled={busy || expired} onClick={keep}>
                Keep
              </button>
            </>
          )}
        </div>
      </AlertDialog>
    </div>
  );
}
