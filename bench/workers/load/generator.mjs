// Inside the Linux generator, stdout is the request pipe until "drained".
// Keep all timestamps on this side of the Docker client.
import assert from 'node:assert/strict';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { clock } from './limited.mjs';
import { budget, trace } from './trace.mjs';

const count = Number(process.argv[2]);
const interval = Number(process.argv[3]);
assert.ok(interval === 1 ? count === 1000 : interval === 2 && (count === 500 || count === 30_000));
const jobs = trace(count, interval);
const stream = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const pipe = { stdin: process.stdout };
const row = { sent: [], replies: [] };
console.log('generator-ready');
try {
  assert.equal((await stream.next()).value, 'ready');
  row.clockStart = await clock(pipe, stream);
  const offset = row.clockStart.offset_ms;
  console.log('999998 0 normal', Math.round(performance.now() + offset) + budget);
  assert.equal((await stream.next()).value, '999998 999999');
  const start = performance.now();
  const base = Math.round(start + offset);
  const receiving = (async () => {
    while (row.replies.length < jobs.length) {
      const { value } = await stream.next();
      const end = performance.now() - start;
      assert.match(value, /^\d+ (?:\d+|cancelled|deadline|rejected)$/);
      const [id, result] = value.split(' ');
      row.replies.push({ id: Number(id), result, end });
    }
    row.clockEnd = await clock(pipe, stream);
  })().catch(error => { row.failure = error.message; });
  for (const job of jobs) {
    const due = start + job.scheduled;
    while (performance.now() < due) await sleep(Math.max(0, due - performance.now()));
    if (row.failure) break;
    row.sent.push(performance.now() - start);
    console.log(job.id, job.tenant, job.kind, base + job.scheduled + budget);
  }
  await receiving;
} catch (error) {
  row.failure = error.message;
}
console.log('drained');
for await (const _ of stream) row.failure = 'unexpected trailing reply';
console.log(JSON.stringify(row));
