<p align="center">
  <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/425011b5c9743f1cb89ec99ee985a70d8439b330/docs/assets/illustrations/yuzuriha-squirrel-256.jpg" width="128" height="128" alt="A squirrel carrying a glowing cube">
</p>

<h1 align="center">
  <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/0680d380b6055d5c590b055de05017116ac9d6e5/docs/assets/wordmark/yuzuriha.svg" width="273" alt="Yuzuriha">
</h1>

<p align="center"><strong>Let busy tenants borrow idle capacity in your Tokio service.</strong></p>

<p align="center">
  <a href="https://crates.io/crates/yuzuriha"><img alt="Yuzuriha on crates.io" src="https://img.shields.io/crates/v/yuzuriha.svg"></a>
  <a href="https://docs.rs/yuzuriha/latest/yuzuriha/"><img alt="API documentation" src="https://docs.rs/yuzuriha/badge.svg"></a>
  <a href="https://github.com/chrysaor/yuzuriha/actions/workflows/ci.yml"><img alt="CI on main" src="https://github.com/chrysaor/yuzuriha/actions/workflows/ci.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/chrysaor/yuzuriha/blob/main/Cargo.toml"><img alt="Minimum Rust 1.85" src="https://img.shields.io/badge/rust-1.85%2B-b7410e"></a>
</p>

<p align="center">
  <a href="https://docs.rs/yuzuriha/latest/yuzuriha/">API docs</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/tree/main/examples">Examples</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/blob/main/docs/design.md">Design</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/blob/main/docs/security.md">Security</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/issues/1">Roadmap</a>
</p>

Yuzuriha limits concurrent outbound calls in Rust. A batch job can use
spare slots overnight. When another tenant starts sending requests,
it gets priority for newly freed slots until it reaches its base.
Calls already in flight keep running.

- **Set four limits together.** Cap the whole pool, each tenant, each upstream and each tenant’s use of that upstream.
- **Bound the wait.** Give each tenant a queue limit and use one deadline for waiting and execution.
- **Release on drop.** Dropping a future frees its slot or queue entry, even before its first poll.

Tokio is the only direct runtime dependency. Yuzuriha enables just
`sync` and `time` and spawns no background tasks.

## Watch 2,048 slots change hands

<img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/main/docs/assets/handoff.svg" width="800" alt="A releases 776 slots twice. B grows from 248 to 1,024 to 1,800 active calls, while its queue falls from 1,552 to 776 to zero.">

The host chooses the pool limit. This example sets it to 2,048 outbound
calls. The 16-slot load tests deliberately induce contention at 1,000
arrivals/s. Neither value is a library default or a CPU count.

Each tenant has a base of 1,024 slots. B can borrow beyond its base once
A has no waiting work. Run [the handoff example](https://github.com/chrysaor/yuzuriha/blob/main/examples/shift.rs)
from a checkout with `cargo run --example shift`. Local signals control
completion, so you can reproduce each step without a network.

## Install

```toml
[dependencies]
yuzuriha = "0.2.0"
tokio = { version = "1.47", features = ["macros", "rt", "time"] }
```

The examples also enable Tokio’s runtime and macros. Bring your own HTTP
client, database driver or async operation.

## Try a two-slot handoff

Tenant A borrows both slots. Tenant B queues one call. Dropping A’s
second future gives B a slot immediately, before B polls its future.

```rust
use tokio::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, Tenant};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tenant = Tenant { base: 1, max: 2, weight: 1, queue: 1, routes: vec![2] };
    let pool = AdaptivePool::new(2, vec![2], vec![tenant.clone(), tenant])?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let operation = || async { Ok::<_, std::io::Error>(42) };

    let first = pool.try_start(0, 0, deadline, operation)?;
    let borrowed = pool.try_start(0, 0, deadline, operation)?;
    let waiting = pool.try_start(1, 0, deadline, operation)?;
    assert_eq!(pool.snapshot().queued, [0, 1]);

    drop(borrowed);
    assert_eq!(pool.snapshot().by_tenant, [1, 1]);
    assert_eq!(waiting.await?, 42);
    first.await?;
    assert_eq!(pool.snapshot().active, 0);
    Ok(())
}
```

## Choose a policy

| Policy | Use | When capacity runs out |
| --- | --- | --- |
| **Fixed** | `Pool` and one `Lane` per dependency | Reject immediately at either limit. |
| **Shared** | `AdaptivePool` | Wait up to the tenant's queue bound, then reject. Zero disables waiting. |

Create one pool and clone it across workers. Each new pool has an independent
budget. Use `Pool::try_new` and `try_lane` for limits read from configuration.

### Choose how a tenant borrows slots

Starting with 0.2.0, `AdaptivePool::with_policies` accepts a policy per
tenant. When upgrading from 0.1.0, change the dependency to `"0.2.0"`.
Keep `AdaptivePool::new` for the existing fixed maximum, or opt into
`TenantPolicy::Dynamic` with a positive base and a positive age threshold.

```rust
use std::time::Duration;
use yuzuriha::{AdaptivePool, Tenant, TenantPolicy};

let tenant = Tenant { base: 4, max: 8, weight: 1, queue: 0, routes: vec![8] };
let policy = TenantPolicy::Dynamic { slow_after: Duration::from_millis(20) };
let pool = AdaptivePool::with_policies(8, vec![8], vec![
    (tenant.clone(), policy),
    (tenant, TenantPolicy::Fixed),
])?;
# Ok::<(), yuzuriha::ConfigError>(())
```

Both tenants can initially borrow up to eight slots. If any grant for
the first tenant reaches 20 ms, it can only get a new slot while below
four active calls. Existing calls keep their slots. Borrowing resumes
when no grant is that old. The second tenant always keeps its configured
maximum. Set `max` to four for a permanent four-slot ceiling.

Choose a threshold above normal slot holding time. The example uses
20 ms for a synthetic 10 ms operation. Unpolled grants count toward age,
queued time does not. The rule covers every route of the tenant.

### Adjust concurrency per upstream

**Available on main, unreleased.** Use `AdaptivePool::with_upstream_policies`
to give different APIs independent limits. In this example the first API
keeps four slots as its ceiling. The second starts at 12 and can use
between 4 and 24 of the 32 shared slots.

```rust
use std::time::Duration;
use yuzuriha::{AdaptivePool, Tenant, TenantPolicy, UpstreamPolicy};

let tenant = Tenant { base: 4, max: 32, weight: 1, queue: 8, routes: vec![4, 24] };
let pool = AdaptivePool::with_upstream_policies(
    32,
    vec![
        UpstreamPolicy::Fixed(4),
        UpstreamPolicy::Dynamic {
            min: 4, initial: 12, max: 24, target: Duration::from_millis(60),
        },
    ],
    vec![(tenant, TenantPolicy::Fixed)],
)?;
assert_eq!(pool.upstream_limit(1), Some(12));
# Ok::<(), yuzuriha::UpstreamConfigError>(())
```

Submit calls with `try_start` as usual. With the second API at capacity
and room in the pool, 12 successes within 60 ms raise its limit to 13.
A slower success halves the current limit, down to four. A timeout counts
only if the operation started with at least 60 ms remaining. Calls already
in flight keep their slots. The minimum reserves no capacity.

Choose a target above normal service time. Keep local processing outside
the measured operation. Queue time is excluded, while executor stalls
during execution count. Cancellation and operation errors leave the
limit unchanged. Set a safe maximum for each dependency across all pool
replicas. Run `cargo run --example upstream_limits` to see growth,
backoff and recovery with a simulated clock.

## Start with a fixed limit

Use a lane when a dependency has a fixed concurrency budget. Keep the lane
across calls. The [error example](https://github.com/chrysaor/yuzuriha/blob/main/examples/errors.rs)
shows how to handle an immediate rejection separately from a transport error.

```rust
use tokio::time::{Duration, Instant};
use yuzuriha::Pool;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = Pool::try_new(64)?;
    let lane = pool.try_lane(12)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let job = lane.try_start(deadline, || async { Ok::<_, std::io::Error>(42) })?;
    assert_eq!(job.await?, 42);
    Ok(())
}
```

## Share a pool across tenants

```rust
use tokio::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, Tenant};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tenant = Tenant {
        base: 4, max: 8, weight: 1, queue: 16, routes: vec![8, 2],
    };
    let pool = AdaptivePool::new(8, vec![8, 3], vec![tenant.clone(), tenant])?;
    let deadline = Instant::now() + Duration::from_millis(500);

    // Tenant 1 calls upstream 0. Admission happens before the first await.
    let call = pool.try_start(1, 0, deadline, || async {
        // Send the request and read its bounded body here.
        Ok::<_, std::io::Error>(42)
    })?;
    assert_eq!(call.await?, 42);
    assert_eq!(pool.snapshot().active, 0);
    Ok(())
}
```

The second upstream accepts three calls across the pool and two per tenant.
Every grant must fit the pool, tenant, upstream and tenant/upstream limits.
Tenants below base get priority. Weights divide surplus capacity. A blocked
route can be skipped so another route makes progress.

Run [the cancellation example](https://github.com/chrysaor/yuzuriha/blob/main/examples/cancel.rs)
with `cargo run --example cancel` to see a waiting peer take over after a
stalled read. See [sizing a process](https://github.com/chrysaor/yuzuriha/blob/main/docs/design.md#sizing-a-single-process)
for a worked memory and deadline budget.

### Separate I/O, processing and delivery

Tokio can run other tasks while a lookup waits. A Yuzuriha grant limits
outstanding operations and lasts until the submitted future finishes or
is dropped. If the future waits for a slow consumer, it keeps the grant.

Run [the split example](https://github.com/chrysaor/yuzuriha/blob/main/examples/split.rs)
with `cargo run --example split`. Reserve bounded result space before
admission. Read the full bounded body inside the grant. After it returns,
use a separate CPU permit for short synchronous processing, then release
that permit before awaiting the consumer. Keep the result reservation
and original deadline through delivery. For variable-size bodies, budget
bytes too. A CPU permit cannot preempt blocking code.

In a [two-API simulation](https://github.com/chrysaor/yuzuriha/blob/main/bench/workers/load/README.md#split-results-2026-12-24-kst)
with 16 network slots and 1,000 arrivals/s, releasing the grant before
consumer acknowledgement reduced rejections from 12,935 to 7,303 per
100,000 arrivals. Deadlines stayed at 2,395. Most remaining rejections
occurred while lookups were stalled.

### Did the request wait in the queue?

**Requires 0.2.1 or later.** For this API, set `yuzuriha = "0.2.1"`
in your manifest. Run
[`cargo run --example queue_wait`](https://github.com/chrysaor/yuzuriha/blob/main/examples/queue_wait.rs)
from a checkout. The example pauses Tokio time and fills one slot.

```text
direct=None queued=7ms entry=18ms cancelled=1 active=0
```

`AdaptivePool::try_start_with_wait` passes `None` for a direct grant or
`Some(duration)` for a queued grant. The surviving queued call here starts 18 ms
after submission. It spent 7 ms queued and another 11 ms waiting to be
polled after the pool reserved its slot. The cancelled waiter never
starts, so it contributes no latency sample. Count cancellations and
timeouts separately to avoid hiding overload.

### Let workers pull requests from a queue

Run [the worker queue example](https://github.com/chrysaor/yuzuriha/blob/main/examples/worker_queue.rs)
with `cargo run --example worker_queue`. For one tenant and dependency,
eight workers share a lane and pull from an eight-entry Tokio channel.
If 20 callers arrive before any work finishes, up to eight jobs run,
eight wait in the channel and four callers wait for space. A caller
keeps the same deadline through enqueue, execution and reply.

An HTTP handler can await `request` and return its result on the original
connection. Yuzuriha returns Rust errors. The host chooses any HTTP
status, including 503 for temporary overload. Bound incoming callers
and payload sizes too. A full channel moves waiting to the sender.

Dropping the request cancels the local wait. Workers skip abandoned
entries when dequeuing and stop polling a read if its caller leaves.
Close all senders and join the workers to drain. Process exit loses
queued jobs. A remote write might already have committed, so this
example never retries. For multi-tenant fairness, use the shared
`AdaptivePool` above. A single FIFO can be monopolized by one tenant.

For clients that can poll, the [queue host example](https://github.com/chrysaor/yuzuriha/tree/main/bench/queue)
offers both `Delivery::Wait` and `Delivery::Accepted` (202 with a job ID).
Both work in memory. Enable the example's optional `sqlite` feature to
retain accepted jobs across restarts. The library has no database dependency.

## Protect an upstream with a circuit breaker

**Available on main, unreleased.** Share one `circuit::Breaker` per
upstream across callers. Existing pools keep their current behavior.
After three reported failures this example blocks calls for 25 ms.
The first arrival after cooldown probes recovery. During that probe,
up to four calls per tenant (eight overall) can wait for at most 50 ms
without occupying pool slots. A successful probe releases them in FIFO
order for normal pool admission, which can still reject them.

```rust
use std::num::NonZeroU32;
use tokio::time::{Duration, Instant};
use yuzuriha::{Failure, Pool, circuit::{Admission, Breaker, Policy}};

# #[tokio::main(flavor = "current_thread")]
# async fn main() -> Result<(), Box<dyn std::error::Error>> {
let lane = Pool::new(16).lane(12);
let breaker = Breaker::new(
    NonZeroU32::new(3).unwrap(),
    Duration::from_millis(25),
    Policy::DuringProbe { total: 8, per_tenant: 4 },
);

// Per request, with a trusted tenant ID and a single end-to-end deadline.
let deadline = Instant::now() + Duration::from_millis(100);
let until = deadline.min(Instant::now() + Duration::from_millis(50));
let submit = |permit| {
    lane.try_start(deadline, || async { Ok::<_, std::io::Error>(42) })
        .map(|job| (permit, job))
};
let (permit, job) = match breaker.try_acquire(0, until)? {
    Admission::Ready(p) => submit(p),
    Admission::Waiting(ticket) => ticket.dispatch(submit).await?,
}?;
let result = job.await;
match &result {
    Ok(_) => permit.success(),
    Err(Failure::Upstream(_)) => permit.failure(),
    Err(Failure::Deadline) => drop(permit),
}
assert_eq!(result?, 42);
# Ok(())
# }
```

Classify failures according to your upstream. This example ignores
deadlines because they can occur before dispatch. Drop the permit on
cancellation or local rejection. A dropped probe releases its waiters
with an error and permits immediate replacement. Use `Policy::Reject`
for immediate refusal or `Policy::WhileOpen` to also wait across cooldowns
and failed probes. Only new arrivals can probe. Drive tickets promptly
or drop them, including when the caller disconnects. No automatic retries.

## Operating contract

- **Authenticate first.** Resolve indices from trusted policy. Bound payload bytes separately and restrict access to snapshots.
- **Drive or drop each future.** An unpolled future can hold a slot or queue entry. Abort and join spawned work to cancel it.
- **Use one deadline.** Waiting and execution share a cooperative timeout. A remote write may already have succeeded.

A base is a priority under contention. A saturated route can delay a tenant
indefinitely. The core controls concurrent calls within one pool. Rate limits,
retries, distributed quotas and JavaScript isolation belong to the host.

## What the crate includes

The core enforces slot limits and queue bounds. Dynamic borrowing responds
to the age of active reservations. Memory-based resizing remains a test
experiment. See the [scheduler measurements](https://github.com/chrysaor/yuzuriha/blob/main/bench/results/113f573/README.md)
for contention and deep-queue costs under the fixed policy.

### HTTP/2 under partial failure · benchmark only

In [a reproducible loopback run](https://github.com/chrysaor/yuzuriha/issues/48),
one healthy tenant shared a host with 15 peers facing slow responses and
503s. Across four 60-second runs, all 2.64 million healthy requests met
their two-second deadline. The slowest measured second delivered 10,918
healthy replies. Cutting one peer’s connection failed 60 of its calls
in each disconnect run.

The [benchmark](https://github.com/chrysaor/yuzuriha/tree/main/bench/broker#idle-eviction-live-settings-and-forced-disconnects)
uses four CPUs, 2 GiB, verified loopback TLS, simulated delay and a
reviewed V8 workload. These figures describe that fixture only. The
published crate contains neither the HTTP/2 client nor the script engine.

### TypeScript experiment

The separate [TypeScript package](https://github.com/chrysaor/yuzuriha/tree/main/typescript)
prepares a trusted async actor as JavaScript ESM. Run `make typescript-check`
to verify the reviewed lookup fixture with Node.js. For a separate
[Rust and V8 experiment](https://github.com/chrysaor/yuzuriha/tree/main/engine),
run `make engine-check`. It runs a reviewed TypeScript actor that awaits
[`ctx.tools.lookup(id)`](https://github.com/chrysaor/yuzuriha/blob/main/engine/examples/lookup.rs)
under the Rust pool's admission limits, without Node.
Untrusted scripts remain disabled. The [worker isolation checks](https://github.com/chrysaor/yuzuriha/blob/main/docs/security.md#qualification-decision-for-reviewed-fixtures)
cover reviewed fixtures. The compiler, engine and process controls stay
outside the Tokio crate.

### Firecracker isolation experiment

The [single-use V8 measurements](https://github.com/chrysaor/yuzuriha/blob/main/docs/isolation.md#one-replacement-at-a-time-2026-12-24-kst)
compare two ways to prepare fresh isolates on one vCPU. Limiting creation
to one replacement at a time reduced p95 but raised median latency.
These tests use an embedded, reviewed fixture. The published crate
does not start VMs or provide a sandbox for tenant code.

## Run the examples

| To explore | From a checkout |
| --- | --- |
| A stalled response and cancellation | `cargo run --example cancel` |
| Admission and upstream errors | `cargo run --example errors` |
| [Metrics and snapshots](https://github.com/chrysaor/yuzuriha/blob/main/docs/observability.md) | `cargo run --example observe` |
| A bounded worker queue | `cargo run --example worker_queue` |

## Verify and contribute

Run `make verify` for formatting, Clippy, tests, docs and scheduler checks.
Run `make downstream-check` to test the published crate in
[two independent consumers](https://github.com/chrysaor/yuzuriha/blob/main/verification/downstream/README.md).
Run `make loopback` for a short local HTTP comparison. The
[benchmark guide](https://github.com/chrysaor/yuzuriha/blob/main/bench/README.md)
explains what each measurement covers.

Built with OpenAI Codex. See [Contributing](https://github.com/chrysaor/yuzuriha/blob/main/CONTRIBUTING.md).
Licensed under either [MIT](https://github.com/chrysaor/yuzuriha/blob/main/LICENSE-MIT)
or [Apache-2.0](https://github.com/chrysaor/yuzuriha/blob/main/LICENSE-APACHE) at your option.
