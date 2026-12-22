import { usesQueue } from './trace.mjs';
import { Admission, Waiting } from './admission.mjs';
import assert from 'node:assert/strict';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { Worker, isMainThread, workerData } from 'node:worker_threads';

if (isMainThread) {
  const flag = process.argv[2];
  const queued = flag?.startsWith('--') === true && usesQueue(flag.slice(2));
  assert.ok(queued || [undefined, '--guard', '--fixed', '--dynamic'].includes(flag));
  const policy = queued || flag === '--dynamic' ? 'dynamic' : flag ? 'fixed' : 'shared';
  const recoveryLimit = new Map([['--five', 5], ['--reserved', 4], ['--elastic', 'elastic']]).get(flag) ?? 0;
  const recover = recoveryLimit !== 0 || flag === '--recovery';
  const worker = new Worker(new URL(import.meta.url), {
    stdin: true, stdout: true,
    workerData: {
      policy, queued, recover, recoveryLimit, pressure: flag === '--pressure' || recover,
      waitLimit: flag === '--burst' ? 20 : 100,
    },
  });
  process.stdin.pipe(worker.stdin);
  worker.stdout.pipe(process.stdout);
  worker.once('exit', code => { process.exitCode = code; });
} else {
  const { default: actor } = await import('../../../typescript/examples/lookup.ts');
  const slots = new Admission(workerData.policy, workerData);
  async function run(id, tenant, kind, until, release) {
    const remaining = until - performance.now();
    if (remaining <= 0) {
      release();
      return 'deadline';
    }
    const controller = new AbortController();
    const { signal } = controller;
    const cancel = kind === 'cancel' && remaining > 5;
    const timer = setTimeout(() => controller.abort(), cancel ? 5 : remaining);
    const key = String(tenant * 1000000 + id);
    let outcome;
    try {
      const value = await actor({
        input: { id: key },
        tools: { async lookup(request) {
          assert.equal(request, key);
          await sleep(['stall', 'cancel'].includes(kind) ? 1000 : 10, undefined, { signal });
          return Number(request);
        } },
      });
      if (kind === 'slow') await sleep(30, undefined, { signal });
      outcome = performance.now() >= until ? 'deadline' : 'delivered';
      return outcome === 'deadline' ? outcome : value;
    } catch (error) {
      if (error.name !== 'AbortError') throw error;
      outcome = cancel && performance.now() < until ? 'cancelled' : 'deadline';
      return outcome;
    } finally {
      clearTimeout(timer);
      release(outcome);
    }
  }

  const waiting = new Waiting();
  function reply(id, result, wait) {
    if (workerData.queued) console.log(id, result, Math.round(wait * 1000));
    else console.log(id, result);
  }
  function drain() {
    waiting.drain(slots, performance.now(), dispatch);
  }
  function dispatch(job, release, now) {
    clearTimeout(job.timer);
    const { id, tenant, kind, start, until } = job;
    const wait = now - start;
    if (!release) return reply(id, now >= until ? 'deadline' : 'rejected', wait);
    run(id, tenant, kind, until, release).then(result => {
      reply(id, result, wait);
      if (workerData.queued) drain();
    });
  }

  const lines = createInterface({ input: process.stdin });
  let calibrated = false;
  lines.on('line', line => {
    if (line === 'clock') {
      calibrated = true;
      console.log('clock', Math.floor(performance.now()));
      return;
    }
    const [id, owner, kind, due] = line.split(' ');
    const tenant = Number(owner);
    assert.ok(tenant === 0 || tenant === 1);
    const start = performance.now();
    const now = calibrated ? Math.floor(start) : Date.now();
    const remaining = Math.min(100, Number(due) - now);
    if (remaining <= 0) return reply(id, 'deadline', 0);
    const job = { id: Number(id), tenant, kind, start, until: start + remaining };
    if (workerData.queued) {
      drain();
      const now = performance.now();
      if (now >= job.until) return reply(id, 'deadline', now - start);
      const release = slots.acquire(tenant, now, waiting);
      if (release) return dispatch(job, release, now);
      job.waitUntil = workerData.pressure
        ? slots.waitUntil(tenant, start, job.until)
        : Math.min(job.until, start + workerData.waitLimit);
      if (now >= job.waitUntil) return reply(id, 'rejected', now - start);
      if (!waiting.add(job)) return reply(id, 'rejected', 0);
      // Round up so an early timer cannot strand an expired waiter.
      job.timer = setTimeout(drain, Math.ceil(job.waitUntil - now) + 1);
    } else {
      const release = slots.acquire(tenant, start);
      if (!release) return reply(id, 'rejected', 0);
      dispatch(job, release, start);
    }
  });
  lines.on('close', () => assert.deepEqual([slots.active, waiting.length], [0, 0]));
  console.log('ready');
}
