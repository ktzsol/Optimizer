import { useId, type HTMLAttributes, type ReactNode } from "react";
import { AlertDialog } from "../AlertDialog";
import { cx } from "./Button";

const NOTICE_TONE = { warning: "", error: "error", info: "info", success: "success" } as const;

export function Notice({
  tone = "warning",
  className,
  children,
  ...rest
}: { tone?: "warning" | "error" | "info" | "success"; role?: "alert" | "status" | "note"; children: ReactNode } & Omit<HTMLAttributes<HTMLDivElement>, "role">) {
  return (
    <div className={cx("notice", NOTICE_TONE[tone], className)} {...rest}>
      {children}
    </div>
  );
}

/** An inline confirmation block: the existing AlertDialog (focus in and out, Escape cancels) with the dialog look. */
export function Dialog({
  title,
  tone = "default",
  onCancel,
  actions,
  children,
}: {
  title: ReactNode;
  tone?: "default" | "danger";
  onCancel: () => void;
  actions: ReactNode;
  children?: ReactNode;
}) {
  const id = useId();
  const titleId = `${id}-title`;
  const bodyId = `${id}-body`;
  const hasBody = children !== undefined && children !== null && children !== false;
  return (
    <AlertDialog labelledBy={titleId} describedBy={hasBody ? bodyId : undefined} onCancel={onCancel} className={cx("dialog", tone === "danger" && "danger")}>
      <h2 id={titleId} className="dialog-title">
        {title}
      </h2>
      {hasBody && (
        <div id={bodyId} className="dialog-body">
          {children}
        </div>
      )}
      <div className="dialog-actions">{actions}</div>
    </AlertDialog>
  );
}

export function Pill({ tone = "neutral", dot, children, title }: { tone?: "good" | "warn" | "bad" | "neutral"; dot?: boolean; children: ReactNode; title?: string }) {
  return (
    <span className={cx("pill", tone)} title={title}>
      {dot && <span className="pill-dot" aria-hidden="true" />}
      {children}
    </span>
  );
}

export function Badge({ tone, children }: { tone: "low" | "medium" | "high" | "neutral"; children: ReactNode }) {
  return <span className={cx("badge", tone)}>{children}</span>;
}

export function Chip({ tone = "plain", title, children }: { tone?: "new" | "changed" | "plain"; title?: string; children: ReactNode }) {
  return (
    <span className={cx("chip", tone)} title={title}>
      {children}
    </span>
  );
}

/** `value` is 0..1 (null shows an indeterminate bar); assistive tech hears it on a 0..100 scale. */
export function ProgressBar({
  value,
  tone = "default",
  role = "progressbar",
  "aria-label": ariaLabel,
  "aria-valuetext": ariaValueText,
}: {
  value: number | null;
  tone?: "default" | "warn" | "bad";
  "aria-label": string;
  "aria-valuetext"?: string;
  role?: "progressbar" | "meter";
}) {
  const clamped = value === null ? null : Math.min(1, Math.max(0, value));
  return (
    <div
      className={cx("progress", tone !== "default" && tone, clamped === null && "indeterminate")}
      role={role}
      aria-label={ariaLabel}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={clamped === null ? undefined : Math.round(clamped * 100)}
      aria-valuetext={ariaValueText}
    >
      <div className="progress-fill" style={clamped === null ? undefined : { width: `${clamped * 100}%` }} />
    </div>
  );
}
