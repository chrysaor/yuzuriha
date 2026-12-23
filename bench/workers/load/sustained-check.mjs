// Replay the short pilot independently of the failed five-minute study.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';
import { profile } from './trace.mjs';

const source = new URL('sustained-smoke.jsonl.gz', import.meta.url);
const lines = gunzipSync(readFileSync(source)).toString().split('\n', 3);
const script = fileURLToPath(new URL('sustained.mjs', import.meta.url));
const { phaseCount, rounds } = profile('--limited-sustained');
assert.equal(phaseCount, 30_000);
assert.equal(rounds, 20);

function replay(change, expected, flag = '--limited-smoke') {
  const rows = lines.map(line => JSON.parse(line));
  change(rows);
  const input = rows.map(row => JSON.stringify(row)).join('\n');
  const run = spawnSync(process.execPath, [script, flag], { input, encoding: 'utf8' });
  assert.equal(run.status, expected, run.stderr);
  if (expected) {
    assert.doesNotMatch(run.stderr, /median_delivered_s|adaptive \/ /);
  } else {
    assert.match(run.stderr, /median_delivered_s/);
    const result = run.stdout.trim().split('\n').map(line => JSON.parse(line));
    assert.equal(result.length, 3);
    for (const record of result) {
      assert.match(record.sha256, /^[a-f0-9]{64}$/);
      assert.equal(record.replies, undefined);
      assert.ok(record.lag_max_ms >= record.lag_p99_ms);
    }
  }
}
replay(() => {}, 0);
replay(() => {}, 1, '--limited-sustained');
replay(rows => rows.pop(), 1);
replay(rows => { rows[1] = rows[0]; }, 1);
replay(rows => { rows[0].replies[0].result = '99999999'; }, 1);
replay(rows => { rows[1].clockEnd.offset_ms += 100; }, 1);
replay(rows => { rows[2].after.limits.pids = '128'; }, 1);
replay(rows => { rows[2].sent[0] = -1; }, 1);
replay(rows => { rows[2].failure = 'aborted'; }, 1);
