# Choose how to deliver a queued result

This unpublished host example uses small integer inputs and mock operations.
The host supplies authentication, HTTP handlers and the worker loop.
Neither mode needs a database by default.

| Caller contract | Host action | When overloaded |
| --- | --- | --- |
| Wait on the original connection | Await `submit(Delivery::Wait(&tx, deadline), input)` and return the completed value | Wait for channel space within the original deadline |
| Accept and poll | Await `submit(Delivery::Accepted(&store, key), input)` and return 202 with the ID and a location such as `/jobs/{id}` | Return an error when the tenant's retained records reach 256 |

Use the [worker example](../../examples/worker_queue.rs) to create the
sender and drain its workers. Drop the wait future on disconnect. Bound
handler concurrency and request bytes before enqueueing. Callers waiting
for space consume memory too. The host can map a quota error to 429, a
temporary capacity failure to 503 and key conflicts to 409.

## Accept and poll

1. Resolve a trusted tenant from authentication. Share one `Store::memory(namespace)`
   for that tenant. Assign a fresh namespace per tenant and store lifetime
   to avoid reusing old IDs. A restart loses jobs, results and keys.
2. Use a stable request key per operation. A repeated key with the same
   input returns the same ID even at capacity. A different input conflicts.
   Never acknowledge a failed enqueue. After a lost response, query or
   resubmit with the original key within the same retention window.
3. Have a bounded worker call `store.run_one(&lane, deadline, operation)`
   with an execution deadline per pull. Admission precedes the FIFO claim.
   On `Busy` or `Ok(None)`, wait for capacity or new work with a bounded
   polling interval. The example keeps pending jobs until claimed.
4. For GET, resolve the store again from authentication and call
   `store.status(id)`. IDs confer no authority. Return 404 for an unknown
   ID. A record is pending, unconfirmed or done with a result.

For restart recovery, enable `sqlite` and use `Store::open(path, tenant)`
during blocking startup with a private, host-owned local file. SQLite
commits before 202. A disconnect cannot cancel a blocking commit. On
restart, unclaimed jobs remain pending. A claim is recorded before calling
the upstream. Unconfirmed can mean running, interrupted before dispatch,
or completed remotely without a recorded result. Reconcile with the
upstream before retrying. This does not guarantee exactly-once execution.

Both stores retain completed and unconfirmed records. At 256 records new
keys stop being accepted. Before production use, define expiry, result
cleanup, deduplication retention and reconciliation. Bound the total
number of tenants, workers and blocking database calls. Limit polling.

## Run from the repository root

```sh
cargo run --locked --example worker_queue
cargo test --locked --manifest-path bench/queue/Cargo.toml
cargo test --locked --manifest-path bench/queue/Cargo.toml --features sqlite
```

The [tests](src/tests.rs) exercise both contracts and kill a worker process
after a durable claim to check recovery.

## Can the Wait queue deliver 10,000 replies per second?

Use the manual Queue HTTP measurements workflow or run on Linux with GNU
time and at least 16,384 available file descriptors per process.

```sh
ulimit -Sn 32768
cargo build --release --locked --manifest-path bench/Cargo.toml --bin queue_http
sh bench/queue/sweep.sh > results.csv
```

Each process schedules 11,000 arrivals/s for one tenant, with four seconds
of warmup and ten measured seconds. A single four-thread Tokio runtime
hosts the generator, Wait workers, HTTP/1.1 client and loopback Axum server.
Each worker has one slot. The channel has as many entries as workers.
Cap live caller tasks at twice the slots and count excess offers as host
rejections. Use one two-second deadline from scheduled arrival. Verify
all 256 response bytes. No proxy, redirects, TLS or retries.

The server sleeps for 50, 200 or 500 ms. Mixed repeats five 200 ms, four
400 ms and one 1,000 ms delay per ten scheduled IDs (360 ms mean, before
rejections). Run 64, 256, 1,024 and 4,096 slots sequentially. Repeat the
two slow profiles at 4,096 and compare two runs at 6,144. At 500 ms,
5,000 in-flight calls are necessary for 10,000 replies/s even without overhead.

- `delivered_s` counts correct timely completions inside the measurement
  window divided by ten, including warmup requests finishing there.
  `min_second` is the smallest of ten aligned one-second completion counts.
  Check both against 10,000 and report losses separately.
- `ok + rejected + expired + failed` covers exactly 110,000 measured
  arrivals, including their drain. Failed includes HTTP errors. Dispatched
  counts operations started for this cohort.
- Nearest-rank p99 times start at scheduled arrival. Lag measures generator
  delay, dispatch includes sender and channel wait through operation start,
  and reply covers successful end-to-end time. Empty samples print zero.
- Peak RSS includes server, client, generator, instrumentation and workers
  for one case. It cannot size the library alone. Offered load caps the
  observable rate. These short runs do not establish sustained production
  capacity, CPU-heavy execution costs or fairness across tenants.

## Can a healthy tenant sustain 10,000/s during a peer outage?

Select `outage` in the manual workflow or run `sh bench/queue/sweep.sh outage`
after the same Linux setup with a 32,768 FD limit. Six fresh processes
compare shared and isolated in alternating pair order. For each mode
require at least 10,000 verified timely tenant-zero replies in **every**
aligned second of both phases in all three runs. Report cohort losses
for both tenants even if the completion target passes.

Each process uses the same HTTP fixture and two-second deadline as above.
Schedule 11,000/s for tenant zero at 500 ms and 4,000/s for tenant one
at 200 ms. After four warmup seconds change tenant one's scheduled
arrivals for ten seconds (phase 1), then restore 200 ms for eight seconds
(phase 2). Repeat a five-request pattern of one immediate HTTP 503, one
3 s stall and three 1.2 s waits. A stalled request may expire before
dispatch. Recovery starts without draining the fault backlog.

Both modes use 8,192 workers, 8,192 queue entries and a caller cap of
16,384 in aggregate. Shared uses one FIFO. Isolated statically partitions
all three budgets 3:1, with no borrowing. Both still share the runtime,
HTTP client, server and machine. This tests queue isolation alone and
does not change library defaults.

CSV rows report per-tenant arrival outcomes including drain. A verified
503 before deadline has its own column. Other upstream failures count as
errors. The slash-separated completion bins count only timely verified
200s by completion time, including carry-in across phases. The first
recovery seconds can include work submitted during the outage. The same
process peak RSS is repeated for all four rows of each run.

## Slow-peer borrowing and memory feedback

Run `sh bench/queue/sweep.sh governor` on Linux with the outage setup
or choose `governor` in the workflow. Three trials per mode use the
same arrival trace and hard ceiling of 8,192 concurrent operations.
Require 10,000 healthy completions in every measured second. Compare
the peer's timely successes, worst second, rejections, expirations and
recovery against both controls. Check peak RSS and report any misses.

- `isolated` repeats the fixed Wait queues above.
- `short` uses AdaptivePool with fixed 6,144/2,048 caps, up to 256
  healthy waiters and no peer backlog. Excess peer arrivals fail fast.
  This controls for the new admission path and shorter queues.
- `dynamic` uses the same short queues and shares 512 slots above
  bases of 5,632 and 2,048. The peer cannot exceed 2,560, leaving
  5,632 available to the healthy tenant. No request is preempted.
  A peer grant aged 700 ms blocks new borrowing in AdaptivePool.
  Every 250 ms the host also checks completed peer calls. Any elapsed
  time of at least 700 ms closes the loan window. A sample with a
  timely verified 200 under 700 ms and no slow completions restores
  up to 128 slots. An immediate 503 alone cannot reopen the window.
- `pressure` changes the RSS high watermark from 384 to 256 MiB to
  exercise memory feedback. Both dynamic modes sample Linux VmRSS
  at admission every 250 ms. At or above the watermark or on missing
  data, withhold the extra 512 slots. At least 32 MiB below it,
  restore up to 128 per sample. Preserve the healthy floor during
  drain. Existing grants and queued jobs run to completion or deadline.

This single-producer host counts outstanding tasks conservatively,
including completions until reaped. The lower admission target is
7,680 after drain. RSS includes the entire fixture. The thresholds
exercise a soft control and cannot enforce a memory ceiling or free
allocated memory. Neither the core defaults nor its API change.

The outage CSV format is unchanged. Each AdaptivePool process also
writes a stderr line with `policy,mode,peak_sampled_peer_loans,loan_cuts,loan_steps,final_loan_allowance,high_rss_samples,minimum_extra,final_extra,missing_samples`.
The fixed short control skips feedback. A restored allowance indicates
permission to borrow, independent of demand or memory constraints.
