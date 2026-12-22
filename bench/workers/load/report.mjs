// Recompute every local sample from replies, including late deliveries.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { trace, modes, phases, summarize } from './trace.mjs';

const rows = readFileSync(0, 'utf8').trim().split('\n').map(line => JSON.parse(line));
const jobs = trace(500, 2);
assert.equal(rows.length, 3 * modes.length);
for (const mode of modes) {
  const group = rows.filter(row => row.mode === mode);
  assert.deepEqual(group.map(row => row.round), [1, 2, 3]);
  for (const row of group) {
    assert.equal(row.failure, undefined);
    assert.equal(row.count, 500);
    assert.equal(row.interval, 2);
    assert.equal(row.sent.length, jobs.length);
    assert.deepEqual(row.total, summarize(jobs, row.replies));
    for (const [i, reply] of row.replies.entries()) {
      const sent = row.sent[reply.id];
      assert.ok(sent >= jobs[reply.id].scheduled && reply.end >= sent);
      if (i) assert.ok(reply.end >= row.replies[i - 1].end);
    }
    for (const phase of phases) {
      assert.deepEqual(row.phases[phase], summarize(jobs.filter(j => j.phase === phase),
        row.replies.filter(r => jobs[r.id].phase === phase)));
    }
    assert.equal(row.elapsed_ms, Math.max(5000, row.replies.at(-1).end));
    assert.equal(row.delivered_s, row.total.delivered * 1000 / row.elapsed_ms);
    assert.ok(row.after.cpu_s >= row.before.cpu_s && row.after.rss_kib > 0);
    console.log(mode, row.round, JSON.stringify(row.total),
      'delivered/s', row.delivered_s.toFixed(2),
      'cpu_s', (row.after.cpu_s - row.before.cpu_s).toFixed(2),
      'end_rss_kib', row.after.rss_kib);
  }
}

for (const mode of modes) {
  const group = rows.filter(row => row.mode === mode);
  const ordered = field => group.map(field).sort((a, b) => a - b);
  const rates = ordered(row => row.delivered_s).map(n => n.toFixed(2));
  const p99 = ordered(row => row.total.p99_ms);
  const sum = field => group.reduce((n, row) => n + row.total[field], 0);
  console.log(mode, 'min/median/max', rates.join('/'), 'median p99 ms', p99[1]?.toFixed(2),
    'delivered/deadline/cancelled/rejected',
    ['delivered', 'deadline', 'cancelled', 'rejected'].map(sum).join('/'));
  for (const phase of phases) {
    const byTenant = [0, 1].map(tenant => {
      const subset = jobs.filter(job => job.phase === phase && job.tenant === tenant);
      const ids = new Set(subset.map(job => job.id));
      return group.map(row => summarize(subset, row.replies.filter(r => ids.has(r.id))).delivered);
    });
    console.log(phase, 'delivered per round by tenant', JSON.stringify(byTenant));
  }
}
