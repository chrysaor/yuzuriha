import { Admission, Waiting } from './admission.mjs';
// Validate the entire run before publishing a phase count.
import assert from 'node:assert/strict';
import { checkSamples, summarize } from './trace.mjs';

const job = { id: 1, tenant: 1, kind: 'normal', scheduled: 10 };
const ok = { id: 1, result: '1000002', end: 20 };
assert.throws(() => summarize([job], []));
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
