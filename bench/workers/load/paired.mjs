import assert from 'node:assert/strict';

export function median(values) {
  assert.ok(values.length > 0 && values.every(Number.isFinite));
  const sorted = values.toSorted((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

// Inputs are validated trials in ascending round order. Bootstrap the
// ratios of matched rounds, never individual requests or separate services.
export function pairedRatio(candidate, baseline) {
  assert.ok(candidate.length >= 20);
  assert.equal(candidate.length, baseline.length);
  const ratios = candidate.map((row, i) => {
    const peer = baseline[i];
    for (const trial of [row, peer]) {
      assert.equal(trial.round, i + 1);
      assert.ok(Number.isFinite(trial.delivered_s) && trial.delivered_s >= 0);
    }
    return peer.delivered_s === 0 ? null : row.delivered_s / peer.delivered_s;
  });
  if (ratios.includes(null)) return null;

  // Fixed xorshift32 stream makes the percentile interval reproducible.
  let seed = 0x593331;
  const draw = () => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return ratios[Math.floor((seed >>> 0) / 2 ** 32 * ratios.length)];
  };
  const samples = Array.from({ length: 10000 }, () => median(ratios.map(draw)));
  samples.sort((a, b) => a - b);
  const rank = p => samples[Math.ceil(p * samples.length) - 1];
  return { median: median(ratios), ci95: [rank(.025), rank(.975)] };
}
