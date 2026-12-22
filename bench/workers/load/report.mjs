// Recompute every local sample from replies, including late deliveries.
import { median, pairedRatio, pairedDeliveryChange, queueTarget } from './paired.mjs';
import { checkRun } from './limited.mjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { usesQueue, profile, checkSamples, trace, modes, phases, summarize } from './trace.mjs';

const rows = readFileSync(0, 'utf8').trim().split('\n').map(line => JSON.parse(line));
const jobs = trace(500, 2);
const paired = ['--paired', '--limited'].includes(process.argv[2]);
const { selected, service, limited, rounds = 3 } = profile(process.argv[2]);
const comparison = selected !== undefined;
const protection = !limited && (comparison || process.argv[2] === '--protection');
const policies = protection ? [false, true] : [false];
const groups = comparison
  ? selected.map(name => ({
      name,
      group: rows.filter(row => row.mode === service && row.policy === name &&
        row.guard === (name === 'fixed')),
    }))
  : modes.flatMap(mode => policies.map(guard => ({
      name: guard ? mode + '-guard' : mode,
      group: rows.filter(row => !row.policy && row.mode === mode &&
        (protection ? row.guard === guard : !row.guard)),
    })));
assert.equal(rows.length, rounds * groups.length);
for (const row of rows) {
  assert.equal(row.failure, undefined,
    `round ${row.round} ${row.policy ?? row.mode} failed: ${row.failure}`);
}
if (limited) checkRun(rows);
else assert.ok(rows.every(row => row.image === undefined));
if (paired || limited) {
  for (const [i, row] of rows.entries()) {
    assert.equal(row.round, Math.floor(i / groups.length) + 1);
    if (comparison) {
      assert.ok(selected.includes(row.policy));
    } else {
      assert.equal(row.guard, false);
      assert.equal(row.policy, undefined);
    }
  }
}
for (const { name, group } of groups) {
  assert.deepEqual(group.map(row => row.round), Array.from({ length: rounds }, (_, i) => i + 1));
  for (const row of group) {
    if (protection) checkSamples(row.samples);
    assert.equal(row.count, 500);
    assert.equal(row.interval, 2);
    assert.equal(row.sent.length, jobs.length);
    assert.deepEqual(row.total, summarize(jobs, row.replies));
    for (const [i, reply] of row.replies.entries()) {
      const sent = row.sent[reply.id];
      assert.ok(Number.isFinite(sent));
      if (usesQueue(row.policy)) {
        assert.ok(Number.isSafeInteger(reply.wait_us) && reply.wait_us >= 0);
        assert.ok(reply.wait_us <= (reply.end - sent) * 1000 + 1);
      }
      assert.ok(sent >= jobs[reply.id].scheduled && reply.end >= sent);
      if (i) assert.ok(reply.end >= row.replies[i - 1].end);
    }
    for (const phase of phases) {
      assert.deepEqual(row.phases[phase], summarize(jobs.filter(j => j.phase === phase),
        row.replies.filter(r => jobs[r.id].phase === phase)));
    }
    assert.equal(row.elapsed_ms, Math.max(5000, row.replies.at(-1).end));
    assert.equal(row.delivered_s, row.total.delivered * 1000 / row.elapsed_ms);
    for (const sample of [row.before, row.after]) {
      assert.ok(Number.isFinite(sample.cpu_s) && sample.cpu_s >= 0);
      assert.ok(Number.isSafeInteger(sample.rss_kib) && sample.rss_kib > 0);
    }
    assert.ok(row.after.cpu_s >= row.before.cpu_s);
    if (usesQueue(row.policy)) {
      const waits = row.replies.map(r => r.wait_us).sort((a, b) => a - b);
      console.log(name, row.round, 'p99 admission wait us', waits[Math.ceil(.99 * waits.length) - 1]);
    }
    console.log(name, row.round, JSON.stringify(row.total),
      'delivered/s', row.delivered_s.toFixed(2),
      'cpu_s', (row.after.cpu_s - row.before.cpu_s).toFixed(2),
      'end_rss_kib', row.after.rss_kib);
  }
}

const baselineSamples = new Map();
const queueStudy = ['--limited-queue', '--limited-headroom'].includes(process.argv[2]);
for (const { name, group } of groups) {
  const peerTotals = {};
  const rates = group.map(row => row.delivered_s);
  const range = [Math.min(...rates), median(rates), Math.max(...rates)];
  const p99 = group.map(row => row.total.p99_ms);
  const sum = field => group.reduce((n, row) => n + row.total[field], 0);
  if (limited) {
    const cpu = median(group.map(row => row.after.cpu_s - row.before.cpu_s));
    const rss = median(group.map(row => row.after.rss_kib));
    console.log(name, 'median delivered/s/core', median(rates).toFixed(2),
      'median cgroup CPU seconds', cpu.toFixed(3), 'median end RSS KiB', rss);
  }
  console.log(name, 'min/median/max', range.map(n => n.toFixed(2)).join('/'),
    'median p99 ms', p99.includes(null) ? 'undefined' : median(p99).toFixed(2),
    'delivered/deadline/cancelled/rejected',
    ['delivered', 'deadline', 'cancelled', 'rejected'].map(sum).join('/'));
  for (const phase of phases) {
    const byTenant = [0, 1].map(tenant => {
      const subset = jobs.filter(job => job.phase === phase && job.tenant === tenant);
      const ids = new Set(subset.map(job => job.id));
      return group.map(row => summarize(subset, row.replies.filter(r => ids.has(r.id))));
    });
    const delivered = byTenant.map(rounds => rounds.map(r => r.delivered));
    console.log(phase, 'delivered per round by tenant', JSON.stringify(delivered));
    if (paired || limited) {
      const latency = group.map(row => row.phases[phase].p99_ms);
      console.log(name, phase, 'successful p99 ms by round', JSON.stringify(latency));
      const counts = ['delivered', 'deadline', 'cancelled', 'rejected']
        .map(key => group.reduce((sum, row) => sum + row.phases[phase][key], 0));
      console.log(name, phase, 'delivered/deadline/cancelled/rejected', counts.join('/'));
    }
    if (limited && comparison) {
      for (const tenant of [0, 1]) {
        const offered = jobs.filter(job => job.phase === phase && job.tenant === tenant).length;
        const sample = group.map(({ round }, i) => ({ round, delivered: delivered[tenant][i] }));
        const total = delivered[tenant].reduce((a, b) => a + b, 0);
        const key = phase + '/' + tenant;
        console.log(name, key, 'timely', total + '/' + (offered * group.length));
        if (tenant === 1) peerTotals[phase] = total;
        if (name === selected[0]) baselineSamples.set(key, sample);
        else console.log(name, key, 'change vs', selected[0], '(pp)',
          JSON.stringify(pairedDeliveryChange(sample, baselineSamples.get(key), offered)));
      }
    }
    const slowPeer = phase === 'slow' && selected?.includes('elastic');
    if (service === 'node' && (slowPeer || ['skew', 'stall', 'recovery'].includes(phase))) {
      const tenant = Number(phase === 'stall' || slowPeer);
      const offered = jobs.filter(j => j.phase === phase && j.tenant === tenant).length * group.length;
      const successes = delivered[tenant].reduce((a, b) => a + b, 0);
      console.log(name, phase, 'target', successes + '/' + offered,
        successes === offered ? 'met' : 'missed');
      console.log(name, phase, 'target p99 ms by round',
        byTenant[tenant].map(r => r.p99_ms?.toFixed(2) ?? 'none').join('/'));
    }
    if (usesQueue(name) && (phase === 'recovery' || phase === 'slow' || (queueStudy && phase === 'stall'))) {
      const tenant = Number(phase !== 'recovery');
      const waits = group.map(row => {
        const sorted = row.replies
          .filter(({ id }) => jobs[id].phase === phase && jobs[id].tenant === tenant)
          .map(r => r.wait_us).sort((a, b) => a - b);
        return sorted[Math.ceil(.99 * sorted.length) - 1];
      });
      console.log(name, phase, 'tenant', tenant, 'p99 admission wait us by round', waits.join('/'));
      if (queueStudy) console.log(name, phase, 'median p99 admission wait us', median(waits));
      console.log(name, phase, 'tenant', tenant, 'deadlines by round',
        byTenant[tenant].map(r => r.deadline).join('/'));
    }
    if (protection) {
      const offset = phases.indexOf(phase) * 4;
      const rss = group.map(row =>
        Math.max(...row.samples.slice(offset, offset + 4).map(point => point.rss_kib)));
      console.log(phase, 'largest observed RSS KiB per round', rss.join('/'));
    }
  }
  if (queueStudy && name !== selected[0]) {
    const ratio = pairedRatio(group, groups[0].group);
    console.log(name, 'overall throughput ratio vs dynamic', JSON.stringify(ratio));
    console.log(name, 'queue target', queueTarget(peerTotals.stall, peerTotals.slow, ratio));
  }
}

if (paired) {
  const byMode = new Map(groups.map(({ name, group }) => [name, group]));
  for (const baseline of ['tokio', 'node']) {
    const ratio = pairedRatio(byMode.get('adaptive'), byMode.get(baseline));
    console.log(limited ? 'limited delivered/s/core ratio adaptive /' : 'local delivered/s ratio adaptive /', baseline,
      ratio ? JSON.stringify(ratio) : 'undefined (zero baseline)');
  }
}
