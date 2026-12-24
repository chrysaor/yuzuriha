import assert from 'node:assert/strict';

export const budget = 100;
export const phases = ['normal', 'skew', 'stall', 'recovery', 'slow'];
export const modes = ['adaptive', 'tokio', 'node'];

const breakerPolicies = ['apiShared', 'apiCap', 'apiBreaker'];
export const holdPolicies = ['apiBreaker', 'hold4', 'hold8'];
export const outagePolicies = [...new Set([...breakerPolicies, ...holdPolicies, 'probe4', 'timed4'])];
export const route = id => Math.floor(id / 8) % 2;

export function trace(count, interval, outage = false, swing = false) {
  return phases.flatMap((phase, p) => Array.from({ length: count }, (_, i) => {
    const id = p * count + i;
    const tenant = phase === 'skew' ? Number(i % 10 === 9) : i % 2;
    let kind = 'normal';
    if (phase === 'stall') {
      if (outage) {
        if (route(id) === 1) kind = [2, 5].includes(i % 8) ? 'cancel' : 'stall';
      } else if (!tenant) kind = i % 8 === 2 ? 'cancel' : 'stall';
    }
    if (phase === 'slow' && !tenant) kind = 'slow';
    const job = { id, tenant, phase, kind, scheduled: id * interval };
    if (swing) {
      job.lookup_ms = route(id) === 0 ? 5 : [5, 40, 500, 5, 20][p];
      if (job.lookup_ms === 500) job.kind = 'stall';
    }
    return job;
  }));
}

export function summarize(jobs, replies) {
  assert.equal(replies.length, jobs.length, 'incomplete trial');
  const pending = new Map(jobs.map(j => [j.id, j]));
  assert.equal(pending.size, jobs.length);
  const counts = { delivered: 0, deadline: 0, cancelled: 0, rejected: 0 };
  const times = [];
  for (const { id, result, end } of replies) {
    const job = pending.get(id);
    assert.ok(job, 'duplicate or unknown reply');
    pending.delete(id);
    assert.ok(Number.isFinite(end), 'invalid reply timestamp');
    const elapsed = end - job.scheduled;
    assert.ok(Number.isFinite(elapsed) && elapsed >= 0);
    if (result === 'cancelled') assert.equal(job.kind, 'cancel');
    else if (!['deadline', 'rejected', 'budget'].includes(result)) {
      assert.ok(['normal', 'slow'].includes(job.kind));
      assert.equal(result, String(job.tenant * 1000000 + id + 1), 'wrong identity or value');
    }
    if (elapsed >= budget || result === 'deadline') counts.deadline++;
    else if (result === 'budget') counts.rejected++;
    else if (result === 'rejected' || result === 'cancelled') counts[result]++;
    else {
      counts.delivered++;
      times.push(elapsed);
    }
  }
  times.sort((a, b) => a - b);
  return { ...counts, p99_ms: times[Math.ceil(times.length * .99) - 1] ?? null };
}

// Reject a silent gap or a probe spanning two phases. The samples
// describe observed RSS, never an operating-system high-water mark.
export function checkSamples(samples) {
  assert.equal(samples.length, phases.length * 4);
  for (const [i, point] of samples.entries()) {
    assert.ok(point && Number.isSafeInteger(point.rss_kib) && point.rss_kib > 0);
    const start = i * 250;
    assert.ok(point.begin >= start && point.begin <= point.end && point.end < start + 250);
  }
}

export const apiPolicies = ['apiBase', 'apiFixed', 'apiLearned'];
export const splitPolicies = ['apiBase', 'split16', 'split32'];
// Network capacity, queues 0 and 1, then result slots per tenant.
export const stallLimits = new Map([
  ['split16', '16 4 4 32'],
  ['peerWait16', '16 4 16 32'],
  ['split2048', '2048 4 4 2052'],
  ['equal6', '16 6 6 32'],
  ['equal8', '16 8 8 32'],
  ['liveQueue', '16 8 8 32'],
  ['freshQueue', '16 8 8 32'],
  // Outage arms also report the cap on API 1.
  ['apiShared', '16 4 4 32 16'],
  ['apiCap', '16 4 4 32 12'],
  ['apiBreaker', '16 4 4 32 12'],
  ['timed4', '16 4 4 32 12 4'],
  ['probe4', '16 4 4 32 12 4'],
  ['hold4', '16 4 4 32 12 4'],
  ['hold8', '16 4 4 32 12 8'],
]);
export const noReserve = policy => splitPolicies.includes(policy) || stallLimits.has(policy);
export const usesQueue = policy => noReserve(policy) || [...apiPolicies, 'reserve15', 'reserve45', 'symmetric4', 'queue4', 'peer8', 'peer16x8', 'queue8', 'queue16', 'queued', 'burst', 'pressure', 'recovery', 'reserved', 'five', 'elastic'].includes(policy);

export function profile(flag) {
  switch (flag) {
    case '--node-elastic': return { service: 'node', selected: ['reserved', 'five', 'elastic'] };
    case '--node-five': return { service: 'node', selected: ['reserved', 'five'] };
    case '--node-reserved': return { service: 'node', selected: ['pressure', 'reserved'] };
    case '--node-recovery': return { service: 'node', selected: ['pressure', 'recovery'] };
    case '--node-pressure': return { service: 'node', selected: ['queued', 'burst', 'pressure'] };
    case '--node-burst': return { service: 'node', selected: ['dynamic', 'queued', 'burst'] };
    case '--node-queue': return { service: 'node', selected: ['dynamic', 'queued'] };
    case '--node-policy': return { service: 'node', selected: ['shared', 'fixed', 'dynamic'] };
    case '--policy': return { service: 'adaptive', selected: ['shared', 'fixed', 'dynamic'] };
    case '--limited-headroom':
      return { service: 'adaptive', selected: ['dynamic', 'queue4', 'peer8'], limited: true, rounds: 20 };
    case '--limited-queue':
      return { service: 'adaptive', selected: ['dynamic', 'queue8', 'queue16'], limited: true, rounds: 20 };
    case '--limited-policy':
      return { service: 'adaptive', selected: ['shared', 'fixed', 'dynamic'], limited: true, rounds: 20 };
    case '--linux-swing':
    case '--linux-timed':
      return { service: 'adaptive', selected: ['apiBreaker', 'probe4', 'timed4'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-probe':
      return { service: 'adaptive', selected: ['apiBreaker', 'hold4', 'probe4'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-hold':
      return { service: 'adaptive', selected: holdPolicies, interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-breaker':
      return { service: 'adaptive', selected: breakerPolicies, interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-fresh':
      return { service: 'adaptive', selected: ['split16', 'liveQueue', 'freshQueue'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-live':
      return { service: 'adaptive', selected: ['split16', 'equal8', 'liveQueue'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-equal':
      return { service: 'adaptive', selected: ['split16', 'equal6', 'equal8'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-stalls':
      return { service: 'adaptive', selected: ['split16', 'peerWait16', 'split2048'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-split':
      return { service: 'adaptive', selected: splitPolicies, interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-learned':
      return { service: 'adaptive', selected: apiPolicies, interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-reserve':
      return { service: 'adaptive', selected: ['symmetric4', 'reserve15', 'reserve45'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-symmetric':
      return { service: 'adaptive', selected: ['slots16', 'symmetric', 'symmetric4'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-peer':
      return { service: 'adaptive', selected: ['slots16', 'dynamic16', 'peer16x8'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-width':
      return { service: 'adaptive', selected: ['slots8', 'slots16'], interval: 1,
        limited: true, rounds: 20, phaseCount: 1000, linux: true };
    case '--linux-smoke': return { limited: true, rounds: 1, linux: true };
    case '--linux-sustained': return { limited: true, rounds: 20, phaseCount: 30_000, linux: true };
    case '--limited-sustained': return { limited: true, rounds: 20, phaseCount: 30_000 };
    case '--limited-smoke': return { limited: true, rounds: 1 };
    case '--limited': return { limited: true, rounds: 20 };
    case '--paired': return { rounds: 20 };
    case '--sample': case '--protection': case '--smoke': case undefined: return {};
    default: throw Error('unknown measurement profile');
  }
}
