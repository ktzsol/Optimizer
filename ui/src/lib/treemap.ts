/** Squarified treemap layout (Bruls, Huizing, van Wijk). Pure: no DOM, no React. */

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Item<T> {
  value: number;
  data: T;
}

export type Placed<T> = Rect & { data: T };

/** Worst aspect ratio of a row laid along a side of the given length. */
function worst(row: number[], side: number): number {
  const sum = row.reduce((a, b) => a + b, 0);
  const max = Math.max(...row);
  const min = Math.min(...row);
  return Math.max((side * side * max) / (sum * sum), (sum * sum) / (side * side * min));
}

/**
 * Places `items` inside `box` with areas proportional to their values. Items with a
 * non-positive value are dropped. The result fully tiles the box (up to rounding).
 */
export function squarify<T>(items: Item<T>[], box: Rect): Placed<T>[] {
  const sorted = items.filter((i) => i.value > 0).sort((a, b) => b.value - a.value);
  const total = sorted.reduce((a, i) => a + i.value, 0);
  if (sorted.length === 0 || total <= 0 || box.w <= 0 || box.h <= 0) return [];

  const scale = (box.w * box.h) / total;
  const areas = sorted.map((i) => i.value * scale);
  const out: Placed<T>[] = [];
  let { x, y, w, h } = box;

  let i = 0;
  while (i < areas.length) {
    const side = Math.min(w, h);
    let end = i + 1;
    let best = worst(areas.slice(i, end), side);
    while (end < areas.length) {
      const next = worst(areas.slice(i, end + 1), side);
      if (next > best) break;
      best = next;
      end += 1;
    }

    const row = areas.slice(i, end);
    const rowSum = row.reduce((a, b) => a + b, 0);
    if (w >= h) {
      // Column on the left, items stacked top to bottom.
      const colW = rowSum / h;
      let cy = y;
      row.forEach((area, k) => {
        const ch = area / colW;
        out.push({ x, y: cy, w: colW, h: ch, data: sorted[i + k].data });
        cy += ch;
      });
      x += colW;
      w -= colW;
    } else {
      // Row on top, items placed left to right.
      const rowH = rowSum / w;
      let cx = x;
      row.forEach((area, k) => {
        const cw = area / rowH;
        out.push({ x: cx, y, w: cw, h: rowH, data: sorted[i + k].data });
        cx += cw;
      });
      y += rowH;
      h -= rowH;
    }
    i = end;
  }
  return out;
}
