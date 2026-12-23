# Typed lookup across two tenants

From the repository root, run `make broker-check` with the pinned Rust
toolchain, Node.js 24 and permission to bind ephemeral loopback ports. The command
checks declaration drift, compiles the reviewed TypeScript actor with
Oxc, runs it in embedded V8 and repeats the HTTP scenarios in Node. Each
implementation starts its own servers and prints the same summary for
36 matched invocations (72 total). The Rust check also runs 12 separate
bridge probes outside these counts.

```text
denied=9 failed=18 completed=6 overloaded=1 deadline=1 cancelled=1 recovery=ok
```

## Contract

The [Rust contract](src/lib.rs) supplies the tool name, ID type and
return type for the [generated declaration](examples/lookup.d.ts).
The [actor](examples/lookup.ts) sees only the ID and one asynchronous
lookup. TypeScript uses `number` for the result. Rust requires an i32
and checks ownership and object identity before returning it to V8.
The host separately authenticates the synthetic principal, selects the
route and holds the credential. A declaration grants no authority. Both hosts check tenant membership
and the allowed object ID at request and reply validation. A matching
owner and ID in a reply cannot authorize an unknown tenant or foreign ID.

The [Rust bridge probes](tests/broker.rs) invoke each tenant's own ID
through a reviewed inspection actor. They check context keys and the
frozen tool surface, verify the expected integer on success and inspect
the exception before normal error mapping. Redirects, private error
bodies, wrong owners, extra fields and wrong value types must produce
the fixed lookup failure without synthetic credentials, private payload
markers or destinations in the inspected properties. Each probe checks
the bound route, one verified request, zero redirects and pool recovery.
These checks cover the fixture's explicit bridge surface. Untrusted
scripts remain disabled.

After changing the contract, regenerate the declaration from the root.
Oxc erases types. To check them separately, run the second command
with TypeScript 5.9.3 installed. The negative cases must also compile
with their expected errors.

```sh
cargo run --locked --manifest-path bench/broker/Cargo.toml --target-dir engine/target --example declarations > bench/broker/examples/lookup.d.ts
tsc --strict --noEmit --target es2022 bench/broker/examples/lookup.d.ts bench/broker/examples/lookup.ts bench/broker/tests/contract.ts
```

## Failure and recovery

- Eight invalid requests and one attempt to substitute an ID through the
  native op must cause zero HTTP requests. Holding the only route slot
  causes immediate overload, also with zero requests.
- For each tenant, the [service test](tests/broker.rs) checks a valid
  reply, redirect interception, a private error body, incorrect owner
  or ID, an extra field, wrong scalar type, an array and three size
  boundaries. Wire and decoded success bodies each have a 256-byte cap.
  The decoder reads at most one extra byte. Error bodies are discarded.
- The server verifies a request and deliberately withholds the response.
  One lookup reaches its one-second deadline. Another receives a host
  cancellation signal after verification and drops the HTTP future.
  Cancellation cannot undo a remote effect. Each case must restore the
  pool and allow an immediate successful lookup.
- Only fixed outcome categories and counts enter diagnostics. The
  reviewed actor maps known bridge error messages to fixed tags.
  These tags are diagnostic, never authorization inputs.

The unpublished fixture uses synthetic credentials and reviewed code.
No external destination or untrusted script is supported. The automated
checks do not measure setup time or establish an advantage over Node.
Independent clean-checkout trials are tracked in
[#30](https://github.com/chrysaor/yuzuriha/issues/30).

## Node comparison

Run `make broker-rust-check` or `make broker-node-check` separately
to isolate a failure. The Node check uses built-in modules only. The
[host](node-host.mjs) authorizes the principal before launching a fresh
[worker](node-worker.mjs) with an empty environment. The worker imports
the same TypeScript actor using Node's type stripping. A test flag lets
the bridge substitute a foreign ID. The host checks the requested ID
against the original grant before taking the route slot. Each route
has one slot and no queue. Only the host sends HTTP requests.

The [Node test](tests/node.mjs) repeats the two-tenant cases above.
It uses an independent validator for compact JSON with optional outer
whitespace. Requiring an exact serialization round trip rejects duplicate
keys and also excludes some valid JSON accepted by Rust, including
internal whitespace. The checks establish agreement on the fixture
cases only. Node worker threads share a process and require reviewed
code. The one-second host timer includes worker startup and cannot
preempt a blocked host event loop.

## Independent trial protocol

Use a fresh checkout per implementation at the same revision. Alternate
which implementation goes first across participants. Give each person
the same machine limits, toolchain versions, cache state and access to
these instructions. Record failed attempts and unfinished trials.

1. Start timing at checkout. Run the assigned command above and locate
   both successful tenant results in the test. Record setup time, manual
   commands and any fixes needed.
2. In a disposable checkout, have the facilitator set the server mode
   to 11 just before the first mode-0 call in the service loop (the Rust
   mode store or Node mode variable). Keep the expected result unchanged. Time diagnosis
   from the failing run until the participant identifies the withheld
   response and the host deadline.
3. Restore mode 0 and repeat the command. Stop recovery timing when the
   expected summary returns. Check rejection before HTTP, route ownership,
   redirect denial, both byte limits, cancellation, slot release and
   absence of private data in diagnostics. Record each check separately.
4. Count handwritten nonblank lines for the host and worker separately
   from test servers, generated declarations and the shared actor. Record
   paths and the counting method. Keep setup and build time separate from
   diagnosis and recovery.

Use one row per attempt. Keep identifiers anonymous and omit source,
payloads, credentials and endpoints from notes.

```text
participant,revision,implementation,order,platform,versions,cache,setup_s,build_s,diagnosis_s,recovery_s,manual_steps,glue_lines,failures,checks,notes
```

No independent participant results have been collected here. Test
duration cannot substitute for human setup or recovery time.

## Postprocess HTTP replies in native V8

Choose `compute` in the Queue HTTP measurements workflow or run on Linux
with GNU time, the repository toolchain and the [engine prerequisites](../../engine/README.md).

```sh
ulimit -Sn 32768
cargo build --release --locked --manifest-path bench/broker/Cargo.toml --target-dir engine/target --example compute
sh bench/queue/sweep.sh compute > results.csv
```

Use only the compiled-in [reviewed actor](examples/compute.ts) and the
synthetic [outage trace](../queue/README.md). No uploads, credentials or
V8 tool grants. The Rust host calls the loopback HTTP service, verifies
the 256-byte response and passes its decoded integer to TypeScript.
Each value undergoes 64 modular arithmetic steps. Rust checks the entire
output vector in order before acknowledging any item. The original
two-second deadline includes HTTP, queueing, execution and verification.
HTTP 503 responses never count as successes or enter V8.

Each process uses four Tokio threads for the fixed short AdaptivePool
configuration (6,144 and 2,048 slots, 256 healthy waiters, no peer
backlog). A separate synchronous owner prepares the TypeScript source
once outside the timed path. Each turn creates a fresh V8 isolate.
Run each mode three times in rotated order.

- `http` skips the actor after HTTP verification.
- `single` runs one actor turn per accepted computation.
- `batch` gathers up to 256 items, waiting until 16 ms after the first
  enqueue at most. Split by tenant before execution, process the first
  tenant first, and use the earliest live deadline per group. One late
  turn can fail the whole group. Only independent, batch-compatible
  operations are represented.
- `wait` uses the same batches. When full, asynchronously reserve a
  channel slot within the original deadline. Release the permit at
  dequeue. The existing HTTP slot bounds the waiting caller count.

All compute modes share one bounded 256-entry handoff queue across
tenants. In `single` and `batch` a full queue fails immediately. Pending replies are discarded
on cancellation. The host holds the pool slot through postprocessing.
An unexpected engine error or incorrect output invalidates the run.
The shared owner and process provide no hostile-code isolation.

Check every aligned healthy second against 10,000 timely verified
**items**, separately from V8 turns. Each measured run has 10 seconds
of peer faults and 8 seconds of recovery following 4 seconds of warmup.
See the outage CSV definitions. Errors include failed handoffs. The
additional stderr record `compute,mode,turns,verified,largest_group,late_turns,full`
includes warmup and drain. Full counts waits in `wait` mode and immediate
queue failures otherwise. Verified counts can include items whose
caller has already left. Peak process RSS includes the entire fixture.

## One calculation per warm V8 turn

Choose `warm` in the same manual workflow or use Linux with GNU time.

```sh
ulimit -Sn 32768
cargo build --release --locked --manifest-path bench/broker/Cargo.toml --target-dir engine/target --example compute --example warm
sh bench/queue/sweep.sh warm > warm.csv
```

Keep the same outage trace, 64 arithmetic steps, Rust verification,
arrival deadlines and 10,000 healthy completions in every measured second
as above. Three trials per mode rotate order. The previous `single`
and `wait` modes provide fresh-isolate and batched references.
Compare `cold` and `warm` directly to control for the new owner layout.

Both new modes compile the fixed reviewed TypeScript once and initialize
two dedicated serial owners before starting the generator. Each tenant
has one isolate, a private 128-entry channel and its own watchdog. A full
channel fails immediately. One validated HTTP value enters each JS call
in a singleton array. Each response has its own one-shot channel.
Queued stale work is skipped. Active cancellation can leave pure work
running until completion or deadline. Do not retry. Close both channels
and join the owners after the HTTP tasks drain.

- `cold` replaces the isolate after every turn on the same thread.
- `warm` rotates after 8,192 turns or a post-turn used heap sample of
  at least 16 MiB. Both modes request a 32 MiB V8 heap. Process RSS
  includes HTTP, instrumentation and runtime overhead. The post-turn
  measurement cannot catch temporary peaks or establish leak freedom.
- A watchdog can terminate a running call. Timeout, a failed invocation,
  a missed reply or a promise count imbalance retires the isolate. A
  wrong result aborts the experiment. The next live job starts fresh.
  The stderr line is
  `isolate,mode,tenant,generations,verified,retired,skipped,max_used_heap_bytes,heap_rotations,full`.
  These counters include warmup and drain. Full handoffs count as errors
  in the arrival CSV unless the original deadline has elapsed.

This fixture uses deno_core directly with the same locked V8 build.
There are no user scripts, actor-selected URLs, credentials or lookup
grants. Same-tenant globals persist until rotation. The promise hook
and event-loop drain check the specific reviewed computation. They
cannot prove that arbitrary code has released all resources. No hostile
tenant isolation, hard process memory limit or independent security
review is implied. Keep the [fresh engine](../../engine/README.md) as
the default. Production reuse remains subject to
[issue #29](https://github.com/chrysaor/yuzuriha/issues/29).

## One-hour multi-tenant soak

Choose `soak` in the manual Queue HTTP measurements workflow. On Linux
with procfs and GNU time, reproduce the longest case from the root.

```sh
ulimit -Sn 32768
cargo build --release --locked --manifest-path bench/broker/Cargo.toml --target-dir engine/target --example warm
/usr/bin/time -f 'peak,16,%M' engine/target/release/examples/warm soak 16 3600
```

Run 2, 4 and 8 tenants for 60 measured seconds each before 16 tenants
for 3,600 uninterrupted measured seconds in a fresh process. Each case
warms up for four seconds. Compare the first measured minute at each
size. The short cases are diagnostics, with no repeatability claim.
Hold the arrival rate at 15,000/s. Tenant zero gets 11,000/s with 500 ms
service, 6,144 slots and 256 waiters. Split the other 4,000/s and 2,048
slots evenly among peers with no waiting tickets. Give each tenant its
own warm owner and a 128-entry channel. Use the original two-second
deadline through HTTP and one verified V8 calculation per successful
item. Keep at most 8,448 live caller tasks.

Each minute, peers spend ten seconds on the outage mix (60% 1.2 s,
20% 3 s, 20% immediate 503) and fifty seconds at 200 ms. Use peer-local
ordinals for the mix. Check all 3,600 healthy completion bins against
10,000/s. Reconcile all scheduled arrivals through drain. No retries.
Telemetry uses fixed-size latency histograms and a bounded set of bins.

- `bins` gives tenant count, zero-based minute and 60 healthy timely
  completion counts. Include carry-in. Exclude completions after the window.
- `tenant` gives tenant count, index, offers, successes, rejections,
  expirations, 503s, other errors and the successful p99 upper edge in
  milliseconds (zero for no successes). Outcomes include drain.
- `sample` gives tenant count, elapsed scheduled seconds, RSS and peak RSS
  in KiB, thread and file descriptor counts, total generations started,
  sum of latest initial and latest post-turn used heaps in bytes, and
  maximum dispatch-loop lag in microseconds since the previous sample.
  The heap counters are asynchronous observations. The descriptor scan
  includes its own directory. Sample every ten seconds through the hour.
- `isolate` includes warmup and drain as above. `peak` reports tenant
  count and peak process KiB from GNU time.

Compare the medians at the same phase (seconds 50, 110 and so on)
in minutes 11–20 and 51–60. Inspect the post-warmup RSS slope together
with initial heap, post-turn heap, thread and descriptor trends. A rise
warrants investigation. A stable sample cannot rule out small leaks,
native allocation retention or later failures. RSS includes both ends
of HTTP, V8, allocator caches and the load driver. The same reviewed-only
limitations apply.

### Waiting for a warm mailbox

Choose `soak-wait` in the workflow or replace `soak` with `soak-wait`
in the command above. The original `soak` mode still rejects on a full
mailbox. Both modes retain 128 entries per tenant. Waiting callers keep
their HTTP slot and share the original two-second deadline across HTTP,
channel admission, execution and reply. Cancellation drops the pending
reservation. After enqueue the owner skips stale jobs and may finish
already started pure work. No retry or detached sender is created.

In `soak-wait`, the final isolate counter counts encounters with a full
mailbox, including callers that subsequently succeed. Use the tenant
outcome rows to count losses. For the 16-tenant hour require at least
10,000 timely healthy completions in **each** aligned second and at least
99.999% of the 39,600,000 scheduled healthy arrivals delivered before
deadline (at most 396 losses across all categories). Evaluate the peers
and memory separately. A passing run establishes only the observed sample.

## Verified HTTPS and fixed resource limits

Choose `profile` in Queue HTTP measurements on Linux or run from the root
with Docker, cgroup v2, OpenSSL and GNU binutils.

```sh
cargo build --release --locked --manifest-path bench/broker/Cargo.toml --target-dir engine/target --example warm
sh bench/broker/profile.sh
```

Run five cases in forward and reverse order in fresh local containers
with four CPUs, no swap and no external network. Each process uses the
16-tenant soak-wait trace for four warmup and sixty measured seconds.
The healthy tenant receives 660,000 offers. Check at least 10,000 timely
completions in every aligned second and at most six healthy losses per
case for 99.999% observed delivery. Report all misses and process failures.

| Transport | Arithmetic steps per item | Memory limit MiB |
| --- | ---: | ---: |
| HTTP | 64 | 2048 |
| HTTPS | 64 | 2048 |
| HTTPS | 2048 | 2048 |
| HTTPS | 2048 | 1280 |
| HTTPS | 8192 | 2048 |

Both transports use Hyper HTTP/1.1 connection pooling without retries.
TLS 1.3 uses Rustls with AWS-LC and a private per-sweep test CA. The IP
must match the leaf certificate. Only the loopback leaf key enters the
disposable image. One successful probe precedes warmup. New connections
and reused connections share the trace. This measures neither WAN delay
nor a handshake on every request. The unpublished broker uses additional
test dependencies only. Rust repeats the TypeScript calculation to verify
the result, so increasing the loop count adds CPU cost to both paths.

Each `case` line gives transport, steps and MiB. The existing soak records
follow. The profile writes all records to stdout. Its `rejections` row splits
healthy tenant admission rejections by scheduled arrival in the first five
measured seconds and the remaining seconds, excluding warmup.
The process validates CPU quota, memory and swap limits at start
and end. Each `cgroup` row gives stage, limit MiB, CPU and throttled
microseconds, current and peak bytes, memory max events and OOM kills.
Counters cover initialization, warmup, measurement and drain, including
the client, server, generator, verifier and V8. A failed container is
recorded and fails the sweep after the remaining cases run.

### HTTPS connection prewarming

Choose `profile-prime` in Queue HTTP measurements or run
`sh bench/broker/profile.sh profile-prime` after the release build above.
For each of 64 and 2048 steps, run baseline, primed, primed, baseline at
2048 MiB with the same four-second warmup, fault trace and delivery checks.

After the verified probe, the primed fixture issues 8192 HTTP/1.1 requests
in groups of 128 spaced by 50 ms. A server barrier holds all responses
until every request arrives on its own connection. All responses must
complete within a shared 30 s setup deadline. Setup consumes the same
cgroup budget and precedes the timed trace. This requires a cooperative
loopback server and thousands of sockets. It is a benchmark experiment.
The library does not open connections.

- `prime` reports request count and setup milliseconds.
- `connections` gives cumulative successful server connections (after TLS
  handshake for HTTPS) after setup, at scheduled arrival offsets 0 and 5 s
  of measurement, and after drain. These are samples taken by the driver
  and can lag wall time. Closed connections remain in the count.
- `denied` gives tenant, driver job cap hits during the first five seconds
  and remainder, then scheduler QueueFull counts for the same windows.
  The driver checks its cap first. A cap hit skips scheduler admission.
  Each rejection counts once and excludes warmup.

### Queue residence and completion collection

Run `profile-drain` in Queue HTTP measurements or use
`sh bench/broker/profile.sh profile-drain` with the release build above.
For each of 64 and 2048 steps, compare baseline, drain, drain, baseline
on verified HTTPS without prewarming. Use the same four CPUs, 2048 MiB,
8192 slots, 256 queue entries, 8448 outstanding jobs and #42 trace.

Use `profile-pressure` for the same four-run comparison at 8192 steps.
The heavier calculation increases both TypeScript and Rust verification
cost while keeping the same CPU quota, memory limit and arrival schedule.

Both drivers collect ready results before admission. The drain variant
also collects completions while waiting for the next scheduled arrival.
It stops at the scheduled time. Collection can affect driver pacing.
The scheduler releases the ticket when the call finishes or is dropped,
before the driver collects the result. A completed job still counts
toward the driver cap until collected.

For measured tenant 0 arrivals, `delay` gives the metric, sample count,
nearest-rank p50, p95 and p99 in microseconds, then overflow count.
Buckets round up to 100 microseconds. A value of 2000100 indicates
more than two seconds. Ignore percentiles when the sample count is zero.

- `queue` covers timely successes that waited for a slot, from scheduler
  enqueue to reservation. Direct grants and unstarted requests are excluded.
- `collect` covers all spawned jobs from return of the call to collection
  by the driver, including drain and errors. Rejections produce no sample.

The two bounded histograms use at most 160016 bytes of counter storage.
Both variants pay the same instrumentation cost. Report memory peaks,
peer results and each healthy second along with percentiles.

### V8 turn and Rust verifier costs

Choose `profile-verifier` in Queue HTTP measurements or run
`sh bench/broker/profile.sh profile-verifier` after the release build.
Use the 8192-step pressure trace above with the baseline collection
policy, no connection prewarming and the same 4 CPUs and 2048 MiB.
Run iterative, affine, affine, iterative in fresh containers.

Both modes run every TypeScript step and check every returned value.
For this fixture alone, the value after each step has the form
`(a * input + b) % 1000003`. Starting with `(1, 0)`, each iteration
updates the coefficients to `(31 * a, 31 * b + i)` modulo 1000003.
The affine Rust verifier computes the pair once per process. Its final
multiply and add fit in u64 for any u32 input. The iterative control
retains the original u32 calculation for the bounded trace IDs.
A mismatch fails the run. This optimization applies only to the test
oracle and makes no assumption about general user code.

Each `cost` row gives tenant, checked outputs, total V8 turn nanoseconds
and total Rust result check nanoseconds. Divide each total by checked
outputs for the mean. Both totals cover the same returned values across
warmup, measurement and drain, including late replies. Failed turns
without output are excluded and still follow the retirement policy.
Turn time includes the watchdog, JSON bridge, event loop and scheduling.
These are elapsed times with clock overhead and can overlap across
tenants. Use the cgroup CPU delta for whole-process CPU consumption.

### TLS connection reuse through peer timeouts

Choose `profile-reuse` in Queue HTTP measurements or run
`sh bench/broker/profile.sh profile-reuse` after the release build.
Compare pooled HTTP/1.1, HTTP/2, HTTP/2, pooled HTTP/1.1 on the
8192-step trace with the affine checker, baseline collection and no
prewarming. Both use the same verified TLS 1.3 endpoint and no retries.
The HTTP/2 variant requires h2 via ALPN and advertises up to 8192
concurrent streams. Only the unpublished bench enables HTTP/2 features.
The shared loopback endpoint uses a single trust context. Real upstream
stream limits, credentials and tenant isolation requirements may differ.

The first ten measured seconds include three-second peer responses
with a two-second client deadline. A `tls` row gives scheduled second,
successful server TLS handshakes, summed elapsed nanoseconds for those
handshakes, failed handshakes, first requests on connections, subsequent
requests, three-second handlers started and those dropped before reply.
Counters are cumulative and include the probe and warmup. Subtract the
row at zero to exclude setup. Samples at 0, 2, 5, 10, 12 and 15 seconds
follow the arrival driver. The last sample follows client drain.
Counters can advance between reads. Handshake intervals overlap and
include scheduling delay. Use cgroup deltas for CPU consumption.

A dropped handler can also reflect a disconnected client. Subsequent
requests include concurrent streams. An opened connection may receive
no requests. Compare these counts with peer and healthy results before
attributing connection changes to timeouts.

### Tenant pools with HTTP/2 stream limits

Choose `profile-streams` in Queue HTTP measurements or run
`sh bench/broker/profile.sh profile-streams` after the release build.
Run the shared 8192-stream reference, isolated 100, 250 and 500 stream
cases, then reverse the order. Each fresh container uses the same
16 tenants, 8192 TypeScript steps, affine check, baseline collection,
four CPUs and 2048 MiB as the TLS reuse experiment.

The isolated cases set the server SETTINGS limit and configure the
client with the same known limit per connection. Each tenant has its
own TLS session cache, synthetic bearer value and independent HTTP/2
clients. The server checks the credential against the scheduled request
ID and binds each connection to its first valid identity. Any mismatch
fails the sweep. The shared reference has no credential check. This
comparison includes both isolation overhead and the stream limit.

Each request reserves a stream on the first client with room. Clients
are initialized on demand and retained through drain. The client budget
is the tenant concurrency cap divided by the stream limit, rounded up.
Tenant 0 has 6144 slots and at most 62, 25 or 13 clients respectively.
The other 15 tenants share 2048 slots. A reservation covers body collection
and releases on drop, including cancellation. The scheduler still bounds
total admission. No retry or additional waiting queue is introduced.

Each `pool` row lists tenant, stream limit, client budget, initialized
clients and highest simultaneous reservations on one client. The run
checks the limit and zero outstanding reservations after drain. Compare
with the TLS counters for actual connections, including replacements.
This loopback fixture uses synthetic identities and stable SETTINGS.
It does not test real credentials, rotation, changing peer limits,
idle eviction or wide-area network behavior.

### Idle eviction, live SETTINGS and forced disconnects

Run `profile-recovery` in Queue HTTP measurements or
`sh bench/broker/profile.sh profile-recovery` after the release build.
Compare delayed control, disconnect, disconnect, delayed control. Use
the isolated 100-stream setup above with a deterministic 10–30 ms
additional delay per request before the fixture responds. This simulates
response latency only. It does not model TCP congestion or packet loss.

Once per scheduled second, evict clients with zero reservations for at
least two seconds. The last release starts the idle interval. Client
destruction occurs outside the usage lock. The `pool` client count now
reports clients retained after drain. Each `evict` row gives scheduled
second and clients removed. At the first request for tenant 1 scheduled
at or after second 20, the disconnect case drops that server connection
with its active streams. Count errors and do not retry. The `recovery`
row gives disconnect mode, total clients evicted, completed server
connection tasks at drain and timely tenant 1 successes for arrivals
from second 21 onward. A disconnect must surface an error and subsequent
traffic must succeed. The original two-second deadlines still apply.

The separate `verified_transport_live_settings_and_disconnect` test
uses Node.js 24 and the temporary TLS certificates from
`sh bench/broker/profile.sh test /absolute/path/to/warm-test-binary`.
The peer lowers the stream limit from two to one and raises it back
to two on the same connection. It checks ordering around SETTINGS
acknowledgements, holds a stream open through the increase, closes
the session during a request and rejects duplicate IDs. A later request
must use a fresh connection. Hyper enforces the negotiated limit within
each client. The pool budget remains fixed and the performance trace
uses constant SETTINGS. The Node peer runs only in this test.
