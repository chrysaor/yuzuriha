// Read one raw trial at a time. Publish a comparison only after checking
// every trial, including ordering, common image, clock and resource limits.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createInterface } from 'node:readline';
import { checkRun, checkLimits } from './limited.mjs';
import { median, pairedRatio } from './paired.mjs';
import { route, stallLimits, profile, modes, phases, trace, summarize } from './trace.mjs';
import { validateTrial } from './validate.mjs';

const flag = process.argv[2] ?? '--limited-sustained';
assert.ok(['--linux-hold', '--linux-probe', '--linux-timed', '--linux-swing', '--linux-breaker', '--linux-fresh', '--linux-live', '--linux-equal', '--linux-stalls', '--linux-split', '--linux-learned', '--linux-reserve', '--linux-symmetric', '--linux-peer', '--linux-width', '--limited-smoke', '--limited-sustained', '--linux-smoke', '--linux-sustained'].includes(flag));
const { phaseCount = 500, rounds, linux, interval = 2, selected, service } = profile(flag);
const reserve = flag === '--linux-reserve' || flag === '--linux-learned';
const equal = flag === '--linux-fresh' || flag === '--linux-live' || flag === '--linux-equal';
const swing = flag === '--linux-swing';
const timed = swing || flag === '--linux-timed';
const hold = timed || flag === '--linux-hold' || flag === '--linux-probe';
const outage = hold || flag === '--linux-breaker';
const stalls = outage || equal || flag === '--linux-stalls';
const split = stalls || flag === '--linux-split';
const byTenant = split || reserve || flag === '--linux-peer' || flag === '--linux-symmetric';
const jobs = trace(phaseCount, interval, outage, swing);
const arms = selected ?? modes;
const arm = row => selected ? row.policy : row.mode;
const records = [];
const seen = new Set();
for await (const line of createInterface({ input: process.stdin })) {
  assert.ok(records.length < rounds * arms.length, 'unexpected extra trial');
  const row = JSON.parse(line);
  const round = Math.floor(records.length / arms.length) + 1;
  assert.equal(row.round, round);
  assert.ok(arms.includes(arm(row)));
  const key = round + '/' + arm(row);
  assert.ok(!seen.has(key), 'duplicate arm ' + key);
  seen.add(key);
  const { sent, replies, ...record } = row;
  record.sha256 = createHash('sha256').update(line).digest('hex');
  try {
    assert.equal(row.guard, false);
    if (selected) assert.equal(row.mode, service);
    else assert.equal(row.policy, undefined);
    assert.equal(row.activePolicy, row.policy);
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
    if (row.policy === 'freshQueue') {
      record.reopened = replies.filter(r => r.reopened_by).map(r =>
        ({ tenant: jobs[r.id].tenant, source: r.reopened_by - 1, arrival: r.id }));
    }
    if (row.policy === 'liveQueue' || row.policy === 'freshQueue') {
      record.constrained = [0, 1].map(tenant => Object.fromEntries(phases.map(phase =>
        [phase, replies.filter(r => r.queue_limit === 4 && jobs[r.id].tenant === tenant &&
          jobs[r.id].phase === phase).length])));
    }
    if (stalls) {
      assert.equal(row.limits, stallLimits.get(row.policy));
      record.tenantPhases = [0, 1].map(tenant => Object.fromEntries(phases.map(phase => {
        const matches = job => job.tenant === tenant && job.phase === phase;
        return [phase, summarize(jobs.filter(matches), replies.filter(r => matches(jobs[r.id])))];
      })));
    }
    if (split || flag === '--linux-learned') {
      record.apis = [0, 1].map(api => {
        const routed = job => route(job.id) === api;
        const outcomes = replies.filter(routed);
        return { ...summarize(jobs.filter(routed), outcomes),
          median_reserve_ms: median(outcomes.map(r => r.reserve_ms)) };
      });
    }
    if (outage) {
      if (hold) {
        record.holds = Object.fromEntries(['full', 'holdEnd', 'resumed',
          ...(timed || flag === '--linux-probe' ? ['probeEnd'] : [])].map(state => {
          const subset = replies.filter(r => r.circuit === state);
          const ids = new Set(subset.map(r => r.id));
          return [state, summarize(jobs.filter(job => ids.has(job.id)), subset)];
        }));
      }
      if (timed) {
        const held = replies.filter(r => ['holdEnd', 'probeEnd', 'resumed'].includes(r.circuit));
        assert.ok(held.every(r => Number.isSafeInteger(r.hold_ms)));
        record.holdBudgets = {};
        record.failedWaitUs = 0;
        for (const r of held) {
          record.holdBudgets[r.hold_ms] = (record.holdBudgets[r.hold_ms] ?? 0) + 1;
          if (r.circuit !== 'resumed') record.failedWaitUs += r.wait_us;
        }
      }
      record.repliesBlocked = replies.filter(r => r.circuit === 'blocked').length;
      record.apiPhases = [0, 1].map(api => Object.fromEntries(phases.map(phase => {
        const matches = job => route(job.id) === api && job.phase === phase;
        const results = replies.filter(r => matches(jobs[r.id]));
        return [phase, { ...summarize(jobs.filter(matches), results),
          blocked: results.filter(r => r.circuit === 'blocked').length,
          probes: results.filter(r => r.circuit === 'probe').length }];
      })));
    }
    if (byTenant) {
      record.tenants = [0, 1].map(tenant => summarize(
        jobs.filter(job => job.tenant === tenant),
        replies.filter(reply => jobs[reply.id].tenant === tenant)));
      const waitP99 = tenant => {
        const waits = replies.filter(reply => jobs[reply.id].tenant === tenant)
          .map(reply => reply.wait_us).sort((a, b) => a - b);
        return waits[Math.ceil(waits.length * .99) - 1];
      };
      if (reserve) {
        record.early = [0, 1].map(tenant => replies.filter(reply =>
          jobs[reply.id].tenant === tenant && reply.result === 'budget').length);
      }
      if (split || reserve || row.policy === 'symmetric4') record.wait_p99_us = [0, 1].map(waitP99);
      if (row.policy === 'peer16x8') record.peer_wait_p99_us = waitP99(1);
    }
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
assert.equal(records.length, rounds * arms.length, 'missing trials');
if (process.exitCode) {
  console.error('Invalid study. No comparative estimates.');
} else {
  const groups = new Map();
  const totals = new Map();
  const cpu = group => median(group.map(row =>
    (row.after.cpu_s - row.before.cpu_s) * 1e6 / row.total.delivered));
  for (const mode of arms) {
    const group = records.filter(row => arm(row) === mode);
    groups.set(mode, group);
    const outcomes = {};
    for (const key of ['delivered', 'deadline', 'cancelled', 'rejected']) {
      outcomes[key] = group.reduce((sum, row) => sum + row.total[key], 0);
    }
    if (byTenant) {
      const tenants = [0, 1].map(index => Object.fromEntries(Object.keys(outcomes).map(key =>
        [key, group.reduce((sum, row) => sum + row.tenants[index][key], 0)])));
      const phaseCounts = equal ? {
        peerStallRejected: group.reduce((sum, row) => sum + row.tenantPhases[1].stall.rejected, 0),
        recoveryDelivered: group.reduce((sum, row) => sum + row.tenantPhases[0].recovery.delivered, 0),
      } : undefined;
      if (equal) {
        const fault = group.map(row => row.tenantPhases[0].stall);
        const eligible = Object.fromEntries(Object.entries(outcomes).map(([key, count]) =>
          [key, count - fault.reduce((sum, phase) => sum + phase[key], 0)]));
        console.error(mode, JSON.stringify({ eligible }));
      }
      if (outage) {
        const sum = (api, phase, key) => group.reduce((n, row) => n + row.apiPhases[api][phase][key], 0);
        const stats = {
          failedWaitUs: timed ? group.reduce((n, row) => n + row.failedWaitUs, 0) : undefined,
          injectedDeadlines: swing ? sum(1, 'stall', 'deadline') : undefined,
          eligibleDeadlines: swing ? outcomes.deadline - sum(1, 'stall', 'deadline') : undefined,
          healthyRejected: sum(0, 'stall', 'rejected'),
          recoveryDelivered: sum(1, 'recovery', 'delivered'),
          eligibleRejected: outcomes.rejected - sum(1, 'stall', 'rejected'),
          blocked: group.reduce((n, row) => n + row.repliesBlocked, 0),
        };
        console.error(mode, JSON.stringify(stats));
        totals.set(mode, { outcomes, tenants, stats });
      } else totals.set(mode, { outcomes, tenants, phaseCounts });
      console.error(mode, JSON.stringify({
        tenants, phaseCounts,
        median_cpu_us_per_delivery: group.every(row => row.total.delivered > 0) ? cpu(group) : null,
        early_by_tenant: reserve ? [0, 1].map(i =>
          group.reduce((sum, row) => sum + row.early[i], 0)) : undefined,
        median_wait_p99_us: split || reserve || mode === 'symmetric4'
          ? [0, 1].map(i => median(group.map(row => row.wait_p99_us[i]))) : undefined,
        median_peer_wait_p99_us: mode === 'peer16x8'
          ? median(group.map(row => row.peer_wait_p99_us)) : undefined,
      }));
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
  if (outage) {
    for (const [control, candidate] of [[arms[0], arms[1]], [arms[0], arms[2]], [arms[1], arms[2]]]) {
      const base = totals.get(control);
      const trial = totals.get(candidate);
      const ratio = pairedRatio(groups.get(candidate), groups.get(control));
      console.error(candidate + ' / ' + control, JSON.stringify({
        ratio,
        jointImprovement: timed && control === 'probe4' ?
          trial.stats.failedWaitUs < base.stats.failedWaitUs &&
          trial.stats.eligibleRejected < base.stats.eligibleRejected : undefined,
        meetsCriteria: ratio !== null && ratio.ci95[0] >= .99 &&
          (hold ? trial.stats.healthyRejected <= base.stats.healthyRejected &&
            trial.stats.eligibleRejected < base.stats.eligibleRejected &&
            trial.stats.recoveryDelivered > base.stats.recoveryDelivered :
            trial.stats.healthyRejected < base.stats.healthyRejected &&
            trial.stats.eligibleRejected <= base.stats.eligibleRejected &&
            trial.stats.recoveryDelivered >= base.stats.recoveryDelivered) &&
          trial.outcomes.deadline <= base.outcomes.deadline &&
          trial.tenants.every((tenant, i) => tenant.delivered >= base.tenants[i].delivered),
      }));
    }
  } else if (byTenant) {
    const [reference, direct, queued] = selected;
    const baseline = groups.get(reference);
    const fixed = totals.get(reference);
    console.error(queued + ' / ' + direct, JSON.stringify(pairedRatio(
      groups.get(queued), groups.get(direct))));
    for (const name of [direct, queued]) {
      const ratio = pairedRatio(groups.get(name), baseline);
      const candidate = totals.get(name);
      if (stalls && name === 'split2048') {
        console.error(name + ' / ' + reference, JSON.stringify({ ratio, diagnostic: true }));
        continue;
      }
      const fewerRefusals = equal
        ? candidate.phaseCounts.peerStallRejected < fixed.phaseCounts.peerStallRejected &&
          candidate.phaseCounts.recoveryDelivered >= fixed.phaseCounts.recoveryDelivered
        : stalls ? candidate.tenants[1].rejected < fixed.tenants[1].rejected
          : candidate.outcomes.rejected < fixed.outcomes.rejected;
      console.error(name + ' / ' + reference, JSON.stringify({
        ratio,
        meetsCriteria: ratio !== null && ratio.ci95[0] >= .99 &&
          (split ? candidate.outcomes.deadline <= fixed.outcomes.deadline && fewerRefusals :
            candidate.outcomes.deadline < fixed.outcomes.deadline) &&
          candidate.outcomes.rejected + (reserve ? candidate.outcomes.deadline : 0) <=
            fixed.outcomes.rejected + (reserve ? fixed.outcomes.deadline : 0) &&
          candidate.tenants.every((tenant, i) => tenant.delivered >= fixed.tenants[i].delivered),
      }));
    }
  } else if (selected) {
    const base = groups.get('slots8');
    const wider = groups.get('slots16');
    const ratio = pairedRatio(wider, base);
    const rss = group => median(group.map(row => row.after.rss_kib));
    const phaseOk = records.every(row => phases.every(phase => {
      const p99 = row.phases[phase].p99_ms;
      return p99 !== null && p99 < 100;
    }));
    const defined = records.every(row => row.total.delivered > 0);
    console.error('slots16 / slots8', JSON.stringify({
      ratio,
      median_cpu_us_per_delivery: defined ? [cpu(base), cpu(wider)] : null,
      phaseOk,
      meetsCriteria: defined && ratio !== null && ratio.ci95[0] > 1 && phaseOk &&
        cpu(wider) <= 1.1 * cpu(base) && rss(wider) <= 1.1 * rss(base),
    }));
  } else if (rounds >= 20) {
    for (const baseline of ['tokio', 'node']) {
      console.error('adaptive /', baseline, JSON.stringify(pairedRatio(
        groups.get('adaptive'), groups.get(baseline))));
    }
  }
}
