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
