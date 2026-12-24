import { checkRun } from './limited.mjs';
import { median, pairedRatio, pairedDeliveryChange, queueTarget } from './paired.mjs';
import { Admission, Waiting } from './admission.mjs';
// Validate the entire run before publishing a phase count.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { outagePolicies, route, trace, apiPolicies, splitPolicies, stallLimits, noReserve, checkSamples, summarize } from './trace.mjs';

// Exercise the actual policy handshake before running container trials.
for (const policy of new Set([...apiPolicies, ...splitPolicies, ...stallLimits.keys()])) {
  const limits = stallLimits.get(policy);
  const probe = limits ? 'limits\n' : '';
  const worker = spawnSync('cargo', ['run', '--quiet', '--locked', '--manifest-path',
    'bench/Cargo.toml', '--bin', 'warm', '--', 'adaptive', '--' + policy],
    { input: 'policy\n' + probe + '0 0 normal 0\n', encoding: 'utf8' });
  assert.equal(worker.status, 0, worker.stderr);
  assert.deepEqual(worker.stdout.trim().split(/\r?\n/),
    ['ready', policy, ...(limits ? [limits] : []), '0 deadline 0 ' +
      (outagePolicies.includes(policy) ? '0 expired' : policy === 'freshQueue' ? '0 8 0 0' : policy === 'liveQueue' ? '0 8 0' : noReserve(policy) ? 0 : 25)]);
}

const fault = trace(1000, 1, true).filter(job => job.phase === 'stall');
for (const tenant of [0, 1]) {
  const calls = fault.filter(job => job.tenant === tenant);
  assert.equal(calls.filter(j => j.kind === 'cancel').length, 62);
  assert.equal(calls.filter(j => j.kind === 'stall').length, 186);
  assert.ok(calls.every(j => (route(j.id) === 0) === (j.kind === 'normal')));
}

const job = { id: 1, tenant: 1, kind: 'normal', scheduled: 10 };
const ok = { id: 1, result: '1000002', end: 20 };
assert.throws(() => summarize([job], []));
for (const end of [null, '10', Infinity, NaN]) {
  assert.throws(() => summarize([{ ...job, scheduled: 0 }], [{ ...ok, end }]));
}
assert.throws(() => summarize([job], [ok, ok]));
assert.throws(() => summarize([job], [{ ...ok, result: '2' }]));
assert.throws(() => summarize([job], [{ ...ok, id: 2 }]));
assert.throws(() => summarize([{ ...job, kind: 'stall' }], [ok]));
assert.throws(() => summarize([job], [{ ...ok, result: 'cancelled' }]));
assert.equal(summarize([job], [ok]).delivered, 1);
assert.equal(summarize([job], [{ ...ok, end: 110 }]).deadline, 1);

const samples = Array.from({ length: 20 }, (_, i) => ({
  begin: i * 250 + 124, end: i * 250 + 130, rss_kib: 2048,
}));
checkSamples(samples);
assert.throws(() => checkSamples(samples.slice(1)));
assert.throws(() => checkSamples([null, ...samples.slice(1)]));
assert.throws(() => checkSamples([{ ...samples[0], end: 250 }, ...samples.slice(1)]));
assert.throws(() => checkSamples([{ ...samples[0], rss_kib: 0 }, ...samples.slice(1)]));

// Test the exact threshold without relying on timer granularity.
for (const policy of ['shared', 'fixed', 'dynamic']) {
  const slots = new Admission(policy);
  const held = Array.from({ length: 4 }, () => slots.acquire(0, 0));
  const before = slots.acquire(0, 19.99);
  assert.equal(before === null, policy === 'fixed');
  before?.();
  const at = slots.acquire(0, 20);
  assert.equal(at === null, policy !== 'shared');
  at?.();
  const peers = Array.from({ length: 4 }, () => slots.acquire(1, 21));
  assert.equal(slots.acquire(1, 22), null);
  for (const release of [...peers, ...held]) release();
  assert.equal(slots.active, 0);
  assert.throws(held[0]);
}
const dynamic = new Admission('dynamic');
const old = dynamic.acquire(0, 0);
const young = Array.from({ length: 4 }, () => dynamic.acquire(0, 15));
assert.equal(dynamic.acquire(0, 20), null);
old();
const borrowed = dynamic.acquire(0, 21);
assert.equal(typeof borrowed, 'function');
borrowed();
young.forEach(release => release());
assert.equal(dynamic.active, 0);

const waiting = new Waiting();
const busy = Array.from({ length: 4 }, () => dynamic.acquire(0, 30));
for (let i = 0; i < 24; i++) assert.ok(waiting.add({ tenant: 0, until: 100, id: i }));
assert.equal(waiting.add({ tenant: 0, until: 100 }), false);
assert.ok(waiting.add({ tenant: 1, until: 100, id: 24 }));
const launched = [];
waiting.drain(dynamic, 50, (job, release) => {
  assert.ok(release);
  launched.push(job.id);
  release();
});
assert.deepEqual(launched, [24]);
busy.pop()();
waiting.drain(dynamic, 60, (job, release) => {
  launched.push(job.id);
  busy.push(release);
});
assert.deepEqual(launched, [24, 0]);
waiting.drain(dynamic, 100, (_, release) => assert.equal(release, null));
assert.equal(waiting.length, 0);
busy.forEach(release => release());
assert.equal(dynamic.active, 0);

assert.ok(waiting.add({ tenant: 1, waitUntil: 120, until: 200 }));
waiting.drain(dynamic, 120, (job, release) => {
  assert.equal(release, null);
  assert.ok(job.until > 120);
});
assert.equal(waiting.length, 0);

// A slow grant shortens only the borrowing tenant's new wait budget.
const limited = new Admission('dynamic');
const releaseOld = limited.acquire(0, 0);
const cutoff = (tenant, start, until) => limited.waitUntil(tenant, start, until);
assert.equal(cutoff(0, 19, 99), 99);
assert.equal(cutoff(0, 20, 99), 25);
assert.equal(cutoff(1, 20, 99), 99);
assert.equal(cutoff(0, 20, 23), 23);
releaseOld();
assert.equal(cutoff(0, 21, 99), 99);

// A waiting cutoff stays fixed even if borrowing resumes before drain.
const held = Array.from({ length: 4 }, () => limited.acquire(0, 40));
const stop = cutoff(0, 60, 140);
assert.ok(waiting.add({ tenant: 0, until: 140, waitUntil: stop }));
assert.ok(waiting.add({ tenant: 1, until: 140, waitUntil: cutoff(1, 60, 140) }));
const decisions = [];
const observe = (job, release) => {
  decisions.push([job.tenant, Boolean(release)]);
  release?.();
};
waiting.drain(limited, 64, observe);
assert.equal(waiting.length, 1);
held.forEach(release => release());
waiting.drain(limited, 65, observe);
assert.deepEqual(decisions, [[1, true], [0, false]]);
assert.equal(limited.active, 0);
assert.equal(waiting.length, 0);

// A timeout opens a recovery window only for the affected tenant.
// Late completions from before the timeout cannot close the window.
const recovering = new Admission('dynamic', { recover: true });
const stalled = Array.from({ length: 4 }, () => recovering.acquire(0, 0));
assert.equal(recovering.waitUntil(0, 20, 120), 25);
recovering.acquire(1, 21)('deadline');
assert.equal(recovering.waitUntil(0, 22, 122), 27);
stalled.pop()('deadline');
assert.equal(recovering.waitUntil(0, 23, 123), 123);
stalled.pop()('delivered');
assert.equal(recovering.waitUntil(0, 24, 124), 124);
recovering.acquire(0, 25)('cancelled');
assert.equal(recovering.waitUntil(0, 26, 126), 126);
const probe = recovering.acquire(0, 27);
stalled.pop()('deadline');
probe('delivered');
assert.equal(recovering.waitUntil(0, 28, 128), 128);
recovering.acquire(0, 29)('delivered');
assert.equal(recovering.waitUntil(0, 30, 130), 35);
stalled.pop()();
assert.equal(recovering.active, 0);

// Replacing an expired grant must not allow a fresh burst to consume
// the peer's slots before a successful probe.
const protectedSlots = new Admission('dynamic', { recoveryLimit: 4 });
protectedSlots.acquire(0, 0)('deadline');
const probes = Array.from({ length: 4 }, () => protectedSlots.acquire(0, 1));
assert.equal(protectedSlots.acquire(0, 2), null);
const other = Array.from({ length: 4 }, () => protectedSlots.acquire(1, 3));
other.forEach(release => release('delivered'));
assert.equal(protectedSlots.acquire(0, 4), null);
probes.pop()('delivered');
probes.push(protectedSlots.acquire(0, 5), protectedSlots.acquire(0, 5));
probes.forEach(release => release());
assert.equal(protectedSlots.active, 0);

// A three-slot peer reserve permits exactly one more recovery grant.
// The normal age cap still applies outside recovery.
assert.throws(() => new Admission('dynamic', { recoveryLimit: 9 }), /unknown recovery limit/);
const flexible = new Admission('dynamic', { recoveryLimit: 5 });
const initial = Array.from({ length: 4 }, () => flexible.acquire(0, 0));
assert.equal(flexible.acquire(0, 20), null);
initial.pop()('deadline');
initial.push(flexible.acquire(0, 21), flexible.acquire(0, 21));
assert.equal(typeof initial.at(-1), 'function');
assert.equal(flexible.acquire(0, 22), null);
const protectedPeer = Array.from({ length: 3 }, () => flexible.acquire(1, 23));
assert.equal(flexible.active, 8);
assert.equal(flexible.acquire(1, 24), null);
protectedPeer.forEach(release => release('delivered'));
initial.pop()('delivered');
assert.equal(flexible.acquire(0, 25), null);
initial.forEach(release => release());
assert.equal(flexible.active, 0);

// Under peer pressure, stop renewing the fifth grant without revoking it.
const elastic = new Admission('dynamic', { recoveryLimit: 'elastic' });
elastic.acquire(0, 0)('deadline');
const loans = Array.from({ length: 5 }, () => elastic.acquire(0, 1));
const readers = Array.from({ length: 3 }, () => elastic.acquire(1, 2));
assert.equal(elastic.active, 8);
loans.pop()('cancelled');
assert.equal(elastic.acquire(0, 3), null);
readers.pop()('delivered');
const backlog = new Waiting();
backlog.add({ tenant: 0, id: 1, until: 80 });
backlog.add({ tenant: 1, id: 2, until: 80 });
const order = [];
const accept = (job, release) => {
  order.push(job.id);
  (job.tenant ? readers : loans).push(release);
};
backlog.drain(elastic, 4, accept);
assert.deepEqual(order, [2]);
readers.pop()('delivered');
backlog.add({ tenant: 1, id: 3, until: 80, waitUntil: 5 });
backlog.drain(elastic, 5, (job, release) => {
  if (job.id === 3) assert.equal(release, null);
  else accept(job, release);
});
assert.deepEqual(order, [2, 1]);
assert.equal(elastic.acquire(0, 6), null);
assert.equal(backlog.length, 0);
[...loans, ...readers].forEach(release => release());
assert.equal(elastic.active, 0);

// A stale queued peer must not prevent borrowing, even if the queue
// still contains multiple entries when the scheduled deadline passes.
const demand = new Waiting();
demand.add({ tenant: 1, until: 10, waitUntil: 20 });
demand.add({ tenant: 1, until: 20, waitUntil: 20 });
demand.add({ tenant: 0, until: 20, waitUntil: 20 });
assert.ok(demand.hasPeerDemand(9, 2));
assert.equal(demand.hasPeerDemand(10, 2), false);
assert.ok(demand.hasPeerDemand(10, 1));
assert.equal(demand.hasPeerDemand(20, 1), false);

// Keep whole rounds paired, including zero successes. Never divide by zero.
assert.equal(median([9, 1, 3, 7]), 5);
assert.equal(median([7, 9, 1]), 7);
const series = Array.from({ length: 20 }, (_, i) => ({ round: i + 1, delivered_s: i + 1 }));
const twice = series.map(r => ({ ...r, delivered_s: r.delivered_s * 2 }));
assert.deepEqual(pairedRatio(twice, series), { median: 2, ci95: [2, 2] });
assert.throws(() => pairedRatio(twice.slice(1), series.slice(1)));
assert.throws(() => pairedRatio(twice, series.toReversed()));
assert.throws(() => pairedRatio(twice, [...series.slice(0, -1), series[0]]));
const zeros = twice.map((r, i) => i < 10 ? { ...r, delivered_s: 0 } : r);
assert.deepEqual(pairedRatio(zeros, series), { median: 1, ci95: [0, 2] });
assert.equal(pairedRatio(series, zeros), null);

// Never pool measurements from different quota, clock or artifact settings.
const limits = { cpu: '100000 100000', memory: '268435456', swap: '0', pids: '64' };
const point = { limits, cpu_s: 0, rss_kib: 1024 };
const clockProbe = { offset_ms: 99, rtt_ms: 1 };
const fixture = {
  clockBasis: 'monotonic', image: 'sha256:' + 'a'.repeat(64), warm_sha256: 'b'.repeat(64),
  before: point, after: point, clockStart: clockProbe, clockEnd: clockProbe,
};
checkRun([fixture, fixture]);
checkRun([{ ...fixture, policy: 'dynamic', activePolicy: 'dynamic' }]);
assert.throws(() => checkRun([{ ...fixture, policy: 'fixed', activePolicy: 'shared' }]));
assert.throws(() => checkRun([{ ...fixture, policy: 'dynamic' }]));
for (const change of [{ cpu: 'max 100000' }, { swap: 'max' }, { memory: 'max' }, { pids: '32' }]) {
  const invalid = { ...point, limits: { ...limits, ...change } };
  for (const field of ['before', 'after']) {
    assert.throws(() => checkRun([{ ...fixture, [field]: invalid }]));
  }
}
for (const change of [
  { image: 'sha256:' + 'c'.repeat(64) }, { warm_sha256: 'd'.repeat(64) },
  { clockStart: { ...clockProbe, rtt_ms: 6 } }, { clockEnd: { ...clockProbe, offset_ms: 105 } },
  { clockBasis: undefined }, { clockEnd: undefined }, { before: { ...point, rss_kib: 0 } },
]) assert.throws(() => checkRun([fixture, { ...fixture, ...change }]));

const peers = series.map(({ round }) => ({ round, delivered: round - 1 }));
const improved = peers.map(r => ({ ...r, delivered: r.delivered + 125 }));
assert.deepEqual(pairedDeliveryChange(improved, peers, 250), { median: 50, ci95: [50, 50] });
assert.deepEqual(pairedDeliveryChange(peers, improved, 250), { median: -50, ci95: [-50, -50] });
assert.throws(() => pairedDeliveryChange(improved, peers.toReversed(), 250));
assert.throws(() => pairedDeliveryChange(improved, peers, 100));
assert.throws(() => pairedDeliveryChange(improved, peers, 0));

assert.equal(queueTarget(4995, 4995, { median: 1 }), 'met');
assert.equal(queueTarget(4994, 5000, { median: 1.1 }), 'missed');
assert.equal(queueTarget(5000, 4994, { median: 1.1 }), 'missed');
assert.equal(queueTarget(5000, 5000, { median: .999 }), 'missed');
assert.equal(queueTarget(5000, 5000, null), 'inconclusive');
assert.throws(() => queueTarget(5001, 5000, { median: 1 }));

// A budget refusal is still a rejection unless it reaches the caller late.
const early = { ...ok, result: 'budget', end: job.scheduled + 99 };
assert.equal(summarize([job], [early]).rejected, 1);
const late = summarize([job], [{ ...early, end: job.scheduled + 100 }]);
assert.equal(late.deadline, 1);
assert.equal(late.rejected, 0);
