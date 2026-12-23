// Read one raw trial at a time. Publish a comparison only after checking
// every trial, including ordering, common image, clock and resource limits.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createInterface } from 'node:readline';
import { checkRun, checkLimits } from './limited.mjs';
import { median, pairedRatio } from './paired.mjs';
import { profile, modes, phases, trace } from './trace.mjs';
import { validateTrial } from './validate.mjs';

const flag = process.argv[2] ?? '--limited-sustained';
assert.ok(['--limited-smoke', '--limited-sustained', '--linux-smoke', '--linux-sustained'].includes(flag));
const { phaseCount = 500, rounds, linux } = profile(flag);
const jobs = trace(phaseCount, 2);
const records = [];
const seen = new Set();
for await (const line of createInterface({ input: process.stdin })) {
  assert.ok(records.length < rounds * modes.length, 'unexpected extra trial');
  const row = JSON.parse(line);
  const round = Math.floor(records.length / modes.length) + 1;
  assert.equal(row.round, round);
  assert.ok(modes.includes(row.mode));
  const key = round + '/' + row.mode;
  assert.ok(!seen.has(key), 'duplicate arm ' + key);
  seen.add(key);
  const { sent, replies, ...record } = row;
  record.sha256 = createHash('sha256').update(line).digest('hex');
  try {
    assert.equal(row.guard, false);
    assert.equal(row.policy, undefined);
    assert.equal(row.activePolicy, undefined);
    assert.equal(row.failure, undefined);
    checkRun([records[0] ?? row, row]);
    if (linux) {
      const driver = row.generator;
      assert.equal(driver.image, row.image);
      assert.equal(driver.warm_sha256, row.warm_sha256);
      assert.equal(driver.clockBasis, 'monotonic');
      for (const point of ['before', 'after']) {
        checkLimits(driver[point]);
        assert.equal(row[point].cpuset, '0');
        assert.equal(driver[point].cpuset, '1');
      }
      assert.ok(driver.after.cpu_s >= driver.before.cpu_s);
    } else {
      assert.equal(row.generator, undefined);
    }
    validateTrial(row, jobs);
    const lag = sent.map((time, i) => time - jobs[i].scheduled).sort((a, b) => a - b);
    record.lag_p99_ms = lag[Math.ceil(lag.length * .99) - 1];
    record.lag_max_ms = lag.at(-1);
  } catch (error) {
    // A failed probe still belongs in the record. Never drop and re-pair.
    record.invalid = error.message.slice(0, 200);
    process.exitCode = 1;
  }
  records.push(record);
  console.log(JSON.stringify(record));
}
assert.equal(records.length, rounds * modes.length, 'missing trials');
if (process.exitCode) {
  console.error('Invalid study. No comparative estimates.');
} else {
  const groups = new Map();
  for (const mode of modes) {
    const group = records.filter(row => row.mode === mode);
    groups.set(mode, group);
    const outcomes = {};
    for (const key of ['delivered', 'deadline', 'cancelled', 'rejected']) {
      outcomes[key] = group.reduce((sum, row) => sum + row.total[key], 0);
    }
    const latency = group.map(row => row.total.p99_ms);
    const phaseP99 = {};
    for (const phase of phases) {
      const values = group.map(row => row.phases[phase].p99_ms);
      phaseP99[phase] = values.includes(null) ? null : median(values);
    }
    console.error(mode, JSON.stringify({
      outcomes, median_phase_p99_ms: phaseP99,
      median_delivered_s: median(group.map(row => row.delivered_s)),
      median_p99_ms: latency.includes(null) ? null : median(latency),
      median_cpu_s: median(group.map(row => row.after.cpu_s - row.before.cpu_s)),
      median_end_rss_kib: median(group.map(row => row.after.rss_kib)),
      median_lag_p99_ms: median(group.map(row => row.lag_p99_ms)),
      max_lag_ms: Math.max(...group.map(row => row.lag_max_ms)),
    }));
  }
  if (rounds >= 20) {
    for (const baseline of ['tokio', 'node']) {
      console.error('adaptive /', baseline, JSON.stringify(pairedRatio(
        groups.get('adaptive'), groups.get(baseline))));
    }
  }
}
