# Reviewed TypeScript worker baseline

Run from the repository root with Node 24 and the pinned Rust toolchain.
Use the default Cargo target path and a POSIX host. No server, remote
traffic, credentials, npm install or user-supplied code is involved.

```sh
make worker-smoke
make worker-sample > target/worker.jsonl
node bench/workers/report.mjs < target/worker.jsonl
```

The smoke profile checks three measured turns after one warmup per case.
The sample profile rotates mode order across three rounds. Each case gets
10 warmups and 200 measured serial calls, with exactly one outstanding.
Both sides parse JSON, await the same reviewed [double](../../engine/examples/double.ts)
or [lookup](../../typescript/examples/lookup.ts) actor and serialize the
result. Every reply must be JSON `42`. A failure stops the run. The
[report](report.mjs) checks sample completeness and recomputes nearest-rank
quantiles. No timing assertion runs in CI.

- **rust-fresh** uses the [release driver](../../engine/examples/measure.rs).
  Each timed call includes preparation with Oxc, thread and Tokio runtime
  setup, a fresh V8 isolate, invocation, teardown and join. The platform and
  admission pool are initialized outside the measured loop. Lookup includes
  a one-use grant and a pool reservation.
- **node-fresh** starts and terminates a Node worker thread on every call.
  File loading, built-in TypeScript processing, messaging and termination
  are included. Node may cache files or compiled code. Rust embeds source.
- **node-warm** retains the worker, module and global state across turns.
  Startup and final termination are outside the loop. This is a useful
  alternative for trusted code with weaker state separation.

Node gives each lookup a fresh one-use ID check. Both sides schedule a 10 ms
timer, with different timer implementations. Node has no competing tenants
or Rust admission layer. Node uses a reply timeout, Rust a turn deadline.
Neither comparison matches production isolation, network or CPU budgets.
Host process startup is excluded. Wall throughput includes validation and
loop overhead. Per-turn latency ends before the result assertion.

## Exploratory sample

[Raw nanoseconds](baseline.jsonl) from the first revision containing this
driver, based on `3338784`. Apple M3 Max, 14 logical CPUs, 36 GiB RAM,
Darwin 25.6 arm64, Rust 1.100.0, Node 24.21.0 (V8 13.6.233.17-node.53),
Rust V8 15.8.62.23-rusty, locked engine graph. The host had about 20%
idle CPU shortly before sampling. Load, power and thermal conditions were
uncontrolled. All 3,600 measured results validated. No failed or discarded
rounds. Each column shows the median of the three per-run statistics.

| Actor | Mode | Turns/s | p50 ms | p99 ms |
| --- | --- | ---: | ---: | ---: |
| double | rust-fresh | 330.308 | 2.980 | 3.824 |
| double | node-fresh | 26.328 | 36.517 | 59.674 |
| double | node-warm | 48089.928 | 0.015 | 0.083 |
| lookup | rust-fresh | 66.255 | 15.367 | 15.734 |
| lookup | node-fresh | 21.554 | 45.904 | 63.105 |
| lookup | node-warm | 91.331 | 11.111 | 11.236 |

The double throughput ratio against fresh Node workers varied from 7.5×
to 12.5× across paired rounds. For lookup the ratio of medians was 3.07×.
The reused Node worker beat fresh Rust execution in both cases. These
measurements cannot establish a general 10× advantage, sustained capacity,
tenant fairness or deployment readiness. See the [next gates](../../docs/workers.md).

## Preparation versus fresh transformation

From the same checkout, run the Rust-only comparison after building the
release driver. The original three-mode report still uses its original data.

```sh
cargo build --locked --release --manifest-path engine/Cargo.toml --example measure
node bench/workers/run.mjs --prepared > target/prepared.jsonl
node bench/workers/report.mjs --prepared < target/prepared.jsonl
```

[Raw results](prepared.jsonl) on the same M3 Max host and toolchains as
above with uncontrolled background activity, based on `a5873ee` plus the
prepared-actor implementation in this revision. Four rounds alternate
fresh-first and prepared-first. Both modes run the same release executable,
one fresh isolate per call. Each case validates 10 warmups and 200 measured
turns. All 3,200 measured replies passed. No failed or discarded rounds.

| Actor | Mode | Turns/s | p50 ms | p99 ms |
| --- | --- | ---: | ---: | ---: |
| double | rust-fresh | 373.903 | 2.649 | 3.228 |
| double | rust-prepared | 374.848 | 2.623 | 3.322 |
| lookup | rust-fresh | 61.202 | 16.474 | 17.746 |
| lookup | rust-prepared | 61.756 | 16.406 | 17.571 |

Median registration outside the timed loop took 0.156 ms for double and
0.149 ms for lookup. Median throughput differed by less than 1% on both
tiny fixtures. Double p99 rose slightly. These runs do not demonstrate a
meaningful speedup. Preparation moves validation to registration and leaves
thread startup, isolate creation, module loading and execution per turn.
Compare only within this paired run. Host load changed between experiments.

## Overlapping requests

The [open-loop comparison](load/README.md) sends scheduled arrivals to
long-lived Node and native Rust services. It includes stalled lookups,
cancellation, recovery and delayed consumption. Run `make load-smoke`
to check all three modes without collecting resource samples.
