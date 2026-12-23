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

See the [host-selected isolation design](isolation.md) for proposed tenant
policies, backend verification and deployment tests.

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

### Qualification decision for reviewed fixtures

**Untrusted execution remains disabled on every host.** No independent
reviewer has approved a host or artifact. The only enabled mode requires a
host-selected reviewed fixture. The [trust regression](../engine/tests/trust.rs)
exercises the default denial before and after a reviewed call, including
the custom allocator and lookup entry points. There is no runtime override.

On macOS the Linux container roles exit 78 before running a script.
On Linux the [worker preflight](../engine/tests/supervisor/policy.rs)
checks [process status](https://man7.org/linux/man-pages/man5/proc_pid_status.5.html)
and [cgroup v2 controls](https://docs.kernel.org/admin-guide/cgroup-v2.html)
before creating the isolate. The test policy requires UID and GID 65534,
empty effective and bounding capability sets, no new privileges, seccomp
filter mode, one CPU, 32 tasks, 96 MiB of memory, no swap and CPU limits
of one and three seconds. Missing, unreadable or mismatched evidence
rejects startup. The suite removes individual fields and simulates
duplicate or malformed entries. A container with a 24-task limit must
exit 78 with no readiness signal. Its 32-task counterpart must return 42.
A seccomp mode check cannot identify which filter was loaded.

Keep the [qualification evidence](https://github.com/chrysaor/yuzuriha/issues/23)
with the exact commit, CI job and host. Run `make isolation-check` and,
on Linux, `make engine-cgroup-check`. The latter logs the stripped worker
SHA-256, local image ID, Docker server version and policy file hashes.
The image is temporary. A rebuild requires fresh evidence. Record the
reviewer's identity, date, scope, decision and remaining risks separately.
A missing decision always leaves the mode disabled. Requalification
and rollback requirements apply to every build and policy change.

### Reproduce the disabled-mode checks

Run `make isolation-check` in a clean, disposable checkout without secrets.
The broker binds ephemeral loopback listeners. The command records the commit,
worktree warning if applicable, UTC time, host kernel, architecture, Rust
toolchain and locked V8 binding features in the build log. The
[trust test](../engine/tests/trust.rs) prints the linked V8 version and
the JSON and promise budgets. It also calls the pinned binding's native
test probe for the `V8_ENABLE_SANDBOX` build flag. On macOS arm64 the
linked V8 15.8.62.23-rusty reported `native_v8_sandbox=false`. The
reviewed fixture therefore runs with the V8 sandbox disabled. No OS
sandbox is installed by the fixture. The check records one native flag,
without attesting to other compiler flags, hardware protection or the
provenance of a downloaded binary.

The [preflight](../verification/isolation.sh) compares both locked graphs
against rusty_v8 158.1.0 with `simdutf,use_custom_libcxx`. A change
requires reviewing the [test probe](../engine/tests/trust.rs) against
the new binding's C ABI before running it. A changed native sandbox
result fails the check. Never treat a positive result as authorization.
The maintainer must review upstream security patches, update both
lockfiles together and repeat the isolation and advisory checks before
resuming affected fixtures. Keep untrusted execution disabled throughout.

The suite covers core tenant admission, rejected tool calls, deadline and
promise exhaustion, peer progress during a blocked lookup, worker replacement
and two synthetic HTTP identities. Before and after a successful reviewed
invocation, all execution entry points must deny untrusted execution. Even a
valid lookup grant must produce zero callbacks on denial. The default trust
mode must stay closed. No switch enables untrusted work.

**Decision — disabled.** No independent reviewer has approved a configuration.
The [Linux worker test](../engine/README.md#linux-worker-memory-limit)
combines CPU and container memory limits with a disposable TypeScript
worker, a [fixed backing store budget](../engine/README.md#arraybuffer-budget),
a heap guard, promise and output limits and an external watchdog.
Other external allocations can still consume the container budget.
The ordinary runner does not install these process or allocator controls. Tenant-wide quotas remain unverified. The opt-in
[heap guard](../engine/README.md#disposable-worker-heap-guard) checks V8
pressure in a disposable child and cannot guarantee a hard ceiling. The
[supervisor fixture](../engine/README.md#worker-recovery) checks process
CPU signal delivery for a busy child and normal completion for a second
child under the same limits on macOS and Linux. The
ordinary runner has no CPU limit. The [resident memory checkpoint](../engine/README.md#resident-memory-checkpoint)
tests rejection after a buffer is touched. The [64-bit Linux address-space test](../engine/README.md#linux-address-space-experiment)
caps virtual memory before worker execution and tightens the limit during
a host lookup. It cannot establish a resident
ceiling or an independent quota for all external buffers. The [launch
budget](../engine/tests/supervisor/launch.rs) applies within one test
supervisor. Passing CI cannot authorize a deployment.

For each proposed configuration, retain the clean commit and CI run, artifact
digest, native flags, observed sandbox state, OS policy revision, measured
limits, residual risks and independent reviewer's dated decision. Repeat the
checks for each engine, binding, build or host policy change. If any evidence
is missing or regresses, stop routing new work, revoke outstanding grants,
retire affected workers and restore the disabled configuration. Rerun the
denial checks before resuming reviewed fixtures. Never retry uncertain writes.
