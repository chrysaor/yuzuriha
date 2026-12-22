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
    } else {
      lines.push(line);
      // After drain, the other tenant must still be able to take all eight.
      if (lines.length === 10) burst(10, 9, 0);
      if (lines.length === 19) child.stdin.end();
    }
  }
  assert.deepEqual(await exit, [0, null]);
  assert.deepEqual(lines.sort((a, b) => parseInt(a, 10) - parseInt(b, 10)), [
    '0 deadline', '1 deadline', '2 deadline', '3 deadline', '4 rejected',
    '5 1000006', '6 1000007', '7 1000008', '8 1000009', '9 rejected',
    ...Array.from({ length: 8 }, (_, i) => (10 + i) + ' ' + (1000011 + i)),
    '18 rejected',
  ], mode);
}
