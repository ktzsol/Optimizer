import type { ReactNode } from "react";
import type { JournalEntry } from "../bindings";
import { formatStart } from "../lib/format";
import { historyStatusLabel } from "../lib/tweakText";

/** Recent-changes list shared by the pages that keep a journal. */
export function JournalList({
  entries,
  error,
  emptyText,
  title,
  statusLabel = historyStatusLabel,
  ariaLabel,
  renderAction,
}: {
  entries: JournalEntry[] | null;
  error: string | null;
  emptyText: string;
  title: (e: JournalEntry) => string;
  statusLabel?: (status: string) => string;
  ariaLabel?: string;
  /** Optional per-row control (e.g. Undo), rendered at the end of the row. */
  renderAction?: (e: JournalEntry) => ReactNode;
}) {
  return (
    <ul className="journal" aria-label={ariaLabel}>
      {error ? (
        <li className="result bad">{error}</li>
      ) : entries === null ? (
        <li className="muted">Loading...</li>
      ) : entries.length === 0 ? (
        <li className="muted">{emptyText}</li>
      ) : (
        entries.map((h) => (
          <li key={h.id}>
            <span className={`chip ${h.status === "ok" ? "new" : "changed"}`}>{statusLabel(h.status)}</span>{" "}
            <time>{formatStart(h.at)}</time> {title(h)}
            {h.message ? ` (${h.message})` : ""}
            {renderAction && <> {renderAction(h)}</>}
          </li>
        ))
      )}
    </ul>
  );
}
