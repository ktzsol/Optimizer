import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { commands, type ServiceInfo, type ServicesList } from "../bindings";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
import { Button, Chip, Notice, PageHeader, SearchField, SelectMenu, SortHeader, TableScroll, Toolbar, useContextMenu } from "../components/ui";
import { describeError } from "../lib/errors";
import {
  START_TYPE_CHOICES,
  errorMessage,
  filterServices,
  menuState,
  sortServices,
  startTypeLabel,
  statusLabel,
  statusTone,
  summaryText,
  type SortKey,
  type StatusFilter,
} from "../lib/servicesModel";
import { useLatestRequest } from "../lib/useLatestRequest";
import { usePoll } from "../lib/usePoll";

const POLL_MS = 3000;

const COLUMNS: { key: SortKey; label: string; cell: string; num?: boolean }[] = [
  { key: "display", label: "Service", cell: "svc-c-display" },
  { key: "name", label: "Name", cell: "svc-c-name" },
  { key: "pid", label: "PID", cell: "svc-c-pid", num: true },
  { key: "status", label: "Status", cell: "svc-c-status" },
  { key: "startType", label: "Startup type", cell: "svc-c-start" },
  { key: "description", label: "Description", cell: "svc-c-desc" },
];

export default function Services() {
  const [list, setList] = useState<ServicesList | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [sortKey, setSortKey] = useState<SortKey>("display");
  const [descending, setDescending] = useState(false);
  const [busy, setBusy] = useState<ReadonlySet<string>>(() => new Set<string>());
  const busyRef = useRef<Set<string>>(new Set());
  const menu = useContextMenu<string>();
  const { target: menuTarget, close: closeMenu } = menu;
  const [adminBusy, setAdminBusy] = useState(false);
  const [adminError, setAdminError] = useState<string | null>(null);
  const begin = useLatestRequest();

  // Never throws, so the poll keeps going; an older response can't overwrite a newer one.
  const load = useCallback(async () => {
    const current = begin();
    try {
      const result = await commands.listServices();
      if (!current()) return;
      setList(result);
      setLoadError(null);
    } catch (e: unknown) {
      if (!current()) return;
      setLoadError(errorMessage(e));
    }
  }, [begin]);

  usePoll(load, { enabled: true, intervalMs: POLL_MS, pauseWhenHidden: true });

  const services = list?.services ?? null;
  const elevated = list?.elevated ?? null;

  const visible = useMemo(
    () => sortServices(filterServices(services ?? [], query, statusFilter), sortKey, descending),
    [services, query, statusFilter, sortKey, descending],
  );
  const filtering = query.trim() !== "" || statusFilter !== "all";

  const run = useCallback(
    async (name: string, call: () => Promise<ServiceInfo>) => {
      if (busyRef.current.has(name)) return;
      busyRef.current.add(name);
      setBusy(new Set(busyRef.current));
      setActionError(null);
      let info: ServiceInfo | null = null;
      let failure: string | null = null;
      try {
        info = await call();
      } catch (e: unknown) {
        failure = errorMessage(e);
      }
      // A poll still in flight predates this result: drop it, then show the result and refetch.
      begin();
      if (info) {
        const row = info;
        setList((prev) => (prev ? { ...prev, services: prev.services.map((s) => (s.name === row.name ? row : s)) } : prev));
      }
      if (failure !== null) setActionError(failure);
      busyRef.current.delete(name);
      setBusy(new Set(busyRef.current));
      void load();
    },
    [begin, load],
  );

  const restartAdmin = useCallback(() => {
    setAdminBusy(true);
    setAdminError(null);
    commands
      .restartAsAdmin()
      .catch((e: unknown) => {
        const text = describeError(e);
        setAdminError(/cancelled/i.test(text) ? "Cancelled" : text);
      })
      .finally(() => setAdminBusy(false));
  }, []);

  function sortBy(key: SortKey) {
    if (key === sortKey) {
      setDescending((d) => !d);
    } else {
      setSortKey(key);
      setDescending(false);
    }
  }

  const menuRow = menuTarget && services ? services.find((s) => s.name === menuTarget.value) : undefined;
  // The row can vanish between polls (the service was removed): close its menu with it.
  useEffect(() => {
    if (menuTarget && services && !menuRow) closeMenu();
  }, [menuTarget, services, menuRow, closeMenu]);

  function menuItems(row: ServiceInfo): MenuItem[] {
    const state = menuState(row, elevated, busy.has(row.name));
    const act = (action: "start" | "stop" | "restart") => () => void run(row.name, () => commands.controlService(row.name, action));
    const items: MenuItem[] = [
      { kind: "action", label: "Start", disabled: !state.start, onSelect: act("start") },
      { kind: "action", label: "Stop", disabled: !state.stop, onSelect: act("stop") },
      { kind: "action", label: "Restart", disabled: !state.restart, onSelect: act("restart") },
      { kind: "separator" },
      { kind: "heading", label: "Startup type" },
      ...START_TYPE_CHOICES.map(
        ({ choice, label }): MenuItem => ({
          kind: "radio",
          label,
          checked: state.current === choice,
          disabled: !state.startTypes,
          onSelect: () => {
            if (state.current !== choice) void run(row.name, () => commands.setServiceStartType(row.name, choice));
          },
        }),
      ),
    ];
    if (state.note) items.push({ kind: "note", label: state.note, title: row.actionsBlockedReason ?? row.startTypeBlockedReason ?? undefined });
    return items;
  }

  const dotTone = { running: "good", pending: "warn", stopped: "neutral" } as const;

  return (
    <section className="page page-fill services">
      <PageHeader title="Services">
        Every Windows service: start, stop or change how it starts. Starting, stopping and changing services requires administrator rights.
      </PageHeader>

      {list?.elevated === false && (
        <Notice>
          Not running as administrator: you can review every service, but can&rsquo;t start, stop or change them.{" "}
          <Button disabled={adminBusy} onClick={restartAdmin}>
            {adminBusy ? "Waiting..." : "Restart as administrator"}
          </Button>
          {adminError && (
            <span role="alert" className="result bad">
              {" "}
              {adminError}
            </span>
          )}
        </Notice>
      )}
      {loadError && (
        <Notice tone="error" role="alert">
          {loadError}
        </Notice>
      )}
      {actionError && (
        <Notice tone="error" role="alert">
          {actionError}{" "}
          <Button size="small" onClick={() => setActionError(null)}>
            Dismiss
          </Button>
        </Notice>
      )}

      <Toolbar>
        <SearchField placeholder="Search name, description or PID" aria-label="Search services" value={query} onChange={(e) => setQuery(e.currentTarget.value)} />
        <SelectMenu
          aria-label="Status"
          value={statusFilter}
          onChange={setStatusFilter}
          options={[
            { value: "all", label: "All statuses" },
            { value: "running", label: "Running" },
            { value: "stopped", label: "Stopped" },
          ]}
        />
      </Toolbar>

      {services === null ? (
        !loadError && <p className="muted">Loading services…</p>
      ) : (
        <>
          <TableScroll className="svc-scroll">
            <table className="svc-table">
              <colgroup>
                {COLUMNS.map((c) => (
                  <col key={c.key} className={c.cell} />
                ))}
              </colgroup>
              <thead>
                <tr>
                  {COLUMNS.map((c) => (
                    <SortHeader
                      key={c.key}
                      className={`${c.cell}${c.num ? " num" : ""}`}
                      label={c.label}
                      sortKey={c.key}
                      activeKey={sortKey}
                      descending={descending}
                      onSort={sortBy}
                    />
                  ))}
                </tr>
              </thead>
              <tbody>
                {visible.map((s) => {
                  const tone = statusTone(s.status);
                  return (
                    <tr key={s.name} data-service={s.name} tabIndex={0} className={`svc-row${menuTarget?.value === s.name ? " open" : ""}`} {...menu.bind(s.name)}>
                      <td className="svc-c-display" title={s.displayName}>
                        <div className="svc-cell-flex">
                          <span className="svc-name-text">{s.displayName}</span>
                          {s.managedBy && <Chip title={`Managed by the tweak “${s.managedBy}”`}>tweak</Chip>}
                        </div>
                      </td>
                      <td className="svc-c-name muted-inline" title={s.name}>
                        {s.name}
                      </td>
                      <td className="svc-c-pid num">{s.pid ?? ""}</td>
                      <td className="svc-c-status">
                        <span className={`dot ${dotTone[tone]}`} aria-hidden="true" />
                        {statusLabel(s.status)}
                        {busy.has(s.name) && <span className="muted-inline"> Working…</span>}
                      </td>
                      <td className={`svc-c-start${s.startType === "disabled" ? " svc-warn" : ""}`}>{startTypeLabel(s.startType)}</td>
                      <td className="svc-c-desc muted-inline" title={s.description ?? undefined}>
                        {s.description ?? ""}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {visible.length === 0 && <p className="muted pad">No services match.</p>}
          </TableScroll>
          <p className="muted svc-footer">{summaryText(services, visible.length, filtering)}</p>
        </>
      )}

      {menuTarget && menuRow && (
        <ContextMenu
          key={`${menuTarget.value}:${menuTarget.x}:${menuTarget.y}`}
          x={menuTarget.x}
          y={menuTarget.y}
          items={menuItems(menuRow)}
          onClose={closeMenu}
          label={`${menuRow.displayName} actions`}
        />
      )}
    </section>
  );
}
