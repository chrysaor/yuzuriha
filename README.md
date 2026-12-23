<p align="center">
  <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/425011b5c9743f1cb89ec99ee985a70d8439b330/docs/assets/illustrations/yuzuriha-squirrel-256.jpg" width="128" height="128" alt="A squirrel carrying a glowing cube">
</p>

<h1 align="center">
  <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/0680d380b6055d5c590b055de05017116ac9d6e5/docs/assets/wordmark/yuzuriha.svg" width="273" alt="Yuzuriha">
</h1>

<p align="center"><strong>Share outbound concurrency across tenants in a Tokio service.</strong></p>

<p align="center">
  <a href="https://github.com/chrysaor/yuzuriha/actions/workflows/ci.yml">CI</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/blob/main/docs/design.md">Design</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/blob/main/docs/security.md">Security</a> ·
  <a href="https://github.com/chrysaor/yuzuriha/issues/1">Roadmap</a>
</p>

One tenant is busy overnight. Another comes online in the morning.
Yuzuriha lets the first borrow idle slots and gives the second priority
as calls finish. Running calls keep their slots.

**0.2.0** · Rust 1.85+ · Tokio `sync` and `time` · No background tasks

## Install

```toml
[dependencies]
yuzuriha = "0.2.0"
tokio = { version = "1.47", features = ["macros", "rt", "time"] }
```

The examples use Tokio's runtime and macros. Yuzuriha itself enables only
`sync` and `time`. The optional TypeScript and V8 experiments stay outside
the published crate.

## See capacity change hands

Run `cargo run --example shift` from a checkout. Two tenants share 2,048
slots with a base of 1,024 each. The example controls completion with local
signals, so you can reproduce the handoff without a network.

| Event | A active | B active | B waiting |
| --- | ---: | ---: | ---: |
| A borrows idle slots | 1,800 | 248 | 0 |
| B submits 1,552 more calls | 1,800 | 248 | 1,552 |
| A finishes 776 calls | 1,024 | 1,024 | 776 |
| A finishes another 776 with no backlog | 248 | 1,800 | 0 |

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

Use `AdaptivePool::try_start_with_wait` to measure queue time. The operation
receives `None` for immediate admission or `Some(duration)` for time from
enqueue to slot reservation. This excludes time waiting for the executor
after reservation. Calls that never start produce no sample.

The second upstream accepts three calls across the pool and two per tenant.
Every grant must fit the pool, tenant, upstream and tenant/upstream limits.
Tenants below base get priority. Weights divide surplus capacity. A blocked
route can be skipped so another route makes progress.

Run [the cancellation example](https://github.com/chrysaor/yuzuriha/blob/main/examples/cancel.rs)
with `cargo run --example cancel` to see a waiting peer take over after a
stalled read. See [sizing a process](https://github.com/chrysaor/yuzuriha/blob/main/docs/design.md#sizing-a-single-process)
for a worked memory and deadline budget.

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
