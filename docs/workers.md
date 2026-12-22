# Worker roadmap and release gates

The [baseline](../bench/workers/README.md) measures reviewed turns.
The [admission measurements](../bench/results/e50f325/README.md) cover
a separate Rust path. Neither qualifies a service for untrusted workloads.

## First bottleneck

The synchronous owner prepares TypeScript, spawns and joins one thread
per turn. It cannot start B while A awaits a tool. A 50 ms wait therefore
limits that owner to at most 20 serial turns/s before other costs. A pool
with 4,096 admission slots does not change that limit. At 10,000 turns/s
and a mean 50 ms wait, the system needs about 500 concurrent waits.

## Sequence

1. [#28](https://github.com/chrysaor/yuzuriha/issues/28) prepares source
   once. Keep the isolate, JSON, promise budget and grant fresh. Measure
   registration separately. Revert to per-turn preparation on regressions.
2. [#29](https://github.com/chrysaor/yuzuriha/issues/29) proves overlap
   inside one reviewed trust domain. Hold A at an explicit signal, require
   B to complete, then cancel A. Account for queue bytes and turn ownership
   before accepting more work. Avoid sharing mutable globals between actors.
3. [#30](https://github.com/chrysaor/yuzuriha/issues/30) makes one typed
   tool contract drive declarations, validation and diagnostics. Keep
   identity and object authorization in trusted host code.
4. [#31](https://github.com/chrysaor/yuzuriha/issues/31) compares matched
   warm services under the [load protocol](design.md#proposed-validation-gates).
   Publish raw outcomes including overload and failures.

## What to measure

| Task | Current Yuzuriha | Node worker baseline | Evidence needed |
| --- | --- | --- | --- |
| First reviewed turn | One Rust call after native build, synchronous owner | Worker entry module, message/reply and termination | Clean checkout to correct first result, including setup failures |
| Authorized lookup | Host creates policy, deadline and one grant, TS context declared manually | Host supplies ID check and timer, no shared capacity policy | Same schema, admission, deadline and denied-ID tests on both |
| Cancel, diagnose and recover | Reservation released on drop, test-only process supervision | Parent manages timeout and termination | Stalled call, zero leaked grants, no replay, healthy peer progress |

Preselect one metric per claim. For throughput, compare successful turns
per CPU core at equal latency and success budgets against a tuned warm
worker pool. Measure p99, queue time, RSS and errors under normal load,
skew, stalls and recovery. For usability, counterbalance task order across
independent newcomers. Measure setup through correct recovery, time,
manual steps, handwritten glue and failures. Include unsuccessful trials.
A tenfold claim needs a reproducible lower confidence bound of 10× on that
metric with equivalent correctness and security. No usability trial has
been run. Never combine speed and convenience into a single multiplier.

## Security veto

Keep untrusted execution disabled. Before worker reuse, rerun denial and
revocation, cross-tenant synthetic secret checks, cancellation, stale
completion and worker replacement tests. Require the [isolation gates](security.md)
including OS containment, continuous memory enforcement and independent
review before changing trust policy. A failed gate blocks promotion even
if throughput improves. Keep the core Tokio-only and independently releasable.
