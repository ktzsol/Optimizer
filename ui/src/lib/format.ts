const UNITS = ["B", "KB", "MB", "GB", "TB"];

export function formatBytes(bytes: number): string {
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 || unit === 0 ? value.toFixed(0) : value.toFixed(1)} ${UNITS[unit]}`;
}

export function formatRate(bytesPerSec: number | null): string {
  const rate = bytesPerSec ?? 0;
  return rate < 1 ? "-" : `${formatBytes(rate)}/s`;
}

/** Floats arrive as `number | null` (null for NaN/inf); treat null as 0. */
export function formatPercent(value: number | null): string {
  return `${(value ?? 0).toFixed(1)}%`;
}

export function formatStart(unixSeconds: number): string {
  return unixSeconds > 0 ? new Date(unixSeconds * 1000).toLocaleString() : "-";
}

/** A whole number with the digit grouping of the user's locale. */
export function count(n: number): string {
  return n.toLocaleString();
}
