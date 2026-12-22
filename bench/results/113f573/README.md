# Scheduler decision for #15

## Plan before measurement

Compare core revisions e50f325 and 113f573 with the **same** 113f573
scheduler, handoff program, Cargo manifest and benchmark lockfile.
Use the existing fixed maximum policy in both. No new scheduler candidate.
Look for a repeatable reason to prototype an index for blocked queues
or change locking for contended direct admission.

The primary case measures direct adaptive admission and drop with four
synchronized workers sharing 32 tenants and 16 routes. Compare p99 and throughput. Contrast
one worker, an idle snapshot, a snapshot every 64 calls, a promotion past
63 blocked entries and cancellation at the back of a 64-entry queue.
Use three paired processes in AB, BA, AB order. Compare per-process
medians of the three internal samples. Flag changes only when all three
pairs move the same way beyond both 10% and the baseline median range
(maximum minus minimum divided by median). Treat smaller or inconsistent
changes as inconclusive. Report raw regressions even inside that band.

Require a future optimization to improve its target by at least 20%
beyond noise, with no reproducible regression above 10% in the other
cases, no extra direct allocations and no peak RSS increase beyond
10% plus baseline spread. Require identical handoff, fairness and drain
outcomes and passing model, cancellation and deadline tests. Retain the
current design if the evidence cannot isolate a useful change.

## Follow-up plan before testing a candidate

The 32-tenant, 16-route promotion past 63 blocked entries regressed in
all three pairs. Test one change against 113f573. Check global and tenant
capacity once per scan at the same instant under the same lock. Keep each
entry's deadline and route checks. Target at least 20% higher promotion
throughput in each pair beyond baseline spread, subject to the gates above.
No additional indices or synchronization. Use the same AB, BA, AB order.

## Decision

Retain the scheduler at 113f573. The [candidate](scan.patch) moved
invariant capacity checks out of the per-entry predicate. For the
target promotion it improved reciprocal mean cost by 42.9%, 33.5%
and 8.6%. The third pair missed the 20% gate. Four-worker direct
admission p99 rose in two pairs. Even the unchanged semaphore control
lost throughput in all three four-worker 32-tenant pairs. This host
cannot establish a consistent improvement. Revisit with pinned resources
and a production trace showing sustained blocked prefixes. No evidence
here justifies sharding the mutex or adding an index.

The table shows the three process medians in pair order for 32 tenants
and 16 routes. Queue cases use one worker and depth 64 with 63 blocked.
Rates are millions of operations/s. Queue rates are reciprocals of mean
timed cost. RSS is the whole timed sweep in bytes.

| Measure | 113f573 | Scan candidate |
| --- | --- | --- |
| Direct 4 workers, rate | 3.95 / 3.96 / 4.30 | 3.82 / 3.98 / 4.09 |
| Direct 4 workers, p99 ns | 13917 / 14416 / 13708 | 16958 / 14167 / 18875 |
| Direct 1 worker, p99 ns | 84 / 84 / 84 | 84 / 84 / 84 |
| Snapshot 4 workers, p99 ns | 23875 / 41125 / 23833 | 28125 / 25625 / 46292 |
| Snapshot every 64 calls, 4 workers, p99 ns | 15333 / 19500 / 2000 | 18208 / 17083 / 22667 |
| Promotion rate | 4.15 / 4.12 / 4.09 | 5.93 / 5.50 / 4.44 |
| Promotion p99 ns | 333 / 333 / 292 | 209 / 209 / 292 |
| Cancel back, rate | 16.38 / 15.98 / 16.10 | 15.07 / 15.11 / 13.89 |
| Cancel back, p99 ns | 84 / 84 / 84 | 84 / 84 / 125 |
| RSS 1 worker | 3391488 / 2932736 / 3719168 | 3342336 / 3080192 / 3751936 |
| RSS 4 workers | 4276224 / 5308416 / 6193152 | 5423104 / 5193728 / 7159808 |

In the initial baseline comparison, direct four-worker p99 spanned
14,583–17,666 ns on e50f325 and 14,500–16,750 ns on 113f573. Rates
were 3.92–4.43 and 3.75–3.80 million/s. Shared access dominates the
observed direct tail relative to one worker. The harness cannot separate
lock wait from scheduling. For queued work the blocked prefix matters.
Promotion p99 with 63 blocked rose from 250 ns to 292–334 ns and rate
fell from 4.85–5.09 to 4.05–4.13 million/s. With none blocked the
current p99 was 125–167 ns. Other flagged regressions include periodic
snapshot throughput with four workers and one tenant, and shallow
cancellation p99 near timer resolution. The report prints every case.

One-worker allocation medians were identical for both builds. They were
zero for direct admission and back cancellation, one for promotion and
37 for a snapshot of this shape. All twelve handoff outputs matched
the [original trace](../e50f325/h1.txt) byte for byte. With queue depth
eight, the returning tenant regained its base after four eligible releases.
Return successes were 201 and 207 for tenants A and B. Without a queue
both recorded 200. Both drained in four virtual milliseconds.

The candidate leaves synchronous admission, ordering and ticket drop
unchanged. Dispatch checks global capacity before selection and passes
one timestamp under the same lock. Each entry retains deadline and
route checks. No user operation, wakeup or await moved under the lock.
Both candidate and retained code passed `make verify` and
`cargo +1.85.0 test --locked`, including the independent model, replay,
cancellation, deadline and policy checks.

## Reproduction

Apple M3 Max, 14 logical CPUs, 36 GiB, Darwin 25.6.0 arm64, reported
power mode 2, Rust 1.100.0 (0ef1bc386), Tokio 1.55.0. No CPU pinning
or memory quota. Background load and thermals were uncontrolled.
Use a full clone on macOS with both commits available. The
[measurement guide](../../README.md) describes sampling and timer limits.
Use a fresh directory for each build. Run the two comparisons sequentially.

```sh
dir=bench/results/113f573
sh "$dir/compare.sh" target/baseline build
sh "$dir/compare.sh" target/baseline measure
sh "$dir/compare.sh" target/candidate build candidate
sh "$dir/compare.sh" target/candidate measure candidate
python3 "$dir/report.py" target/baseline/raw
python3 "$dir/report.py" target/candidate/raw
```

To inspect the saved [baseline](baseline.zip) and [candidate](candidate.zip)
runs, unzip each separately and pass the extracted directory to
[report.py](report.py). In each archive, base and current label the
first and second revisions of that comparison. Each includes all JSON
samples, time output and handoff traces. The report uses queue samples
from the one-worker sweep only. It marks a metric higher or lower when
all pairs cross the noise band. Inspect direction according to the metric.
