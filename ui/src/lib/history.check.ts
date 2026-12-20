// Run with `node ui/src/lib/history.check.ts` (Node strips the types).
import { HISTORY_SAMPLES, niceMax, pushSample, type Series } from "./history.ts";

const assert = {
  equal(a: unknown, b: unknown) {
    if (a !== b) throw new Error(`expected ${String(b)}, got ${String(a)}`);
  },
  deepEqual(a: unknown, b: unknown) {
    const x = JSON.stringify(a);
    const y = JSON.stringify(b);
    if (x !== y) throw new Error(`expected ${y}, got ${x}`);
  },
};

assert.equal(HISTORY_SAMPLES, 30);

// pushSample: new array, oldest first, capped, nulls kept
const empty: Series = [];
const one = pushSample(empty, 5);
assert.deepEqual(one, [5]);
assert.deepEqual(empty, []);
assert.deepEqual(pushSample(one, null), [5, null]);
assert.deepEqual(pushSample([1, 2, 3], 4, 3), [2, 3, 4]);
assert.deepEqual(pushSample([1, 2, 3], 4, 4), [1, 2, 3, 4]);
let s: Series = [];
for (let i = 0; i < 100; i++) s = pushSample(s, i);
assert.equal(s.length, HISTORY_SAMPLES);
assert.equal(s[0], 70);
assert.equal(s[s.length - 1], 99);
let sn: Series = [];
for (let i = 0; i < 40; i++) sn = pushSample(sn, i % 2 === 0 ? null : i);
assert.equal(sn.length, HISTORY_SAMPLES);
assert.equal(sn[0], null);
const frozen: Series = Object.freeze([1, 2]);
assert.deepEqual(pushSample(frozen, 3), [1, 2, 3]);

// niceMax
assert.equal(niceMax([0], 1), 1);
assert.equal(niceMax([], 100), 100);
assert.equal(niceMax([37], 1), 50);
assert.equal(niceMax([37], 100), 100);
assert.equal(niceMax([100], 1), 100);
assert.equal(niceMax([100], 100), 100);
assert.equal(niceMax([142], 100), 200);
assert.equal(niceMax([142], 1), 200);
assert.equal(niceMax([201], 1), 500);
assert.equal(niceMax([501], 1), 1000);
assert.equal(niceMax([0.3], 0.1), 0.5);
assert.equal(niceMax([1_200_000], 1), 2_000_000);
assert.equal(niceMax([null, null], 100), 100);
assert.equal(niceMax([null, 142, null], 100), 200);
assert.equal(niceMax([5, 12, 3], 1), 20);

console.log("history checks passed");
