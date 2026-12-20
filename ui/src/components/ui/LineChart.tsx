import type { JSX } from "react";
import { HISTORY_SAMPLES, type Series } from "../../lib/history";

export type LineChartProps = {
  /** "CPU usage" */
  label: string;
  series: Series;
  max: number;
  /** Default 0. */
  min?: number;
  /** Value text, e.g. v => `${Math.round(v)}%`. */
  format: (v: number) => string;
  /** Slots across the plot (default HISTORY_SAMPLES): sample i sits at slot (capacity - series.length + i), so the line grows in from the right. */
  capacity?: number;
  /** Shown in place of the plot when the series has no number at all. */
  empty?: string;
};

const W = 100;
const H = 40;
const GRID_Y = [0.5, H / 2, H - 0.5];

/** Runs of consecutive numbers as polyline point lists; a null ends a run. */
function runs(series: Series, capacity: number, min: number, max: number): string[] {
  const span = max > min ? max - min : 1;
  const step = capacity > 1 ? W / (capacity - 1) : 0;
  const offset = capacity - series.length;
  const out: string[] = [];
  let cur: string[] = [];
  const flush = () => {
    if (cur.length === 1) cur.push(cur[0]); // a lone sample still draws a dot (round caps)
    if (cur.length > 0) out.push(cur.join(" "));
    cur = [];
  };
  series.forEach((v, i) => {
    if (v === null || !Number.isFinite(v)) {
      flush();
      return;
    }
    const x = (offset + i) * step;
    const y = H - Math.min(1, Math.max(0, (v - min) / span)) * H;
    cur.push(`${x.toFixed(2)},${y.toFixed(2)}`);
  });
  flush();
  return out;
}

/** A 60-second line chart: label and current value on top, the plot, then the time span and the scale maximum. */
export function LineChart({ label, series, max, min = 0, format, capacity = HISTORY_SAMPLES, empty }: LineChartProps): JSX.Element {
  let last: number | null = null;
  for (const v of series) if (v !== null && Number.isFinite(v)) last = v;
  const current = last === null ? "—" : format(last);
  const hasData = last !== null;
  return (
    <figure className="chart">
      <div className="chart-head">
        <span className="chart-label">{label}</span>
        <span className="chart-value">{current}</span>
      </div>
      {hasData || empty === undefined ? (
        <svg className="chart-plot" role="img" aria-label={`${label}: ${current}, last 60 seconds`} viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none">
          {GRID_Y.map((y) => (
            <line key={y} className="chart-grid" x1={0} x2={W} y1={y} y2={y} />
          ))}
          {runs(series, capacity, min, max).map((points, i) => (
            <polyline key={i} className="chart-line" points={points} />
          ))}
        </svg>
      ) : (
        <div className="chart-plot chart-empty" role="img" aria-label={`${label}: ${empty}`}>
          {empty}
        </div>
      )}
      <div className="chart-foot">
        <span>60 s</span>
        <span>{format(max)}</span>
      </div>
    </figure>
  );
}
