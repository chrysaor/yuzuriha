// Keep stdin open until the service has drained the entire burst.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { modes } from './trace.mjs';

const path = name => fileURLToPath(new URL(name, import.meta.url));
for (const mode of modes) {
  const [exe, ...args] = mode === 'node'
    ? [process.execPath, path('node.mjs')]
    : [path('../../target/release/warm'), mode];
  const child = spawn(exe, [...args, '--guard'], { timeout: 10000 });
  const exit = once(child, 'close');
  const lines = [];
  const burst = (start, count, stalls) => {
    const due = Date.now() + 100;
    child.stdin.write(Array.from({ length: count }, (_, i) =>
      [start + i, Number(i >= stalls), i < stalls ? 'stall' : 'normal', due].join(' ') + '\n').join(''));
  };
  for await (const line of createInterface({ input: child.stdout })) {
    if (line === 'ready') {
      // A single pipe write sends five stalls, then five healthy calls.
      burst(0, 10, 5);
    } else if (line.startsWith('clock ')) {
      const now = Number(line.slice(6));
      assert.ok(Number.isSafeInteger(now) && now >= 0 && now < 10000);
      // The same connection now uses elapsed deadlines, even if the
      // host wall clock has a completely different epoch.
      child.stdin.write(`19 0 normal 0\n20 0 normal ${now + 1000}\n`);
    } else {
      lines.push(line);
      // After drain, the other tenant must still be able to take all eight.
      if (lines.length === 10) burst(10, 9, 0);
      if (lines.length === 19) child.stdin.write('clock\n');
      if (lines.length === 21) child.stdin.end();
    }
  }
  assert.deepEqual(await exit, [0, null]);
  assert.deepEqual(lines.sort((a, b) => parseInt(a, 10) - parseInt(b, 10)), [
    '0 deadline', '1 deadline', '2 deadline', '3 deadline', '4 rejected',
    '5 1000006', '6 1000007', '7 1000008', '8 1000009', '9 rejected',
    ...Array.from({ length: 8 }, (_, i) => (10 + i) + ' ' + (1000011 + i)),
    '18 rejected', '19 deadline', '20 21',
  ], mode);
}

// One tenant fills the eight slots. Each tenant can then wait up to its
// own bound. EOF must drain both queues without extending the deadline.
for (const [policy, first, second] of [
  ['queue4', 4, 4], ['queue8', 8, 8], ['queue16', 16, 16], ['peer8', 0, 8],
]) {
  const worker = spawn(path('../../target/release/warm'), ['adaptive', '--' + policy],
    { timeout: 10000 });
  const exit = once(worker, 'close');
  const output = createInterface({ input: worker.stdout })[Symbol.asyncIterator]();
  assert.equal((await output.next()).value, 'ready');
  worker.stdin.write('policy\nclock\n');
  assert.equal((await output.next()).value, policy);
  const clock = (await output.next()).value;
  assert.match(clock, /^clock \d+$/);
  const due = Number(clock.slice(6)) + 100;
  const count = 8 + first + second + 2;
  worker.stdin.end(Array.from({ length: count }, (_, id) =>
    [id, Number(id > 8 + first), 'stall', due].join(' ') + '\n').join(''));
  const seen = new Set();
  for await (const line of output) {
    assert.match(line, /^\d+ (deadline|rejected) \d+$/);
    const [id, result, wait] = line.split(' ');
    const index = Number(id);
    assert.ok(index < count && !seen.has(index));
    seen.add(index);
    if (index === 8 + first || index === count - 1) {
      assert.equal(result, 'rejected');
      assert.equal(wait, '0');
    } else assert.equal(result, 'deadline');
  }
  assert.equal(seen.size, count);
  assert.deepEqual(await exit, [0, null]);
}
