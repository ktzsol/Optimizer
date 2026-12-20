import { useCallback, useState, type KeyboardEvent, type MouseEvent } from "react";

type Target<T> = { value: T; x: number; y: number };

/**
 * State for a ContextMenu that belongs to a row or item. Spread `bind(value)` onto the focusable row: a right click anchors the
 * menu at the pointer; the ContextMenu key and Shift+F10 (only when the row itself is the event target) anchor it at the row's
 * bottom-left corner.
 */
export function useContextMenu<T>(): {
  target: Target<T> | null;
  bind: (value: T) => { onContextMenu: (e: MouseEvent<HTMLElement>) => void; onKeyDown: (e: KeyboardEvent<HTMLElement>) => void };
  openAt: (value: T, x: number, y: number) => void;
  close: () => void;
} {
  const [target, setTarget] = useState<Target<T> | null>(null);
  const openAt = useCallback((value: T, x: number, y: number) => setTarget({ value, x, y }), []);
  const close = useCallback(() => setTarget(null), []);
  const bind = useCallback(
    (value: T) => ({
      onContextMenu: (e: MouseEvent<HTMLElement>) => {
        e.preventDefault();
        if (e.button === 2) {
          setTarget({ value, x: e.clientX, y: e.clientY });
        } else {
          const r = e.currentTarget.getBoundingClientRect();
          setTarget({ value, x: r.left, y: r.bottom });
        }
      },
      onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
        if (e.target !== e.currentTarget) return;
        if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
          e.preventDefault();
          const r = e.currentTarget.getBoundingClientRect();
          setTarget({ value, x: r.left, y: r.bottom });
        }
      },
    }),
    [],
  );
  return { target, bind, openAt, close };
}
