// Validate the entire run before publishing a phase count.
import assert from 'node:assert/strict';
import { summarize } from './trace.mjs';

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
