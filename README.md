# Yuzuriha

Share outbound concurrency across tenants in a Tokio service. Let a busy tenant
borrow idle capacity, then give returning tenants priority as calls finish.

**0.1.0 in development** · [CI](https://github.com/chrysaor/yuzuriha/actions/workflows/ci.yml) · [Design](https://github.com/chrysaor/yuzuriha/blob/main/docs/design.md)

## Pick a policy

| Policy | When all eligible slots are busy |
| --- | --- |
| `Pool` with one `Lane` per dependency | Reject immediately at either limit. |
| `AdaptivePool` | Queue up to each tenant's bound, then reject. Use zero to fail immediately. |

Share one pool across workers. Clones share counts. Separate pools have independent budgets.
Yuzuriha uses only Tokio's `sync` and `time` features and starts no background tasks.

## Try it

From a checkout, run `cargo run --example shift`. With 2,048 slots, the example
moves from 1,800/248 active calls through 1,024/1,024 to 248/1,800 as the first
tenant finishes calls. It uses local signals and makes no network requests.

For an application, add `yuzuriha = { path = "../yuzuriha" }` to your dependencies
and enable Tokio's runtime, macros and time features. Requires Rust 1.85 or later.

```rust
use tokio::time::{Duration, Instant};
use yuzuriha::{AdaptivePool, Tenant};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let tenant = Tenant {
        base: 4, max: 8, weight: 1, queue: 16, routes: vec![8, 2],
    };
    let pool = AdaptivePool::new(8, vec![8, 3], vec![tenant.clone(), tenant]).unwrap();
    let deadline = Instant::now() + Duration::from_millis(500);
    let call = pool.try_start(1, 0, deadline, || async {
        // Send the request and consume its bounded body here.
        Ok::<_, std::io::Error>(42)
    }).unwrap();

    assert_eq!(call.await.unwrap(), 42);
    assert_eq!(pool.snapshot().active, 0);
}
```

The second upstream accepts three calls across the pool and two per tenant.
Each grant must fit the pool, tenant, upstream and tenant/upstream limits.
Below-base tenants get priority. Weights divide surplus capacity. A blocked
route can be skipped so another route makes progress. Running calls keep their slots.

## Operating contract

- Choose tenant and upstream indices from trusted configuration. Bound payloads separately.
- Handle admission errors synchronously. Poll the returned future immediately on a
  time-enabled Tokio runtime or drop it. An idle future can hold a reservation.
- One absolute deadline covers queueing and execution. Timeouts are cooperative.
  Dropping the future releases capacity. For spawned work, abort and join the task.
  A remote write may already have succeeded.
- Limits count concurrent calls within one pool. Rate limits, retries, distributed
  quotas and a JavaScript runtime are outside the library's scope.

## Development

Run `make verify` for formatting, Clippy, tests, docs, the handoff example and
the separate HTTP benchmark build. `make loopback` runs a fixed-pool load test
against local HTTP servers. It does not measure adaptive scheduling throughput.

Built with OpenAI Codex. See [Contributing](https://github.com/chrysaor/yuzuriha/blob/main/CONTRIBUTING.md).
Licensed under either [MIT](https://github.com/chrysaor/yuzuriha/blob/main/LICENSE-MIT)
or [Apache-2.0](https://github.com/chrysaor/yuzuriha/blob/main/LICENSE-APACHE) at your option.
