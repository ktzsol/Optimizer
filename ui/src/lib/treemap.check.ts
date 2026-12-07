// Run via `npm run test:ui` from the repo root (Node strips the types).
// Tiny local asserts so the file needs no Node type definitions.
const assert = {
  ok(cond: unknown, msg = "assertion failed") {
    if (!cond) throw new Error(msg);
  },
  equal(a: unknown, b: unknown) {
    if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
  },
  deepEqual(a: unknown, b: unknown) {
    if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`expected ${JSON.stringify(b)}, got ${JSON.stringify(a)}`);
  },
};
import { squarify, type Rect } from "./treemap.ts";

const box: Rect = { x: 10, y: 20, w: 600, h: 400 };
const near = (a: number, b: number, eps = 1e-6) => Math.abs(a - b) <= eps * Math.max(1, Math.abs(b));

// Areas are proportional and the box is fully tiled.
const items = [6, 6, 4, 3, 2, 2, 1].map((value, n) => ({ value, data: n }));
const placed = squarify(items, box);
assert.equal(placed.length, items.length);
const total = items.reduce((a, i) => a + i.value, 0);
for (const p of placed) {
  const value = items[p.data].value;
  assert.ok(near(p.w * p.h, (value / total) * box.w * box.h), `area of item ${p.data}`);
  assert.ok(p.x >= box.x - 1e-6 && p.y >= box.y - 1e-6, "inside (top-left)");
  assert.ok(p.x + p.w <= box.x + box.w + 1e-6 && p.y + p.h <= box.y + box.h + 1e-6, "inside (bottom-right)");
}
assert.ok(near(placed.reduce((a, p) => a + p.w * p.h, 0), box.w * box.h), "tiles the box");

// No two rectangles overlap.
for (let a = 0; a < placed.length; a++) {
  for (let b = a + 1; b < placed.length; b++) {
    const p = placed[a];
    const q = placed[b];
    const overlapW = Math.min(p.x + p.w, q.x + q.w) - Math.max(p.x, q.x);
    const overlapH = Math.min(p.y + p.h, q.y + q.h) - Math.max(p.y, q.y);
    assert.ok(overlapW <= 1e-6 || overlapH <= 1e-6, `items ${a} and ${b} overlap`);
  }
}

// Reasonable shapes: no sliver for evenly sized items.
const even = squarify(Array.from({ length: 12 }, (_, n) => ({ value: 1, data: n })), box);
for (const p of even) assert.ok(Math.max(p.w / p.h, p.h / p.w) < 3, "aspect ratio");

// Degenerate input.
assert.deepEqual(squarify([], box), []);
assert.deepEqual(squarify([{ value: 0, data: 1 }, { value: -5, data: 2 }], box), []);
assert.deepEqual(squarify([{ value: 1, data: 1 }], { x: 0, y: 0, w: 0, h: 10 }), []);
const one = squarify([{ value: 5, data: "only" }], box);
assert.equal(one.length, 1);
assert.ok(near(one[0].w, box.w) && near(one[0].h, box.h));

// Huge dynamic range and many tiny items stay finite.
const wild = squarify([{ value: 1e12, data: 0 }, ...Array.from({ length: 200 }, (_, n) => ({ value: 1, data: n + 1 }))], box);
assert.ok(wild.every((p) => [p.x, p.y, p.w, p.h].every(Number.isFinite)));

console.log("treemap ok");
