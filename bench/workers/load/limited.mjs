import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

const limits = { cpu: '100000 100000', memory: '268435456', swap: '0', pids: '64' };
const imageId = /^sha256:[a-f0-9]{64}$/;

export function checkLimits(point) {
  assert.deepEqual(point.limits, limits, 'unexpected cgroup limits');
  assert.ok(Number.isFinite(point.cpu_s) && point.cpu_s >= 0);
  assert.ok(Number.isSafeInteger(point.rss_kib) && point.rss_kib > 0);
}

export function checkClocks(before, after) {
  for (const probe of [before, after]) {
    assert.ok(Number.isSafeInteger(probe.offset_ms));
    assert.ok(Number.isFinite(probe.rtt_ms) && probe.rtt_ms >= 0 && probe.rtt_ms <= 5);
  }
  assert.ok(Math.abs(before.offset_ms - after.offset_ms) <= 5, 'clock drift');
}

// Calibrate over the same pipes used by the scheduled requests.
export async function clock(child, stream) {
  let best;
  for (let i = 0; i < 8; i++) {
    const start = performance.now();
    child.stdin.write('clock\n');
    const { value } = await stream.next();
    const rtt_ms = performance.now() - start;
    assert.match(value, /^clock \d+$/);
    const offset_ms = Math.round(Number(value.slice(6)) - start - rtt_ms / 2);
    if (!best || rtt_ms < best.rtt_ms) best = { offset_ms, rtt_ms };
  }
  assert.ok(best.rtt_ms <= 5, 'clock probe too slow');
  return best;
}

const docker = (...args) => execFileSync('docker', args,
  { encoding: 'utf8', timeout: 10000 }).trim();

export function container(mode, row, flags, cpuIndex) {
  const { NODE_IMAGE: image, LOAD_DIR: dir } = process.env;
  assert.match(image, imageId);
  row.clockBasis = 'monotonic';
  row.image = image;
  row.warm_sha256 = createHash('sha256').update(readFileSync(dir + '/warm')).digest('hex');
  const node = mode === 'node' || mode === 'generator';
  if (cpuIndex !== undefined) assert.ok(cpuIndex === 0 || cpuIndex === 1);
  const id = docker('create', '--pull=never', '-i', '--network=none', '--read-only',
    '--cap-drop=ALL', '--security-opt=no-new-privileges', '--user=65534:65534',
    '--memory=256m', '--memory-swap=256m', '--cpus=1', '--pids-limit=64',
    ...(cpuIndex === undefined ? [] : ['--cpuset-cpus=' + cpuIndex]),
    '--mount', 'type=bind,src=' + dir + ',dst=/fixture,readonly',
    '--entrypoint', node ? 'node' : '/fixture/warm',
    image, node ? '/fixture/bench/workers/load/' + mode + '.mjs' : mode, ...flags);
  assert.match(id, /^[a-f0-9]{64}$/);
  const remove = () => docker('rm', '-f', id);
  process.once('exit', remove);
  return {
    child: spawn('docker', ['start', '-ai', id]),
    sample() {
      // PID 1 is the service. ps on the load generator would measure the Docker client.
      const output = docker('exec', id, 'sh', '-ec', `
        cd /sys/fs/cgroup
        cat cpu.max memory.max memory.swap.max pids.max cpuset.cpus.effective
        awk '$1 == "usage_usec" {print $2}' cpu.stat
        awk '$1 == "VmRSS:" {print $2}' /proc/1/status
      `);
      const [cpu, memory, swap, pids, cpuset, usec, rss] = output.split('\n');
      const point = { limits: { cpu, memory, swap, pids }, cpu_s: Number(usec) / 1e6,
        rss_kib: Number(rss) };
      if (cpuIndex !== undefined) {
        assert.equal(cpuset, String(cpuIndex));
        point.cpuset = cpuset;
      }
      checkLimits(point);
      return point;
    },
    remove() {
      process.off('exit', remove);
      remove();
    },
  };
}

export function checkRun(rows) {
  const first = rows[0];
  assert.match(first.image, imageId);
  assert.match(first.warm_sha256, /^[a-f0-9]{64}$/);
  for (const row of rows) {
    assert.equal(row.activePolicy, row.policy, 'worker policy mismatch');
    assert.equal(row.clockBasis, 'monotonic');
    assert.equal(row.image, first.image);
    assert.equal(row.warm_sha256, first.warm_sha256);
    checkLimits(row.before);
    checkLimits(row.after);
    checkClocks(row.clockStart, row.clockEnd);
  }
}
