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
  return ratios.includes(null) ? null : bootstrap(ratios);
}

// Compare equal cohorts by percentage points, including zero deliveries.
export function pairedDeliveryChange(candidate, baseline, offered) {
  assert.ok(candidate.length >= 20);
  assert.equal(candidate.length, baseline.length);
  assert.ok(Number.isSafeInteger(offered) && offered > 0);
  return bootstrap(candidate.map((row, i) => {
    const peer = baseline[i];
    for (const trial of [row, peer]) {
      assert.equal(trial.round, i + 1);
      assert.ok(Number.isSafeInteger(trial.delivered) &&
        trial.delivered >= 0 && trial.delivered <= offered);
    }
    return (row.delivered - peer.delivered) * 100 / offered;
  }));
}

function bootstrap(values) {
  // Fixed xorshift32 stream makes the percentile interval reproducible.
  let seed = 0x593331;
  const draw = () => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return values[Math.floor((seed >>> 0) / 2 ** 32 * values.length)];
  };
  const samples = Array.from({ length: 10000 }, () => median(values.map(draw)));
  samples.sort((a, b) => a - b);
  const rank = p => samples[Math.ceil(p * samples.length) - 1];
  return { median: median(values), ci95: [rank(.025), rank(.975)] };
}

// Both cohorts contain 250 offers per round for 20 rounds. Never pool
// the phases: spare successes in one cannot compensate for the other.
export function queueTarget(stall, slow, ratio) {
  for (const count of [stall, slow]) {
    assert.ok(Number.isSafeInteger(count) && count >= 0 && count <= 5000);
  }
  if (ratio === null) return 'inconclusive';
  return stall >= 4995 && slow >= 4995 && ratio.median >= 1 ? 'met' : 'missed';
}
