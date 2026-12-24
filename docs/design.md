# Yuzuriha design

The host constructs one AdaptivePool per process. All clones share occupancy. The
original Pool and Lane remain available as independent fixed-limit alternatives.
The sample integration is in examples/shift.rs. Use trusted, fixed indices for
tenants and upstreams. Route selection, authentication and execution are owned by
the host. The Rust tests replay 2,021 transitions from the original scheduling model.

## Policy and mechanics

An idle entitlement can be lent in full. The scheduler responds to current work
without a daily calendar or a traffic prediction model. Every grant must fit the
process limit, tenant maximum, upstream maximum and tenant/upstream maximum.
The sum of base values cannot exceed the process limit. Incompatible route caps
can still keep a tenant below its base. No new call preempts an existing call.

A tenant can use a fixed maximum or opt into a dynamic maximum. For
dynamic tenants, track the oldest outstanding grant using an ordered
map of reservation times with counts for equal times. Check its age at
admission and promotion. Once it reaches the configured threshold, use
the positive base as the ceiling for new grants. The configured maximum
still holds. No timer is required. Time alone can only tighten the limit,
and releasing a grant triggers dispatch after removing its timestamp.
A single slow route can restrict borrowing on all routes of that tenant.

Dynamic tracking takes O(log n) time for insertion and removal and O(n)
storage for n distinct active grant times. Fixed tenants skip this map.
Tickets and the promoted-ticket table retain reservation timestamps
so cancellation before the next poll can remove the correct grant.

On release, pick the earliest feasible job from each waiting tenant. Prefer the
tenants below base, minimizing (active + 1) / base in that group. Otherwise
minimize (active - base + 1) / weight. Rotate ties. The Rust implementation
compares ratios with u128 cross products. Weights control concurrent occupancy.
A tenant with slow dependencies may complete fewer requests per second. Base
zero gives a best-effort class that may starve if the other bases exhaust capacity.

A direct grant allocates no wake channel. A queued call gets a bounded ticket
and a one-shot notification. A grant increments all four counts under the same
short synchronous lock before waking the waiter. A promoted ticket is tracked
until it is dropped. Cancellation after promotion therefore releases counts even
if the receiver never observes its notification. No lock spans a network await
or a user operation. Waiting and execution consume one absolute time budget.
The host must drive futures or drop them. For cancellation of spawned work,
abort and join the task. Detached tasks can otherwise retain their reservations.

## Upstream latency control

Upstream limits span all tenants. Existing constructors keep fixed
limits. The opt-in controller stores a counter and an epoch per dynamic
upstream. Admission and promotion stamp the grant with the current epoch.
Only the operation's own execution time contributes to the sample, from
invocation to observation of the result. A deadline before invocation,
cancellation, panic or operation error supplies no sample.

On release, evaluate feedback before reducing occupancy or promoting
waiters. A success within the target earns credit if upstream occupancy
equals its limit and the pool has spare capacity. Otherwise a timely
success resets credit. At one credit per current slot, reset credit and
grow by one up to the maximum. A slower success or a dispatched timeout
with at least the target budget remaining halves the limit, rounding
down and respecting the minimum. Reset credit and advance the epoch even
at the floor. Feedback from older grants is ignored, so a burst of late
completions cannot repeatedly halve the limit. Running calls retain their
reservations. The same dispatch loop fills newly available capacity.

This is a local concurrency policy. It does not inspect process memory,
remote quotas or other replicas. If service time stays above target even
at low load, the limit can stay at its floor and rejections can increase.
Queue bounds and tenant protections still apply. Use independent upstream
indices for dependencies with different latency profiles.

## Ownership and deadlines

| State | Capacity held until completion or drop |
| --- | --- |
| Synchronous rejection | None. A failed global acquisition returns the lane permit. |
| Fixed grant | Both permits, even before the first poll. |
| Adaptive waiter | One queue entry. Expiry prevents promotion but does not remove the entry by itself. |
| Adaptive direct or promoted grant | All four occupancy counts, even before the receiver observes promotion. |

The caller must poll or drop every admitted future. An unpolled expired waiter can
still cause `QueueFull`. There is no background timer that reclaims its entry.
The scheduler skips it when choosing eligible work. Dropping a grant can
immediately promote another waiter.

At the deadline, a new submission is rejected. An admitted operation that has
not started is skipped. A result observed at or after the deadline becomes
`Failure::Deadline`, even for a ready result. Earlier operation errors become
`Failure::Upstream`. Cancellation is cooperative and cannot undo a remote write.
See the paused-clock tests for [fixed lanes](../tests/gate.rs) and
[adaptive tickets](../tests/adaptive.rs).

## Open performance questions

The reference implementation scans tenant queues on contended releases and
serializes allocation under one mutex. Its worst-case scan per grant is linear
in tenants plus queued tickets. Limit queue depth and memory for request bodies.
Measure cancellation cost, lock wait, fairness and handoff delay with skewed
tenant loads before replacing scans with an indexed set of eligible routes.
No cross-process allocator, hard start-time guarantee, automatic detection of
unhealthy APIs, RPS limiter or V8 isolation boundary is implemented here.

The next benchmark should compare the fixed Pool, AdaptivePool and the V8 bridge
under identical CPU and memory limits. Switch the hot tenant, keep the first
tenant busy, and inject a stalled shared route. Record per-tenant completions,
queue p99, rejections, expired waits and time to regain base. Fixed-pool
results do not establish performance of this new scheduler.

See [observing saturation](observability.md) for host-side gauges and outcome accounting.

## Sizing a single process

Suppose two tenants share 64 calls. Give each a base of 24, a maximum of
64 and equal weights. The remaining 16 slots are surplus. If both can use
every route and stay backlogged they can converge to 32 each. An upstream
cap of 12 with a per-tenant cap of 8 still allows at most eight for one
tenant on that route, even if it has no other work. Base zero can starve.
A returning tenant waits for releases. A slow tenant can complete fewer
requests despite equal occupancy.

With 32 queued calls per tenant and at most 16 KiB of captured input per
call, queued payloads alone can occupy 1 MiB. Account separately for task
state, active bodies, result buffers and transport memory. With a 500 ms
deadline and 180 ms spent waiting, at most 320 ms remain for dispatch and
body consumption. Do not restart the budget after promotion.

---

## Historical proposal for a TypeScript actor host

The following notes describe the original host design. The Rust library
does not provide a JavaScript runtime or bridge. The original experiments
are separate from the [current measurements](../bench/README.md).

### Original release boundary

Ship a small Tokio admission library with a host-owned registry of dependencies.
Use one shared pool per process, one long-lived lane per dependency or configured
operation group and optional per-tenant reservations. A session is a logical actor.
A V8 isolate executes synchronous JS turns. An in-flight call is a separate object.
Count and size all three independently.

This prototype implements the pool, lanes, immediate rejection and absolute deadlines.
The Rust baseline has no V8 dependency. The original Node lab explored the mechanism on a
different engine host. It has four independent V8 event loops and four local quotas.
It does not test a Rust-to-V8 bridge. Neither runner is a benchmark of customer code.

## Proposed bridge contract

1. The host configures a fixed mapping from a tool ID to a validated endpoint,
   authentication, method, policy, output schema and lane. Scripts never choose
   arbitrary destinations or hold credentials.
2. Start a monotonic deadline on ingress. Each downstream call inherits the earlier
   of the request deadline and the service budget. Include every wait up to applying
   the result. Limit JS input and output sizes and the number of live promises.
3. An actor turn registers a promise with a local key containing tenant ID,
   worker generation, actor generation, turn ID and operation ID. Reserve completion capacity and
   admission synchronously before spawning work. Roll back both on failure.
   A saturated lane fails immediately with an explicit overload outcome.
4. Submit an owned, bounded call to a Tokio I/O task. Pass only Rust data across
   threads. The JS caller receives a Promise. Keep the owner event loop polling both
   JS and other actors while that promise is pending. Never await one entire script
   before servicing the next actor on the worker.
5. Reuse an async HTTP client. Keep admission through bounded body consumption.
   Use distinct connect, idle-progress and absolute deadlines. Do not reset the
   absolute deadline at a redirect or retry. Disable automatic redirects and hidden
   retries in the baseline. Use a separate token bucket if a partner has an RPS quota.
6. Deliver an owned result back to the original worker through the reserved slot.
   Release the network permit after I/O, retain a separate byte budget until the
   consumer releases the result. Drain bounded batches so one busy actor cannot
   monopolize the loop. Never run user JS on an I/O completion thread.
7. Exactly one terminal outcome wins in the owner's registry. Resolve or reject the
   live promise on that worker. Drop late completions, count them, and release their
   bytes. Never pass V8 local handles between threads.
8. A control message can cancel a superseded read even when the actor is waiting.
   Abort and join any owned I/O task or drop its future. Dropping a Tokio JoinHandle
   alone detaches work. Local cancellation cannot roll back an accepted remote write.
   Preserve a stable idempotency key and reconcile an ambiguous write before retry.
9. An isolate-level watchdog is a separate control for synchronous JS loops.
   A shared isolate can affect many actors on termination. Recreate it, invalidate
   its generation and fail outstanding turns explicitly. Keep untrusted workloads
   out of the shared prototype. They require a separate OS sandbox and resource model.

Suggested first interface: a trusted TypeScript function uses
`await tools.lookup(input)`. Each script is transpiled once. Start with a single
outstanding turn per actor, plus control messages. For more concurrency, add actors
or allow independent read fan-out under a fixed budget. Do not let later replies
commit state out of order.

## Why count pending work

At 10,000 completed calls/s, mean time in the system of 10, 50, 100, 500 and 2,000 ms
implies mean concurrency of 100, 500, 1,000, 5,000 and 20,000. The last case is
also the pending count if every call lasts until a two-second timeout. A timeout
completion contributes no successful response. A limit equal to the mean has no
burst margin. Provision from actual distributions and the partner's own limits.

Four fully utilized CPU cores provide 400 microseconds of aggregate CPU time per
call at 10k/s. At 70% utilization use 280 microseconds as the initial budget across
dispatch, parsing, JS, TLS, allocation and observability. An average 5 ms of actual
JS CPU for every call requires 50 full cores before other costs. Measure actual CPU
time separately from network latency. At 5,000 in-flight requests, buffered payloads
of 16 KiB each occupy about 78 MiB. At 1 MiB each they occupy about 4.9 GiB before
sockets, JS heaps, GC, copies and TLS. Apply byte limits to queued completions too.

## What would distinguish the library

Offer a single contract for admission, deadlines, cancellation and late replies
across Rust and JS. Add per-dependency adaptive concurrency only after the static
baseline. Sample rejected demand, unfinished request ages and timeouts in addition
to completed latencies. Under a total stall there may be no successful samples.
Use a minimum sample count, bounded adjustment intervals, backoff and a small
half-open probe budget. Preserve explicit minimum capacity for critical services.
A cap on one bad origin alone cannot guarantee fairness among many failing origins.

## Proposed validation gates

- First run the Rust tests, then measure bare reqwest, Tower with equivalent limits,
  this gate, and this gate with real deno_core actor turns. Keep HTTP version,
  retries, TLS, payload sizes, concurrency and CPU/memory settings identical.
- On a 4-vCPU, 8-GB limited client, use a separate controlled mock host and
  open-loop arrivals. Run 10 minutes after warmup at least three times. Compare
  10k/s offered and 11k/s healthy plus 1k/s stalled. Report actual receives,
  successful completions, cancellations, timeouts and rejects separately.
- Suggested targets for the 50 ms fixture are healthy success at least 99.9%,
  healthy p99 below 100 ms and at least 10k healthy completions in each measured
  second of the higher-load run. These are proposed thresholds, not measured SLOs.
- Compare stalled headers, stalled bodies, refused connections, DNS and TLS failure,
  429/503, cancellation storms, a slow result consumer and recovery. Account for
  FD counts, RSS, socket memory, GC, dispatch lag, queue age and late completions.
- Ramp back after recovery. Test no admission leaks after cancellation, no stale
  state commits, no unbounded mailboxes and no retry amplification. Sweep response
  sizes and CPU cost per turn. Do not publish a performance claim until checks pass.
- Run only against owned local fixtures or explicitly authorized isolated test targets.

## References

- [Tokio, async in depth](https://tokio.rs/tokio/tutorial/async)
- [Tokio deadline semantics](https://docs.rs/tokio/latest/tokio/time/fn.timeout_at.html)
- [Reqwest client and connection reuse](https://docs.rs/reqwest/latest/reqwest/struct.Client.html)
- [Tower service layers](https://docs.rs/tower/latest/tower/struct.ServiceBuilder.html)
- [Deno Core architecture](https://github.com/denoland/deno_core/blob/main/ARCHITECTURE.md)
- [Envoy circuit breaking](https://www.envoyproxy.io/docs/envoy/latest/intro/arch_overview/upstream/circuit_breaking)
- [Envoy adaptive concurrency](https://www.envoyproxy.io/docs/envoy/latest/configuration/http/http_filters/adaptive_concurrency_filter)
- [AWS on retries and backoff](https://aws.amazon.com/builders-library/timeouts-retries-and-backoff-with-jitter/)

## Public API before 0.1

For configuration loaded at startup, use `Pool::try_new` and `Pool::try_lane`.
Both return `InvalidLimit` for zero or a value above Tokio's semaphore maximum.
The existing `new` and `lane` signatures remain available for known-valid
constants and panic on invalid limits. Adaptive configuration stays fallible.

Keep tenant and snapshot literals and exhaustive error matches available.
Adding a required field or enum variant therefore needs a breaking release.
Match variants for control flow. Display text can change. The outer
`Failure` message omits upstream details. Its error source may contain
sensitive data, so redact before logging the chain.

An operation may borrow local data when awaited in scope. An owned, Send,
static job may move to a Tokio task after the original pool or lane is dropped.
Poll both kinds with Tokio time enabled. The [consumer tests](../tests/api.rs)
check these lifetimes, rejection precedence and the upstream error source.

See the [worker roadmap and comparison](workers.md) for reviewed TypeScript execution, integration costs and security gates.
