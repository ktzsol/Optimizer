import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import { commands, type HardwareInventory } from "../bindings";
import { Badge, Button, Notice, PageHeader, SearchField, Select, SortHeader, TableScroll, Toolbar } from "../components/ui";
import { describeError } from "../lib/errors";
import {
  NO_CLASS,
  driverClasses,
  driverRows,
  driversSummary,
  filterDrivers,
  sortDrivers,
  type DriverSortKey,
} from "../lib/driversModel";
import { useLatestRequest } from "../lib/useLatestRequest";

const DASH = "—";
/** The class Select's value for "All classes"; no real class can look like this. */
const ALL_CLASSES = "\u0001all";

const COLUMNS: { key: DriverSortKey; label: string; cell: string }[] = [
  { key: "risk", label: "Risk", cell: "drv-c-risk" },
  { key: "class", label: "Class", cell: "drv-c-class" },
  { key: "device", label: "Device", cell: "drv-c-device" },
  { key: "provider", label: "Provider", cell: "drv-c-provider" },
  { key: "version", label: "Version", cell: "drv-c-version" },
  { key: "date", label: "Date", cell: "drv-c-date" },
  { key: "signed", label: "Signed", cell: "drv-c-signed" },
];

/** Only the driver queries' own failures are shown here; the rest of the inventory belongs to other pages. */
const DRIVER_WARNING = /^(Win32_PnPSignedDriver|Win32_PnPEntity):/;

function orDash(value: string | null | undefined): string {
  return value && value.trim() !== "" ? value : DASH;
}

export default function Drivers() {
  const [inventory, setInventory] = useState<HardwareInventory | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [cls, setCls] = useState<string | null>(null);
  const [sortKey, setSortKey] = useState<DriverSortKey>("risk");
  const [descending, setDescending] = useState(true);
  const [openKey, setOpenKey] = useState<number | null>(null);
  const begin = useLatestRequest();

  // A refresh keeps the old rows on screen until the new ones arrive; an older reply never overwrites a newer one.
  const load = useCallback(
    (refresh: boolean) => {
      const current = begin();
      setLoading(true);
      commands.hardwareInventory(refresh).then(
        (inv) => {
          if (!current()) return;
          setInventory(inv);
          setOpenKey(null);
          setError(null);
          setLoading(false);
        },
        (e: unknown) => {
          if (!current()) return;
          setError(describeError(e));
          setLoading(false);
        },
      );
    },
    [begin],
  );

  useEffect(() => {
    load(false);
  }, [load]);

  const rows = useMemo(() => driverRows(inventory?.drivers ?? []), [inventory]);
  const classes = useMemo(() => driverClasses(rows), [rows]);
  // A class that vanished after a refresh would leave a filter nobody can see: fall back to all classes.
  const activeClass = cls !== null && classes.includes(cls) ? cls : null;
  const visible = useMemo(
    () => sortDrivers(filterDrivers(rows, query, activeClass), sortKey, descending),
    [rows, query, activeClass, sortKey, descending],
  );
  const attention = useMemo(() => rows.filter((r) => r.d.risk !== "low").length, [rows]);
  const filtering = query.trim() !== "" || activeClass !== null;
  const warnings = (inventory?.warnings ?? []).filter((w) => DRIVER_WARNING.test(w));

  function sortBy(key: DriverSortKey) {
    if (key === sortKey) {
      setDescending((d) => !d);
    } else {
      setSortKey(key);
      setDescending(false);
    }
  }

  return (
    <section className="page page-fill drivers">
      <PageHeader
        title="Drivers"
        actions={
          <Button onClick={() => load(true)} disabled={loading}>
            Refresh
          </Button>
        }
      >
        Every installed device driver, with the ones that need attention first. This list is read-only.
      </PageHeader>

      {error && (
        <Notice tone="error" role="alert">
          {error}{" "}
          <Button size="small" onClick={() => load(false)}>
            Retry
          </Button>
        </Notice>
      )}
      {warnings.map((w, i) => (
        <Notice key={i}>{w}</Notice>
      ))}

      <Toolbar>
        <SearchField
          placeholder="Search device, provider or version"
          aria-label="Search drivers"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
        />
        <Select aria-label="Class" value={activeClass ?? ALL_CLASSES} onChange={(e) => setCls(e.currentTarget.value === ALL_CLASSES ? null : e.currentTarget.value)}>
          <option value={ALL_CLASSES}>All classes</option>
          {classes.map((c) => (
            <option key={c} value={c}>
              {c === NO_CLASS ? "No class" : c}
            </option>
          ))}
        </Select>
      </Toolbar>

      {inventory === null ? (
        !error && <p className="muted">Reading drivers…</p>
      ) : (
        <>
          <TableScroll className="drv-scroll">
            <table className="drv-table">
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
                      className={c.cell}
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
                {visible.map(({ key, d }) => {
                  const isOpen = openKey === key;
                  const toggle = () => setOpenKey(isOpen ? null : key);
                  const shownReasons = d.reasons.filter((r) => r.weight !== 0 || d.risk !== "low");
                  return (
                    <Fragment key={key}>
                      <tr className={`row drv-row${isOpen ? " open" : ""}`} onClick={toggle}>
                        <td className="drv-c-risk">
                          <Badge tone={d.risk}>
                            {d.risk} {d.score}
                          </Badge>
                        </td>
                        <td className="drv-c-class" title={d.deviceClass ?? undefined}>
                          {orDash(d.deviceClass)}
                        </td>
                        <td className="drv-c-device" title={d.deviceName ?? undefined}>
                          <button
                            type="button"
                            className="row-toggle"
                            aria-expanded={isOpen}
                            onClick={(e) => {
                              e.stopPropagation();
                              toggle();
                            }}
                          >
                            {orDash(d.deviceName)}
                          </button>
                        </td>
                        <td className="drv-c-provider" title={d.provider ?? undefined}>
                          {orDash(d.provider)}
                        </td>
                        <td className="drv-c-version" title={d.driverVersion ?? undefined}>
                          {orDash(d.driverVersion)}
                        </td>
                        <td className="drv-c-date" title={d.driverDate ?? undefined}>
                          {orDash(d.driverDate)}
                        </td>
                        <td className="drv-c-signed">{d.isSigned === null ? DASH : d.isSigned ? "Yes" : "No"}</td>
                      </tr>
                      {isOpen && (
                        <tr className="detail">
                          <td colSpan={COLUMNS.length}>
                            <ul className="reasons">
                              {shownReasons.map((r) => (
                                <li key={r.code}>
                                  <span className="weight">{r.weight > 0 ? `+${r.weight}` : r.weight}</span> {r.text}
                                </li>
                              ))}
                              {shownReasons.length === 0 && <li>No signals.</li>}
                            </ul>
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
            {visible.length === 0 && <p className="muted pad">No drivers match.</p>}
          </TableScroll>
          <p className="muted drv-footer">{driversSummary(rows.length, attention, visible.length, filtering)}</p>
        </>
      )}
    </section>
  );
}
