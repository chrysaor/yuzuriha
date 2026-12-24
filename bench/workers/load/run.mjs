import { linuxTrial } from './linux.mjs';
import { checkClocks, clock, container } from './limited.mjs';
import assert from 'node:assert/strict';
import { spawn, execFile, execFileSync } from 'node:child_process';
import { promisify } from 'node:util';
import { randomInt } from 'node:crypto';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { usesQueue, profile, checkSamples, budget, modes, phases, trace, summarize } from './trace.mjs';

const smoke = process.argv[2] === '--smoke';
const { selected, service, limited, linux, phaseCount, interval = 2, rounds = smoke ? 1 : 3 } = profile(process.argv[2]);
const comparison = selected !== undefined;
const protection = !limited && (comparison || process.argv[2] === '--protection');
assert.ok(smoke || limited || protection || process.argv[2] === '--paired' || process.argv[2] === '--sample');
const count = phaseCount ?? (smoke ? 24 : 500);
const swing = process.argv[2] === '--linux-swing';
const jobs = trace(count, interval, swing || ['--linux-breaker', '--linux-hold', '--linux-probe', '--linux-timed'].includes(process.argv[2]), swing);
const path = name => fileURLToPath(new URL(name, import.meta.url));

function sample(pid) {
  if (smoke) return null;
  const [time, rss] = execFileSync('/bin/ps', ['-o', 'time=', '-o', 'rss=', '-p', String(pid)],
    { encoding: 'utf8', timeout: 2000 }).trim().split(/\s+/);
  const cpu_s = time.split(':').reduce((n, v) => n * 60 + Number(v), 0);
  assert.ok(Number.isFinite(cpu_s) && Number(rss) > 0);
  return { cpu_s, rss_kib: Number(rss) };
}

// Never block the sender on ps while the workload is running.
const inspect = promisify(execFile);
async function resident(pid, start) {
  const begin = performance.now() - start;
  const { stdout } = await inspect('/bin/ps', ['-o', 'rss=', '-p', String(pid)], { timeout: 1000 });
  const end = performance.now() - start;
  return { begin, end, rss_kib: Number(stdout.trim()) };
}

async function trial(mode, row) {
  const queued = usesQueue(row.policy);
  const flags = queued || row.policy === 'dynamic' ? ['--' + row.policy] : row.guard ? ['--fixed'] : [];
  const worker = limited ? container(mode, row, flags) : null;
  const child = worker?.child ?? (mode === 'node'
    ? spawn(process.execPath, [path('node.mjs'), ...flags])
    : spawn(path('../../target/release/warm'), [mode, ...flags]));
  child.stderr.pipe(process.stderr);
  const closed = once(child, 'close').catch(() => [null, 'spawn failed']);
  child.stdin.on('error', () => child.kill('SIGKILL'));
  const timer = setTimeout(() => child.kill('SIGKILL'), jobs.length * interval + 10_000);
  try {
    const lines = createInterface({ input: child.stdout });
    const stream = lines[Symbol.asyncIterator]();
    assert.equal((await stream.next()).value, 'ready');
    if (worker) {
      if (comparison) {
        child.stdin.write('policy\n');
        row.activePolicy = (await stream.next()).value;
        assert.equal(row.activePolicy, row.policy);
      }
      row.before = worker.sample();
      row.clockStart = await clock(child, stream);
    }
    const offset = row.clockStart?.offset_ms ?? 0;
    const serviceTime = now => worker ? Math.round(now + offset) : Date.now();
    child.stdin.write('999998 0 normal ' + (serviceTime(performance.now()) + budget) + '\n');
    assert.match((await stream.next()).value, queued ? /^999998 999999 \d+$/ : /^999998 999999$/);
    if (!worker) row.before = sample(child.pid);
    const start = performance.now();
    const base = serviceTime(start);
    const probes = [];
    const receiving = (async () => {
      for await (const line of stream) {
        const end = performance.now() - start;
        const fields = line.split(' ');
        assert.equal(fields.length, queued ? 3 : 2);
        const [id, result, wait] = fields;
        assert.match(id, /^\d+$/);
        assert.match(result, /^(?:\d+|cancelled|deadline|rejected)$/);
        if (queued) assert.match(wait, /^\d+$/);
        row.replies.push({ id: Number(id), result, end, wait_us: queued ? Number(wait) : undefined });
        if (row.replies.length === jobs.length) {
          if (worker) {
            row.clockEnd = await clock(child, stream);
            checkClocks(row.clockStart, row.clockEnd);
            row.after = worker.sample();
          } else row.after = sample(child.pid);
          child.stdin.end();
        }
      }
    })().catch(error => { child.kill('SIGKILL'); return error; });
    for (const job of jobs) {
      const due = start + job.scheduled;
      for (;;) {
        const remaining = due - performance.now();
        if (remaining <= 0) break;
        await sleep(remaining);
      }
      if (child.killed || child.exitCode !== null) break;
      if (protection && job.id % 125 === 62) {
        probes.push(resident(child.pid, start).catch(() => null));
      }
      row.sent.push(performance.now() - start);
      child.stdin.write([job.id, job.tenant, job.kind, base + job.scheduled + budget].join(' ') + '\n');
    }
    const error = await receiving;
    if (protection) {
      row.samples = await Promise.all(probes);
      checkSamples(row.samples);
    }
    if (error) throw error;
    assert.equal(row.sent.length, jobs.length);
    assert.deepEqual(await closed, [0, null]);
  } finally {
    clearTimeout(timer);
    if (child.exitCode === null) child.kill('SIGKILL');
    await closed;
    worker?.remove();
  }
}

for (let round = 1; round <= rounds; round++) {
  const order = comparison
    ? selected.map(policy => ({ mode: service, policy, guard: policy === 'fixed' }))
    : modes.flatMap(mode => (protection ? [false, true] : [false]).map(guard => ({ mode, guard })));
  for (let i = order.length - 1; i > 0; i--) {
    const j = randomInt(i + 1);
    [order[i], order[j]] = [order[j], order[i]];
  }
  for (const { mode, guard, policy } of order) {
    const row = { round, mode, guard, policy, count, interval, sent: [], replies: [] };
    try {
      if (linux) await linuxTrial(row, swing);
      else await trial(mode, row);
      row.total = summarize(jobs, row.replies);
      row.elapsed_ms = Math.max(jobs.length * interval, row.replies.at(-1).end);
      row.delivered_s = row.total.delivered * 1000 / row.elapsed_ms;
      row.phases = {};
      for (const phase of phases) {
        row.phases[phase] = summarize(jobs.filter(j => j.phase === phase),
          row.replies.filter(r => jobs[r.id].phase === phase));
      }
    } catch (error) {
      row.failure = error.message;
      process.exitCode = 1;
    }
    if (!process.stdout.write(JSON.stringify(row) + '\n')) await once(process.stdout, 'drain');
    if (phaseCount) console.error('round', round, mode, row.failure ?? row.delivered_s);
  }
  // Invalid calibration invalidates the whole paired estimate. Finish this
  // round for diagnostics, then leave the partial record for replay.
  if (phaseCount && process.exitCode) break;
}
