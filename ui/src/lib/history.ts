/** Samples kept per chart: 60 s at the 2 s poll. */
export const HISTORY_SAMPLES = 30;

/** Oldest first, newest last; null = no reading at that sample. */
export type Series = readonly (number | null)[];

/** A new series with `value` appended; only the newest `cap` samples are kept. Nulls are kept. */
export function pushSample(series: Series, value: number | null, cap: number = HISTORY_SAMPLES): Series {
  const next = [...series, value];
  return next.length > cap ? next.slice(next.length - cap) : next;
}

/** The larger of `floor` and the highest number in `series`, rounded up to 1, 2 or 5 times a power of ten. Nulls are ignored. */
export function niceMax(series: Series, floor: number): number {
  let m = floor;
  for (const v of series) if (v !== null && Number.isFinite(v) && v > m) m = v;
  if (!(m > 0)) return floor;
  const exp = 10 ** Math.floor(Math.log10(m));
  const f = m / exp;
  const nice = f <= 1 ? 1 : f <= 2 ? 2 : f <= 5 ? 5 : 10;
  return nice * exp;
}
