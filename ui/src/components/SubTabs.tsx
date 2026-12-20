import type { JSX, KeyboardEvent } from "react";
import { SUB_TABS, type SubPage } from "../lib/pages";

type Props = { sub: SubPage; onSelect: (s: SubPage) => void };

/** The second tab strip of the System hub, directly under the tab bar. */
export default function SubTabs({ sub, onSelect }: Props): JSX.Element {
  function onKeyDown(e: KeyboardEvent<HTMLDivElement>) {
    const keys = ["ArrowRight", "ArrowLeft", "Home", "End"];
    if (!keys.includes(e.key)) return;
    const els = Array.from(e.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]'));
    const at = els.indexOf(document.activeElement as HTMLElement);
    if (at < 0 || els.length === 0) return;
    e.preventDefault();
    const next = e.key === "Home" ? 0 : e.key === "End" ? els.length - 1 : (at + (e.key === "ArrowRight" ? 1 : -1) + els.length) % els.length;
    els[next].focus();
  }

  return (
    <nav className="subtabs">
      <div role="tablist" aria-label="System pages" onKeyDown={onKeyDown}>
        {SUB_TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            id={"subtab-" + t.id}
            className="subtab"
            aria-selected={t.id === sub}
            tabIndex={t.id === sub ? 0 : -1}
            data-subpage={t.id}
            data-label={t.label}
            title={t.description}
            onClick={() => onSelect(t.id)}
          >
            {t.label}
          </button>
        ))}
      </div>
    </nav>
  );
}
