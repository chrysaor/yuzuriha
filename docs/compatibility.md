# 1.0 readiness review

**Defer 1.0.** The [0.2.0 release record](https://github.com/chrysaor/yuzuriha/issues/32)
tracks the policy API and upgrade checks. The existing constructors keep
fixed limits. Independent integration feedback remains open.

## Upgrading to 0.3.0

Set `yuzuriha = "0.3.0"` explicitly. A 0.2.x requirement stays on that
minor series. Existing constructors, error variants and snapshot fields
are unchanged. Upstream concurrency control and circuit admission are
independent opt-ins. Configure a trusted maximum for each dependency and
drive or drop each circuit ticket. The [release record](https://github.com/chrysaor/yuzuriha/issues/81)
covers package and consumer checks.

## Original assessment

This review covers the Tokio core at
[95024e2](https://github.com/chrysaor/yuzuriha/tree/95024e25849630d17fae612a9e99fb916b57b176)
against crates.io 0.1.0. At review time only one release existed. Two
local simulations passed. A registry upgrade and independent integration
feedback were still outstanding.

## Surface to preserve

The core uses Rust 2024 with MSRV 1.85. It exposes no Cargo features.
The only direct runtime dependency is Tokio 1.47 or later in the 1.x
series with default features off and `sync` and `time` enabled. The host
provides a runtime with time enabled. See the [manifest](../Cargo.toml)
and [minimum and current consumer check](../verification/package.sh).

| Public types | Methods, data and explicit traits |
| --- | --- |
| `Pool`, `Lane` | Both implement Clone and Debug and expose available(). Pool provides new, try_new, lane and try_lane. Lane provides try_start. Clones share capacity. |
| `AdaptivePool` | Clone. Provides new, snapshot, try_start, with_policies (0.2.0), try_start_with_wait (0.2.1), with_upstream_policies and upstream_limit (0.3.0). |
| `UpstreamPolicy`, `UpstreamConfigError` | Fixed or Dynamic with min, initial, max and target. Validation identifies the upstream or wraps a pool error. |
| `circuit` | Breaker clones share state. Policy selects Reject, DuringProbe or WhileOpen. Admission owns a Permit or Waiting ticket. Rejected describes admission failures. |
| `Tenant` | Clone and Debug. Public base, max, weight, queue and routes. |
| `Snapshot` | Clone, Debug, PartialEq and Eq. Public active, by_tenant, by_upstream, queued, above_base and by_route. |
| `TenantPolicy` | New. Clone, Copy, Debug, PartialEq, Eq and Default. Fixed is the default. Dynamic takes slow_after. |
| `InvalidLimit`, `ConfigError` | InvalidLimit exposes the rejected usize. ConfigError distinguishes EmptyOrZero, InvalidTenant(index) and OvercommittedBases. |
| `Rejected`, `AdmissionError` | Fixed admission distinguishes Expired, LaneFull and PoolFull. Adaptive admission distinguishes Expired, UnknownRoute, Disabled, QueueFull and TicketExhausted. |
| `Failure<E>` | Deadline or Upstream(E). Debug and equality depend on E. Display is redacted. Error requires E to implement Error + 'static and exposes the upstream source. |

The non-generic error types implement Copy, Clone, Debug, PartialEq,
Eq, Display and Error. Preserve exhaustive matching and struct literals.
Review changes to auto traits as well as named implementations. Both
try_start methods return an immediate Result containing an opaque future
on success. Its output is Result<T, Failure<E>>. Borrowed, non-Send work
can run inline. Spawning requires owned or static captures and Send where
required by the executor. One-shot operations run only after admission.
Dropping the future releases its ticket even before first poll. Dropping
a task handle detaches the task. Abort and join to establish shutdown.

## Behavioral compatibility

- Preserve synchronous reservations and [rejection precedence](../tests/api.rs).
  Fixed lane rejection precedes global rejection after expiry. Invalid
  or disabled adaptive routes fail before any operation starts.
- A single absolute deadline covers queueing and execution. Poll or drop
  outstanding work. Timeouts cannot undo remote effects or interrupt
  blocking code. Do not automatically replay uncertain writes.
- Respect all caps, FIFO among feasible calls within a tenant, base
  priority and weighted surplus with rotating ties. There is no preemption,
  guaranteed service time or starvation protection for a zero base.
  Snapshots count grants before polling. See the [model](../tests/model.rs)
  and [admission design](design.md).
- Keep user operations and wakeups outside the scheduler lock. Mutex
  layout, queue scans, timestamp storage, exact timing, Debug output and
  benchmark results are implementation details or local observations.

## Original 0.2.0 comparison and migration

A source comparison against the published crate found unchanged fixed
methods and error implementations. The public additions are TenantPolicy
and AdaptivePool::with_policies. Existing AdaptivePool::new uses Fixed.
Internal grant timestamps, promotion bookkeeping and test-only memory
experiments do not extend the public API. This was a source review and
consumer replay. Unexercised downstream patterns may still break.

Run `make downstream-check` on the registry version and `make consumer`
on a clean checkout. The latter extracts the crate and runs unchanged
[fixed and adaptive tests](../verification/downstream/README.md) in
temporary copies with only the Yuzuriha dependency redirected. It verifies
the local path in each dependency tree. Both runs passed all four tests
on Rust 1.85.0. Keep existing constructors for unchanged behavior. Only
after upgrading to a version that exports TenantPolicy, opt in per tenant
by pairing each configuration with Fixed or Dynamic and passing the pairs
to with_policies. The [executable migration cases](../tests/policy.rs)
check both policies together. Dynamic requires a positive base and age.
Age starts at reservation, excludes queue time and can cap new admissions
across all routes of that tenant without revoking active calls.

## Security and release evidence

The [reviewed CI run](https://github.com/chrysaor/yuzuriha/actions/runs/51074792633)
passed on Linux, Windows and macOS. The [isolation tests](../tests/isolation.rs)
exercise rejected routes, cancellation churn and peer progress. Hosts still
own authentication, byte limits, safe callbacks and redaction. Review
[the boundaries](security.md) before shipping.

On 2026-12-22 private vulnerability reporting was enabled. cargo-deny
0.20.2 with advisory database HEAD
`29d9e4e844651b31bd6068413007e75158cdb6e4` at the end of the checks
passed core, benchmark, TypeScript, engine and broker scans. Unused
license allowances and exceptions produced warnings. The separate
[engine exception](../engine/README.md#restrictions-and-review) expires
2027-01-31. The CI workflow pins actions, grants read-only contents access
and disables checkout credential persistence. PR tests need no publisher
secret. The 24-file local archive contained metadata, licenses, README,
changelog, core source, examples and tests. Its SHA-256 was
`7c2257b8ad05255600742fa4d1c9ebbe94ab6ee03775c4d23a4f893ae20ee82d`.
It still carries the development version 0.1.0. Never publish this archive.

## Reconsideration and maintenance

The maintainer owns the following review gates.

1. Exercise an actual 0.x upgrade, collect independent feedback on both
   ownership models and review the new policy under realistic overload.
   Track [consumer evidence](https://github.com/chrysaor/yuzuriha/issues/14)
   and [integration trials](https://github.com/chrysaor/yuzuriha/issues/30).
2. Recheck the [contention decision](../bench/results/113f573/README.md)
   if deep queues are representative. Resolve correctness defects and
   document residual overload risks. Preserve the replay and deadline tests.
3. For a new candidate repeat [#18](https://github.com/chrysaor/yuzuriha/issues/18)
   and [#19](https://github.com/chrysaor/yuzuriha/issues/19) on the exact
   revision. Missing scan evidence or unresolved high or critical findings
   block release. No untrusted V8 claim without independent
   [#23 qualification](https://github.com/chrysaor/yuzuriha/issues/23).
4. Keep [current patch support](../SECURITY.md). The proposed 0.x policy reserves
   MSRV increases and breaking 0.x changes for a new minor with migration
   notes. Before 1.0, agree on long-term support and MSRV policy. Require
   separate review of any later MSRV increase. For a compatible fix add
   a regression test, increment the patch, update the changelog and locks,
   follow the [release checks](release.md) and obtain exact-version approval.
   Verify the published checksum and rerun the registry consumers.
