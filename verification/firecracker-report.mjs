// Recompute the #61 comparison without KVM. The guest and host checks run
// separately in firecracker.sh. Never pool partial or reordered sessions.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const file = new URL('../bench/results/firecracker/paired.csv', import.meta.url);
const [header, ...rows] = readFileSync(file, 'utf8').trimEnd().split(/\r?\n/);
assert.equal(header, 'boot,arm,status,launch_to_accept_us,setup_us,turn,runtime_us,exchange_us,target,available_kib');
const arms = { A: 'background', B: 'serial', C: 'paired' };
const order = 'ABCBCACABCBABACACB';
assert.equal(rows.length, order.length * 16);

function micros(value) {
  assert.match(value, /^\d+$/);
  assert(Number.isSafeInteger(Number(value)));
  return Number(value);
}

function summarize(label, samples) {
  const times = samples.filter((_, i) => i % 16 !== 0).sort((a, b) => a - b);
  const n = times.length;
  const median = (times[Math.floor((n - 1) / 2)] + times[Math.floor(n / 2)]) / 2;
  const mean = times.reduce((sum, value) => sum + value, 0) / n;
  const p95 = times[Math.ceil(n * 0.95) - 1];
  const fast = samples.filter(value => value < 10_000).length;
  const ms = [median, mean, p95].map(us => (Math.round(us) / 1000).toFixed(3));
  console.log([label, ...ms, fast + '/' + samples.length].join(' | '));
  return { median, p95, fast };
}

const pooled = { A: [], B: [], C: [] };
console.log('Boot | Median (ms) | Mean (ms) | p95 (ms) | Below 10 ms');
for (const [i, key] of [...order].entries()) {
  const samples = rows.slice(i * 16, (i + 1) * 16).map((line, turn) => {
    const fields = line.split(',');
    assert.equal(fields.length, 10);
    const [boot, arm, status, launch, setup, index, runtime, exchange, target, memory] = fields;
    assert.deepEqual([boot, arm, status, index, target, memory],
      [String(i + 1), arms[key], 'ok', String(turn), '4', '']);
    if (turn === 0) {
      micros(launch);
      micros(setup);
    } else {
      assert.deepEqual([launch, setup], ['', '']);
    }
    micros(runtime);
    return micros(exchange);
  });
  summarize((i + 1) + ' ' + key, samples);
  pooled[key].push(...samples);
}
const a = summarize('A', pooled.A);
summarize('B', pooled.B);
const c = summarize('C', pooled.C);
console.log('C meets #61 criteria:', c.p95 < a.p95 && c.median <= a.median && c.fast >= a.fast);
