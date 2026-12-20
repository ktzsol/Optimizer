import { Fragment, useId, type HTMLAttributes, type ReactNode } from "react";
import { cx } from "./Button";

export function PageHeader({ title, actions, children }: { title: string; actions?: ReactNode; children?: ReactNode }) {
  return (
    <header className="page-header">
      <h1>{title}</h1>
      {actions && <div className="page-actions">{actions}</div>}
      {children && <div className="page-intro">{children}</div>}
    </header>
  );
}

export function Section({ title, actions, id, children }: { title: string; actions?: ReactNode; id?: string; children: ReactNode }) {
  const headingId = useId();
  return (
    <section id={id} className="section" aria-labelledby={headingId}>
      <div className="section-header">
        <h2 id={headingId}>{title}</h2>
        {actions && <div className="page-actions">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

type CardProps = Omit<HTMLAttributes<HTMLElement>, "title"> & {
  title?: ReactNode;
  status?: ReactNode;
  action?: ReactNode;
  headingLevel?: 2 | 3;
};

export function Card({ title, status, action, headingLevel = 2, className, children, ...rest }: CardProps) {
  const Heading = headingLevel === 3 ? "h3" : "h2";
  const hasHeader = title !== undefined || status !== undefined || action !== undefined;
  return (
    <div className={cx("card", className)} {...rest}>
      {hasHeader && (
        <div className="card-header">
          {title !== undefined && <Heading className="card-title">{title}</Heading>}
          {status}
          {action && <div className="card-action">{action}</div>}
        </div>
      )}
      <div className="card-body">{children}</div>
    </div>
  );
}

export function Group({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx("group", className)} {...rest} />;
}

export function GroupRow({ label, children, className, ...rest }: { label: ReactNode; children?: ReactNode } & Omit<HTMLAttributes<HTMLDivElement>, "children">) {
  return (
    <div className={cx("group-row", className)} {...rest}>
      <div className="group-label">{label}</div>
      {children !== undefined && children !== null && <div className="group-value">{children}</div>}
    </div>
  );
}

export function KeyValue({ rows, className, ...rest }: { rows: { label: ReactNode; value: ReactNode }[] } & HTMLAttributes<HTMLDListElement>) {
  return (
    <dl className={cx("kv", className)} {...rest}>
      {rows.map((r, i) => (
        <Fragment key={i}>
          <dt>{r.label}</dt>
          <dd>{r.value}</dd>
        </Fragment>
      ))}
    </dl>
  );
}

export function Toolbar({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx("toolbar", className)} {...rest} />;
}

export function TableScroll({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx("table-scroll", className)} {...rest} />;
}
