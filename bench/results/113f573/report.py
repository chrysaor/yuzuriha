"""Compare paired scheduler sweeps. Run with the raw directory as argument."""
import json
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

raw = Path(sys.argv[1])
handoff = (raw / "base-1-handoff.txt").read_bytes()
assert handoff and b"eligible_queued_releases=Some(4)" in handoff
fields = ("case", "workers", "tenants", "routes", "depth", "blocked")


def read(name, pair):
    prefix = f"{name}-{pair}-"
    assert (raw / (prefix + "handoff.txt")).read_bytes() == handoff
    result = {}
    for profile in ("w1", "w4", "alloc"):
        samples = defaultdict(list)
        path = raw / (prefix + profile + ".jsonl")
        for line in path.read_text().splitlines():
            row = json.loads(line)
            key = tuple(row[k] for k in fields)
            assert row["repeat"] == len(samples[key]) + 1
            assert (row["allocations_op"] is not None) == (profile == "alloc")
            samples[key].append(row)
        assert len(samples) == 93
        for key, rows in samples.items():
            assert len(rows) == 3
            # Queue cases run single-threaded in both timed sweeps.
            if profile == "w4" and key[4]:
                continue
            metrics = ("allocations_op",) if profile == "alloc" else ("p99_ns", "ops_s")
            for metric in metrics:
                result[key + (metric,)] = median(row[metric] for row in rows)
        if profile != "alloc":
            lines = path.with_suffix(".time").read_text().splitlines()
            rss, = [int(s.split()[0]) for s in lines if "maximum resident set size" in s]
            result[("rss", int(profile[1]), 0, 0, 0, 0, "bytes")] = rss
    return result


base, current = [[read(name, i) for i in range(1, 4)] for name in ("base", "current")]
assert all(row.keys() == base[0].keys() for row in base + current)
print("case workers tenants routes depth blocked metric base1 base2 base3 current1 current2 current3 change")
for key in sorted(base[0]):
    a, b = [[row[key] for row in group] for group in (base, current)]
    noise = (max(a) - min(a)) / median(a) if median(a) else 0
    band = 0.1 + noise if key[-1] == "bytes" else max(0.1, noise)
    direction = "mixed"
    if all(y > x * (1 + band) for x, y in zip(a, b)):
        direction = "higher"
    elif all(y < x * (1 - band) for x, y in zip(a, b)):
        direction = "lower"
    elif a == b:
        direction = "same"
    print(*key, *a, *b, direction)
