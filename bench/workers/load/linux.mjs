import assert from 'node:assert/strict';
import { outagePolicies, apiPolicies, noReserve, stallLimits, usesQueue } from './trace.mjs';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { checkClocks, container } from './limited.mjs';

function start(mode, row, flags, cpu) {
  const worker = container(mode, row, flags, cpu);
  const { child } = worker;
  child.stderr.pipe(process.stderr);
  child.stdin.on('error', () => child.kill('SIGKILL'));
  worker.closed = once(child, 'close').catch(() => [null, 'spawn failed']);
  worker.lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  return worker;
}

export async function linuxTrial(row, swing) {
  const flags = row.policy ? ['--' + row.policy] : [];
  const service = start(row.mode, row, flags, 0);
  const generator = row.generator = {};
  let driver;
  const timer = setTimeout(() => {
    service.child.kill('SIGKILL');
    driver?.child.kill('SIGKILL');
  }, row.count * 5 * row.interval + 15_000);
  try {
    const protocol = swing ? 'swing' : outagePolicies.includes(row.policy) ? 'outage' : row.policy === 'freshQueue' ? 'fresh' : row.policy === 'liveQueue' ? 'live' :
      apiPolicies.includes(row.policy) || noReserve(row.policy) ? 'api' : usesQueue(row.policy) ? 'queued' : 'direct';
    driver = start('generator', generator, [String(row.count), String(row.interval), protocol], 1);
    assert.equal((await service.lines.next()).value, 'ready');
    assert.equal((await driver.lines.next()).value, 'generator-ready');
    if (row.policy) {
      service.child.stdin.write('policy\n');
      row.activePolicy = (await service.lines.next()).value;
      assert.equal(row.activePolicy, row.policy);
    }
    if (stallLimits.has(row.policy)) {
      service.child.stdin.write('limits\n');
      row.limits = (await service.lines.next()).value;
      assert.equal(row.limits, stallLimits.get(row.policy));
    }
    row.before = service.sample();
    generator.before = driver.sample();
    driver.child.stdin.write('ready\n');
    // The host only relays lines. Neither workload has access to the
    // Docker socket, a writable host directory or a network.
    const replies = (async () => {
      for await (const line of service.lines) driver.child.stdin.write(line + '\n');
      driver.child.stdin.end();
    })().catch(error => { driver.child.kill('SIGKILL'); return error; });
    for (;;) {
      const { value } = await driver.lines.next();
      if (value === 'drained') break;
      assert.match(value, /^(?:clock|\d+ [01] (?:normal|slow|stall|cancel|delay5|delay40|delay500) \d+)$/);
      service.child.stdin.write(value + '\n');
    }
    row.after = service.sample();
    generator.after = driver.sample();
    service.child.stdin.end();
    const error = await replies;
    if (error) throw error;
    const result = JSON.parse((await driver.lines.next()).value);
    for (const key of ['clockStart', 'clockEnd', 'sent', 'replies', 'failure']) row[key] = result[key];
    assert.equal((await driver.lines.next()).done, true);
    assert.deepEqual(await service.closed, [0, null]);
    assert.deepEqual(await driver.closed, [0, null]);
    if (row.failure) throw Error(row.failure);
    checkClocks(row.clockStart, row.clockEnd);
  } finally {
    clearTimeout(timer);
    try {
      driver?.remove();
    } finally {
      service.remove();
    }
  }
}
