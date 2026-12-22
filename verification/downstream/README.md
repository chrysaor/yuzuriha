# Two consumers of the published crate

Run `make downstream-check` with the repository toolchain and Rust
1.85.0 installed. Each directory is a standalone Cargo project with
its own registry lockfile. Either directory also works outside this
checkout with `cargo +1.85.0 test --locked`. The tests use crates.io
Yuzuriha 0.1.0 and Tokio 1.55.0 on a current-thread runtime with a
paused clock. No path patch, network service or framework is required.
The initial package download needs registry access.

These are two simulated workloads for [#14](https://github.com/chrysaor/yuzuriha/issues/14).
They give no production adoption or performance evidence. The local
run on macOS arm64 passed one fixed and three adaptive tests.

## Request handler

The [fixed consumer](fixed/tests/service.rs) uses one global slot and
two lanes of one slot each. The request owns the future. Its lookup
returns a slice borrowed from the caller, so the caller can drop a
stalled operation when shutting down without spawning or cloning it.
Holding an unpolled call consumes the first lane. Another call on that
lane and a call on the second lane both fail immediately. The second lane
still has its permit after the global rejection. Dropping each held call
returns both budgets. A fresh request succeeds after a deadline and an
upstream failure.

## Background dispatcher

The [adaptive consumer](adaptive/tests/service.rs) has two tenants on
one upstream with two shared slots. Each has base 1, maximum 2, weight 1,
one queue position and route limit 2. One tenant borrows the second slot.
The other queues one request and rejects the next. At virtual second 7 a
release hands off capacity. The waiting request reaches its original
deadline at second 10. A separate shutdown case stops submissions, aborts
and joins a waiter before freeing active slots, then drains the task set.
A new owned payload succeeds and the final snapshot equals the empty one.

## Findings

| Reproduction | Classification | Decision |
| --- | --- | --- |
| [Fixed lookup](fixed/tests/service.rs) receives either immediate expiry or a deadline while awaiting the call. | Downstream responsibility | Map both to timeout for this handler. Keep admission and execution errors separate in the library because only the latter may have reached the dependency. |
| [Fixed handler](fixed/tests/service.rs) borrows a key while the [dispatcher](adaptive/tests/service.rs) moves a string into a task. | Downstream responsibility | Keep inline calls free of a static lifetime requirement. Use owned data when spawning. |
| [Handoff](adaptive/tests/service.rs) counts an unpolled grant as active. | Documentation gap | Record operation entry separately using the host clock. A snapshot measures reservations. See [observation guidance](../../docs/observability.md). |
| [Detached task](adaptive/tests/service.rs) still holds one slot after dropping its join handle. | Downstream responsibility | Dropping a handle detaches. Abort and await or use task set shutdown. A pool close API is deferred because the host owns task lifetimes and submission order. |

No library defect surfaced in these cases. Keep transport adapters downstream.
Only 0.1.0 was available for this run. An upgrade remains untested. When
a second 0.x release is available, preserve the old locks and results,
change only the exact Yuzuriha requirement in copies of both manifests,
run `cargo +1.85.0 update -p yuzuriha --precise VERSION` in each copy,
review lockfile changes and repeat the same locked tests. Record any
required source changes and differences in the assertions above.
