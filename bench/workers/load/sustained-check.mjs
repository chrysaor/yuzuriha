// Replay the pilots and width study independently of the failed five-minute study.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';
import { profile } from './trace.mjs';

const readLines = name => gunzipSync(readFileSync(new URL(name, import.meta.url)))
  .toString().trim().split('\n');
const lines = readLines('sustained-smoke.jsonl.gz');
const linux = readLines('linux-smoke.jsonl.gz');
const script = fileURLToPath(new URL('sustained.mjs', import.meta.url));
const { phaseCount, rounds } = profile('--limited-sustained');
assert.equal(phaseCount, 30_000);
assert.equal(rounds, 20);

function replay(change, expected, flag = '--limited-smoke', pilot = lines) {
  const rows = pilot.map(line => JSON.parse(line));
  change(rows);
  const input = rows.map(row => JSON.stringify(row)).join('\n');
  const run = spawnSync(process.execPath, [script, flag], { input, encoding: 'utf8' });
  assert.equal(run.status, expected, run.stderr);
  if (expected) {
    assert.doesNotMatch(run.stderr, /median_delivered_s|meetsCriteria|adaptive \/ /);
  } else {
    assert.match(run.stderr, /median_delivered_s/);
    const result = run.stdout.trim().split('\n').map(line => JSON.parse(line));
    assert.equal(result.length, rows.length);
    for (const [index, record] of result.entries()) {
      if (flag === '--linux-swing') {
        const injected = record.apiPhases[1].stall;
        assert.equal(injected.rejected + injected.deadline, 496);
        assert.equal(injected.delivered + injected.cancelled, 0);
        assert.equal(record.apiPhases[0].stall.delivered +
          record.apiPhases[0].stall.rejected + record.apiPhases[0].stall.deadline, 504);
        assert.equal(record.total.cancelled, 0);
      }
      if (flag === '--linux-timed' || flag === '--linux-swing') {
        const held = rows[index].replies.filter(r =>
          ['holdEnd', 'probeEnd', 'resumed'].includes(r.circuit));
        const waits = held.filter(r => r.circuit !== 'resumed');
        assert.equal(record.failedWaitUs, waits.reduce((n, r) => n + r.wait_us, 0));
        assert.equal(Object.values(record.holdBudgets).reduce((a, b) => a + b, 0), held.length);
        if (record.policy === 'apiBreaker') assert.equal(held.length, 0);
        else {
          assert.ok(record.failedWaitUs > 0);
          if (flag === '--linux-timed') assert.ok(record.holds.resumed.delivered > 0);
        }
      }
      assert.match(record.sha256, /^[a-f0-9]{64}$/);
      assert.equal(record.replies, undefined);
      if (['--linux-stalls', '--linux-equal', '--linux-live', '--linux-fresh'].includes(flag)) {
        for (const [i, phases] of record.tenantPhases.entries()) {
          for (const key of ['delivered', 'deadline', 'cancelled', 'rejected']) {
            assert.equal(Object.values(phases).reduce((sum, phase) => sum + phase[key], 0),
              record.tenants[i][key]);
          }
        }
        assert.equal(record.tenantPhases[0].stall.delivered, 0);
        assert.equal(record.tenantPhases[1].stall.cancelled, 0);
      }
      if (flag === '--linux-hold' || flag === '--linux-probe') {
        const { full, holdEnd, resumed } = record.holds;
        assert.equal(full.delivered + holdEnd.delivered, 0);
        if (flag === '--linux-probe') {
          const { probeEnd } = record.holds;
          assert.equal(probeEnd.delivered, 0);
          if (record.policy === 'probe4') {
            assert.ok(record.repliesBlocked > 0 && probeEnd.rejected > 0);
          } else assert.equal(probeEnd.rejected + probeEnd.deadline, 0);
        }
        if (record.policy === 'apiBreaker') {
          assert.equal(full.rejected + holdEnd.rejected + resumed.delivered, 0);
        } else {
          if (record.policy !== 'probe4') assert.equal(record.repliesBlocked, 0);
          assert.ok(full.rejected > 0 && holdEnd.rejected > 0);
        }
      }
      if (flag === '--linux-breaker') {
        const [healthy, affected] = record.apiPhases;
        assert.equal(affected.stall.delivered, 0);
        assert.equal(healthy.stall.delivered + healthy.stall.rejected + healthy.stall.deadline, 504);
        assert.equal(affected.stall.rejected + affected.stall.deadline + affected.stall.cancelled, 496);
        assert.equal(record.repliesBlocked, affected.stall.blocked + affected.recovery.blocked);
        if (record.policy === 'apiBreaker') {
          assert.ok(affected.stall.blocked > 0);
          assert.equal(affected.recovery.probes, 1);
        } else assert.equal(record.repliesBlocked, 0);
      }
      if (record.policy === 'liveQueue') {
        assert.ok(record.constrained[0].stall > 0);
        assert.equal(record.constrained[1].stall, 0);
        assert.equal(record.constrained[0].slow, 0);
      }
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

replay(() => {}, 0, '--linux-smoke', linux);
replay(() => {}, 1, '--linux-smoke');
replay(() => {}, 1, '--limited-smoke', linux);
replay(rows => { rows[1].generator.before.cpuset = '0'; }, 1, '--linux-smoke', linux);
replay(rows => { rows[2].after.cpuset = '1'; }, 1, '--linux-smoke', linux);
replay(rows => { rows[0].generator.after.limits.swap = '1'; }, 1, '--linux-smoke', linux);
replay(rows => { rows[2].generator.image = rows[2].warm_sha256; }, 1, '--linux-smoke', linux);

const width = readLines('linux-width.jsonl.gz');
replay(() => {}, 0, '--linux-width', width);
replay(rows => { rows[0].activePolicy = 'slots32'; }, 1, '--linux-width', width);
replay(rows => { rows[1].policy = rows[0].policy; }, 1, '--linux-width', width);
replay(rows => rows.pop(), 1, '--linux-width', width);

const peer = readLines('linux-peer.jsonl.gz');
replay(() => {}, 0, '--linux-peer', peer);
replay(rows => rows.pop(), 1, '--linux-peer', peer);
replay(rows => { rows[0].activePolicy = 'slots8'; }, 1, '--linux-peer', peer);
replay(rows => {
  const queued = rows.find(row => row.policy === 'peer16x8');
  delete queued.replies[0].wait_us;
}, 1, '--linux-peer', peer);
replay(rows => {
  const direct = rows.find(row => row.policy === 'dynamic16');
  direct.replies[0].wait_us = 0;
}, 1, '--linux-peer', peer);

replay(() => {}, 1, '--linux-symmetric', readLines('linux-symmetric-pilot.jsonl.gz'));
replay(() => {}, 1, '--linux-symmetric', readLines('linux-symmetric-repeat.jsonl.gz'));
const symmetric = readLines('linux-symmetric.jsonl.gz');
replay(() => {}, 0, '--linux-symmetric', symmetric);
replay(rows => rows.pop(), 1, '--linux-symmetric', symmetric);
replay(rows => {
  const queued = rows.find(row => row.policy === 'symmetric4');
  queued.activePolicy = 'queue4';
}, 1, '--linux-symmetric', symmetric);
replay(rows => {
  const queued = rows.find(row => row.policy === 'symmetric4');
  queued.replies[0].wait_us = -1;
}, 1, '--linux-symmetric', symmetric);

const reserve = readLines('linux-reserve.jsonl.gz');
replay(() => {}, 0, '--linux-reserve', reserve);
replay(rows => rows.pop(), 1, '--linux-reserve', reserve);
replay(rows => {
  const baseline = rows.find(row => row.policy === 'symmetric4');
  baseline.replies.find(reply => reply.result === 'rejected').result = 'budget';
}, 1, '--linux-reserve', reserve);
replay(rows => {
  const refusal = rows.flatMap(row => row.replies).find(reply => reply.result === 'budget');
  refusal.wait_us = -1;
}, 1, '--linux-reserve', reserve);
replay(() => {}, 1, '--linux-learned', readLines('linux-learned-preflight.jsonl.gz'));

const learned = readLines('linux-learned.jsonl.gz');
replay(() => {}, 0, '--linux-learned', learned);
replay(rows => {
  rows.find(row => row.policy === 'apiLearned').replies[0].reserve_ms = 46;
}, 1, '--linux-learned', learned);
replay(rows => {
  delete rows.find(row => row.policy === 'apiFixed').replies[0].reserve_ms;
}, 1, '--linux-learned', learned);

const split = readLines('linux-split.jsonl.gz');
replay(() => {}, 0, '--linux-split', split);
replay(rows => {
  rows.find(row => row.policy === 'split16').replies[0].reserve_ms = 25;
}, 1, '--linux-split', split);
replay(rows => {
  const wider = rows.find(row => row.policy === 'split32');
  wider.replies.find(r => r.result === 'rejected').result = 'budget';
}, 1, '--linux-split', split);

const stalls = readLines('linux-stalls.jsonl.gz');
replay(() => {}, 0, '--linux-stalls', stalls);
replay(rows => {
  rows.find(row => row.policy === 'split2048').limits = '2048 4 4 32';
}, 1, '--linux-stalls', stalls);
replay(rows => {
  delete rows.find(row => row.policy === 'peerWait16').limits;
}, 1, '--linux-stalls', stalls);

const equal = readLines('linux-equal.jsonl.gz');
replay(() => {}, 0, '--linux-equal', equal);
replay(rows => {
  rows.find(row => row.policy === 'equal6').limits = '16 4 6 32';
}, 1, '--linux-equal', equal);
replay(rows => {
  rows.find(row => row.policy === 'equal8').limits = '16 8 4 32';
}, 1, '--linux-equal', equal);

const live = readLines('linux-live.jsonl.gz');
replay(() => {}, 0, '--linux-live', live);
replay(rows => {
  const candidate = rows.find(row => row.policy === 'liveQueue');
  candidate.replies.find(r => r.queue_limit === 4).oldest_us = 49_999;
}, 1, '--linux-live', live);
replay(rows => {
  const candidate = rows.find(row => row.policy === 'liveQueue');
  delete candidate.replies[0].queue_limit;
}, 1, '--linux-live', live);

const fresh = readLines('linux-fresh.jsonl.gz');
replay(() => {}, 0, '--linux-fresh', fresh);
replay(rows => {
  const candidate = rows.find(row => row.policy === 'freshQueue');
  const reply = candidate.replies.find(r => r.id === 3000);
  reply.reopened_by = reply.id + 1;
}, 1, '--linux-fresh', fresh);
replay(rows => {
  const candidate = rows.find(row => row.policy === 'freshQueue');
  delete candidate.replies[0].reopened_by;
}, 1, '--linux-fresh', fresh);

const breaker = readLines('linux-breaker.jsonl.gz');
replay(() => {}, 0, '--linux-breaker', breaker);
replay(rows => {
  rows.find(row => row.policy === 'apiCap').limits = '16 4 4 32 16';
}, 1, '--linux-breaker', breaker);
replay(rows => {
  rows.find(row => row.policy === 'apiShared').replies[0].circuit = 'probe';
}, 1, '--linux-breaker', breaker);
replay(rows => {
  const candidate = rows.find(row => row.policy === 'apiBreaker');
  candidate.replies.find(r => r.result === 'rejected' && r.circuit === 'blocked').wait_us = 1;
}, 1, '--linux-breaker', breaker);

const hold = readLines('linux-hold.jsonl.gz');
replay(() => {}, 0, '--linux-hold', hold);
replay(rows => {
  rows.find(row => row.policy === 'hold4').limits = '16 4 4 32 12 8';
}, 1, '--linux-hold', hold);
replay(rows => {
  const queued = rows.find(row => row.policy === 'hold8');
  queued.replies.find(r => r.circuit === 'resumed' && /^\d+$/.test(r.result)).circuit = 'holdEnd';
}, 1, '--linux-hold', hold);
replay(rows => {
  const immediate = rows.find(row => row.policy === 'apiBreaker');
  immediate.replies.find(r => r.circuit === 'blocked').circuit = 'full';
}, 1, '--linux-hold', hold);

const probe = readLines('linux-probe.jsonl.gz');
replay(() => {}, 0, '--linux-probe', probe);
replay(rows => {
  const continuous = rows.find(row => row.policy === 'hold4');
  continuous.replies.find(r => r.circuit === 'holdEnd').circuit = 'probeEnd';
}, 1, '--linux-probe', probe);
replay(rows => {
  const halfOpen = rows.find(row => row.policy === 'probe4');
  halfOpen.replies.find(r => r.circuit === 'resumed' && /^\d+$/.test(r.result)).circuit = 'probeEnd';
}, 1, '--linux-probe', probe);
replay(rows => {
  rows.find(row => row.policy === 'probe4').activePolicy = 'hold4';
}, 1, '--linux-probe', probe);

const timed = readLines('linux-timed.jsonl.gz');
replay(() => {}, 0, '--linux-timed', timed);
for (const [policy, budget] of [['timed4', 5], ['timed4', 46], ['timed4', undefined],
  ['probe4', 25], ['probe4', undefined]]) {
  replay(rows => {
    const trial = rows.find(row => row.policy === policy);
    trial.replies.find(r => r.circuit === 'holdEnd').hold_ms = budget;
  }, 1, '--linux-timed', timed);
}
replay(rows => {
  const trial = rows.find(row => row.policy === 'timed4');
  trial.replies.find(r => r.circuit === 'pass').hold_ms = 25;
}, 1, '--linux-timed', timed);

const swing = readLines('linux-swing.jsonl.gz');
replay(() => {}, 0, '--linux-swing', swing);
replay(rows => {
  rows[0].replies.find(r => r.lookup_ms === 500).lookup_ms = 5;
}, 1, '--linux-swing', swing);
replay(rows => {
  delete rows[0].replies.find(r => r.lookup_ms === 40).lookup_ms;
}, 1, '--linux-swing', swing);
replay(rows => {
  rows.find(row => row.policy === 'probe4').replies.find(r => r.hold_ms).hold_ms = 45;
}, 1, '--linux-swing', swing);
