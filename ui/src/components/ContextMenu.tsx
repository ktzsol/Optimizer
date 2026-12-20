import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

export type MenuItem =
  | { kind: "action"; label: string; disabled?: boolean; onSelect: () => void }
  | { kind: "radio"; label: string; checked: boolean; disabled?: boolean; onSelect: () => void }
  | { kind: "separator" }
  | { kind: "heading"; label: string }
  | { kind: "note"; label: string; title?: string };

type Props = {
  /** Where the pointer (or the row's bottom-left corner) was, in window coordinates. */
  x: number;
  y: number;
  items: MenuItem[];
  onClose: () => void;
  label: string;
};

const EDGE = 4;

/**
 * A right-click menu. It renders into `document.body` so no ancestor (a container query box, a transform) can become the
 * containing block of its fixed position, and it is kept fully inside the window. Keyboard: arrows, Home/End, Enter/Space,
 * Escape. It closes on an outside click, a blur, a resize, or any scroll, and after a selection.
 */
export default function ContextMenu({ x, y, items, onClose, label }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: x, top: y });
  // The element that had focus when the menu opened; Escape and selections hand focus back to it.
  const [opener] = useState<Element | null>(() => document.activeElement);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  const restoreFocus = () => {
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
  };

  // Measured before paint: keep the whole menu inside the window.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const { width, height } = el.getBoundingClientRect();
    const left = Math.max(EDGE, Math.min(x, window.innerWidth - width - EDGE));
    const top = Math.max(EDGE, Math.min(y, window.innerHeight - height - EDGE));
    setPos((p) => (p.left === left && p.top === top ? p : { left, top }));
  });

  const enabledItems = (): HTMLElement[] =>
    Array.from(ref.current?.querySelectorAll<HTMLElement>('[role="menuitem"],[role="menuitemradio"]') ?? []).filter(
      (el) => el.getAttribute("aria-disabled") !== "true",
    );

  useEffect(() => {
    const first = enabledItems()[0];
    (first ?? ref.current)?.focus({ preventScroll: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const close = () => closeRef.current();
    const onMouseDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) close();
    };
    const onScroll = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        closeRef.current();
        restoreFocus();
      }
    };
    document.addEventListener("mousedown", onMouseDown, true);
    document.addEventListener("scroll", onScroll, true);
    document.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", close);
    window.addEventListener("resize", close);
    return () => {
      document.removeEventListener("mousedown", onMouseDown, true);
      document.removeEventListener("scroll", onScroll, true);
      document.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", close);
      window.removeEventListener("resize", close);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function onKeyDown(e: React.KeyboardEvent) {
    const els = enabledItems();
    const at = els.indexOf(document.activeElement as HTMLElement);
    const focusAt = (i: number) => {
      if (els.length === 0) return;
      els[(i + els.length) % els.length].focus({ preventScroll: true });
    };
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        focusAt(at + 1);
        break;
      case "ArrowUp":
        e.preventDefault();
        focusAt(at < 0 ? -1 : at - 1);
        break;
      case "Home":
        e.preventDefault();
        focusAt(0);
        break;
      case "End":
        e.preventDefault();
        focusAt(els.length - 1);
        break;
      case "Enter":
      case " ":
        e.preventDefault();
        if (at >= 0) els[at].click();
        break;
      case "Tab":
        e.preventDefault();
        onClose();
        restoreFocus();
        break;
    }
  }

  function choose(item: Extract<MenuItem, { onSelect: () => void }>) {
    if (item.disabled) return;
    item.onSelect();
    onClose();
    restoreFocus();
  }

  return createPortal(
    <div
      ref={ref}
      role="menu"
      aria-label={label}
      className="ctx-menu"
      tabIndex={-1}
      style={{ left: pos.left, top: pos.top }}
      onKeyDown={onKeyDown}
      onContextMenu={(e) => e.preventDefault()}
    >
      {items.map((item, i) => {
        switch (item.kind) {
          case "separator":
            return <div key={i} role="separator" className="ctx-sep" />;
          case "heading":
            return (
              <div key={i} role="presentation" className="ctx-heading">
                {item.label}
              </div>
            );
          case "note":
            return (
              <div key={i} role="presentation" className="ctx-note" title={item.title}>
                {item.label}
              </div>
            );
          case "action":
            return (
              <div
                key={i}
                role="menuitem"
                tabIndex={-1}
                aria-disabled={item.disabled ? "true" : undefined}
                className={`ctx-item${item.disabled ? " disabled" : ""}`}
                onClick={() => choose(item)}
              >
                <span className="ctx-check" aria-hidden="true" />
                {item.label}
              </div>
            );
          case "radio":
            return (
              <div
                key={i}
                role="menuitemradio"
                tabIndex={-1}
                aria-checked={item.checked}
                aria-disabled={item.disabled ? "true" : undefined}
                className={`ctx-item${item.disabled ? " disabled" : ""}`}
                onClick={() => choose(item)}
              >
                <span className="ctx-check" aria-hidden="true">
                  {item.checked ? "✓" : ""}
                </span>
                {item.label}
              </div>
            );
        }
      })}
    </div>,
    document.body,
  );
}
