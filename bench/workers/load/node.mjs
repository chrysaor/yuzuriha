import assert from 'node:assert/strict';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { Worker, isMainThread } from 'node:worker_threads';

if (isMainThread) {
  const worker = new Worker(new URL(import.meta.url), { stdin: true, stdout: true });
  process.stdin.pipe(worker.stdin);
  worker.stdout.pipe(process.stdout);
  worker.once('exit', code => { process.exitCode = code; });
} else {
  const { default: actor } = await import('../../../typescript/examples/lookup.ts');
  let active = 0;
  async function run(id, tenant, kind, remaining) {
    const controller = new AbortController();
    const { signal } = controller;
    const until = performance.now() + remaining;
    const cancel = kind === 'cancel' && remaining > 5;
    const timer = setTimeout(() => controller.abort(), cancel ? 5 : remaining);
    const key = String(tenant * 1000000 + id);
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
      return performance.now() >= until ? 'deadline' : value;
    } catch (error) {
      if (error.name !== 'AbortError') throw error;
      return cancel && performance.now() < until ? 'cancelled' : 'deadline';
    } finally {
      clearTimeout(timer);
      active--;
    }
  }

  const lines = createInterface({ input: process.stdin });
  lines.on('line', line => {
    const [id, tenant, kind, due] = line.split(' ');
    const remaining = Math.min(100, Number(due) - Date.now());
    if (remaining <= 0) console.log(id, 'deadline');
    else if (active >= 8) console.log(id, 'rejected');
    else {
      active++;
      run(Number(id), Number(tenant), kind, remaining).then(result => console.log(id, result));
    }
  });
  lines.on('close', () => assert.equal(active, 0));
  console.log('ready');
}
