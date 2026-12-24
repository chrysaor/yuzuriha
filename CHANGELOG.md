# Changelog

## 0.3.0 — 2026-12-24

- Add `AdaptivePool::with_upstream_policies` and `upstream_limit` for
  fixed and latency-controlled concurrency per dependency. Existing
  constructors retain fixed upstream limits.
- Add opt-in `circuit::Breaker` admission with a single recovery probe,
  explicit outcome reporting, and bounded FIFO waiting per upstream and
  tenant. Existing pools and runtime dependencies are unchanged.
- Set `yuzuriha = "0.3.0"` in Cargo.toml to upgrade from 0.2.x. Both new
  policies are opt-in. Rust 1.85 and Tokio 1.47 remain supported. Use
  `cargo run --example upstream_limits` to see growth and recovery.
  The benchmark host's latency-based probe wait remains experimental.

## 0.2.1 — 2026-12-24

- Add `AdaptivePool::try_start_with_wait` to distinguish direct grants from
  queued grants and measure queue residence before an operation starts.
  Direct grants receive `None`. Queued grants receive `Some(duration)`,
  excluding executor delay after reservation. No callback runs for a
  cancelled request that never starts.
- Add the `queue_wait` and `worker_queue` examples. The worker queue uses
  an in-memory Tokio channel and loses queued work on process exit.
- Existing callers can keep using `try_start`. Set `yuzuriha = "0.2.1"`
  to require the new method. Rust 1.85, Tokio 1.47 and the normal dependency
  features are unchanged.

## 0.2.0 — 2026-12-23

- Add `AdaptivePool::with_policies` to select fixed or dynamic borrowing
  per tenant. Existing constructors retain the fixed maximum.
- Use `TenantPolicy::Dynamic { slow_after }` to restrict new admissions
  to the tenant base while any grant reaches the threshold. Active calls
  continue. Both the threshold and base must be positive.
- Upgrade the Cargo dependency from `"0.1.0"` to `"0.2.0"`. Existing callers
  can keep their constructors. Rust 1.85 and Tokio 1.47 remain supported.
  The dependency graph and default Tokio features are unchanged.

The TypeScript and V8 experiments and memory-based resizing tests are
outside the public API.

## 0.1.0 — 2026-12-22

Initial release of the Tokio admission library. Requires Rust 1.85 or
later and Tokio 1.47 or later in the 1.x series. TypeScript and V8 are
separate experiments.

- Add fixed pool and lane limits with immediate rejection.
- Share idle capacity between tenants using bounded queues, base priorities,
  weighted surplus allocation and independent upstream limits.
- Cover waiting and execution with one deadline and release reservations on drop.
- Add fallible fixed constructors `Pool::try_new` and `Pool::try_lane` for
  configuration inputs. Existing constructors keep their panic behavior.
- Implement standard error reporting and preserve typed upstream error sources.
