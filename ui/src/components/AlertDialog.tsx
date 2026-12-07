import { useEffect, useRef, type ReactNode } from "react";

/** Modal-style confirmation block: takes focus on open, gives it back on close, Escape cancels. */
export function AlertDialog({
  labelledBy,
  describedBy,
  onCancel,
  className = "notice info",
  children,
}: {
  labelledBy: string;
  describedBy?: string;
  onCancel: () => void;
  className?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    ref.current?.focus();
    return () => {
      if (previous && document.contains(previous)) previous.focus();
    };
  }, []);
  return (
    <div
      ref={ref}
      tabIndex={-1}
      className={className}
      role="alertdialog"
      aria-modal="true"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      onKeyDown={(e) => {
        if (e.key === "Escape") onCancel();
      }}
    >
      {children}
    </div>
  );
}
