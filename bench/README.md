# Scheduler measurements

Run from the repository root. Record `git rev-parse HEAD`, `rustc -Vv`,
`uname -smr`, the CPU model, logical core count, available memory, power
mode and container limits alongside the JSON Lines files. Keep the benchmark
lockfile with the results. Use an idle machine and a fixed power profile.

```sh
cargo build --locked --release --manifest-path bench/Cargo.toml --bin scheduler
WORKERS=1 bench/target/release/scheduler > single.jsonl
WORKERS=4 bench/target/release/scheduler > shared.jsonl
cargo build --locked --release --manifest-path bench/Cargo.toml --bin scheduler --features stats_alloc
WORKERS=1 bench/target/release/scheduler > allocation.jsonl
```

For peak resident memory, prefix the built binary with `/usr/bin/time -l`
on macOS (maximum resident set size in bytes) or `/usr/bin/time -v` on
Linux (KiB). Capture stderr separately. Report the process high-water mark
for the entire sweep, including harness buffers. Per-case peaks and independent
lock-wait versus scan times are unavailable.

## Reading the output

Each configuration has three samples. Warmup is 10% of the measured count.
Smoke mode uses smaller counts and one sample. No timing threshold runs in CI.

- Direct cases use synchronized OS threads, 10,000 iterations each and
  no executor. They reserve and drop without polling. A single owned Tokio
  permit measures a lower bound. Fixed lanes acquire two. Rejection cases
  hold all slots before timing. Periodic observation takes a snapshot every
  64 calls per worker. The snapshot case measures an idle pool.
- Direct throughput divides total operations by elapsed wall time across
  workers, excluding thread creation and collection. Quantiles include
  clock overhead and contention. Short operations can approach timer resolution.
- Queue cases use one thread and 500 independent measurements. Route zero
  is saturated. The first `blocked` waiters require it. Releasing route one
  selects the first feasible waiter. Cancellation drops a selected future
  while both slots remain occupied. Setup and teardown are outside the timer.
  Queue throughput is the reciprocal of mean timed cost, not sustained I/O.
- The optional allocator counts process-wide allocation calls per timed
  operation, excluding reallocations. Its atomics distort timings. Compare
  latency only with instrumentation disabled (`allocations_op` is null).
- Every sample checks permit recovery or a fully drained snapshot. These
  measurements say nothing about HTTP throughput or end-to-end service latency.

## Matched HTTP workloads

Run `make loopback` for the short comparison. The full local profile uses six
warmup seconds followed by 15 measured seconds for each mode and schedule.

```sh
cargo build --release --locked --manifest-path bench/Cargo.toml --bin yuzuriha-loopback
bench/target/release/yuzuriha-loopback --full
```

To isolate the fixture in its own local process, run the binary with
`--serve` in one terminal. Prefix the client command in another terminal
with the printed `FIXTURE_PORTS` assignment. Stop the server after the run.
Use one client at a time. Both listeners and client destinations stay on
IPv4 loopback. The fixture responds after 50 ms or stalls before headers.
The two processes still compete for the same machine.

Each mode uses four Tokio workers, one reused reqwest 0.13 HTTP/1 client,
no proxy, redirects or retries, a 256-byte response, a 16 KiB body bound and
a two-second budget measured from the scheduled arrival through body read.
The exact dependency versions are in `bench/Cargo.lock`. Full schedules offer
10,000 healthy calls/s or 11,000 healthy plus 1,000 stalled calls/s.
Smoke mode scales rates down by 100 and uses one second without warmup.

Bare reqwest is a transport reference. All modes discard arrivals at the
32,768-task safety ceiling and count these as overflow. The four admission
controls cap shared occupancy at 1,024, healthy at 1,024 and stalled at 64.
Tokio tries two owned permits. Tower 0.5 wraps nested concurrency limits
in LoadShed and drops the per-call service to roll back partial readiness.
Fixed lanes reject synchronously. Adaptive uses one tenant with zero queue.
No control buffers requests. Each accepted job is boxed once by the driver.

Offers and terminal outcomes follow scheduled arrivals in the measured
window and include drain time. Generator delay is measured before admission.
Successful latency starts at the scheduled instant. Completion buckets use
finish time, so they may include warmup requests and exclude late finishes.
Fixture receives use counter deltas across the whole run, including warmup.
The fixed order and shared hardware make this a local comparison only.

## Tenant handoff and recovery

Run `cargo run --release --locked --manifest-path bench/Cargo.toml --bin handoff`.
Use the same process RSS measurement as above on the built handoff binary.
The short test uses 48 ticks per phase. The longer run uses 400. Trace v1 is
deterministic with no random seed. Each tick advances virtual Tokio time by
1 ms. This controlled service model uses two milliseconds to simulate headers
and six for the body. It measures policy behavior separately from real sockets.

Both policies use eight slots, two equal tenants and route caps of four and
eight. The queue bound is zero or eight per tenant. A submits twice per tick,
then B returns and both submit once per tick, B first. Route zero stalls first
at headers and then at the body while route one stays healthy. A cancellation
burst clears outstanding calls before normal service resumes. Recovery reduces
demand to one arrival per tenant every four ticks. Deadlines are 32 ticks.

Outcomes follow the arrival phase. Occupancy peaks are sampled after offers
and completions. Latency is scheduled arrival to healthy success. Dispatch
includes any delay until the first operation poll. Missing samples print None.
The switch reports time to B's base, completions from a full pool, and the
subset with B already waiting on the feasible route. That subset is inapplicable
without a queue. Timing and drain values are virtual. The test requires a
successful return, exact accounting and complete recovery of reservations.

See the [first local baseline and qualification criteria](results/e50f325/README.md).

See [reviewed worker measurements](workers/README.md) for the separate TypeScript lifecycle comparison.

See the [scheduler comparison and decision](results/113f573/README.md)
for matched queue scans, cancellation, allocations and handoff.

## Mixed-latency tenant API

Run `make tenant-api` on Linux or macOS. The [driver](src/bin/tenant_api.rs)
binds an ephemeral IPv4 loopback port. It cannot target an external URL.
To keep CSV output separate from the build log, redirect stdout to a file.

```sh
make tenant-api > mixed.csv
API_RATE=4000 API_CPU_US=1000 API_ROUNDS=3 make tenant-api > busy.csv
API_MIX=70,20,10 API_B_MIX=100,0,0 make tenant-api > fast-peer.csv
API_A_SLOTS=96 API_ROUNDS=3 make tenant-api > split-96-32.csv
```

Treat each authenticated customer as one tenant. Assign the ID on the
host before admission. Give separate dependencies their own upstream
limits. A latency class is a property of a call, never a new tenant.
The experiment uses one API and compares three policies at equal total
concurrency. All have zero waiting positions and a 500 ms deadline from
scheduled arrival through the body read and final CPU slice.

| Mode | Admission rule |
| --- | --- |
| Shared | One adaptive pool. Both tenants can borrow all idle slots. With zero queue, base priority cannot reserve capacity for a future arrival. |
| Dynamic | Same pool. A grant aged at least 100 ms limits new admissions for that tenant to its base until all old grants leave. Active calls continue. |
| Isolated | Two independent adaptive pools, one per tenant with a fixed share of slots. Idle capacity stays with its owner. |

The pools isolate admission only. Both customers still share four Tokio
workers, one HTTP/1 client and the local Axum server. A fresh client per
trial reuses connections with proxies, redirects and retries disabled.
A successful call must return 256 bytes matching its tenant and request ID.
This tests the Rust core without TLS, V8, Internet traffic or vendor quotas.

| Setting | Default | Meaning |
| --- | ---: | --- |
| API_RATE | 3000 | Scheduled calls/s across both customers, 1–20000 |
| API_SLOTS | 128 | Total, 2–1024 |
| API_A_SLOTS | half, rounded down | Base for A or its isolated pool size. The remainder goes to B. Each needs at least one slot. |
| API_A_PERCENT | 80 | Share of calls for A, 1–99. B gets the remainder. |
| API_MIX | 70,20,10 | Percentages of 10, 50 and 200 ms server waits, totaling 100 |
| API_B_MIX | same as A | Optional separate distribution for B |
| API_CPU_US | 250 | Added thread CPU microseconds per successful call, 0–5000 |
| API_SECONDS | 5 | Measured seconds after one second of warmup, 1–60 |
| API_ROUNDS | 1 | Repetitions, 1–20. Three rounds rotate each mode through every position. |

The trace uses a separate deterministic permutation per 100 calls for
each tenant. Partial blocks can differ from the requested distribution.
CPU work runs synchronously in two slices, half before sending and the
remainder after checking the response. The bench-only libc dependency
reads the current thread CPU clock. Loop granularity, HTTP and scheduling
add overhead. The clock excludes time waiting on the API. At the default
mix the configured mean wait is 37 ms. At 3,000 calls/s the mean demand
is about 112 slots including 250 µs of added CPU, before overhead or bursts.
A needs about 89 of those slots at an 80% share, exceeding a 64-slot partition.

Each row describes one tenant (0 is A, 1 is B). Sum the two
`success_rps` values for actual successful completions per second during
the measured window. This includes warmup calls finishing in the window
and excludes late finishes. The other outcome counts follow scheduled
arrivals through drain. Divide `admitted` by seconds for admission rate.
Divide `success` by the sum of the three class counts for success fraction.
`expired` counts deadlines before admission, `timeout` after admission,
and `errors` counts transport or response failures. `p99_us` covers
successful scheduled arrivals through completion. `lag_p99_us` measures
generator delay before admission. Every trial checks accounting and
requires the original empty pool snapshots after drain.

See the [local capacity study and per-tenant CSV](results/tenant-api/README.md)
for balanced and skewed traffic, CPU sensitivity and a 96/32 split.
