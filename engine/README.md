# Reviewed actor experiment

Run `make engine-check` from the repository root. This compiles a separate
Rust package with a native V8 dependency. The [example](examples/run.rs)
passes the reviewed [TypeScript module](examples/double.ts) and JSON
`21` to Rust and checks that its async default export returns JSON `42`.
No Node.js process is involved in this path.

Use the repository toolchain. The locked graph selects deno_core 0.414.0,
deno_v8 0.6.0 and rusty_v8 158.1.0. The native build downloads a platform
archive. On macOS arm64 the local check used the default release archive,
SHA-256 `f122dc10a7007ed2f7473c3f99abef18d728f78b12bbc110ebf3254bd5d21985`
(compressed). This observation does not authenticate other builds.

For an opt-in ARM64 guest run, see the [Firecracker V8 check](../docs/isolation.md#reviewed-typescript-in-the-guest).

## Prepare a reviewed module once

Run `cargo run --locked --manifest-path engine/Cargo.toml --example prepared`
from the root. The [example](examples/prepared.rs) validates the TypeScript
before the first turn and returns 42 and 16 from two inputs.

Replace repeated `execute_until` calls with one
`PreparedActor::prepare(Trust::Reviewed, source)` and call
`actor.execute_until(trust, input, lookup, deadline)` each time. Keep the
same owner thread. Reauthorize each call and supply a new grant. Use
`actor.execute_with_heap_guard` only in an externally supervised child.
To roll back, drop the handle and call the original function with source.

The handle shares only immutable JavaScript. No global cache, V8 handles,
credentials or tool results are stored. Bound registrations in the host.
Registration has its own cost outside turn deadlines. Each turn still
starts a fresh worker and isolate. The [paired measurements](../bench/workers/README.md#preparation-versus-fresh-transformation)
showed less than 1% throughput difference on two small fixtures.

## Execution contract

Only a trusted host can select `Trust::Reviewed` for reviewed, terminating
fixtures. The default denies execution before parsing input or compiling
source. Keep the owner thread alive and use the same thread for all calls
in a standalone process. The first accepted call initializes the V8 platform.
Do not mix the runner with another V8 embedder or call it on an async worker.

Each call creates and joins one thread. A current-thread Tokio executor
drives a fresh V8 runtime there. The runner loads the module from memory,
reads its default export and passes JSON as a string argument to a constant
wrapper. The actor receives `{ input }`. Promise rejection and an unresolved
promise with no remaining event-loop work return a redacted execution error.

Each input and serialized result may contain up to 64 KiB of UTF-8.
JavaScript number precision and JSON.stringify rules apply. Invalid results
include top-level undefined, cycles and BigInt. Output is checked after
serialization. Untrusted code could allocate or loop indefinitely before
returning. No OS resource ceiling exists.

## Restrictions and review

There is no application module loader or general tool registry. The runner disables
the built-in print and panic ops. Other deno_core internals remain visible.
Neither new isolates nor JSON boundaries establish hostile tenant isolation.
The [upstream V8 sandbox option](https://github.com/denoland/rusty_v8#readme)
requires a special build and is disabled in the reviewed configuration.
Run `make isolation-check` to verify the pinned binding features and
record the native sandbox flag. The unstable probe exists only in the
trust integration test. Review its ABI before updating rusty_v8.
[Qualification](../docs/security.md) remains open. Do not expose this runner
to uploads, production services or tenant endpoints.

Run `make engine-security` separately from the core scans. The unpublished
engine has one temporary advisory exception. The engine maintainer must
review [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html)
by 2027-01-31. The exact V8 binding depends on the unmaintained paste 1.0.15
procedural macro during compilation. Keep the lockfile pinned, limit builds
to reviewed sources and do not distribute this engine. Reassess on a version
change and remove the exception as soon as upstream replaces the dependency.

The [notices](notices/) cover additional license terms for this experiment.
Unmodified cooked-waker 5.0.0 source is available from
[crates.io](https://crates.io/crates/cooked-waker/5.0.0). Review license
obligations and native artifact provenance before any distribution.

## One asynchronous lookup

Run `cargo run --locked --manifest-path engine/Cargo.toml --example lookup`.
The [Rust host](examples/lookup.rs) grants one [reviewed actor](../typescript/examples/lookup.ts)
access to a local asynchronous lookup. Its result is the integer 41. The
actor adds one and returns 42. The example asserts the exact tenant and
route during the call and the original snapshot after completion.

The host owns the callback, authenticated tenant, upstream and absolute
Tokio deadline. The host must authorize one exact object ID for the authenticated tenant before constructing the grant. Rust checks equality before admission. The ID is an ASCII identifier of 1–128 letters, digits,
underscores or hyphens. Validate object-level access in the callback.
A syntactically valid identifier consumes the grant even if it is unauthorized or admission fails.
The callback returns an i32 or a generic error. No endpoint, credentials
or arbitrary error payload crosses the bridge.

Reservation happens synchronously in Rust, including calls made directly
to the native op. Polling is lazy. The operation future owns its ticket,
so dropping the runtime cancels outstanding local work on return or failure.
Do not spawn detached work. A remote write may already have happened.
A lookup deadline limits the operation. A separate wall deadline covers the turn. The host must use nonblocking, nonpanicking handlers
and destructors. No asynchronous tool is granted by plain `execute`.

## Wall deadline

`execute_until` accepts a monotonic deadline. Both convenience functions
default to five seconds. An earlier lookup deadline still applies. Source
preparation and worker setup consume time. The runner checks the deadline
before dispatch and after joining the worker.

The synchronous owner waits on a channel private to one worker. Before
calling JavaScript, the worker arms the owner with a thread-safe V8 interrupt
handle. At expiry the owner requests termination of that isolate. A Tokio
timer also wakes stalled asynchronous calls. Teardown releases pending
lookup reservations. Each invocation starts with a fresh isolate and
channel. There is no automatic retry or reuse after a timeout.

The [termination test](tests/deadline.rs) runs in a child process with a
separate outer timeout. It checks loops before and after an await, stalled
serialization, abandoned and blocked lookups, and recovery.

The owner cannot interrupt compiler work, native blocking callbacks or
destructors. Terminating JavaScript is best effort. This is a wall timer,
separate from CPU accounting. Process memory, external buffers and OS
containment remain outside this experiment.

## Promise budget

Each fresh worker installs an isolate hook just before invocation. The
experimental `PROMISE_LIMIT` is 4,096 V8 initialization events per call.
This includes wrapper code, async continuations and serialization. Setup
and module evaluation precede the hook. Resolving a promise never restores
budget. The first excess event requests termination and disqualifies the
result with `Error::PromiseLimit`. An expired wall deadline takes priority.

This threshold is a fixture policy. V8 may continue briefly after the
interrupt request. A single promise can retain large allocations, so this
count cannot establish a heap bound.

## Disposable worker heap guard

Use `execute_with_heap_guard` only inside a disposable child supervised by
the host. The caller starts the process and must be prepared for a fatal
allocation failure. Existing entry points retain their default V8 settings.
All entry points reject untrusted scripts.

The worker requests a 32 MiB V8 heap at isolate creation. After runtime
startup it installs a near-limit callback. The first notification marks
the result unusable, requests termination and allows an extra 8 MiB once
for teardown. If the worker returns, the host sees `Error::HeapLimit`
unless the wall deadline has expired. Discard the worker after pressure.
The callback cannot protect startup or guarantee that teardown completes.
These sizes are experimental and do not measure resident memory or cover
the compiler, native allocations or external buffers such as ArrayBuffers.

The [supervisor test](tests/supervisor.rs) retains up to 96 arrays of
131,072 doubles after a lookup. It requires a controlled heap rejection
and a specific child exit code. A crash or watchdog kill fails the test.
The parent rejects the buffered reply and checks the pool is empty.
Fresh children under the same heap policy must return 42.

## ArrayBuffer budget

`execute_with_buffer_guard` adds a host-selected allocator to the
disposable heap guard. The worker calls `WorkerBuffers::create` after
trust and input validation. The host supplies a fresh accounting state
for each process. After runtime teardown, a latched denial overrides any
actor result with `Error::BufferLimit`, even if the actor caught the
allocation error. An expired deadline still takes priority. This check
does not undo earlier host calls.

On macOS and Linux the [allocator fixture](tests/supervisor/buffers.rs)
runs reviewed TypeScript through that entry point on the pinned
non-sandbox V8 build.
Its allocator reserves bytes atomically before allocating fixed backing
stores and releases them on failure or free. With two live 3 MiB typed
arrays, a third must fail under the 8 MiB total. A separate per-allocation
limit rejects a fixed buffer or a resizable maximum above 8 MiB. Teardown
must return the byte count to zero before the supervisor accepts success.

V8 can reject oversized individual requests before calling the allocator.
Those errors can be caught without setting the aggregate denial flag.
This allocator is test-only. V8 can use other allocation paths for
resizable stores, WebAssembly and host-provided memory. The ordinary
runner has no aggregate buffer quota. Revisit the allocator interface
before changing the native sandbox build.

## Linux worker memory limit

Run `make engine-cgroup-check` on a Linux Docker host with cgroup v2,
swap accounting, jq, GNU tar and binutils. The [image builder](../verification/engine-cgroup.sh)
imports the stripped supervisor and overlap test binaries and their system libraries
into a temporary local image. The [probe](../verification/cgroup.sh)
uses no network or host mounts. Each worker checks the 96 MiB
[memory.max](https://docs.kernel.org/admin-guide/cgroup-v2.html#memory)
and zero swap, plus soft and hard CPU limits of one and three seconds.
The first two workers signal readiness before filling a typed array. The 128 MiB
case must produce an OOM kill and no result. A new 1 MiB case must
return 42. This limit covers memory charged to the container. It does
not set a tenant-wide quota across independent workers.

Five more containers run the same guarded actor under these limits.
Each holds 6 MiB of typed arrays across a lookup and uses a five-second
turn deadline. The parent checks distinct exit codes for buffer, promise,
output and heap rejection, with no result after readiness. A fresh worker
must return 42. The parent bounds polling and removes a stalled container.
A crash or OOM kill fails these five cases.

## Resident memory checkpoint

On macOS and Linux, `make isolation-check` also runs the
[resident memory fixture](tests/supervisor/resident.rs). It requires
permission to run `/bin/ps` for a child PID. The ordinary engine checks
do not require process inspection.

Two reviewed actors fill a 128 MiB or 1 MiB Uint8Array and retain it across
a lookup. The callback waits for the parent on a private pipe. Before
acknowledging it, the parent samples resident memory for that process.
A sample above 96 MiB revokes the turn and triggers kill and reap. The
fixture checks that a buffered reply cannot commit, the reservation returns
and the smaller worker completes under the same policy. Missing, invalid
or late samples fail the test without granting the lookup.

This threshold applies only to the fixture. The process has already
allocated its buffer at the checkpoint. RSS includes other resident pages
and can miss transient allocations, compressed or swapped memory and
descendants. This test cannot establish an allocation cap or replace an
OS memory limit. It leaves ordinary engine calls unchanged.

## Linux address-space experiment

On 64-bit Linux the [launcher](tests/supervisor/limits.sh) sets both
[RLIMIT_AS](https://man7.org/linux/man-pages/man2/getrlimit.2.html)
limits to 64 GiB before executing either memory test worker. It refuses
to launch if either inherited limit is lower. The [child](tests/supervisor/address_space.rs)
checks both limits and requires a 64 GiB reservation to fail before V8
initialization. It also runs under the busy-loop CPU limits and the
disposable heap guard. A host lookup reads VmSize from /proc/self/status
and tightens both limits to that value plus 64 MiB. It checks them before
returning to the reviewed actor. In the large case a fallible native
reservation of 256 MiB must fail before the host sends a checkpoint
frame. The actor then requests a 256 MiB Uint8Array. Either a caught
RangeError or the V8 heap guard can terminate this case. Distinct exit
codes identify the two outcomes. The supervisor requires the checkpoint
and rejects its buffered value. A crash, timeout or successful result
fails the check.
The supervisor reaps the child and checks the pool before a fresh
1 MiB case under the same policy returns 42.

The 64 GiB ceiling is a fixture setting. A 4 GiB limit failed during
Oilpan initialization. V8 can temporarily reserve extra address space
for cage alignment (see `src/heap/cppgc-internal/caged-heap.cc` in V8). Existing virtual reservations
can still become resident. Descendants and aggregate tenant memory need
separate controls. The limit does not count
live ArrayBuffer bytes. Never apply it to a shared application process.

## Worker recovery

The [supervisor test](tests/supervisor.rs) deliberately blocks a native
lookup in a separate child. One run cancels the turn after the peer
finishes. Another lets the outer deadline expire. In both cases the parent
revokes the turn, kills and reaps the child, then starts one fresh child on a
different task. It rejects the old buffered result and checks tenant, worker and
actor generations, turn, operation and single delivery. Even a successful
exit loses its turn if the child returns a different tenant's identity,
a truncated frame or multiple frames. The parent checks the deadline
again at delivery. Cancellation before launch prevents a spawn. Cancellation
after a successful exit can still discard a buffered reply. Delivery and
cancellation share an atomic flag so only one can win. These fixed one-byte identifiers exercise matching
only. They cannot authenticate a sender or prevent reuse after wraparound.
The cutoff starts before spawn. Scheduling, termination and reaping can add latency.

A parent pool shares two slots across two tenants with one slot each.
After the blocked lookup signals entry, the other tenant must return 42
while the first tenant's next job stays queued. Reaping the child frees
the slot for that job. The test also covers failed exits with partial and
complete replies and checks the parent pool returns to its initial state.

The [launch budget test](tests/supervisor/launch.rs) counts attempts
before spawning a disposable worker. Each of two tenants gets at most
two launches in a rolling 60-second window. Two crashes exhaust one
tenant's budget. Its third request loses the turn before launch, while
the peer still returns 42. A separate clock-driven check covers the
exact expiry boundary. Each attempt uses a fresh turn. No failed
operation is retried. This supervisor-local budget resets on supervisor
restart and is specific to the test.

The lost-acknowledgement case records a synthetic write on a separate
pipe and exits before sending a result. The supervisor allows one launch
per turn, with zero retries. A second launch must produce no write, even
while a successful reply is awaiting delivery. An expired turn cannot
start and a reply cannot arrive before launch. The next queued job runs
in a fresh child and returns 42. This guard lives in the parent turn
object. It cannot deduplicate a new request or survive a parent restart.

On Unix, the [parent restart test](tests/supervisor/restart.rs) runs
separate supervisor processes with a shared private directory. Run it
alone with `cargo test --locked --manifest-path engine/Cargo.toml --test supervisor -- --restart`
from the repository root. The driver observes synthetic writes on a pipe.
Before dispatch, each supervisor exclusively creates a marker for a
host-assigned tenant and request ID. This identity stays stable across
worker generations. A missing store blocks dispatch. Two supervisors
competing for one identity can emit only one write. A different tenant
can independently use the same request ID.

A process can exit after reserving the ID but before writing, or after
writing but before acknowledging it. Both leave the same marker. The
next supervisor must defer the request for reconciliation, even if the
first process never wrote. This experiment covers local process exits
only. It provides no power-loss durability, distributed coordination,
marker retention policy or guarantee of exactly-once effects.

Process supervision is test-only. Library calls still run in-process.
Forced exit skips Rust cleanup and cannot undo external effects. This
fixture has no descendants. It establishes no memory bound, sandbox
guarantee or production restart policy.

On macOS and Linux, two fixed child roles run under a process CPU limit.
The launcher disables core dumps and sets a one-second soft limit and a
three-second hard limit before replacing itself with the worker. Failure
to set either limit fails the test. The busy actor completes a lookup and
loops in JavaScript. The parent requires the lookup marker and a
`SIGXCPU` exit. A six-second wall timeout kills a stalled child and fails
this check. A healthy child under the same policy must return 42.

The CPU budget includes launch and engine setup. This fixture tests the
soft-limit signal with the default signal disposition. It does not test
hard-limit enforcement, aggregate tenant quotas or descendants. Other
platforms omit this case. The engine test uses `libc` only to identify
the platform signal. The core dependency graph is unchanged.
