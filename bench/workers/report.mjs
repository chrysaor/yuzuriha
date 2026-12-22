// Recompute each quantile from raw nanoseconds and reject incomplete samples.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const rows = readFileSync(0, 'utf8').trim().split('\n').map(line => JSON.parse(line));
const prepared = process.argv[2] === '--prepared';
const modes = prepared ? ['rust-fresh', 'rust-prepared'] : ['rust-fresh', 'node-fresh', 'node-warm'];
const rounds = prepared ? [1, 2, 3, 4] : [1, 2, 3];
assert.equal(rows.length, modes.length * 2 * rounds.length);
const median = values => {
  const sorted = values.toSorted((a, b) => a - b);
  return (sorted[1] + sorted.at(-2)) / 2;
};
console.log('| Actor | Mode | Turns/s | p50 ms | p99 ms |');
console.log('| --- | --- | ---: | ---: | ---: |');
for (const fixture of ['double', 'lookup']) {
  for (const mode of modes) {
    const group = rows.filter(r => r.fixture === fixture && r.mode === mode);
    assert.deepEqual(group.map(r => r.round), rounds);
    for (const r of group) {
      if (mode === 'rust-prepared') assert.ok(Number.isSafeInteger(r.registration_ns) && r.registration_ns > 0);
      assert.equal(r.warmup, 10);
      assert.equal(r.count, 200);
      assert.equal(r.ns.length, r.count);
      assert.ok(r.ns.every(x => Number.isSafeInteger(x) && x > 0));
      assert.ok(Number.isSafeInteger(r.elapsed) && r.elapsed >= r.ns.reduce((a, b) => a+b));
      const sorted = r.ns.toSorted((a, b) => a - b);
      assert.equal(r.p50_ms, sorted[99] / 1e6);
      assert.equal(r.p99_ms, sorted[197] / 1e6);
      assert.equal(r.turns_s, r.count * 1e9 / r.elapsed);
    }
    if (mode === 'rust-prepared') {
      console.error(fixture, 'median registration (ms)', median(group.map(r => r.registration_ns)) / 1e6);
    }
    const stats = ['turns_s', 'p50_ms', 'p99_ms'].map(k => median(group.map(r => r[k])).toFixed(3));
    console.log('|', fixture, '|', mode, '|', stats.join(' | '), '|');
  }
}
