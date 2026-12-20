import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { commands, type ServiceInfo, type ServicesList } from "../bindings";
import ContextMenu, { type MenuItem } from "../components/ContextMenu";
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

type OpenMenu = { name: string; x: number; y: number };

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
  const [menu, setMenu] = useState<OpenMenu | null>(null);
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

  const menuRow = menu && services ? services.find((s) => s.name === menu.name) : undefined;
  // The row can vanish between polls (the service was removed): close its menu with it.
  useEffect(() => {
    if (menu && services && !menuRow) setMenu(null);
  }, [menu, services, menuRow]);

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
    if (state.note) items.push({ kind: "note", label: state.note, title: row.startTypeBlockedReason ?? undefined });
    return items;
  }

  function header({ key, label, cell, num }: (typeof COLUMNS)[number]) {
    const active = key === sortKey;
    return (
      <th key={key} className={`${cell}${num ? " num" : ""}`} aria-sort={active ? (descending ? "descending" : "ascending") : "none"}>
        <button type="button" className="th-button" onClick={() => sortBy(key)}>
          {label}
          {active ? (descending ? " ▼" : " ▲") : ""}
        </button>
      </th>
    );
  }

  return (
    <section>
      <h1>Services</h1>
      <p className="muted">Every Windows service: start, stop or change how it starts.</p>
      <p className="muted">Starting, stopping and changing services requires administrator rights.</p>

      {list?.elevated === false && (
        <p className="notice">
          Not running as administrator: you can review every service, but can&rsquo;t start, stop or change them.{" "}
          <button type="button" className="button" disabled={adminBusy} onClick={restartAdmin}>
            {adminBusy ? "Waiting..." : "Restart as administrator"}
          </button>
          {adminError && (
            <span role="alert" className="result bad">
              {" "}
              {adminError}
            </span>
          )}
        </p>
      )}
      {loadError && (
        <p role="alert" className="notice error">
          {loadError}
        </p>
      )}
      {actionError && (
        <p role="alert" className="notice error">
          {actionError}{" "}
          <button type="button" className="button small" onClick={() => setActionError(null)}>
            Dismiss
          </button>
        </p>
      )}

      <div className="toolbar">
        <input
          type="search"
          placeholder="Search name, description or PID"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Search services"
        />
        <select value={statusFilter} onChange={(e) => setStatusFilter(e.currentTarget.value as StatusFilter)} aria-label="Status">
          <option value="all">All statuses</option>
          <option value="running">Running</option>
          <option value="stopped">Stopped</option>
        </select>
      </div>

      {services === null ? (
        !loadError && <p className="muted">Loading services…</p>
      ) : (
        <>
          <div className="svc-wrap">
            <table className="svc-table">
              <colgroup>
                {COLUMNS.map((c) => (
                  <col key={c.key} className={c.cell} />
                ))}
              </colgroup>
              <thead>
                <tr>{COLUMNS.map(header)}</tr>
              </thead>
              <tbody>
                {visible.map((s) => {
                  const tone = statusTone(s.status);
                  return (
                    <tr
                      key={s.name}
                      tabIndex={0}
                      className={`svc-row${menu?.name === s.name ? " open" : ""}`}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        if (e.button === 2) {
                          setMenu({ name: s.name, x: e.clientX, y: e.clientY });
                        } else {
                          const r = e.currentTarget.getBoundingClientRect();
                          setMenu({ name: s.name, x: r.left, y: r.bottom });
                        }
                      }}
                      onKeyDown={(e) => {
                        if (e.target !== e.currentTarget) return;
                        if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
                          e.preventDefault();
                          const r = e.currentTarget.getBoundingClientRect();
                          setMenu({ name: s.name, x: r.left, y: r.bottom });
                        }
                      }}
                    >
                      <td className="svc-c-display" title={s.displayName}>
                        <div className="svc-cell-flex">
                          <span className="svc-name-text">{s.displayName}</span>
                          {s.managedBy && (
                            <span className="chip" title={`Managed by the tweak “${s.managedBy}”`}>
                              tweak
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="svc-c-name muted-inline" title={s.name}>
                        {s.name}
                      </td>
                      <td className="svc-c-pid num">{s.pid ?? ""}</td>
                      <td className="svc-c-status">
                        <span className={`svc-dot ${tone}`} aria-hidden="true" />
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
          </div>
          <p className="muted svc-footer">{summaryText(services, visible.length, filtering)}</p>
        </>
      )}

      {menu && menuRow && <ContextMenu key={`${menu.name}:${menu.x}:${menu.y}`} x={menu.x} y={menu.y} items={menuItems(menuRow)} onClose={() => setMenu(null)} label={`${menuRow.displayName} actions`} />}
    </section>
  );
}
