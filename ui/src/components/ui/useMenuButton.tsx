import { useRef, useState, type KeyboardEvent } from "react";

/**
 * Opens a ContextMenu below a button (x = button left, y = button bottom + 4) on click, Enter, Space and ArrowDown.
 * ContextMenu closes itself on any outside mousedown, which would make a click on the button while the menu is open close
 * and immediately reopen it; the pointerdown handler remembers that the menu was open so the click only closes it.
 */
export function useMenuButton() {
  const ref = useRef<HTMLButtonElement>(null);
  const [anchor, setAnchor] = useState<{ x: number; y: number } | null>(null);
  const closedByPointer = useRef(false);

  function open() {
    const r = ref.current?.getBoundingClientRect();
    if (r) setAnchor({ x: r.left, y: r.bottom + 4 });
  }

  const buttonProps = {
    ref,
    "aria-haspopup": "menu" as const,
    "aria-expanded": anchor !== null,
    onPointerDown: () => {
      closedByPointer.current = anchor !== null;
    },
    onKeyDown: (e: KeyboardEvent<HTMLButtonElement>) => {
      closedByPointer.current = false;
      if (e.key === "ArrowDown") {
        e.preventDefault();
        open();
      }
    },
    onClick: () => {
      if (closedByPointer.current) {
        closedByPointer.current = false;
        return;
      }
      open();
    },
  };

  return { anchor, close: () => setAnchor(null), buttonProps };
}
