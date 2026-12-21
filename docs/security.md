# Security boundaries

Yuzuriha enforces concurrency limits for cooperative Rust applications. A pool
shares capacity across its clones in one process. It cannot authenticate a caller,
isolate hostile code or stop a blocking operation.

| Boundary | Host responsibility | Library behavior |
| --- | --- | --- |
| Identity | Authenticate first. Look up the principal in a trusted registry and reject missing entries. Never take a tenant index from a request. | Checks index bounds. A valid index supplied for the wrong tenant is indistinguishable from a legitimate call. |
| Policy | Build a bounded registry at startup. Map authorized operations to fixed destinations, credentials and route indices. Keep pool handles private. | Rejects unknown indices and zero-cap routes. Checks pool, tenant, upstream and route counts together. |
| Admission | Limit input bytes before queueing. Bound concurrent request bodies, decompressed output, retries and rate independently. | Bounds running calls and waiting tickets. Captured objects can have arbitrary size. |
| Execution | Use nonblocking futures. Keep the permit through bounded body consumption. Poll or drop each job. Abort and join spawned work. | Checks one deadline. An expired idle future can retain capacity. Cancellation cannot undo a remote write. |
| Observation | Restrict snapshots to authorized operators. Redact identity, tokens, URLs, payloads and error sources. Avoid per-request snapshots. | Exposes counts across tenants. Copying them holds the scheduler lock. Upstream error sources can contain secrets. |

For example, resolve the principal with a host-owned lookup returning an
optional tenant index. Return an authorization error on `None` before calling
`try_start`. Map `UnknownRoute` and `Disabled` to a generic denial at the
external boundary. Keep internal diagnostics separate to avoid exposing the
route registry.

## Availability limits

Queue depth bounds entries, not time to service. A saturated route can prevent
a tenant reaching its base. A zero-base tenant can starve under persistent demand.
No borrower is preempted. Reserve dedicated capacity if progress cannot wait.
Measure contention before increasing the tenant count or queue bounds. Heavy
churn and repeated snapshots can consume CPU even when every count is in range.

The [isolation tests](../tests/isolation.rs) cover denied routes, saturated
upstreams and returning demand during cancellation churn. The [model](../tests/model.rs)
checks decisions and accounting. The [deadline tests](../tests/adaptive.rs)
show when callers must release idle work.

## Future script hosts

The core has no JavaScript engine. A V8 isolate has its own heap.
The V8 sandbox operates within a process. Keep shared workers limited to
trusted scripts. Before accepting untrusted code, require separate OS-sandboxed
processes by trust domain, default-deny capabilities, external resource limits,
generation-checked completions and tested recovery. Track the
[qualification criteria](https://github.com/chrysaor/yuzuriha/milestone/5)
separately from the Rust library.

See the [V8 embedding guide](https://v8.dev/docs/embed) and
[V8 sandbox design](https://v8.dev/blog/sandbox).
