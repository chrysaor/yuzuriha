# Local baseline · e50f325

The [measured revision](https://github.com/chrysaor/yuzuriha/tree/e50f3258a302196a104b4c00f04bdb6a83db5a9d)
uses Rust 1.100.0 (0ef1bc386), Tokio 1.55.0 and the checked-in
[root](https://github.com/chrysaor/yuzuriha/blob/e50f325/Cargo.lock) and
[benchmark](https://github.com/chrysaor/yuzuriha/blob/e50f325/bench/Cargo.lock)
lockfiles. The machine was an Apple M3 Max with 14 logical CPUs and 36 GiB
of RAM, Darwin 25.6 arm64. No dedicated CPU or memory limits. Other system
activity, thermal conditions and power mode were uncontrolled.

## Reproduce

Use a clean checkout of the measured revision. Run the following from the root.
See [methods](../../README.md) for timer boundaries and workload definitions.

```sh
cargo build --release --locked --manifest-path bench/Cargo.toml --bins
for n in 1 4; do
  WORKERS=$n bench/target/release/scheduler > "w$n.jsonl"
done
for n in 1 2 3; do
  bench/target/release/handoff > "h$n.txt"
done
for n in 1 2 3; do
  /usr/bin/time -l bench/target/release/yuzuriha-loopback > "http$n.txt"
done
```

The scheduler runs three samples per configuration with 10% warmup.
See [one worker](w1.jsonl) and [four workers](w4.jsonl). Each sweep includes
single-thread queue cases. Allocation counting was off. Timer overhead is
material for fast operations.

The three [handoff traces](h1.txt) were byte-identical. The returning tenant
regained its base after four eligible releases with queue depth eight.
With no queue there is no waiting priority. Both policies drained in four
virtual milliseconds. This deterministic check says nothing about elapsed
wall time under load.

The HTTP smoke profile has four runtime workers sharing a process with local
fixtures. Each mode gets one second per schedule and no warmup. Healthy calls
read 256 bytes after 50 ms. A stalled route withholds headers until timeout.
The arrival cohorts contain 100 healthy requests alone or 110 healthy and
10 stalled requests together. The [first](http1.txt), [second](http2.txt)
and [third](http3.txt) runs include generator delay, fixture receives and
completion buckets. The fixture was not independently monitored for saturation.

## Observations

For one tenant and two routes, adaptive direct admission and drop had a
reported p99 of 84 ns in all three single-worker samples. With four workers
sharing the pool the range was 20,541–23,042 ns. Profile contention before
attributing this difference to any one mechanism.

All 3,150 healthy arrivals across modes and runs succeeded. All 150 intentional
stalls timed out. The HTTP process RSS peaks were 5,160,960, 5,275,648 and
5,210,112 bytes. No run failed or was discarded. The ranges below span the
six healthy-lane samples per mode across both schedules. These small samples
cannot rank implementations.

| Mode | Successful p99 (µs) | Generator p99 (µs) |
| --- | ---: | ---: |
| Bare | 53,750–54,826 | 2,099–2,852 |
| Tokio | 54,040–54,952 | 2,308–2,832 |
| Tower | 54,018–55,475 | 2,389–2,848 |
| Fixed | 53,777–54,650 | 2,111–2,874 |
| Adaptive | 53,987–55,038 | 2,462–2,843 |

## Qualification still pending

All three high-load gates are **unmeasured**. Use a separate controlled mock
host, a 4-vCPU, 8-GB client, 50 ms healthy responses and 256-byte bodies.
Run 10,000 healthy offers/s and separately 11,000 healthy plus 1,000 stalled
offers/s. Require three ten-minute measured runs per profile after warmup.
The current loopback harness cannot certify this profile.

- Require at least 99.9% healthy successes per run, divided by all scheduled
  healthy arrivals including overflow, rejects, expirations and failures.
- Require healthy success p99 below 100 ms from scheduled arrival to bounded
  body completion, including queue delay. Report missing data as inconclusive.
- Require at least 10,000 healthy completions in every one-second bucket
  of the higher-load measurement window. Exclude completions after the window.

Reject runs with broken accounting or retained reservations. Keep unsuccessful
runs and flag generator lag or fixture saturation that makes a result
inconclusive. Repeat matched baseline and candidate runs on the same hardware
in alternating order. Investigate changes outside the repeated baseline range
before making performance claims. Do not gate shared CI on these local timings.
