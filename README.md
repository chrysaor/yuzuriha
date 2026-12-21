<p align="center">
  <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/425011b5c9743f1cb89ec99ee985a70d8439b330/docs/assets/illustrations/yuzuriha-girl-256.jpg" width="128" height="128" alt="Yuzuriha carrying a glowing cube"><img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/425011b5c9743f1cb89ec99ee985a70d8439b330/docs/assets/illustrations/yuzuriha-squirrel-256.jpg" width="128" height="128" alt="Her squirrel companion carrying a matching cube">
</p>

<h1 align="center">Yuzuriha</h1>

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

**0.1.0 in development** · Rust 1.85+ · Tokio `sync` and `time` · No background tasks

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

| | Use | When capacity runs out |
| --- | --- | --- |
| <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/b0869318b761f2cd1d19cfbe17a38b102962ad21/docs/assets/icons/128px/02-run.jpg" width="48" height="48" alt=""> | **Fixed** · `Pool` and one `Lane` per dependency | Reject immediately at either limit. |
| <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/b0869318b761f2cd1d19cfbe17a38b102962ad21/docs/assets/icons/128px/04-adaptive-pooling.jpg" width="48" height="48" alt=""> | **Shared** · `AdaptivePool` | Wait up to the tenant's queue bound, then reject. Zero disables waiting. |

Create one pool and clone it across workers. Each new pool has an independent
budget. Use `Pool::try_new` and `try_lane` for limits read from configuration.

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

With a sibling checkout named `yuzuriha`, add these dependencies.

```toml
[dependencies]
yuzuriha = { path = "../yuzuriha" }
tokio = { version = "1.47", features = ["macros", "rt", "time"] }
```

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

## Operating contract

| | What the host must do |
| --- | --- |
| <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/b0869318b761f2cd1d19cfbe17a38b102962ad21/docs/assets/icons/128px/09-tenant-isolation.jpg" width="48" height="48" alt=""> | **Authenticate first.** Resolve indices from trusted policy. Bound payload bytes separately and restrict access to snapshots. |
| <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/b0869318b761f2cd1d19cfbe17a38b102962ad21/docs/assets/icons/128px/05-queue.jpg" width="48" height="48" alt=""> | **Drive or drop each future.** An unpolled future can hold a slot or queue entry. Abort and join spawned work to cancel it. |
| <img src="https://raw.githubusercontent.com/chrysaor/yuzuriha/b0869318b761f2cd1d19cfbe17a38b102962ad21/docs/assets/icons/128px/07-timeout.jpg" width="48" height="48" alt=""> | **Use one deadline.** Waiting and execution share a cooperative timeout. A remote write may already have succeeded. |

A base is a priority under contention. A saturated route can delay a tenant
indefinitely. The core controls concurrent calls within one pool. Rate limits,
retries, distributed quotas and JavaScript isolation belong to the host.

## TypeScript experiment

The separate [TypeScript package](https://github.com/chrysaor/yuzuriha/tree/main/typescript)
prepares a trusted async actor as JavaScript ESM. Run `make typescript-check`
to verify the reviewed lookup fixture with Node.js. For a separate
[Rust and V8 experiment](https://github.com/chrysaor/yuzuriha/tree/main/engine),
run `make engine-check`. It runs a reviewed TypeScript actor that awaits
[`ctx.tools.lookup(id)`](https://github.com/chrysaor/yuzuriha/blob/main/engine/examples/lookup.rs)
under the Rust pool's admission limits, without Node.
Untrusted scripts are unsupported. Neither compiler nor engine is linked
into the Tokio admission library.

## Verify and contribute

Run `make verify` for formatting, Clippy, tests, docs and scheduler checks.
Run `make loopback` for a short local HTTP comparison. The
[benchmark guide](https://github.com/chrysaor/yuzuriha/blob/main/bench/README.md)
explains what each measurement covers.

Built with OpenAI Codex. See [Contributing](https://github.com/chrysaor/yuzuriha/blob/main/CONTRIBUTING.md).
Licensed under either [MIT](https://github.com/chrysaor/yuzuriha/blob/main/LICENSE-MIT)
or [Apache-2.0](https://github.com/chrysaor/yuzuriha/blob/main/LICENSE-APACHE) at your option.
