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

## Nested overlap experiment

Run `cargo test --locked --manifest-path engine/Cargo.toml --lib overlap`.
The [test](../engine/src/overlap.rs) uses one OS thread for both actor turns
and a current-thread Tokio runtime. Watchdogs run on separate threads.
A and B have distinct isolates, one host-selected route each and separate
one-use lookup grants. Both request the same object ID. A receives 41
and B receives 42. Between two granted invocations, B runs without a
grant and must see no tool while A retains its pending lookup. Both
actors check for a leftover global marker on entry.
Actor admission has two slots, one per actor, with
no waiting queue. A second turn for A must fail while its first is held.

A signals entry from its Rust lookup and waits for an explicit reply.
Only then may B start. B must finish before A receives a reply. The test
resumes or cancels A, rejects delivery after cancellation, and checks
that both pools drain. Each actor can create 2,300 promises without
exhausting the other's 4,096 budget. B can exhaust its own budget without
poisoning A. A can also exhaust its budget across the suspension point.

Two additional cases hold both lookups at once. Cancelling B releases
its actor, tool, input and reply reservations while A can still finish.
Shutdown with both lookups pending disposes B first and rejects both
late replies. The [Linux container check](../verification/engine-cgroup.sh)
runs this test and the three mailbox cases below serially under one CPU,
96 MiB and no swap after checking the worker policy. A mismatched task
limit must prevent execution. The parent requires a passing result for
each named test, even when a missing test filter would exit successfully.

This is a test-only proof for two fixed actors in one reviewed domain.
The pinned V8 binding requires entered isolates to be dropped in reverse
creation order. A stays suspended until B is disposed, even if A becomes
ready earlier. Never poll the two futures interchangeably or use an
unordered task set for this design. No throughput improvement is inferred.
The public runner still joins a fresh thread per turn.

### Input and reply ownership

The [test mailbox](../engine/src/overlap/mailbox.rs) reserves UTF-8 input
bytes and a full 64 KiB reply slot before copying input or starting work.
After reserving bytes, the mailbox validates JSON using the same parser
as the public runner. Invalid input releases both permits without taking
an actor slot or queue entry. The two-actor fixture allows 128 KiB of input and two reply slots in total.
Queued and active calls count against both limits. A failed admission
returns both reservations. Completing a turn frees the actor slot and input
bytes. A successful reply owns its slot until the consumer drops it.
A slow consumer can therefore cause immediate rejection even with idle
actors. The bound covers retained JSON payloads, excluding closures,
temporary serialization buffers, V8 heaps and process memory.

The [mailbox tests](../engine/src/overlap/mailbox/tests.rs) also use a
one-entry waiting queue to exercise cancellation before polling, while
waiting and after promotion. Shutdown rejects new work, signals pending
futures and discards a reply if shutdown starts in its final poll. The
driver must still poll or drop every admitted future in safe isolate order.
Shutdown cannot preempt blocking native code or retract delivered replies.

### Retirement and reply delivery

Each mailbox represents one worker generation. Each slot has one fixed
tenant and actor. The host creates a unique in-process token for the
turn's single final reply. The receiver checks token identity, generation
liveness and deadline before accepting that reply once. A mismatched
reply releases its reservation and leaves the expected reply eligible.
Lookup responses travel over separate one-shot channels. These identities
do not cross a process boundary.

Worker failure, heap pressure or backing-store denial closes admission
before the failed turn releases its actor slot. Waiting work stops and
buffered results become invalid. The mailbox never retries an operation.
The nested test injects a worker error after B's lookup, checks that A's
late response fails, then runs a fresh pair on the same OS thread.
This exercises logical retirement while the process remains healthy.

If a Rust host operation panics, an unwind guard closes the mailbox
before the scheduler can promote queued work. The panic still propagates.
The regression test records a synthetic write, panics before acknowledgement
and checks that an already queued retry cannot write again. It also rejects
a buffered reply and verifies that a fresh mailbox can serve a different
request. A second case cancels a pending turn after a synthetic write
and triggers a panic in its destructor. The queued caller records the
shutdown state at its first wake. It must observe retirement, perform
no second write and release all reservations. A control case cancels
without a panic and checks that the next turn succeeds.
This guard requires unwinding. Process aborts and resubmission to another
worker require separate host supervision and durable request identity.

Production reuse still requires a scheduler with bounded shutdown latency,
process replacement after a fatal engine failure, OS resource enforcement
and independent isolation review.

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

## Memory budget experiments

The [scheduler test](../src/adaptive/memory.rs) models a single host
controller for a pool dedicated to worker slots. It divides the total
worker budget by a fixed slot reservation, rounding down and capping at
the original pool size. Include active reservations in that budget.
Subtract the non-worker baseline, queue storage and safety margin once.
Using free memory alone would count running workers against capacity twice.

A lower target stops new grants immediately, even down to zero. Existing
grants can finish. Waiters retain queue limits and deadlines. Two
consecutive samples above the current limit restore one slot and wake
eligible work outside the scheduler lock. The test uses synthetic samples
and 96 MiB per slot for arithmetic only. It creates no processes and
changes no public API. A production host would need measured worker costs,
a sampling policy and separate enforcement for already running workers.

### Optional Linux cgroup check

Run `make cgroup-check NODE_IMAGE=sha256:…` with the full ID of a trusted
local Linux Node image on Docker with cgroup v2 and swap accounting.
The [probe](../verification/cgroup.sh) uses no mounts or network and
checks the effective 96 MiB memory limit and zero swap before allocating.
A 128 MiB typed array must trigger Docker's OOM flag and exit 137 before
a result appears. A fresh container with a 1 MiB array must return 42.
This checks the Docker host using Node's V8. Use [make engine-cgroup-check](../engine/README.md#linux-worker-memory-limit)
to exercise the Rust engine under the same limits. Neither experiment enables untrusted execution.
