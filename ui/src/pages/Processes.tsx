import { Fragment, useMemo, useState } from "react";
import { commands, type ProcessInfo, type Risk } from "../bindings";
import { Badge, Notice, PageHeader, SearchField, SelectMenu, SortHeader, TableScroll, Toolbar } from "../components/ui";
import { describeError } from "../lib/errors";
import { signatureLabel } from "../lib/signature";
import { usePoll } from "../lib/usePoll";
import {
  formatBytes,
  formatPercent,
  formatRate,
  formatStart,
} from "../lib/format";

const POLL_MS = 2000;

type SortKey = "score" | "name" | "pid" | "cpu" | "memory" | "io";
type RiskFilter = "all" | "medium" | "high";

const COLUMNS: { key: SortKey | null; label: string; cell: string; num?: boolean }[] = [
  { key: "score", label: "Risk", cell: "proc-c-risk" },
  { key: "name", label: "Name", cell: "proc-c-name" },
  { key: "pid", label: "PID", cell: "proc-c-pid", num: true },
  { key: "cpu", label: "CPU", cell: "proc-c-cpu", num: true },
  { key: "memory", label: "Memory", cell: "proc-c-mem", num: true },
  { key: "io", label: "I/O", cell: "proc-c-io", num: true },
  { key: null, label: "Signature", cell: "proc-c-sig" },
];

const RISK_RANK: Record<Risk, number> = { low: 0, medium: 1, high: 2 };

const SORTERS: Record<SortKey, (a: ProcessInfo, b: ProcessInfo) => number> = {
  score: (a, b) => a.score - b.score,
  name: (a, b) => a.name.localeCompare(b.name),
  pid: (a, b) => a.pid - b.pid,
  cpu: (a, b) => (a.cpuPercent ?? 0) - (b.cpuPercent ?? 0),
  memory: (a, b) => a.memoryBytes - b.memoryBytes,
  io: (a, b) => (a.ioBytesPerSec ?? 0) - (b.ioBytesPerSec ?? 0),
};

export default function Processes({ elevated }: { elevated: boolean | null }) {
  const [processes, setProcesses] = useState<ProcessInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sortKey, setSortKey] = useState<SortKey>("score");
  const [descending, setDescending] = useState(true);
  const [query, setQuery] = useState("");
  const [riskFilter, setRiskFilter] = useState<RiskFilter>("all");
  // Keyed by pid + start time so a reused PID doesn't inherit the open row.
  const [expanded, setExpanded] = useState<string | null>(null);
  usePoll(
    async () => {
      try {
        setProcesses(await commands.listProcesses());
        setError(null);
      } catch (e: unknown) {
        setError(describeError(e));
      }
    },
    { enabled: true, intervalMs: POLL_MS, pauseWhenHidden: true },
  );

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const minRank = riskFilter === "all" ? 0 : RISK_RANK[riskFilter];
    const filtered = (processes ?? []).filter(
      (p) =>
        RISK_RANK[p.risk] >= minRank &&
        (needle === "" ||
          p.name.toLowerCase().includes(needle) ||
          (p.exePath ?? "").toLowerCase().includes(needle) ||
          String(p.pid) === needle),
    );
    const sorter = SORTERS[sortKey];
    return filtered.sort((a, b) => (descending ? sorter(b, a) : sorter(a, b)));
  }, [processes, query, riskFilter, sortKey, descending]);

  const flagged = (processes ?? []).filter((p) => p.risk !== "low").length;
  const unreadable = (processes ?? []).filter((p) => p.exePath === null && p.pid > 4).length;

  function sortBy(key: SortKey) {
    if (key === sortKey) {
      setDescending((d) => !d);
    } else {
      setSortKey(key);
      setDescending(key !== "name" && key !== "pid");
    }
  }

  return (
    <section className="page page-fill processes">
      <PageHeader title="Processes">
        {processes === null ? "Loading…" : `${processes.length} running, ${flagged} flagged.`} Scores are heuristic hints (&ldquo;suspicious&rdquo;),
        not malware verdicts.
      </PageHeader>

      {elevated === false && unreadable > 0 && (
        <Notice>
          Not running as administrator: the path of {unreadable} processes can&rsquo;t be read, so they
          can&rsquo;t be fully checked.
        </Notice>
      )}
      {error && (
        <Notice tone="error" role="alert">
          {error}
        </Notice>
      )}

      <Toolbar>
        <SearchField
          placeholder="Filter by name, path or PID"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          aria-label="Filter processes"
        />
        <SelectMenu
          aria-label="Minimum risk"
          value={riskFilter}
          onChange={setRiskFilter}
          options={[
            { value: "all", label: "All risk levels" },
            { value: "medium", label: "Medium and above" },
            { value: "high", label: "High only" },
          ]}
        />
      </Toolbar>

      <TableScroll className="proc-scroll">
        <table className="proc-table">
          <colgroup>
            {COLUMNS.map((c) => (
              <col key={c.cell} className={c.cell} />
            ))}
          </colgroup>
          <thead>
            <tr>
              {COLUMNS.map((c) =>
                c.key === null ? (
                  <th key={c.cell} className={c.cell}>
                    {c.label}
                  </th>
                ) : (
                  <SortHeader
                    key={c.cell}
                    className={`${c.cell}${c.num ? " num" : ""}`}
                    label={c.label}
                    sortKey={c.key}
                    activeKey={sortKey}
                    descending={descending}
                    onSort={sortBy}
                  />
                ),
              )}
            </tr>
          </thead>
          <tbody>
            {visible.map((p) => {
              const id = `${p.pid}-${p.startTime}`;
              const isOpen = expanded === id;
              const toggle = () => setExpanded(isOpen ? null : id);
              const shownReasons = p.reasons.filter((r) => r.weight !== 0 || p.risk !== "low");
              const signature = signatureLabel(p.signature);
              return (
                <Fragment key={id}>
                  <tr className={`row proc-row${isOpen ? " open" : ""}`} onClick={toggle}>
                    <td className="proc-c-risk">
                      <Badge tone={p.risk}>
                        {p.risk} {p.score}
                      </Badge>
                    </td>
                    <td className="proc-c-name" title={p.name}>
                      <button
                        type="button"
                        className="row-toggle"
                        aria-expanded={isOpen}
                        onClick={(e) => {
                          e.stopPropagation();
                          toggle();
                        }}
                      >
                        {p.name}
                      </button>
                    </td>
                    <td className="proc-c-pid num">{p.pid}</td>
                    <td className="proc-c-cpu num">{formatPercent(p.cpuPercent)}</td>
                    <td className="proc-c-mem num">{formatBytes(p.memoryBytes)}</td>
                    <td className="proc-c-io num">{formatRate(p.ioBytesPerSec)}</td>
                    <td className="proc-c-sig" title={signature}>
                      {signature}
                    </td>
                  </tr>
                  {isOpen && (
                    <tr className="detail">
                      <td colSpan={COLUMNS.length}>
                        <dl>
                          <dt>Path</dt>
                          <dd>{p.exePath ?? "unreadable (run as administrator)"}</dd>
                          <dt>User</dt>
                          <dd>{p.user ?? "-"}</dd>
                          <dt>Parent</dt>
                          <dd>{p.parentName ? `${p.parentName} (${p.parentPid})` : "not running"}</dd>
                          <dt>Started</dt>
                          <dd>{formatStart(p.startTime)}</dd>
                          <dt>Avg CPU</dt>
                          <dd>{formatPercent(p.cpuAvgPercent)}</dd>
                        </dl>
                        <ul className="reasons">
                          {shownReasons.map((r, ri) => (
                            <li key={`${ri}:${r.code}`}>
                              <span className="weight">{r.weight > 0 ? `+${r.weight}` : r.weight}</span>{" "}
                              {r.text}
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
        {processes !== null && visible.length === 0 && <p className="muted pad">No processes match.</p>}
      </TableScroll>
    </section>
  );
}
