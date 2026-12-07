import type { TradeoffHint as TradeoffHintData } from "../bindings";

/** Informational note about what an option weakens or gives up. Never blocks anything. */
export function TradeoffHint({
  hint,
  compact = false,
}: {
  hint: TradeoffHintData | null | undefined;
  compact?: boolean;
}) {
  if (!hint) return null;
  return (
    <p className={`tradeoff ${compact ? "compact" : ""}`} role="note">
      <span className="tradeoff-label">Tradeoff</span> {hint.text}
    </p>
  );
}
