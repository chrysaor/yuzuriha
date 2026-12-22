// Only the two checked-in, reviewed actors can run. Never load caller code.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { hrtime } from 'node:process';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';

const now = hrtime.bigint;
const elapsed = start => Number(now() - start);

if (!isMainThread) {
  const { default: actor } = workerData === 'lookup'
    ? await import('../../typescript/examples/lookup.ts')
    : await import('../../engine/examples/double.ts');
  parentPort.on('message', async json => {
    const ctx = { input: JSON.parse(json) };
    if (workerData === 'lookup') {
      let used = false;
      ctx.tools = Object.freeze({ lookup: async id => {
        assert.equal(id, 'demo');
        assert.equal(used, false);
        used = true;
        await sleep(10);
        return 41;
      } });
    }
    parentPort.postMessage(JSON.stringify(await actor(ctx)));
  });
} else {
  const args = process.argv.slice(2);
  const smoke = args.includes('--smoke');
  const prepared = args.includes('--prepared');
  assert.ok(args.every(arg => ['--smoke', '--prepared'].includes(arg)));
  const count = smoke ? 3 : 200;
  const warmup = smoke ? 1 : 10;
  const modes = prepared ? ['rust-fresh', 'rust-prepared'] : ['rust-fresh', 'node-fresh', 'node-warm'];
  const binary = fileURLToPath(new URL('../../engine/target/release/examples/measure', import.meta.url));

  async function sample(mode, fixture) {
    if (mode.startsWith('rust-')) {
      const run = spawnSync(binary, [fixture, smoke ? 'smoke' : 'sample', mode],
        { encoding: 'utf8', timeout: 60000, killSignal: 'SIGKILL' });
      assert.equal(run.status, 0, run.error?.message ?? run.stderr);
      return JSON.parse(run.stdout);
    }
    const create = () => new Worker(new URL(import.meta.url), { workerData: fixture });
    const shared = mode === 'node-warm' ? create() : null;
    const input = fixture === 'lookup' ? '{"id":"demo"}' : '21';
    const ns = [];
    let start;
    try {
      for (let i = -warmup; i < count; i++) {
        if (i === 0) start = now();
        const before = now();
        const worker = shared ?? create();
        let result;
        try {
          const reply = once(worker, 'message', { signal: AbortSignal.timeout(5000) });
          worker.postMessage(input);
          [result] = await reply;
        } finally {
          if (!shared) await worker.terminate();
        }
        if (i >= 0) ns.push(elapsed(before));
        assert.equal(result, '42');
      }
      return { elapsed: elapsed(start), ns };
    } finally {
      await shared?.terminate();
    }
  }

  for (let round = 0; round < (smoke ? 1 : prepared ? 4 : 3); round++) {
    for (const fixture of ['double', 'lookup']) {
      for (const mode of modes) {
        const result = await sample(mode, fixture);
        assert.equal(result.ns.length, count);
        assert.ok(result.elapsed > 0 && result.ns.every(x => Number.isSafeInteger(x) && x > 0));
        const sorted = result.ns.toSorted((a, b) => a - b);
        const quantile = p => sorted[Math.ceil(p * count) - 1] / 1e6;
        console.log(JSON.stringify({ round: round + 1, fixture, mode, warmup, count,
          turns_s: count * 1e9 / result.elapsed, p50_ms: quantile(.5), p99_ms: quantile(.99), ...result }));
      }
    }
    modes.push(modes.shift());
  }
}
