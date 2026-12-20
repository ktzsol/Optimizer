import { useLayoutEffect, useRef, useState, type JSX, type KeyboardEvent } from "react";
import ContextMenu, { type MenuItem } from "./ContextMenu";
import { useMenuButton } from "./ui/useMenuButton";
import { GROUPS, TABS, fitTabs, type Page, type TabItem } from "../lib/pages";

type Props = { page: Page; onSelect: (p: Page) => void; mode: string };

type Metrics = { widths: number[]; moreWidth: number; gap: number };

/** Natural widths of every tab (with the separator drawn before it), measured on the hidden copy. */
function measureTabs(measure: HTMLElement, tabs: HTMLElement): Metrics | null {
  const gap = parseFloat(getComputedStyle(tabs).columnGap) || 0;
  const widths: number[] = [];
  let moreWidth = 0;
  let pending = 0;
  for (const child of Array.from(measure.children) as HTMLElement[]) {
    const w = child.getBoundingClientRect().width;
    if (child.classList.contains("tab-sep")) {
      const cs = getComputedStyle(child);
      pending += w + (parseFloat(cs.marginLeft) || 0) + (parseFloat(cs.marginRight) || 0) + gap;
    } else if (child.classList.contains("tab-more")) {
      moreWidth = Math.ceil(w);
    } else {
      widths.push(Math.ceil(w + pending));
      pending = 0;
    }
  }
  if (widths.length !== TABS.length) return null;
  return { widths, moreWidth, gap };
}

/** Whether a separator is drawn before this tab: it is the first of its group. */
function startsGroup(tabs: TabItem[], i: number): boolean {
  return i > 0 && tabs[i].group !== tabs[i - 1].group;
}

function tabClass(t: TabItem): string {
  return "tab" + (t.id === "dashboard" ? " tab-overview" : "");
}

/** The tab bar: Overview first, the rest in order, and a More menu for whatever does not fit. */
export default function TabBar({ page, onSelect, mode }: Props): JSX.Element {
  // null until the first measurement: every tab is rendered so More never flashes at wide sizes.
  const [count, setCount] = useState<number | null>(null);
  const tabsRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLDivElement>(null);
  const metrics = useRef<Metrics | null>(null);
  const more = useMenuButton();

  useLayoutEffect(() => {
    const tabs = tabsRef.current;
    const measure = measureRef.current;
    if (!tabs || !measure) return;
    let alive = true;

    const recompute = () => {
      if (!alive) return;
      if (!metrics.current) metrics.current = measureTabs(measure, tabs);
      const m = metrics.current;
      if (!m) return;
      const cs = getComputedStyle(tabs);
      const available = Math.floor(tabs.clientWidth - (parseFloat(cs.paddingLeft) || 0) - (parseFloat(cs.paddingRight) || 0));
      const n = fitTabs(m.widths, available, m.moreWidth, m.gap);
      setCount((prev) => (prev === n ? prev : n));
    };

    recompute();
    const observer = new ResizeObserver(recompute);
    observer.observe(tabs);
    // Web fonts change natural widths: measure again once they are in.
    void document.fonts?.ready.then(() => {
      metrics.current = null;
      recompute();
    });
    return () => {
      alive = false;
      observer.disconnect();
    };
  }, []);

  const shown = count === null ? TABS.length : count;
  const visibleTabs = TABS.slice(0, shown);
  const hiddenTabs = TABS.slice(shown);
  const currentHidden = hiddenTabs.some((t) => t.id === page);
  const currentTab = TABS.find((t) => t.id === page);

  const moreItems: MenuItem[] = [];
  for (const g of GROUPS) {
    const inGroup = hiddenTabs.filter((t) => t.group === g.id);
    if (inGroup.length === 0) continue;
    if (moreItems.length > 0) moreItems.push({ kind: "separator" });
    moreItems.push({ kind: "heading", label: g.title });
    for (const t of inGroup) moreItems.push({ kind: "radio", label: t.label, checked: t.id === page, onSelect: () => onSelect(t.id) });
  }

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
    <header className="tabbar">
      <div ref={tabsRef} className="tabbar-tabs" role="tablist" aria-label="Pages" onKeyDown={onKeyDown}>
        {visibleTabs.map((t, i) => (
          <TabFragment key={t.id} separator={startsGroup(TABS, i)}>
            <button
              type="button"
              role="tab"
              id={"tab-" + t.id}
              className={tabClass(t)}
              aria-selected={t.id === page}
              tabIndex={t.id === page ? 0 : -1}
              data-page={t.id}
              title={t.description}
              onClick={() => onSelect(t.id)}
            >
              {t.label}
            </button>
          </TabFragment>
        ))}
        {hiddenTabs.length > 0 && (
          <button
            type="button"
            role="tab"
            className="tab tab-more"
            data-tabs-more=""
            aria-selected={currentHidden}
            tabIndex={currentHidden ? 0 : -1}
            {...more.buttonProps}
          >
            <span className="tab-more-label">{currentHidden && currentTab ? currentTab.label : "More"}</span>
            <span className="tab-more-chevron" aria-hidden="true">
              ⌄
            </span>
          </button>
        )}
      </div>
      <span className="tabbar-mode">{mode}</span>
      {/* Hidden copy of every tab at its widest (selected) look: the fit is measured here so it never depends on the selection. */}
      <div ref={measureRef} className="tabbar-measure" aria-hidden="true" inert>
        {TABS.map((t, i) => (
          <TabFragment key={t.id} separator={startsGroup(TABS, i)}>
            <button type="button" tabIndex={-1} className={tabClass(t)}>
              {t.label}
            </button>
          </TabFragment>
        ))}
        <button type="button" tabIndex={-1} className="tab tab-more">
          <span className="tab-more-label">More</span>
          <span className="tab-more-chevron">⌄</span>
        </button>
      </div>
      {more.anchor && hiddenTabs.length > 0 && (
        <ContextMenu x={more.anchor.x} y={more.anchor.y} items={moreItems} onClose={more.close} label="More pages" />
      )}
    </header>
  );
}

function TabFragment({ separator, children }: { separator: boolean; children: JSX.Element }) {
  return (
    <>
      {separator && <span className="tab-sep" aria-hidden="true" />}
      {children}
    </>
  );
}
