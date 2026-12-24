import assert from 'node:assert/strict';
import { holdPolicies, outagePolicies, noReserve, phases, summarize, usesQueue } from './trace.mjs';

// Derive the expected length and elapsed floor from the caller's fixed trace.
export function validateTrial(row, jobs) {
  assert.equal(row.count, jobs.length / phases.length);
  assert.equal(row.interval, jobs[1].scheduled - jobs[0].scheduled);
  assert.equal(row.sent.length, jobs.length);
  assert.deepEqual(row.total, summarize(jobs, row.replies));
  const fresh = row.policy === 'freshQueue';
  const byId = fresh ? new Map(row.replies.map(r => [r.id, r])) : null;
  const used = new Set();
  for (const [i, reply] of row.replies.entries()) {
    assert.equal(reply.lookup_ms, jobs[reply.id].lookup_ms);
    if (outagePolicies.includes(row.policy)) {
      const state = reply.circuit;
      const probeOnly = row.policy === 'probe4' || row.policy === 'timed4';
      if (reply.hold_ms !== undefined || row.policy === 'timed4' &&
          ['holdEnd', 'probeEnd', 'resumed'].includes(state)) {
        assert.ok(probeOnly && ['holdEnd', 'probeEnd', 'resumed'].includes(state));
        assert.ok(Number.isSafeInteger(reply.hold_ms));
        if (row.policy === 'probe4') assert.equal(reply.hold_ms, 50);
        else assert.ok(reply.hold_ms >= 6 && reply.hold_ms <= 45);
      }
      assert.ok(['pass', 'expired', 'blocked', 'probe', 'probeEnd', 'full', 'holdEnd', 'resumed'].includes(state));
      if (state === 'blocked') assert.ok(probeOnly || row.policy === 'apiBreaker');
      if (state === 'probe') assert.ok(probeOnly || holdPolicies.includes(row.policy));
      if (['full', 'holdEnd', 'resumed'].includes(state)) {
        assert.ok(probeOnly || row.policy === 'hold4' || row.policy === 'hold8');
      }
      if (state === 'probeEnd') assert.ok(probeOnly);
      if (state === 'holdEnd' || state === 'probeEnd') assert.ok(['rejected', 'deadline'].includes(reply.result));
      if (['blocked', 'full', 'expired'].includes(state)) {
        assert.equal(reply.wait_us, 0);
        assert.equal(reply.result, state === 'expired' ? 'deadline' : 'rejected');
      }
    } else assert.equal(reply.circuit, undefined);
    if (reply.result === 'budget') assert.ok(['apiFixed', 'apiLearned', 'reserve15', 'reserve45'].includes(row.policy));
    if (fresh) {
      assert.ok(Number.isSafeInteger(reply.reopened_by) && reply.reopened_by >= 0);
      if (reply.reopened_by) {
        const source = byId.get(reply.reopened_by - 1);
        assert.ok(source && source.id < reply.id && !used.has(source.id));
        used.add(source.id);
        assert.equal(jobs[source.id].tenant, jobs[reply.id].tenant);
        assert.ok(['normal', 'slow'].includes(jobs[source.id].kind));
        assert.ok(!['rejected', 'cancelled'].includes(source.result));
        assert.equal(source.queue_limit, 4);
        assert.equal(reply.queue_limit, 8);
      }
    } else assert.equal(reply.reopened_by, undefined);
    if (fresh || row.policy === 'liveQueue') {
      assert.ok(Number.isSafeInteger(reply.oldest_us) && reply.oldest_us >= 0);
      assert.equal(reply.queue_limit, reply.oldest_us >= 50_000 ? 4 : 8);
      if (reply.id < 2) assert.equal(reply.oldest_us, 0);
    } else {
      assert.equal(reply.queue_limit, undefined);
      assert.equal(reply.oldest_us, undefined);
    }
    const ms = reply.reserve_ms;
    if (row.policy === 'apiLearned') {
      assert.ok(Number.isSafeInteger(ms) && ms >= 6 && ms <= 45);
      if (reply.id === 0) assert.equal(ms, 25);
    } else if (row.policy === 'apiFixed') assert.equal(ms, 25);
    else if (noReserve(row.policy)) assert.equal(ms, 0);
    else assert.equal(ms, undefined);
    const sent = row.sent[reply.id];
    assert.ok(Number.isFinite(sent));
    if (reply.id) assert.ok(sent >= row.sent[reply.id - 1]);
    if (usesQueue(row.policy)) {
      assert.ok(Number.isSafeInteger(reply.wait_us) && reply.wait_us >= 0);
      assert.ok(reply.wait_us <= (reply.end - sent) * 1000 + 1);
    } else {
      assert.equal(reply.wait_us, undefined);
    }
    assert.ok(sent >= jobs[reply.id].scheduled && reply.end >= sent);
    if (i) assert.ok(reply.end >= row.replies[i - 1].end);
  }
  for (const phase of phases) {
    assert.deepEqual(row.phases[phase], summarize(jobs.filter(j => j.phase === phase),
      row.replies.filter(r => jobs[r.id].phase === phase)));
  }
  assert.equal(row.elapsed_ms, Math.max(jobs.length * row.interval, row.replies.at(-1).end));
  assert.equal(row.delivered_s, row.total.delivered * 1000 / row.elapsed_ms);
  for (const sample of [row.before, row.after]) {
    assert.ok(Number.isFinite(sample.cpu_s) && sample.cpu_s >= 0);
    assert.ok(Number.isSafeInteger(sample.rss_kib) && sample.rss_kib > 0);
  }
  assert.ok(row.after.cpu_s >= row.before.cpu_s);
}
