// Inside the Linux generator, stdout is the request pipe until "drained".
// Keep all timestamps on this side of the Docker client.
import assert from 'node:assert/strict';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { clock } from './limited.mjs';
import { budget, route, trace } from './trace.mjs';

const count = Number(process.argv[2]);
const interval = Number(process.argv[3]);
assert.ok(interval === 1 ? count === 1000 : interval === 2 && (count === 500 || count === 30_000));
assert.ok(['swing', 'outage', 'fresh', 'live', 'api', 'queued', 'direct'].includes(process.argv[4]));
const fresh = process.argv[4] === 'fresh';
const live = fresh || process.argv[4] === 'live';
const swing = process.argv[4] === 'swing';
const outage = swing || process.argv[4] === 'outage';
const api = outage || live || process.argv[4] === 'api';
const queued = api || process.argv[4] === 'queued';
const jobs = trace(count, interval, outage, swing);
const stream = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const pipe = { stdin: process.stdout };
const row = { sent: [], replies: [] };
console.log('generator-ready');
try {
  assert.equal((await stream.next()).value, 'ready');
  row.clockStart = await clock(pipe, stream);
  const offset = row.clockStart.offset_ms;
  console.log('999998 0 normal', Math.round(performance.now() + offset) + budget);
  const warmup = {
    outage: /^999998 999999 \d+ 0 pass$/,
    fresh: /^999998 999999 \d+ 0 8 0 0$/,
    live: /^999998 999999 \d+ 0 8 0$/,
    api: /^999998 999999 \d+ (0|25)$/,
    queued: /^999998 999999 \d+$/,
    direct: /^999998 999999$/,
  };
  assert.match((await stream.next()).value, warmup[swing ? 'outage' : process.argv[4]]);
  const start = performance.now();
  const base = Math.round(start + offset);
  const receiving = (async () => {
    while (row.replies.length < jobs.length) {
      const { value } = await stream.next();
      const end = performance.now() - start;
      const fields = value.split(' ');
      const held = outage && ['probeEnd', 'holdEnd', 'resumed'].includes(fields[4]);
      if (held && fields.length === 6) assert.match(fields[5], /^\d+$/);
      else assert.equal(fields.length, outage ? 5 : fresh ? 7 : live ? 6 : api ? 4 : queued ? 3 : 2);
      const [id, result, wait, reserve, limit, age, source] = fields;
      assert.match(id, /^\d+$/);
      assert.match(result, /^(?:\d+|cancelled|deadline|rejected|budget)$/);
      if (queued) assert.match(wait, /^\d+$/);
      if (api) assert.match(reserve, /^\d+$/);
      if (live) {
        assert.match(limit, /^(4|8)$/);
        assert.match(age, /^\d+$/);
      }
      if (fresh) assert.match(source, /^\d+$/);
      row.replies.push({ lookup_ms: jobs[Number(id)].lookup_ms,
        hold_ms: held && fields.length === 6 ? Number(fields[5]) : undefined,
        circuit: outage ? fields[4] : undefined,
        reopened_by: fresh ? Number(source) : undefined,
        queue_limit: live ? Number(limit) : undefined,
        oldest_us: live ? Number(age) : undefined, reserve_ms: api ? Number(reserve) : undefined, id: Number(id), result, end, wait_us: queued ? Number(wait) : undefined });
    }
    row.clockEnd = await clock(pipe, stream);
  })().catch(error => { row.failure = error.message; });
  for (const job of jobs) {
    const due = start + job.scheduled;
    while (performance.now() < due) await sleep(Math.max(0, due - performance.now()));
    if (row.failure) break;
    row.sent.push(performance.now() - start);
    const kind = swing && route(job.id) === 1 && job.phase !== 'slow'
      ? 'delay' + job.lookup_ms : job.kind;
    console.log(job.id, job.tenant, kind, base + job.scheduled + budget);
  }
  await receiving;
} catch (error) {
  row.failure = error.message;
}
console.log('drained');
for await (const _ of stream) row.failure = 'unexpected trailing reply';
console.log(JSON.stringify(row));
