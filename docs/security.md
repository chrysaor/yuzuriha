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

### Trust matrix for a future V8 host

| Mechanism | What it separates | What the host still has to enforce |
| --- | --- | --- |
| Context | JavaScript globals within a VM | Native bindings, shared handles, secrets, CPU and memory remain host concerns. |
| Isolate | VM state and heap | Prevent cross-domain backing stores and native references. Terminating a shared isolate can disrupt every actor on it. |
| V8 sandbox | Selected engine memory within the same process | Verify effective build and runtime configuration. It grants no application-level authorization. |
| Worker process | Address space and crash scope | Restrict inherited handles, OS identity, IPC, resource ceilings and restart behavior. |
| OS sandbox per trust domain | Access to explicitly permitted OS resources | Review policy enforcement, kernel exposure, host-side capabilities and timing or shared-resource side channels. |

No engine configuration has been qualified for untrusted execution.
The [separate engine experiment](../engine/README.md) accepts reviewed
local fixtures only and denies untrusted mode before compilation.
A trusted prototype may share a worker only among actors allowed to fail
together. Never downgrade an untrusted request to a shared worker.

For any future host, the supervisor must complete these checks before
accepting the first script or loading tenant data.

1. Resolve the trust domain from authenticated host state. Refuse unknown
   identities. For an untrusted domain require a dedicated sandboxed worker
   process. Forbid shared writable memory across domains.
2. Start without ambient file, network, environment, subprocess or native
   extension access. Pass only bounded, schema-checked messages over explicit
   IPC. Keep transport credentials in a separate trusted broker. Validate
   tenant, tool, worker generation and actor generation on each reply.
3. Require independently enforced CPU, wall-time, memory and completion
   quotas. A watchdog outside the worker owns termination. Invalidate the
   generation before replacement and cap restart frequency. Never replay
   an uncertain remote write as part of automatic recovery.
4. Match the exact engine revision, embedder revision, native bindings,
   build flags, observed sandbox state, OS policy and architecture against
   an independently reviewed qualification record. A missing, stale or
   mismatched record must stop startup before a script runs.
5. Monitor upstream security fixes. Disable affected modes until patched
   and requalified. Test the disable switch and re-run denial, isolation
   and recovery cases after changes to the engine, bindings or OS policy.

Qualification must show that two domains cannot exchange synthetic secrets,
a blocked call never reaches the broker, an unsupported worker is refused,
a killed worker cannot commit a late result, and its peer continues to work.
Keep the test logs and residual risks with the reviewer decision. The Rust
admission tests alone cannot establish these properties.

The [two-tenant broker fixture](../bench/broker/README.md) checks host authorization, response bounds and redirect denial with synthetic credentials.
