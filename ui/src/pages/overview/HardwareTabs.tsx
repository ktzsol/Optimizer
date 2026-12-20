import type { JSX, KeyboardEvent } from "react";
import type { HwTab } from "../../lib/hardwareModel";

type Props = {
  tabs: HwTab[];
  selected: string;
  onSelect: (id: string) => void;
};

/** The hardware tab strip: one tab per component with a one-line live summary. Tabs wrap onto more rows instead of overflowing. */
export default function HardwareTabs({ tabs, selected, onSelect }: Props): JSX.Element {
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
    <div className="hw-tabs" role="tablist" aria-label="Hardware" onKeyDown={onKeyDown}>
      {tabs.map((t, i) => (
        <button
          key={t.id}
          type="button"
          role="tab"
          id={`hw-tab-${i}`}
          className="hw-tab"
          data-hw={t.id}
          aria-selected={t.id === selected}
          tabIndex={t.id === selected ? 0 : -1}
          title={t.title}
          onClick={() => onSelect(t.id)}
        >
          <span className="hw-tab-label">{t.label}</span>
          <span className="hw-tab-summary">{t.summary}</span>
        </button>
      ))}
    </div>
  );
}
