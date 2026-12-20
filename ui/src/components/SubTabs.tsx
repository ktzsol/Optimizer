import type { JSX, KeyboardEvent } from "react";
import type { SubTabItem } from "../lib/pages";

type Props<T extends string> = {
  tabs: SubTabItem<T>[];
  selected: T;
  onSelect: (id: T) => void;
  /** The aria-label of the tablist. */
  label: string;
};

/** The second tab strip of a hub (System, Storage), directly under the tab bar. */
export default function SubTabs<T extends string>({ tabs, selected, onSelect, label }: Props<T>): JSX.Element {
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
      <div role="tablist" aria-label={label} onKeyDown={onKeyDown}>
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            id={"subtab-" + t.id}
            className="subtab"
            aria-selected={t.id === selected}
            tabIndex={t.id === selected ? 0 : -1}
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
