# Open-loop worker comparison

## Measurement plan frozen before sampling

The primary measure for #31 is **correct results delivered before the
scheduled deadline per second per allocated CPU core**, including drain
time. Compare Yuzuriha separately with a work-conserving Tokio semaphore
and a warm Node worker. Use paired rounds, randomize service order within
each round, retain every failure and report per-phase results. No result
may be counted twice. Reject a comparison with an incorrect value, identity
mix-up, missing terminal outcome or unequal resource or security policy.

For qualification use at least 20 paired rounds under equal enforced CPU
and memory ceilings, fixed versions and an isolated load generator. Require
successful delivery p99 below 100 ms in each phase and report rejections,
expired calls and cancellations alongside throughput. For any 10× claim,
require the lower endpoint of a 95% paired bootstrap interval on the median
round ratio to reach 10 for both comparisons under the stated conditions.
Do not drop zero-success rounds or make a claim with an undefined ratio.

The local smoke and sample profiles are harness checks. No CPU or memory
quota is imposed, so report wall throughput only. No speedup claim follows.

## Paired local replay

Run `make load-paired > target/paired.jsonl` after creating `target/`.
Allow about six minutes. Run the report only after the driver exits
successfully. Keep the JSONL even when a trial fails.

```sh
node bench/workers/load/report.mjs --paired < target/paired.jsonl
gzip -dc bench/workers/load/paired.jsonl.gz | node bench/workers/load/report.mjs --paired
```

Each of 20 rounds runs the same five-phase sample in a fresh random
order across three services. Each service warms up once per round.
The report checks all 60 rows and recomputes each outcome before
printing ratios. A missing, duplicate, failed or out-of-order round
invalidates the comparison. Each ratio divides AdaptivePool's wall
throughput by the baseline's wall throughput in the same round.
A zero numerator stays in the sample. A zero denominator makes the
entire comparison with that baseline undefined.

The [estimator](paired.mjs) resamples 20 round ratios with replacement
10,000 times. It uses xorshift32 with seed `0x593331` for reproducibility.
The 95% percentile interval uses the nearest ranks at 2.5% and 97.5%
of the resampled medians. For even samples the median averages the two
middle values. These intervals describe variation between local rounds.
They cannot account for systematic differences in the hosts or services.

### Local results

[Raw trials](paired.jsonl.gz) on an Apple M3 Max, 14 logical CPUs,
36 GiB RAM, Darwin 25.6.0 arm64, Node 24.21.0 and Rust 1.100.0.
Release build with the locked bench dependencies at `3e60c71` plus the
paired driver in this revision. All six service orders occurred. All
150,000 arrivals had one validated terminal outcome. No rounds were
discarded. Each service received 50,000 arrivals. Rates and successful
p99 values are medians of 20 rounds. Counts are totals.

| Service | Delivered/s | p99 ms | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| AdaptivePool | 334.47 | 56.97 | 36,347 | 1,231 | 440 | 11,982 |
| Tokio semaphore | 353.33 | 57.30 | 36,411 | 1,192 | 458 | 11,939 |
| Node worker | 355.24 | 53.11 | 35,269 | 1,550 | 564 | 12,617 |

The median of within-round ratios differs from dividing the table
medians. AdaptivePool relative to Tokio was 1.001× (95% interval
0.972–1.030) and relative to Node was 1.061× (0.973–1.098).
Both intervals include parity. During stalls, the healthy tenant
received 3,182 of 5,000 timely results with AdaptivePool, 3,077
with Tokio and 2,032 with Node. All three lost healthy traffic when
sharing eight slots. The native Rust path runs no V8 actor. The load
generator shared the host, background activity was uncontrolled and
no CPU or memory quotas were enforced. Per-core qualification remains open.

## Equal Docker limits

Use a local Docker daemon with Linux cgroup v2, swap accounting and
read-only bind mounts from this checkout. Supply full IDs of trusted
local Rust and Node Alpine images for the same architecture. The examples
below use the Linux arm64 IDs for Rust 1.100.0 and Node 26.14.0.
Use Node 24 for the external load generator. Fetch the locked Cargo
sources once if missing. The build and service containers have no network.

```sh
mkdir -p target
cargo fetch --locked --manifest-path bench/Cargo.toml
export RUST_IMAGE=sha256:8d0e82abfdf9a38071e07cabc5afba4ddbe077631a80e4e742a760c38beadc33
export NODE_IMAGE=sha256:454d0b047f8c94058fee4e5c4c05c6ff84eb61989321c334cbb6f343f295a9eb
make load-limited-smoke > target/limited-smoke.jsonl
node bench/workers/load/report.mjs --limited-smoke < target/limited-smoke.jsonl
make load-limited > target/limited.jsonl
node bench/workers/load/report.mjs --limited < target/limited.jsonl
```

The smoke target runs one full round. The main target uses the paired
20-round schedule. In both cases each service starts in a fresh container
using the same Node image and a read-only fixture directory. The service
runs as UID 65534 with a read-only root filesystem, all capabilities
dropped and privilege escalation disabled. Each run checks the following
effective cgroup limits before warmup and after the final reply.

| File | Required value |
| --- | --- |
| `cpu.max` | `100000 100000` (one CPU quota) |
| `memory.max` | `268435456` (256 MiB) |
| `memory.swap.max` | `0` |
| `pids.max` | `64` |

Elapsed time starts after warmup and includes the drain. With a one-core
quota, delivered/s is also delivered/s per allocated core. CPU seconds
come from the cgroup usage counter and include warmup and probe overhead.
RSS comes from the service at PID 1 at both boundaries. The generator
and Docker client run outside the service quota. VM scheduling and
forwarding over the attached Docker pipes can still affect latency.

The driver sends eight clock probes before warmup and eight after drain.
The first probe switches the connection to monotonic time. The driver
maps scheduled deadlines into the service's clock using the midpoint
of the fastest exchange. Both minimum round trips and the change
in offset must be at most 5 ms. This cannot detect every asymmetric
delay or a transient clock change. The report rejects inconsistent
image IDs, Rust binary hashes, cgroup limits or clock checks. Keep failed
rows and do not combine them with a replacement round.

Two earlier pilots used wall-clock deadlines. The [first pilot](limited-wall.jsonl.gz)
completed all 60 trials but logged a shell error on teardown after a
script edit during the run. In the [repeat](limited-drift.jsonl.gz),
round 14 detected a 99 ms change in clock offset during the AdaptivePool
trial. The driver exited with an error after retaining all 60 rows.
Both files are diagnostic records. The current report requires monotonic
clock metadata and excludes both pilots from its estimates.

### Results under equal limits

[Raw results](limited.jsonl.gz) from `fd389e0` plus this harness on an
Apple M3 Max, Darwin 25.6.0 arm64, Node 24.21.0 generator, Colima with
six virtual CPUs, Docker 29.5.2, cgroup v2 and the two images above.
All six service orders occurred. The largest measured change in clock
offset was 2 ms. All 150,000 arrivals had a validated terminal outcome.
No failed or discarded trials in this run. Replay with
`gzip -dc bench/workers/load/limited.jsonl.gz | node bench/workers/load/report.mjs --limited`.

Each row gives medians across 20 rounds. The last column counts timely
healthy-tenant deliveries out of 5,000 offers while tenant zero stalled.

| Service | Delivered/s/core | Successful p99 ms | Cgroup CPU s | End RSS KiB | Healthy deliveries |
| --- | ---: | ---: | ---: | ---: | ---: |
| AdaptivePool | 371.78 | 45.31 | 0.267 | 748 | 2,030 |
| Tokio semaphore | 369.77 | 45.28 | 0.268 | 744 | 1,959 |
| Node worker | 384.48 | 43.72 | 0.995 | 84,644 | 2,432 |

| Service | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: |
| AdaptivePool | 37,455 | 1,342 | 513 | 10,690 |
| Tokio semaphore | 37,392 | 1,355 | 562 | 10,691 |
| Node worker | 38,730 | 1,326 | 505 | 9,439 |

The paired AdaptivePool throughput ratio was 1.004× relative to Tokio
(95% interval 0.990–1.014) and 0.969× relative to Node (0.954–0.978).
Node delivered more requests in this comparison. All three shared-slot
services lost over half of healthy traffic during stalls. This five-second
trace exercises synthetic lookup timers and immediate rejection with zero
admission queue time. Rust runs native code while Node includes a JS
worker and forwarding thread. The generator shares physical hardware
with the VM. Sustained capacity, V8 resource efficiency and isolation
under independent review remain open.

### Admission policies under equal limits

Run `make load-limited-policy > target/limited-policy.jsonl` with the
image IDs and dependencies above. Replay with
`node bench/workers/load/report.mjs --limited-policy < target/limited-policy.jsonl`.
Each of 20 randomized rounds runs the native Rust AdaptivePool three
times with eight slots, no queue and the same five-phase trace. The
driver checks the worker's active policy before each warmup.

- Shared lets either tenant take all eight slots.
- Fixed caps tenant zero at four from the start.
- Dynamic lets tenant zero borrow up to eight until its oldest active
  grant reaches 20 ms. It then limits new grants to the four-slot base
  while slow grants remain. Existing grants run to completion.

The primary endpoint is tenant one's timely delivery fraction during
tenant zero's stall (250 offers per round). Report paired differences
from shared in percentage points. Check the cost using tenant zero's
delivery fraction during skew (450 offers per round), normal traffic,
recovery, delayed acknowledgement and overall throughput. Use the same
paired bootstrap method as above on within-round differences. Retain
every round and reject a comparison if any worker reports a different
policy or a trial fails validation.

#### Policy results with one CPU and 256 MiB

[Raw trials](limited-policy.jsonl.gz) from `56b7152` plus this driver
on the same M3 Max, Colima VM and image IDs as the equal-limits run.
All six orders occurred. All 150,000 arrivals had a validated outcome
and all 60 policy checks matched. No discarded rounds. Replay with
`gzip -dc bench/workers/load/limited-policy.jsonl.gz | node bench/workers/load/report.mjs --limited-policy`.

| Policy | Median delivered/s/core | Median successful p99 ms | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Shared | 374.49 | 45.28 | 36,386 | 1,333 | 510 | 11,771 |
| Fixed | 383.26 | 44.50 | 38,027 | 824 | 329 | 10,820 |
| Dynamic | 410.80 | 44.57 | 40,906 | 824 | 320 | 7,950 |

Timely deliveries across all rounds, with the offered count in each row.

| Phase and tenant | Offered | Shared | Fixed | Dynamic |
| --- | ---: | ---: | ---: | ---: |
| Normal, both | 10,000 | 9,550 | 9,843 | 9,860 |
| Skew, tenant zero | 9,000 | 8,653 | 6,018 | 8,909 |
| Stall, healthy tenant one | 5,000 | 2,160 | 4,891 | 4,916 |
| Recovery, both | 10,000 | 9,299 | 9,517 | 9,555 |
| Slow consumer, healthy tenant one | 5,000 | 3,052 | 4,944 | 4,660 |

During stalls the median within-round improvement over shared was
52.8 percentage points for fixed (95% interval 51.2–59.0) and 54.6
for dynamic (50.8–58.8). Fixed served every healthy stall request in
12 rounds and dynamic in six. Neither guaranteed complete delivery.
During skew the corresponding changes for tenant zero were −30.67
points (−30.89 to −29.89) and +0.22 (0.00 to 1.44).

Dynamic preserved borrowing during skew. Fixed left more headroom
for the healthy tenant during slow acknowledgements. These results
apply to this trace and threshold. The generator shared the physical
host and sent some arrivals up to 33.66 ms late. Scheduled deadlines
include this delay. The run cannot establish a universal default or
rank these policies against a different runtime.

### Bounded queues with dynamic admission

Run `make load-limited-queue > target/limited-queue.jsonl` with the
same images and replay with `node bench/workers/load/report.mjs --limited-queue < target/limited-queue.jsonl`.
Keep the dynamic policy, eight active slots, 20 ms threshold, scheduled
100 ms deadlines and five phases unchanged. In 20 randomized rounds
compare immediate rejection with eight and sixteen waiting tickets
**per tenant**. Neither tenant gets priority based on the scenario.
There are no retries. The existing public pool handles all admission.

The target is at least 4,995 timely healthy-tenant replies out of 5,000
in **each** of stall and slow consumption, with a median paired overall
throughput ratio of at least 1.0 versus immediate rejection. Report
recovery, skew and tail latency alongside these point estimates. This
is a sample target. A zero baseline makes
the throughput test inconclusive.

Queued profiles record microseconds from submission to first operation
poll, or to observed expiration if work never starts. Immediate rejection
and already expired input record zero. Retain the original deadline
across admission and execution. Check that both queues and the active
pool drain before each worker exits.

#### Results with eight or sixteen waiting tickets

The [first attempt](limited-queue-pilot.jsonl.gz) retained all 60
rows. The final clock probe for the eight-ticket worker in round 3
exceeded 5 ms, so the report rejects the entire attempt. The
[complete repeat](limited-queue.jsonl.gz) used the same limits, image
IDs and host as the policy comparison above. Base revision `8e06df9`
plus the queue driver. All 150,000 arrivals had one validated outcome.
All six orders occurred. The largest observed send delay was 14.46 ms.

| Waiting per tenant | Median delivered/s/core | Median successful p99 ms | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 413.65 | 44.06 | 41,520 | 822 | 311 | 7,347 |
| 8 | 410.86 | 91.45 | 41,667 | 2,881 | 743 | 4,709 |
| 16 | 396.76 | 65.97 | 40,357 | 6,745 | 1,123 | 1,775 |

Healthy deliveries during stalls rose from 4,955 to 5,000 with either
queue. During slow consumption they rose from 4,744 to 5,000. Each
phase offered 5,000 healthy requests. During recovery both tenants
together received 9,735, 9,814 and 9,956 of 10,000 respectively.
The median paired throughput ratios were 0.994 (95% interval
0.989–0.996) and 0.959 (0.958–0.961). Throughput includes drain time,
so more total successes can still yield a lower rate. The successful
p99 excludes expired work. A lower p99 with sixteen tickets came with
more than twice as many deadline misses as with eight.

#### Follow-up with smaller queues

The symmetric eight- and sixteen-ticket queues met both delivery
thresholds but missed the throughput target. In slow consumption
tenant zero delivered 1,853 and 401 timely replies respectively out of
5,000, down from 2,096 without a queue. Test two alternatives in a new
20-round comparison against a new immediate-rejection control. Keep
the same target, workload and limits. Run `make load-limited-headroom`
and replay its output with `report.mjs --limited-headroom`.

- `queue4` allows four waiting tickets per tenant.
- `peer8` allows eight waiting tickets only for tenant one. Tenant zero
  can borrow slots as before but cannot queue. The host chooses this
  asymmetry at configuration time, before any traffic. This assumes a
  designated protected tenant and cannot establish symmetric protection.

The [follow-up](limited-headroom.jsonl.gz) validated 150,000 arrivals
on the same host and images, using the updated worker in this revision.
Five of the six possible orders occurred. The maximum observed send
delay was 13.57 ms. No failed or discarded rounds.

| Waiting tickets (zero / one) | Median delivered/s/core | Median successful p99 ms | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 / 0 | 412.46 | 44.15 | 41,471 | 824 | 342 | 7,363 |
| 4 / 4 | 418.57 | 81.43 | 42,411 | 1,433 | 562 | 5,594 |
| 0 / 8 | 415.46 | 44.19 | 41,768 | 818 | 324 | 7,090 |

| Timely deliveries | Offered | 0 / 0 | 4 / 4 | 0 / 8 |
| --- | ---: | ---: | ---: | ---: |
| Normal, both | 10,000 | 9,988 | 10,000 | 9,985 |
| Skew, tenant zero | 9,000 | 8,994 | 8,998 | 8,990 |
| Stall, tenant one | 5,000 | 4,938 | 4,957 | 5,000 |
| Recovery, both | 10,000 | 9,739 | 9,972 | 9,738 |
| Slow consumer, tenant zero | 5,000 | 2,073 | 2,487 | 2,055 |
| Slow consumer, tenant one | 5,000 | 4,739 | 4,997 | 5,000 |

Four waiting tickets per tenant raised throughput to 1.015× the
control (95% paired interval 1.013–1.016) but missed the stall target.
Only 0 / 8 met the combined target. Its paired ratio was 1.006×
(1.004–1.012). Tenant one's median round p99 admission wait was
79 µs during stalls and 1.16 ms during slow consumption. Across all
phases tenant zero delivered 41 fewer results than the control.
Use this configuration only when the host explicitly prioritizes
tenant one. The short synthetic trace on shared hardware cannot
establish a production reliability guarantee.

## Local reproduction

Run from the root on a POSIX host with Node 24, the pinned Rust toolchain
and the default Cargo target directory. Sampling additionally requires
`/bin/ps` to read CPU time and resident KiB for a child process.

```sh
make load-smoke
make load-sample > local.jsonl
node bench/workers/load/report.mjs < local.jsonl
gzip -dc bench/workers/load/local.jsonl.gz | node bench/workers/load/report.mjs
```

Each service receives one warmup lookup and then a continuous stream
over persistent stdin/stdout pipes. The driver schedules an arrival
every 2 ms without waiting for a reply. Smoke uses 24 arrivals per phase
and one round. Sample uses 500 per phase and three rounds. Each row
records the round and service in actual execution order. It retains
send offsets and all terminal replies in receive order. Reconstruct the
schedule with [trace.mjs](trace.mjs). All offsets are milliseconds.

- Normal alternates tenants. Skew sends 90% to tenant zero.
- Stall suspends tenant zero lookups until their deadlines, except every
  fourth such lookup is cancelled after 5 ms. Tenant one stays healthy.
- Recovery immediately restores normal traffic without draining stalls.
- Slow holds tenant zero slots for a simulated 30 ms acknowledgement
  after the standard 10 ms lookup. This models slot retention only.

All services let either tenant use any of eight slots and reject excess
demand immediately. Admission queue age is zero by construction. Pipe
buffers and generator delay count toward end-to-end latency. Each line
carries a sequence, tenant index, scenario and scheduled Unix deadline.
The server converts the remaining budget to a local timer. The driver
uses a monotonic clock and counts every arrival at or beyond 100 ms as
a deadline miss, including late rejections. The p99 uses nearest rank
among timely successes. Verify all values against both sequence and
tenant, including late values. A failure sets a nonzero exit status.

The [Node service](node.mjs) forwards the pipe to one worker thread
running the reviewed TypeScript lookup actor. The [Rust service](../../src/bin/warm.rs)
runs equivalent native logic on one Tokio executor thread with either
AdaptivePool or an owned semaphore permit. Both use synthetic lookups.
This measures neither a reused Yuzuriha V8 isolate nor network I/O.
The Node process includes the forwarding thread. The generator runs
separately on the same host. CPU time is the difference between two
process samples, subject to ps rounding. RSS is sampled before and
after the trace, without a peak measurement. Identity checks detect
wrong replies but cannot establish sandbox isolation.

## Local observations

Apple M3 Max, 14 logical cores, 36 GiB, Darwin 25.6.0 arm64, Node
24.21.0, rustc 1.100.0, release build, bench/Cargo.lock. Base commit
63aa33b plus this harness. Background load and power mode uncontrolled.
The [pilot](pilot.jsonl.gz) emitted a negative timer warning when two
clock reads straddled a scheduled arrival. The [repeat](local.jsonl.gz)
uses one remaining-time calculation per wait. Each file includes all
nine trials and 22,500 scheduled requests. No missing, duplicate or
incorrect replies were observed. The plan was written locally before
sampling and published alongside the data.

Repeat results show the range and median of three rounds. Counts span
7,500 arrivals per mode. Latency is the median of round p99 values.

| Mode | Delivered/s min / median / max | p99 ms | Delivered | Deadline | Cancelled | Rejected |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| AdaptivePool | 396.05 / 399.33 / 409.51 | 42.94 | 6073 | 166 | 61 | 1200 |
| Tokio | 390.89 / 409.57 / 412.02 | 43.40 | 6108 | 164 | 71 | 1157 |
| Node | 373.41 / 379.08 / 383.62 | 42.62 | 5722 | 206 | 102 | 1470 |

During stalls the healthy tenant received 183–215 of 250 offers per
round with AdaptivePool, 152–234 with Tokio and 94–120 with Node.
In recovery both tenants together received 484–498 of 500 with
AdaptivePool. With no waiting queue, the adaptive policy cannot
prioritize queued tenants. These results do not isolate scheduler cost
or establish a general performance ranking.

## Tenant protection experiment

Before sampling, fix the comparison to three rounds of all six
service and policy combinations in randomized order. Use the same
2 ms trace and eight total slots. Compare unrestricted admission
with a four-slot maximum for tenant zero throughout all phases.
Tenant one retains access to all eight. Measure tenant one deliveries
out of 250 scheduled during stalls, plus tenant zero deliveries out
of 450 during skew to expose the cost of a static cap. Record the
largest observed service RSS in each phase from four asynchronous
samples, and the same counts and latency as the original experiment.
This is a separate local experiment with no claim about automatic
memory adjustment, peak RSS or enforced limits.

```sh
make load-protection > protection.jsonl
node bench/workers/load/report.mjs --protection < protection.jsonl
gzip -dc bench/workers/load/protection.jsonl.gz | node bench/workers/load/report.mjs --protection
```

The [burst check](policy-check.mjs) runs before each load profile. It
holds four tenant-zero lookups, checks rejection of a fifth, admits
four tenant-one calls, then checks rejection at the shared ceiling.
AdaptivePool uses `Tenant.max`, Tokio adds an owned semaphore and Node
tracks active tenant-zero calls. The limit applies even when the other
tenant has no work. No service predicts which calls will stall.

The protection profile launches a ps probe near the midpoint of each
250 ms window. Both timestamps must lie inside that window. Missing or
invalid samples invalidate the trial. Starting the probe can delay a
scheduled send. Compare policies within this experiment, keeping the
original runs with only two snapshots separate. CPU and RSS include
the service process and all its threads. The load generator and ps
processes are excluded.

### Protection results

The [raw trace](protection.jsonl.gz) contains 45,000 outcomes across
18 runs and 360 in-trace RSS observations. All trials passed the reply
checks. Base commit 79f3675 plus these changes, same hardware, software
and uncontrolled host conditions as above. Each pair below lists
unrestricted admission first and then the four-slot cap. Delivery counts
sum all three rounds. RSS is the largest observation during stalls.

| Service | Healthy tenant during stalls / 750 | Busy tenant during skew / 1,350 | Stall RSS KiB |
| --- | ---: | ---: | ---: |
| AdaptivePool | 472 → 748 | 1,344 → 960 | 2,144 → 2,128 |
| Tokio | 542 → 748 | 1,348 → 966 | 2,144 → 2,144 |
| Node | 285 → 750 | 1,339 → 1,003 | 98,032 → 97,936 |

The cap protected the healthy tenant in all three implementations.
It also rejected useful work during skew. AdaptivePool delivered 5,868
requests across all phases without the cap and 5,844 with it. These
results support testing policies that let healthy traffic borrow spare
capacity. They do not establish an overall throughput or memory saving.
The Rust processes ran native logic while Node hosted V8.

## Fixed and dynamic tenant limits

Run `make load-policy > policy.jsonl` and
`node bench/workers/load/report.mjs --policy < policy.jsonl`.
Compare three configurations of the same native AdaptivePool service
in randomized order over three rounds. Keep the workload, resource
probes and tenant-one configuration from the protection experiment.

- Shared allows tenant zero to take eight grants throughout the run.
- Fixed uses a maximum of four throughout the run.
- Dynamic permits eight until any tenant-zero grant reaches 20 ms.
  At that point new admissions are capped at four until the last aged
  grant leaves. The threshold is twice the synthetic 10 ms lookup time.
  It includes the slow consumer's delay and uses no scenario information.

Measure tenant-one success during stalls and tenant-zero success in
skew. Retain every phase and all rounds, including the transition into
a stall when previously borrowed slots can remain occupied.

### Policy results

The [raw trace](policy.jsonl.gz) includes 22,500 outcomes and 180
in-trace RSS samples. Recompute it with
`gzip -dc bench/workers/load/policy.jsonl.gz | node bench/workers/load/report.mjs --policy`.
Base commit c70cb42 plus this policy change, same M3 Max host,
toolchains and uncontrolled background load as above. Each row counts
timely successes across three rounds. Only tenant zero changes policy.

| Tenant-zero cap | Tenant one during stall / 750 | Tenant zero during skew / 1,350 | Tenant one during slow consumption / 750 | Total / 7,500 |
| --- | ---: | ---: | ---: | ---: |
| Shared 8 | 468 | 1,348 | 664 | 5,971 |
| Fixed 4 | 749 | 956 | 750 | 5,843 |
| Dynamic 4–8 | 750 | 1,350 | 731 | 6,255 |

Dynamic preserved borrowing in skew and protected the peer during
stalls in this trace. Fixed delivered more peer requests during slow
consumption. The 20 ms threshold cannot reserve capacity in advance.
Choose a fixed maximum if a peer needs headroom from the first arrival.
No deadline, fairness or speedup guarantee follows from three rounds.

## Node worker target

Use the same 8 execution slots, 2 ms arrival spacing, 10 ms synthetic
lookup, 100 ms scheduled deadline and 20 ms dynamic threshold as above.
Check both the busy tenant during skew (450 per round) and the healthy
tenant during stalls (250 per round). Require every scheduled arrival
in each group to deliver its correct value before the original deadline.
No retries. Retain all phases, including misses outside these groups.

```sh
make load-node-policy > node-policy.jsonl
node bench/workers/load/report.mjs --node-policy < node-policy.jsonl
make load-node-queue > node-queue.jsonl
node bench/workers/load/report.mjs --node-queue < node-queue.jsonl
```

The first profile compares shared, fixed and dynamic admission with
immediate rejection. The second pairs dynamic admission with and without
an optional [waiting queue](admission.mjs). It allows 24 waiters per
tenant on top of the shared active slots. At each release or arrival
the oldest eligible job goes first. Skip a capped tenant, expire waiting
jobs against their original deadline and reject overflow. The queued
worker reports admission wait in microseconds including expired waits.
The admission policy reads tenant, age and occupancy, never the phase.
This changes buffering, so keep the comparison separate from the
zero-queue Rust measurements.

A third profile compares both of those options with a short queue.
Run `make load-node-burst > node-burst.jsonl`, then
`node bench/workers/load/report.mjs --node-burst < node-burst.jsonl`.
The short queue uses the same capacity but stops granting after
20 ms of waiting. It reports overload if time remains on the request
and deadline otherwise. Timer delivery can lag the cutoff. The job's
original 100 ms deadline includes all waiting and delivery time.
Each report prints the numerator and denominator for each target.

### Node results

Base commit 2a3dfa3 plus these Node changes, same M3 Max host, Node
24.21.0 and uncontrolled background load as above. Across 60,000
scheduled arrivals, all service replies passed the identity and
accounting checks. Each row covers three rounds. The p99 column is the
median of the three successful delivery p99 values across all phases.

| Trace | Policy | Skew / 1,350 | Healthy peer during stalls / 750 | All phases / 7,500 | p99 ms |
| --- | --- | ---: | ---: | ---: | ---: |
| [Policy](node-policy.jsonl.gz) | Shared | 1,350 | 328 | 5,735 | 42.63 |
| Policy | Fixed | 988 | 750 | 5,881 | 42.20 |
| Policy | Dynamic | 1,326 | 745 | 6,225 | 42.37 |
| [Queue](node-queue.jsonl.gz) | Dynamic | 1,345 | 746 | 6,263 | 42.18 |
| Queue | Dynamic with queue | 1,350 | 750 | 6,078 | 85.27 |
| [Burst](node-burst.jsonl.gz) | Dynamic | 1,350 | 748 | 6,254 | 42.26 |
| Burst | Dynamic with queue | 1,350 | 750 | 6,078 | 85.25 |
| Burst | Dynamic with short queue | 1,350 | 748 | 6,328 | 59.20 |

The full queue met both targets in six rounds. Successful response
latency rose and fewer requests completed across all phases. In the
burst trace, the slow consumer's tenant delivered 78 of 750 with the
full queue and 424 with the short queue. Both target groups exclude
that tenant during slow consumption. These are fixture observations,
not a general availability guarantee.

Recompute the archived reports from the root with Node 24.

```sh
for profile in node-policy node-queue node-burst; do
  gzip -dc "bench/workers/load/$profile.jsonl.gz" | node bench/workers/load/report.mjs "--$profile"
done
```

## Node queue latency experiment

Compare full waiting, a uniform 20 ms queue cutoff and a cutoff based
on grant age. Keep all 8 slots, 24 waiters per tenant, the 100 ms
scheduled deadline, 2 ms arrival interval and the five-phase trace.
When the dynamically capped tenant has a grant at least 20 ms old,
give its new waiters up to 5 ms from receipt. All other waiters retain
their original deadlines. Never shorten active calls or extend deadlines.

Require 1,350 timely responses during skew for the busy tenant and
750 during stalls for the healthy peer. Compare the median round p99
of timely responses against full waiting. Report total deliveries,
rejections and expirations as well, since failing slow requests can
lower successful latency. Use three randomized rounds and keep failures.

```sh
make load-node-pressure > pressure.jsonl
node bench/workers/load/report.mjs --node-pressure < pressure.jsonl
for file in node-pressure node-pressure-repeat; do
  gzip -dc "bench/workers/load/$file.jsonl.gz" | node bench/workers/load/report.mjs --node-pressure
done
```

The [worker](node.mjs) sets the queue cutoff once if a request cannot
start immediately. It uses the oldest outstanding grant of the same
dynamic tenant. A grant released after enqueue cannot extend the
cutoff. A job that reaches the queue cutoff before its request deadline
counts as rejected. Timer delivery may occur later. The policy never
uses the scenario, payload or expected result. It changes the Node
comparison fixture only. The Rust library still lets the caller choose
a fixed or dynamic concurrency limit.

The [first run](node-pressure.jsonl.gz) and [repeat](node-pressure-repeat.jsonl.gz)
used the fixture changes on top of `eff0bca` with Node 24.21.0 on an Apple
M3 Max (14 cores, 36 GiB, macOS arm64). Both ran locally without CPU or
memory isolation. Each row covers 7,500 requests over three rounds.
The two target columns count timely responses out of 1,350 and 750.
Latency is the median of the three round p99s for timely responses.

| Run | Policy | Skew | Stall | p99 (ms) | Delivered | Deadline | Cancelled | Rejected |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First | queued | 1350 | 750 | 85.99 | 6073 | 1238 | 189 | 0 |
| First | burst | 1350 | 742 | 59.61 | 6338 | 179 | 34 | 949 |
| First | pressure | 1350 | 750 | 45.84 | 6342 | 137 | 30 | 991 |
| Repeat | queued | 1350 | 745 | 86.99 | 6068 | 1244 | 188 | 0 |
| Repeat | burst | 1346 | 749 | 59.49 | 6338 | 171 | 25 | 966 |
| Repeat | pressure | 1350 | 750 | 45.65 | 6340 | 136 | 23 | 1001 |

Pressure met both targets in all six rounds. During stalls, the healthy
peer's round p99 ranged from 13.80 to 27.22 ms with pressure and from
77.68 to 94.00 ms with full waiting. The shorter cutoff also rejected
34 of 750 requests from the recovering tenant in each run. Full waiting
delivered all 750 in both runs. Measure recovery separately before
choosing a default. These local results cannot establish a production
success rate or a speedup over another runtime.

## Node recovery experiment

Compare pressure and recovery in two batches of three randomized paired
rounds on the same trace. Require timely delivery for all 750 recovering
tenant requests, 1,350 busy skew requests and 750 healthy peer requests
during stalls per batch. Track median round p99 for timely responses and
report any latency regression, plus all terminal outcomes.

After an active lookup times out, allow new waiters of the affected
dynamic tenant to wait until their original deadline. Resume the pressure
cutoff after a successful call admitted after the most recent timeout.
Cancellation and peer results do not change this state. Existing waiters
keep their cutoffs. The worker never reads the trace phase to decide.

A second comparison pairs pressure with reserved recovery using the
same targets and two more batches. Keep the four-slot cap for tenant
zero throughout recovery even when every active grant is younger than
20 ms. Check whether healthy peer stall p99 stays below 20 ms in every
round. Do not preempt existing grants.

```sh
for profile in node-recovery node-reserved; do
  make "load-$profile" > "$profile.jsonl"
  node bench/workers/load/report.mjs "--$profile" < "$profile.jsonl"
  for suffix in '' -repeat; do
    gzip -dc "bench/workers/load/$profile$suffix.jsonl.gz" |
      node bench/workers/load/report.mjs "--$profile"
  done
done
```

The [recovery run](node-recovery.jsonl.gz), [repeat](node-recovery-repeat.jsonl.gz),
[reserved run](node-reserved.jsonl.gz) and [repeat](node-reserved-repeat.jsonl.gz)
used Node 24.21.0 on macOS arm64 (Apple M3 Max, 14 cores, 36 GiB) with
the changes on top of `8907774`. No CPU or memory quotas were enforced.
Each row covers 7,500 requests. Recovery counts timely responses out of
750 for tenant zero. Peer p99 gives the range across rounds during stalls.
Overall p99 is the median round p99 of timely responses. Both are in ms.

| Batch | Policy | Recovery | Peer p99 | Overall p99 | Delivered | Deadline | Cancelled | Rejected |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A1 | pressure | 693 | 12.13–12.65 | 44.68 | 6321 | 140 | 31 | 1008 |
| A1 | recovery | 750 | 75.57–77.87 | 72.86 | 6376 | 519 | 175 | 430 |
| A2 | pressure | 701 | 11.91–12.67 | 44.95 | 6328 | 135 | 34 | 1003 |
| A2 | recovery | 750 | 74.99–77.41 | 73.45 | 6377 | 519 | 175 | 429 |
| B1 | pressure | 719 | 11.99–24.63 | 44.39 | 6347 | 134 | 20 | 999 |
| B1 | reserved | 750 | 11.70–12.00 | 58.29 | 6378 | 519 | 176 | 427 |
| B2 | pressure | 730 | 12.09–12.28 | 45.27 | 6360 | 140 | 31 | 969 |
| B2 | reserved | 750 | 11.81–12.23 | 58.56 | 6373 | 519 | 175 | 433 |

Every row met the skew and healthy peer delivery targets. Reserving
capacity met the peer latency target in all six rounds. Recovery p99 for
tenant zero reached 88.62–90.29 ms, close to the 100 ms deadline.
Waiting longer also shifted many rejections to deadline misses and
cancellations. The Node fixture keeps both options explicit. These
short trials do not establish that the deadline will hold under sustained
load or justify changing Rust defaults.

## Recovery concurrency experiment

Compare the four-slot recovery cap (`reserved`) with five slots (`five`)
in two batches of three randomized paired rounds. Keep the eight-slot
pool, 24 waiters per tenant, FIFO order, 100 ms deadline and trace
unchanged. Only the dynamic tenant's recovery cap changes. Existing
grants finish normally. After recovery the usual age cap applies.

Require all 1,350 skew, 750 healthy peer stall and 750 recovery targets
per batch. Compare median round p99 for timely responses and recovering
tenant p99 against the paired baseline. Check peer stall p99 below
20 ms every round and report failures and all terminal counts.

```sh
make load-node-five > five.jsonl
node bench/workers/load/report.mjs --node-five < five.jsonl
for file in node-five node-five-repeat; do
  gzip -dc "bench/workers/load/$file.jsonl.gz" | node bench/workers/load/report.mjs --node-five
done
```

The [first batch](node-five.jsonl.gz) and [repeat](node-five-repeat.jsonl.gz)
used the changes on top of `a999445` on macOS arm64 (Apple M3 Max, 14
cores, 36 GiB, Node 24.21.0) without CPU or memory quotas. Each row covers
7,500 requests. Times are in ms. Overall is the median round p99 of
timely responses. Recovery and stall peer show round p99 ranges for the
respective target tenant.

| Batch | Cap | Overall | Recovery | Stall peer | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First | 4 | 70.73 | 89.59–90.72 | 12.82–15.63 | 6334 | 564 | 176 | 426 |
| First | 5 | 60.81 | 84.02–84.75 | 13.61–15.58 | 6344 | 568 | 176 | 412 |
| Repeat | 4 | 63.27 | 89.77–90.46 | 13.08–14.27 | 6379 | 519 | 177 | 425 |
| Repeat | 5 | 48.68 | 84.60–86.18 | 13.20–13.79 | 6363 | 519 | 175 | 443 |

Both caps met all three delivery targets in every round. Recovery queue
wait p99 fell from 78.15–78.83 to 71.95–74.33 ms. Five slots leave less
room for peers. In the separate slow-consumer phase, the first five-slot
round recorded 15 peer deadline misses and a peer queue wait p99 of
110.15 ms. Timers can run late. No other round recorded peer misses in
that phase. The data cannot establish the cause. Overall timely delivery
was 12,707/15,000 with five slots and 12,713/15,000 with four. Keep the
five-slot option experimental pending longer runs with isolated resources.

## Peer demand during recovery

Compare four, five and elastic recovery slots in two batches of three
randomized rounds on the same five-phase trace. Elastic allows a fifth
grant only when the peer has fewer than three active and unexpired
queued requests combined. Count live requests even behind a borrower.
Leave existing grants alone. Resume borrowing on the next eligible drain
when demand falls. Outside recovery all three policies behave alike.

Require 1,350 timely skew responses, 750 for the recovering tenant and
750 for the healthy peer in each of the stall and slow-consumer phases
per batch. Check healthy peer stall p99 below 20 ms every round. Compare
recovery p99 and median round p99 for timely responses. Preserve every
outcome including late replies.

```sh
make load-node-elastic > elastic.jsonl
node bench/workers/load/report.mjs --node-elastic < elastic.jsonl
for file in node-elastic node-elastic-repeat; do
  gzip -dc "bench/workers/load/$file.jsonl.gz" | node bench/workers/load/report.mjs --node-elastic
done
```

The [first batch](node-elastic.jsonl.gz) and [repeat](node-elastic-repeat.jsonl.gz)
used Node 24.21.0 on macOS arm64 (Apple M3 Max, 14 cores, 36 GiB) with
the changes on top of `bea87f3` and no enforced CPU or memory quotas.
Each row covers 7,500 requests. Overall is the median round p99 of
timely responses. Recovery and stall peer show the range of round p99s
for the respective target tenant. Times are in ms.

| Batch | Cap | Overall | Recovery | Stall peer | Delivered | Deadline | Cancelled | Rejected |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First | 4 | 63.18 | 89.13–91.22 | 11.80–23.70 | 6379 | 519 | 175 | 427 |
| First | 5 | 58.30 | 83.54–85.48 | 11.92–27.62 | 6375 | 519 | 177 | 429 |
| First | Elastic | 53.60 | 86.14–86.77 | 11.96–29.12 | 6374 | 519 | 176 | 431 |
| Repeat | 4 | 54.74 | 89.07–91.64 | 11.77–12.16 | 6378 | 519 | 175 | 428 |
| Repeat | 5 | 64.35 | 83.67–84.27 | 11.87–12.31 | 6377 | 519 | 176 | 428 |
| Repeat | Elastic | 52.79 | 82.84–85.57 | 12.00–13.98 | 6374 | 519 | 175 | 432 |

All three policies met the four delivery targets. Each missed the
20 ms stall peer target in one of six rounds. For elastic, request
1121 in the first batch's second round took 29.12 ms with less than
0.01 ms of admission wait. The trace cannot attribute the remaining
delay. Elastic skew p99 also reached 49.95 ms in the repeat. The
previous slow-phase peer misses did not recur even with five slots,
so these runs cannot establish that elastic prevented them. Elastic
had the lowest overall median p99 in both batches but delivered 12,748
of 15,000 requests across all phases versus 12,757 with four slots and
12,752 with five. Keep it experimental in the Node fixture.

## Five-minute local clock qualification

[Study #62](https://github.com/chrysaor/yuzuriha/issues/62) extends the
shared eight-slot comparison to 30,000 arrivals per phase at 2 ms spacing.
Each warm service receives 150,000 arrivals over five minutes. The five
phases each last 60 seconds. The 100 ms deadline, container limits,
clock checks, fixture, order randomization and primary metric above
remain unchanged. Use the same Rust and Node image IDs as the equal
Docker limits experiment. Budget about five hours for 20 complete
rounds and around 1 GiB of free space for the uncompressed trace.

```sh
make load-limited-sustained > target/sustained.jsonl
node bench/workers/load/sustained.mjs < target/sustained.jsonl > target/sustained-summary.jsonl
```

The driver now stops after the first failed round. Keep the partial
JSONL even when the command exits nonzero. Replaying a failed or partial
study also exits nonzero and withholds the comparison. Replay retains
one trial's raw replies and send times at a time. Each summary records
the SHA-256 of the original JSON line excluding its line terminator.
Only a complete validated study can produce paired estimates. Generator
lag measures the difference between scheduled and actual send time.

### Rejected first round, 2026-12-24 KST

On an M3 Max running macOS 26.6.2 with Node 24.21.0 on the host and
Colima (6 CPUs, 16 GiB), the [short smoke](sustained-smoke.jsonl.gz)
passed for all three services. The [five-minute run](sustained-drift.jsonl.gz)
failed the unchanged 5 ms drift check for every arm in round 1. All
150,000 terminal lines per arm arrived. Minimum probe RTTs stayed below
0.7 ms. The worker's monotonic offset relative to the host changed as
follows, in milliseconds.

| Order | Service | Before | After | Change |
| ---: | --- | ---: | ---: | ---: |
| 1 | Node | -176 | -124 | +52 |
| 2 | AdaptivePool | -300551 | -300499 | +52 |
| 3 | Tokio | -600895 | -600843 | +52 |

The operator stopped the driver after collecting the first round.
A second-round container was created but never started and was removed.
No replacement trials ran. The automatic stop above was added afterwards.
The drift is more than half of a deadline, so these rows cannot support
a delivery comparison. No post-drain resource samples were taken because
calibration failed first. A separate study should place both clocks in
the same Linux VM and retain separate resource limits.

```sh
gzip -dc bench/workers/load/sustained-smoke.jsonl.gz | node bench/workers/load/sustained.mjs --limited-smoke
# Expected to exit nonzero with three invalid records and no estimate.
gzip -dc bench/workers/load/sustained-drift.jsonl.gz | node bench/workers/load/sustained.mjs
```

## Matched Linux generator and service

[Study #63](https://github.com/chrysaor/yuzuriha/issues/63) uses the same
five-minute trace and limits as #62 with a different timing boundary.
The generator and service run in separate read-only containers on one
Linux VM. Both use the same pinned Node Alpine image, one CPU quota,
256 MiB, no swap, 64 tasks and UID 65534. Each has networking disabled,
no Linux capabilities and no Docker socket. The generator uses vCPU 1
and the service vCPU 0. The host checks the effective cpusets and quotas
before warmup and after drain. Affinity does not dedicate physical cores.
The host relays lines through the Docker clients. Its scheduling affects
delivery times even though its clock no longer sets deadlines.

The generator timestamps sends and receives with its monotonic clock.
Every job has a fixed scheduled arrival. A late send never extends its
deadline. The fastest of eight round trips before warmup and after drain
must take at most 5 ms each. The offset must change by at most 5 ms.
Startup and final trace serialization fall outside the measurement.
A Linux trial has a 15-second watchdog allowance beyond the schedule.
The service CPU counter includes warmup and boundary probes. RSS is a
point sample. These limits cover the two containers independently and
exclude the host relay.

Set the image IDs from [Equal Docker limits](#equal-docker-limits).
Use a Docker host with cgroup v2 and both vCPUs available. The short
pilot runs one randomized triple. The full command needs about five
hours. Use an empty output path for each study.

```sh
make load-linux-smoke > target/linux-smoke.jsonl
node bench/workers/load/sustained.mjs --linux-smoke < target/linux-smoke.jsonl
make load-linux-sustained > target/linux.jsonl
node bench/workers/load/sustained.mjs --linux-sustained < target/linux.jsonl > target/linux-trials.jsonl
```

The streaming report writes compact trial records to stdout and aggregate
metrics to stderr. Supply the original JSONL for full replay. The digest
of each raw line binds the retained trial metadata to its send and reply
arrays. The compact records alone cannot verify individual replies.
The [short pilot](linux-smoke.jsonl.gz) is a test input for the validation
suite, including deliberately invalid CPU affinity and swap limits.

### Five-minute Linux results, 2026-12-24 KST

The separate smoke trial completed 7,500 arrivals. The main study ran
from 03:01 to 08:02 KST on an M3 Max with macOS 26.6.2 and Colima
(6 vCPUs, 16 GiB, Linux 6.8.0-117-generic). Node 24.21.0 relayed the
pipes. The two pinned Alpine images above supplied Rust 1.100.0 and
Node 26.14.0. The release binary SHA-256 was
`5ab233a85d2e02853422e18d86ca2a07092aadd53bcfd8625b993e87c7dfcc88`.

All 60 trials passed, with 9,000,000 terminal replies and no replacement
runs. The largest change in calibrated offset was 1 ms. The largest
minimum probe RTT was 1.422 ms. The [compact trial records](linux-trials.jsonl.gz)
include the randomized order, limits, per-phase counts, timings and raw
line digests. The original 606,963,260-byte local JSONL has SHA-256
`23309bd79cb69db98b4bc7a04021aa8a48c7abc285fa8f90bd0f3437b6b956c4`.

Medians across 20 five-minute trials per service, including drain in the
delivery rate. Each service had eight slots, no admission queue and 500
scheduled arrivals/s. Successful p99 measures from scheduled arrival.
Send lag is measured before the relay. CPU and RSS refer to the service.

| Service | Timely replies/s/core | p99 ms | CPU seconds | Final RSS KiB | Send lag p99 ms | Worst send lag ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| AdaptivePool | 381.96 | 45.82 | 11.08 | 752 | 2.47 | 111.00 |
| Tokio semaphore | 377.10 | 46.19 | 9.89 | 742 | 2.50 | 366.05 |
| Node worker | 383.37 | 44.57 | 30.93 | 93,282 | 2.40 | 207.12 |

| Service | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: |
| AdaptivePool | 2,288,829 | 76,799 | 31,171 | 603,201 |
| Tokio semaphore | 2,267,625 | 78,289 | 31,637 | 622,449 |
| Node worker | 2,299,681 | 79,545 | 29,308 | 591,466 |

Median successful p99 by phase in milliseconds. The maximum individual
phase p99 was 54.30 ms. The deadline bucket includes replies received at
or after 100 ms, including requests the generator sent late.

| Service | Normal | Skew | Stall | Recovery | Slow |
| --- | ---: | ---: | ---: | ---: | ---: |
| AdaptivePool | 17.05 | 17.09 | 17.04 | 17.23 | 47.68 |
| Tokio semaphore | 17.57 | 17.59 | 17.43 | 17.64 | 48.19 |
| Node worker | 16.69 | 16.82 | 16.50 | 16.76 | 46.60 |

The median paired AdaptivePool delivery ratio was 1.00869× versus Tokio
(95% bootstrap interval 1.00302–1.02066) and 0.99491× versus Node
(0.98943–0.99997). The bootstrap resamples whole rounds 10,000 times.
Neither comparison supports a 10× claim. Occasional generator delays
exceeded the entire deadline in every arm. The services share host
scheduling and the relay. These are fixture results at a fixed offer
rate. They establish neither peak throughput nor equivalent isolation.

## High-load slot sizing on Linux

[Study #64](https://github.com/chrysaor/yuzuriha/issues/64) compares
two configurations of the same Rust AdaptivePool service. Use the
[Linux setup](#matched-linux-generator-and-service) and pinned images
above. Each paired round randomly orders 8 and 16 shared slots. Each
service reports its configured width before warmup. Each tenant has a
base of half the pool, can borrow up to the entire pool and has no
queue. The single upstream cap scales with pool width. Both configurations
use the fixed policy, one service vCPU and a separate generator vCPU.

Each arm receives one arrival per millisecond for five seconds. The
normal, skew, stall, recovery and slow phases each last one second.
All requests have a 100 ms deadline from scheduled arrival. This tests
short overload episodes at twice the offered rate of #63. The two
studies differ in both duration and load, so compare widths within #64.

```sh
make load-linux-width > target/width.jsonl
node bench/workers/load/sustained.mjs --linux-width < target/width.jsonl > target/width-summary.jsonl
gzip -dc bench/workers/load/linux-width.jsonl.gz | node bench/workers/load/sustained.mjs --linux-width > /dev/null
```

The adoption rule requires the lower bound of the 95% paired bootstrap
interval for timely deliveries/s to exceed 1, every successful phase
p99 to be defined and below 100 ms, and at most 10% increases in both
median CPU time per delivery and median end RSS. CPU time per delivery
divides the service cgroup CPU delta by timely successes within each
trial, including the CPU cost of unsuccessful work and boundary probes.

### Slot sizing results, 2026-12-24 KST

The [raw study](linux-width.jsonl.gz) contains all 40 trials in 20
randomized pairs, with 200,000 validated terminal replies and no
replacement trials. The M3 Max, macOS 26.6.2, Colima Linux VM (6 vCPUs,
16 GiB), image IDs, relay and container limits match the Linux study
above. The new Rust release fixture SHA-256 was
`074cb7d8c1c757c21429bf640c5065eb14ead8b3f91ed6fb6db8ccbebb53b94b`.
The maximum observed change in clock offset was 1 ms.

| Slots | Median timely replies/s | Median successful p99 ms | Median CPU µs/delivery | Median end RSS KiB |
| ---: | ---: | ---: | ---: | ---: |
| 8 | 455.28 | 44.99 | 62.09 | 704 |
| 16 | 745.31 | 45.16 | 38.78 | 700 |

| Slots | Delivered | Deadline | Cancelled | Rejected |
| ---: | ---: | ---: | ---: | ---: |
| 8 | 46,089 | 1,385 | 539 | 51,987 |
| 16 | 75,139 | 2,719 | 1,140 | 21,002 |

The median paired delivery ratio was 1.630× (95% bootstrap interval
1.618–1.644). The largest successful phase p99 was 66.16 ms.
Sixteen slots met the rule for this fixture. Total median service CPU
time rose slightly from 0.143 to 0.146 seconds per trial. More calls
finished within the deadline, lowering CPU cost per timely reply.

Wider admission also let more stalled and cancelled calls enter.
Deadline outcomes rose from 1.385% to 2.719% of all arrivals. Check
upstream concurrency, cancellation safety and per-call memory before
raising the limit. These short local trials simulate I/O. They do not
measure an external service or change any library defaults.

## Dynamic borrowing and a bounded peer queue

[Study #66](https://github.com/chrysaor/yuzuriha/issues/66) keeps the
[slot sizing fixture](#high-load-slot-sizing-on-linux) at 16 slots and
1,000 arrivals/s. Each randomized round includes three configurations.

- `slots16` allows both tenants to borrow up to the full pool.
- `dynamic16` caps new grants for tenant 0 at its eight-slot base
  whenever one of its active calls reaches 20 ms. Existing calls keep
  their grants. Tenant 1 keeps fixed borrowing.
- `peer16x8` adds eight waiting entries for tenant 1 to `dynamic16`.
  Tenant 0 still has no queue. Requests keep the original 100 ms
  deadline throughout admission and execution.

The host chooses tenant 1 as the priority peer in advance. Only tenant
0 gets simulated stalls and slow consumption. This is an asymmetric
configuration, so check both tenants before recommending it. The queue
must reduce deadline outcomes without raising rejections or reducing
either tenant's timely replies relative to fixed admission. The lower
95% paired bootstrap bound for the delivery ratio must reach 0.99.

Use the same pinned images and the separate Linux generator. Each
trial checks its service configuration before warmup. The queued
protocol includes a host-side wait in microseconds from submission
to operation entry, or elapsed time through expiry before entry.
Immediate rejections carry zero. This includes scheduling delay and
differs from the crate's queue residence measurement.

```sh
make load-linux-peer > target/peer.jsonl
node bench/workers/load/sustained.mjs --linux-peer < target/peer.jsonl > target/peer-summary.jsonl
gzip -dc bench/workers/load/linux-peer.jsonl.gz | node bench/workers/load/sustained.mjs --linux-peer > /dev/null
```

### Peer queue results, 2026-12-24 KST

The [raw study](linux-peer.jsonl.gz) contains 60 complete trials in 20
randomized triples. All 300,000 arrivals had a validated outcome. No
trial was repeated. The host was an M3 Max running macOS 26.6.2 and
Colima (6 vCPUs, 16 GiB). The same pinned Alpine images and CPU
affinity as #64 applied. Each container had a one-vCPU quota and
256 MiB. The maximum calibrated clock shift was 1 ms. The release
fixture SHA-256 was
`4344842e2adfa0670a2a99caaac33b485537760ee5a81e24b9e4f50a432c1442`.

Medians across trials include drain in the delivery rate. Successful
p99 measures from scheduled arrival. CPU includes unsuccessful work.

| Policy | Timely replies/s | Successful p99 ms | CPU µs/delivery | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: |
| Fixed | 743.57 | 44.84 | 41.70 | 748 |
| Dynamic | 825.19 | 44.67 | 38.21 | 752 |
| Dynamic + peer queue | 828.96 | 44.41 | 39.14 | 752 |

| Policy | Tenant | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fixed | 0 | 43,174 | 2,705 | 1,175 | 10,946 |
| Fixed | 1 | 31,426 | 0 | 0 | 10,574 |
| Dynamic | 0 | 41,155 | 1,590 | 799 | 14,456 |
| Dynamic | 1 | 41,467 | 0 | 0 | 533 |
| Dynamic + peer queue | 0 | 41,104 | 1,589 | 752 | 14,555 |
| Dynamic + peer queue | 1 | 41,889 | 0 | 0 | 111 |

Compared with fixed admission, the median paired delivery ratio was
1.109× for dynamic borrowing (95% bootstrap interval 1.105–1.111)
and 1.115× with the peer queue (1.108–1.119). Adding the queue to
dynamic borrowing alone yielded 1.0046× (1.0025–1.0060). The median
trial p99 of tenant 1 admission wait was 110.5 µs with the queue.

The combined policy missed the adoption rule. It reduced total deadline
outcomes from 2,705 to 1,589 and rejections from 21,520 to 14,666.
Tenant 1 gained 10,463 timely deliveries while tenant 0 lost 2,070.
The gain mostly came from limiting borrowing. Hosts should weigh the
cost to tenant 0 before choosing this priority arrangement. These short
simulated I/O trials do not change any library default.

## Symmetric borrowing at 16 slots

[Study #67](https://github.com/chrysaor/yuzuriha/issues/67) removes the
designated priority peer from #66. The two tenants each have an
eight-slot base, equal weight and the same 16-slot maximum. The shared
pool and upstream both cap active calls at 16. All three configurations
use the [same five-phase workload](#high-load-slot-sizing-on-linux)
at 1,000 arrivals/s on the pinned Linux setup with a 100 ms deadline.

- `slots16` uses fixed borrowing and no queue.
- `symmetric` lets either tenant borrow idle capacity until its oldest
  active grant reaches 50 ms. It then restricts new grants for that
  tenant to its base. Existing calls continue.
- `symmetric4` applies the same rule with four waiting entries per
  tenant. Promotion rechecks eligibility and keeps the original deadline.

The threshold is above the nominal 40 ms slow consumer operation and
below the deadline for a stalled lookup. The fixture still assigns
stalls and slow consumption to tenant 0. The [paused-clock test](../../../tests/policy.rs)
swaps the borrowing tenant, checks both queue limits, and verifies that
releasing the oldest grant restores borrowing without polling the work.

```sh
make load-linux-symmetric > target/symmetric.jsonl
node bench/workers/load/sustained.mjs --linux-symmetric < target/symmetric.jsonl > target/symmetric-summary.jsonl
gzip -dc bench/workers/load/linux-symmetric.jsonl.gz | node bench/workers/load/sustained.mjs --linux-symmetric > /dev/null
```

Evaluate each candidate against the fixed arm of the same study.
Require at least as many timely deliveries for each tenant, fewer
deadlines, no increase in rejections and a lower 95% paired bootstrap
bound of at least 0.99 for the aggregate delivery ratio.

The [first attempt](linux-symmetric-pilot.jsonl.gz) stopped after five
rounds. All 75,000 replies arrived, but the fastest post-drain clock
probe for the queued arm of round 5 exceeded the 5 ms limit. The driver
discarded the invalid calibration and retained the failure. No comparative
estimate uses these trials.

The [second attempt](linux-symmetric-repeat.jsonl.gz) stopped after one
round. The fixed and unqueued dynamic arms returned 5,000 replies each.
The queued arm failed the 5 ms clock check before warmup. Both partial
studies remain separate from the comparison. The host was busy during
these attempts. The clock checks identify invalid timing without
attributing a cause.

### Symmetric results, 2026-12-24 KST

The [full comparison](linux-symmetric.jsonl.gz) ran on a fresh
[GitHub ARM64 runner](https://github.com/chrysaor/yuzuriha/actions/runs/51469581239)
(Ubuntu 24.04, Neoverse-N2, 16,324,080 KiB RAM). The
[manual workflow](../../../.github/workflows/symmetric.yml) pins the Rust
and Node image references, runs the identical workload and retains
partial output on failure. Both containers have one vCPU and 256 MiB
each, pinned to distinct virtual CPUs. Compare only within this runner.
The Rust binary SHA-256 was
`7f5e6afc49763e98c52d486fe55fe52234c5c369c2352826aab103821813fc0f`.

All 60 trials passed with 300,000 validated replies in 20 randomized
triples, no replacement trials and at most 1 ms calibrated clock drift.
Local replay reproduced the runner's compact summary byte for byte.
The table shows medians across 20 trials per configuration.

| Configuration | Timely replies/s | Successful p99 ms | CPU µs/delivery | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: |
| Fixed | 753.10 | 44.05 | 54.46 | 772 |
| Symmetric | 785.58 | 43.96 | 54.50 | 768 |
| Symmetric + four waiting each | 838.70 | 70.22 | 53.97 | 772 |

| Configuration | Tenant | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fixed | 0 | 43,479 | 2,716 | 968 | 10,837 |
| Fixed | 1 | 32,283 | 0 | 0 | 9,717 |
| Symmetric | 0 | 43,137 | 2,111 | 883 | 11,869 |
| Symmetric | 1 | 36,157 | 0 | 0 | 5,843 |
| Symmetric + four waiting each | 0 | 42,910 | 2,541 | 874 | 11,675 |
| Symmetric + four waiting each | 1 | 41,748 | 0 | 0 | 252 |

The median paired delivery ratio versus fixed was 1.046× without
waiting (95% bootstrap interval 1.038–1.055) and 1.114× with waiting
(1.107–1.120). Both missed the per-tenant rule. Without waiting, all
342 lost tenant 0 deliveries occurred in recovery. With waiting, tenant
0 gained 39 in recovery but lost 608 during slow consumption. Median
trial p99 admission wait including expiry was 78.51 ms for tenant 0
and 7.81 ms for tenant 1. Identical queue capacities still yield very
different waits. Keep library defaults unchanged.

## Reserving time for execution

[Study #68](https://github.com/chrysaor/yuzuriha/issues/68) keeps the
symmetric four-entry queues, 16 shared slots and 50 ms borrowing threshold
of #67. Compare the original 100 ms deadline with two host policies that
stop waiting when 15 or 45 ms remain. Neither policy reads the simulated
job type. The first allows time for a nominal 10 ms lookup plus margin.
The second also allows time for 30 ms of slow consumption.

The host rejects arrivals already inside the reserve. For admitted
requests, a timer drops a still-waiting ticket at the cutoff and an entry
check covers late polling after promotion. No lookup starts at or beyond
the cutoff. Once work starts, it keeps the original deadline. A budget
refusal arriving before the caller deadline counts as a rejection.
A late response counts as a deadline outcome. The separate budget count
identifies the reason and must not be added to the terminal totals.
Admission time includes executor delay and time through refusal or expiry
for jobs that never start.

Run the [manual workflow](../../../.github/workflows/symmetric.yml)
with `study=reserve`, or use the pinned Linux setup above.

```sh
make load-linux-reserve > target/reserve.jsonl
node bench/workers/load/sustained.mjs --linux-reserve < target/reserve.jsonl > target/reserve-summary.jsonl
```

Each of 20 randomized triples uses five one-second phases at 1,000
arrivals/s. Favor a reserve only with fewer deadlines, no increase in
combined deadline and rejection outcomes, no loss of timely replies
for either tenant and a lower paired 95% delivery ratio bound of at
least 0.99. This experiment changes the benchmark host only.

### Execution reserve results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51472870055)
used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2 vCPUs and
16,324,084 KiB of RAM. The same pinned Linux images, separate generator
and service CPU affinities, and 256 MiB container limits as #67 applied.
Rust release fixture SHA-256
`9ce25e0433ea733fc2ed660585856dd13ef37540943a44c5c7d659ef19a8122b`.

The [raw data](linux-reserve.jsonl.gz) covers 300,000 arrivals in 60
complete trials with no replacements. Maximum clock offset change was
1 ms. Local replay matched the runner summary byte for byte. To replay,
pipe `gzip -dc bench/workers/load/linux-reserve.jsonl.gz` into
`node bench/workers/load/sustained.mjs --linux-reserve`.

Medians across trials. Successful p99 starts at scheduled arrival.
Wait p99 includes the time until operation entry, refusal or expiry.

| Reserve | Timely replies/s | Successful p99 ms | Tenant 0 / 1 wait p99 ms | CPU µs/delivery | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| None | 838.87 | 70.59 | 78.51 / 7.82 | 54.83 | 784 |
| 15 ms | 839.31 | 70.59 | 79.16 / 7.63 | 54.97 | 784 |
| 45 ms | 837.84 | 70.30 | 54.70 / 6.70 | 55.29 | 784 |

| Reserve | Tenant | Delivered | Deadline | Cancelled | Rejected | Of which budget refusals |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| None | 0 | 42,934 | 2,540 | 874 | 11,652 | 0 |
| None | 1 | 41,743 | 0 | 0 | 257 | 0 |
| 15 ms | 0 | 42,912 | 2,533 | 867 | 11,688 | 0 |
| 15 ms | 1 | 41,789 | 0 | 0 | 211 | 0 |
| 45 ms | 0 | 42,714 | 2,225 | 777 | 12,284 | 774 |
| 45 ms | 1 | 41,897 | 0 | 0 | 103 | 0 |

The 15 ms reserve never triggered. Its median paired delivery ratio
was 1.00028 (95% bootstrap interval 0.99943–1.00191), with 22 fewer
timely deliveries for tenant 0. The 45 ms ratio was 0.99887
(0.99708–1.00025). All 774 budget refusals reached the caller before
the deadline. Compared with no reserve, deadlines fell by 315 but
rejections rose by 478. Combined losses increased by 163 and tenant 0
lost 220 timely replies. Neither reserve passed the adoption criteria.
These counts compare separate trials and cannot identify the outcome
of any individual request under another policy.

### Where the rejections occurred

In the #68 no-reserve arm, each phase had 20,000 arrivals across 20 trials.

| Phase | Delivered | Deadline | Cancelled | Rejected |
| --- | ---: | ---: | ---: | ---: |
| Normal | 20,000 | 0 | 0 | 0 |
| Skew | 20,000 | 0 | 0 | 0 |
| Stall | 9,787 | 2,540 | 874 | 6,799 |
| Recovery | 19,825 | 0 | 0 | 175 |
| Slow consumer | 15,065 | 0 | 0 | 4,935 |

Stalled lookups hold slots until cancellation or deadline. Slow consumers
hold them through acknowledgement. Even ignoring timer overhead, the slow
phase needs an average of 500 × 0.040 + 500 × 0.010 = 25 concurrent slots
to keep pace, against 16 available. Each tenant can queue four more calls.
When immediate admission and queueing both fail the fixture reports a
rejection. HTTP status selection belongs to the embedding service.

## Per-API execution reserves

For #69 run `make load-linux-learned > target/learned.jsonl` and then
`node bench/workers/load/sustained.mjs --linux-learned < target/learned.jsonl`.
Use the #68 protocol, resource limits and adoption criteria above, with
20 randomized triples at 1,000 arrivals/s and a 100 ms scheduled deadline.
The three arms share a new workload, so compare only within this study.
Each block of eight request IDs alternates between two simulated APIs
with 5 and 20 ms lookup timers. Both routes can use all 16 shared slots.
The extra 30 ms consumer hold, cancellations and stalls still apply.

Compare no reserve, 25 ms fixed and an estimate per API. Snapshot the
reserve on arrival and record it even for a full queue. Start at 25 ms.
The standard warmup request (ID 999998) samples the second API. The first
successful lookup initializes its API's mean, then each new lookup gets
weight 1/8. Measure elapsed microseconds during lookup only, clipped to
1–100,000. Round the mean up to milliseconds, add 5 ms and cap at 45 ms.
Only the wait cutoff changes. The estimator sees neither the scenario
nor future latency. It cannot learn from unfinished lookups or predict
slow consumers. This host experiment makes no runtime API changes.

The [first preflight](https://github.com/chrysaor/yuzuriha/actions/runs/51476559065)
failed before sending any measured requests. The worker returned the
command-line prefix on all three policy names. Keep the [failed
handshakes](linux-learned-preflight.jsonl.gz) separate and restart the
entire study after testing the worker protocol locally.

### Per-API results, 2026-12-24 KST

The [complete ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51477566184)
at `5e170e4` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,084 KiB RAM. The service and generator ran on separate
cores (0 and 1), each with 256 MiB, using the pinned #68 images.
Release fixture SHA-256
`1dec0e3e9a752e7ee553da31a1df0a1b882ed0efacbd6a8abc24953b8d0c6826`.
Maximum clock offset change was 1 ms. All 60 trials completed. Local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-learned.jsonl.gz | node bench/workers/load/sustained.mjs --linux-learned
```

Each arm received 100,000 arrivals. Rates and successful p99 are medians
of trial statistics. Rejections include timely budget refusals.

| Policy | Timely replies/s | p99 ms | Delivered | Deadline | Cancelled | Rejected | Budget refusals |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| None | 829.13 | 71.63 | 83,798 | 2,395 | 839 | 12,968 | 0 |
| Fixed | 826.02 | 71.83 | 83,478 | 2,296 | 758 | 13,468 | 330 |
| Learned | 825.32 | 71.73 | 83,408 | 2,347 | 805 | 13,440 | 250 |

The median of trial median reserves was 11.5 ms for the 5 ms API and
26 ms for the 20 ms API. Compared with no reserve, learned reserves lost
368 timely replies for tenant 0 and 22 for tenant 1. Deadlines fell by
48 while rejections increased by 472. Recovery accounted for 406 extra
rejections (265 to 671), including only nine direct budget refusals.
The trace cannot establish why individual slots stayed occupied.
Neither normal nor skew had any rejections in any arm.

Paired median delivery ratios against no reserve were 0.99567 (95%
bootstrap interval 0.99452–0.99676) for fixed and 0.99528
(0.99398–0.99656) for learned. Combined deadline and rejection counts
rose by 401 and 424 respectively. Neither policy passed. Keep both
experimental. These synthetic timers measure a particular overload
pattern and cannot establish production capacity.

## Release network grants before consumer acknowledgement

For #70 run `make load-linux-split > target/split.jsonl`, then
`node bench/workers/load/sustained.mjs --linux-split < target/split.jsonl`.
Use the #69 two-API workload and limits with no execution reserve.
Run 20 randomized triples at 1,000 arrivals/s across five one-second
phases. All phases use the original scheduled 100 ms deadline.

* `apiBase` holds one of 16 network grants through consumer acknowledgement.
* `split16` keeps the same network limits and returns the grant after the
  complete fixed-size lookup, before the extra 30 ms consumer delay.
* `split32` also doubles the network pool, route caps and tenant bases.
  This changes exposure to outstanding upstream calls.

Both split arms use [the example's helper](../../../examples/split/stages.rs).
Reserve one of 32 fixed-size results per tenant before network admission
and retain it through delivery. Count a full result budget as a rejection.
The shared CPU permit covers only a synchronous identity operation on
the single service thread. This measures grant lifetime under simulated
I/O and consumer delays, not CPU-heavy processing or V8 throughput.
Each tenant can still queue four calls. Require fewer rejections, no
increase in deadlines, no loss of either tenant's timely deliveries
and a paired delivery ratio lower 95% bound of at least 0.99 against
the baseline. Report end RSS separately from peak memory.

### Split results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51481188322)
at `28155ba` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-V3
vCPUs and 16,324,036 KiB RAM. The pinned #69 images ran on separate
cores (service 0, generator 1), limited to 256 MiB each. Release fixture
SHA-256 `82cc7b12e0457dc5b00032ec360cf7b6c59cdb17aea9f9cbc01832fc488593d2`.
Maximum clock offset change was 1 ms. Local replay of all 60 trials
matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-split.jsonl.gz | node bench/workers/load/sustained.mjs --linux-split
```

Each arm received 100,000 arrivals. Rates, successful p99 and final
service RSS are medians across 20 trials. Peak RSS was not sampled.

| Policy | Timely replies/s | p99 ms | Delivered T0 / T1 | Deadline | Cancelled | Rejected | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| apiBase | 829.53 | 71.40 | 42,086 / 41,743 | 2,395 | 841 | 12,935 | 848 |
| split16 | 887.33 | 53.38 | 47,703 / 41,764 | 2,395 | 835 | 7,303 | 852 |
| split32 | 887.44 | 53.38 | 47,507 / 42,000 | 4,205 | 1,462 | 4,826 | 852 |

| Rejections | Normal | Skew | Stall | Recovery | Slow consumer |
| --- | ---: | ---: | ---: | ---: | ---: |
| apiBase | 0 | 0 | 7,018 | 267 | 5,650 |
| split16 | 0 | 0 | 7,007 | 296 | 0 |
| split32 | 0 | 0 | 4,333 | 493 | 0 |

Only split16 met all criteria. At the same network limit, total rejections
fell 43.5% and timely deliveries rose by 5,638. The paired median delivery
ratio was 1.06944 (95% bootstrap interval 1.06718–1.07196). Slow consumer
p99 fell from 79.26 to 53.85 ms. Releasing grants after a complete read
cannot free a lookup that is still stalled.

The split32 ratio against baseline was 1.06991 (1.06794–1.07190).
Compared with split16, admitting more work yielded 40 more timely replies,
1,810 more deadlines and 627 more cancellations. The paired delivery
ratio against split16 was 0.99994 (0.99934–1.00094). Prefer split16 for
this workload. These results do not establish a universal pool size.

## Healthy tenant during stalls

For #71 run `make load-linux-stalls > target/stalls.jsonl` followed by
`node bench/workers/load/sustained.mjs --linux-stalls < target/stalls.jsonl`.
Repeat the #70 trace in 20 randomized blocks with the same 100 ms deadline,
separate CPU and network grants, 5 and 20 ms simulated APIs, four waiters
for tenant 0 and a 50 ms borrowing threshold. Each worker reports its
limits before traffic. Replay checks them and reports each tenant by phase.

| Arm | Network slots | Tenant 1 queue | Fixed-size results per tenant |
| --- | ---: | ---: | ---: |
| split16 | 16 | 4 | 32 |
| peerWait16 | 16 | 16 | 32 |
| split2048 | 2,048 | 4 | 2,052 |

Tenant 1 is the healthy peer. In the stall phase all 10,000 tenant 0
requests across the 20 trials either stall indefinitely or request
cancellation after dispatch. They cannot deliver a successful response.
The injected fault follows the tenant across both APIs. It does not
model an outage of one shared API. A larger peer queue is configured
in advance, without inspecting the outcome of individual requests.

Favor peerWait16 only if tenant 1 rejections fall, total rejections
and deadlines do not increase, neither tenant loses timely deliveries
and the lower 95% paired delivery ratio bound is at least 0.99.
The wide arm is diagnostic. It also raises the result limit to cover a
full pool plus four queued calls per tenant. At 1,000 arrivals/s only
100 arrivals are scheduled per deadline window. This cannot measure
capacity at saturation of 2,048 slots.

### Healthy peer results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51496767801)
at `12b0f9b` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,080 KiB RAM. The service and generator used the pinned
#70 images on separate cores (0 and 1), each limited to 256 MiB.
Release fixture SHA-256
`a95ec63f609923619e13225c7251daa92bbe200db578ae869c7bffd09480f30f`.
Maximum clock offset change was 1 ms. All 60 trials completed and local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-stalls.jsonl.gz | node bench/workers/load/sustained.mjs --linux-stalls
```

Each arm received 100,000 arrivals. Timely rates, successful p99 and
final service RSS are trial medians. Final RSS does not measure peak use.

| Arm | Timely/s | p99 ms | Delivered T0 / T1 | Deadline | Cancelled | Rejected T0 / T1 | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| split16 | 887.68 | 53.97 | 47,774 / 41,712 | 2,371 | 849 | 7,006 / 288 | 852 |
| peerWait16 | 887.33 | 53.95 | 47,579 / 42,000 | 2,404 | 840 | 7,177 / 0 | 856 |
| split2048 | 892.30 | 53.81 | 48,000 / 42,000 | 7,500 | 2,500 | 0 / 0 | 848 |

All 288 baseline peer rejections occurred during the stall. Increasing
only the peer queue eliminated them, but tenant 0 recovery deliveries
fell from 9,774 to 9,579 of 10,000. Total deadlines rose by 33.
The median paired delivery ratio was 1.00096 (95% bootstrap interval
0.99905–1.00292). The larger peer queue failed the adoption criteria.

The wide reference delivered all 90,000 calls capable of success.
The other 10,000 calls were deliberately stalled or cancelled. None
was rejected. Its paired ratio against split16 was 1.00521
(1.00445–1.00586). This workload cannot identify the smallest adequate
pool or justify 2,048 concurrent calls to a real upstream. Keep limits
specific to the upstream and host budget.

## Equal queues during stalls and recovery

For #72 run `make load-linux-equal > target/equal.jsonl` and then
`node bench/workers/load/sustained.mjs --linux-equal < target/equal.jsonl`.
Keep #71's two simulated APIs, 1,000 scheduled arrivals/s, 100 ms
deadline, 16 shared network slots, base of eight per tenant, 50 ms
borrowing threshold and 32 fixed-size results per tenant. Vary only
the queue bound for both tenants together. Twenty randomized triples
compare four waiters each (split16), six (equal6) and eight (equal8).
No configuration needs advance knowledge of which tenant will stall.

Compare each candidate to split16 in the same run. Require fewer
tenant 1 rejections during the stall, at least as many tenant 0
deliveries in recovery and no loss of timely deliveries for either
tenant across all phases. Also require no increase in total rejections
or deadline misses and a paired delivery ratio lower 95% bound of at
least 0.99. Separate the 10,000 deliberately stalled or cancelled
tenant 0 calls from the 90,000 calls capable of success. A longer
queue may turn refusals into timeouts without delivering more work.

### Equal queue results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51501798188)
at `6cf6ece` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,120 KiB RAM. The pinned #71 images used separate cores
(service 0, generator 1) with 256 MiB each. Release fixture SHA-256
`d2cc5c2e808119b8b7dc7fc623edb2237270307baf23a208d9a46de9995a5bb3`.
Maximum clock offset change was 1 ms. All 60 trials completed. Local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-equal.jsonl.gz | node bench/workers/load/sustained.mjs --linux-equal
```

Each arm received 100,000 scheduled arrivals. Timely rates, successful
recovery p99 and final service RSS are trial medians. Peak RSS was not sampled.

| Queue per tenant | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 887.51 | 47,724 / 41,764 | 7,269 | 2,379 | 864 | 26.34 | 852 |
| 6 | 889.65 | 47,720 / 41,999 | 6,690 | 2,653 | 938 | 31.79 | 856 |
| 8 | 889.77 | 47,763 / 41,996 | 6,283 | 2,920 | 1,038 | 39.83 | 852 |

Exclude only tenant 0 during the stall when counting the 90,000 calls
capable of success per arm. Each of the last two columns covers 10,000
calls within this subset.

| Queue | Eligible delivered | Eligible rejected | Eligible deadline | T1 stall rejections | T0 recovery deliveries |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4 | 89,488 | 511 | 1 | 236 | 9,724 |
| 6 | 89,719 | 281 | 0 | 1 | 9,720 |
| 8 | 89,759 | 241 | 0 | 4 | 9,763 |

Eight waiters reduced eligible rejections by 52.8% and added 271 timely
deliveries compared with four. Among the 10,000 injected faults, deadlines
rose from 2,378 to 2,920 and cancellations from 864 to 1,038. Total
deadlines therefore increased by 541. Recovery p99 also increased.
Six waiters added 274 total deadlines and lost four recovery deliveries.

The median paired delivery ratios against four were 1.00255 for six
(95% bootstrap interval 1.00093–1.00435) and 1.00348 for eight
(1.00081–1.00437). Neither met all predeclared criteria. Keep four as
the experimental baseline. These synthetic calls cannot establish a
production default or predict whether a real request will succeed.

## Tenant queues driven by live lookup age

For #73 run `make load-linux-live > target/live.jsonl` and then
`node bench/workers/load/sustained.mjs --linux-live < target/live.jsonl`.
Keep #72's 16 network slots, two simulated APIs, 32 fixed-size result
reservations per tenant, 100 ms deadline and 1,000 scheduled calls/s.
Randomize 20 triples of fixed four (split16), fixed eight (equal8)
and liveQueue. Apply the #72 criteria against fixed four. Compare
eligible refusals and recovery p99 against both controls.

The experimental host samples only the arriving tenant's oldest live
lookup before admission. At 50 ms or older, allow at most four new
and existing waiters combined, letting any excess drain without eviction.
Otherwise allow eight. Sample again on every arrival. Queued work has
no start time and delivery holds no lookup marker. Cancellation drops
the marker. The controller cannot see the request scenario or outcome.
The raw replies include the observed age in microseconds (zero when
idle) and selected limit. Replay checks the threshold and counts
arrivals under the lower limit by phase and tenant.

This check relies on one admission loop on a current-thread runtime
with both routes spanning the network pool. No task switch occurs
between inspecting the queue and submitting the job. A snapshot alone
cannot enforce an atomic bound across multiple producers. The fixed
eight-place pool queue remains the hard limit. No runtime API changes.

### Live queue results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51509315454)
at `c5d4ca8` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,084 KiB RAM. The pinned #72 images used separate cores
(service 0, generator 1) with 256 MiB each. Release fixture SHA-256
`b25374539864661e81507fc8a5b60fdb5f28f4d06e156a0749990f2bb7bf1b54`.
Maximum clock offset change was 1 ms. All 60 trials completed. Local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-live.jsonl.gz | node bench/workers/load/sustained.mjs --linux-live
```

Each arm received 100,000 arrivals. Rates, successful recovery p99 and
final service RSS are trial medians. Final RSS does not measure peak use.

| Queue | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 887.90 | 47,774 / 41,746 | 7,257 | 2,379 | 844 | 26.45 | 916 |
| 8 | 890.09 | 47,760 / 41,995 | 6,290 | 2,913 | 1,042 | 36.95 | 920 |
| Live | 886.34 | 47,385 / 41,995 | 6,780 | 2,844 | 996 | 27.96 | 924 |

Exclude only the 10,000 injected stalls and cancellations for tenant 0
when counting calls capable of success. Each of the last two columns
covers 10,000 arrivals within the remaining 90,000.

| Queue | Eligible delivered | Eligible rejected | Eligible deadline | T1 stall rejections | T0 recovery deliveries |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4 | 89,520 | 480 | 0 | 254 | 9,774 |
| 8 | 89,755 | 241 | 4 | 5 | 9,760 |
| Live | 89,380 | 620 | 0 | 5 | 9,385 |

The live limit fell to four for 5,537 arrivals during the tenant 0
stall and 669 during its recovery. It stayed at eight for every tenant 1
arrival. Of the 615 tenant 0 recovery rejections, 589 occurred under the
lower limit and 26 under the higher one. These counts describe observed
limits and do not establish what would have happened to each request
under another policy.

Compared with four, the live queue gained 249 timely peer deliveries
during the fault but lost 389 deliveries during recovery. Total deadlines
rose by 465. Median paired delivery ratios against four were 0.99798
for live (95% bootstrap interval 0.99683–0.99988) and 1.00223 for eight
(1.00110–1.00344). Live against eight was 0.99454 (0.99425–0.99702).
Neither candidate passed all criteria. Keep the fixed four baseline.
A slow outstanding lookup can outlast the fault and constrain new,
healthy requests during recovery.

## Restore queue capacity on a fresh success

For #74 run `make load-linux-fresh > target/fresh.jsonl` followed by
`node bench/workers/load/sustained.mjs --linux-fresh < target/fresh.jsonl`.
Use #73's workload, 16 network slots, 1,000 scheduled calls/s, 100 ms
deadline and the same #72 criteria against split16. Randomize 20 triples
of split16, liveQueue and freshQueue. Compare recovery deliveries, recovery
p99, eligible rejections and deadlines with liveQueue within the same run.

FreshQueue opens a separate signal per tenant when the sampled queue
limit falls to four. Only calls admitted under that signal can set it.
The first successful lookup taking less than 50 ms and completing before
its original deadline supplies its start time. At the next arrival for
that tenant, discard observations that started before that lookup.
Keep all tickets, deadlines and borrowing limits. Newer lookups remain
visible and can constrain the queue again. Natural recovery retires the
signal so a late completion cannot reopen a later incident.

The last reply field is zero unless this decision reopens the queue
while slow work remains. Otherwise it is the source request ID plus one.
The reported age reflects the retained observations. Replay checks
source identity, order, tenant and limits. It cannot infer internal
lookup completion time from the later consumer acknowledgement.
Count actual overrides separately. An arrival stream with no overrides
does not demonstrate a benefit from the signal.

### Fresh success results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51521877530)
at `2ce7874` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-V3
vCPUs and 16,324,080 KiB RAM. The pinned #73 images ran on separate
cores (service 0, generator 1) with 256 MiB each. Release fixture SHA-256
`0b28149d6c2328bc6ad73f66721bd914e75cce0befe1206c2d0473bf0eeb8961`.
Maximum clock offset change was 1 ms. All 60 trials completed. Local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-fresh.jsonl.gz | node bench/workers/load/sustained.mjs --linux-fresh
```

Each arm received 100,000 arrivals. Rates, successful recovery p99 and
final service RSS are trial medians. Final RSS does not measure peak use.

| Queue | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 888.33 | 47,799 / 41,751 | 7,220 | 2,373 | 857 | 27.73 | 852 |
| Live | 885.74 | 47,367 / 41,983 | 6,793 | 2,862 | 995 | 27.99 | 860 |
| Fresh | 885.85 | 47,347 / 41,991 | 6,801 | 2,860 | 1,001 | 27.50 | 860 |

Exclude the 10,000 injected stalls and cancellations for tenant 0 when
counting eligible calls. All deadline misses were in this injected group.

| Queue | Eligible delivered | Eligible rejected | T1 stall rejections | T0 recovery deliveries |
| --- | ---: | ---: | ---: | ---: |
| 4 | 89,550 | 450 | 249 | 9,799 |
| Live | 89,350 | 650 | 15 | 9,367 |
| Fresh | 89,338 | 662 | 9 | 9,347 |

No fresh signal reopened a queue in any of the 20 trials. During
recovery, 673 tenant 0 arrivals saw the lower limit, 594 were rejected
and 79 delivered. In each trial the generator observed the first
success among those arrivals 3.74–23.84 ms after sending the last
one under the lower limit. These are generator timestamps. The worker
reported no override, so differences from liveQueue cannot be attributed
to early reopening.

Median paired delivery ratios against four were 0.99724 for live
(95% bootstrap interval 0.99639–0.99805) and 0.99737 for fresh
(0.99659–0.99820). Fresh against live was 0.99977 (0.99933–1.00045).
Neither passed all criteria. Keep four as the experimental baseline.
The trace does not establish how often a fresh success could help
during a partial outage with more available network capacity.

## Per-API circuit breaker

For #75 run `make load-linux-breaker > target/breaker.jsonl` and then
`node bench/workers/load/sustained.mjs --linux-breaker < target/breaker.jsonl`.
Keep 16 network slots, base eight per tenant, four waiters and 32 result
reservations per tenant. Use 20 randomized triples at 1,000 arrivals/s
and a scheduled 100 ms deadline. Each trial has five one-second phases.

This fault follows API 1 across **both tenants**. Routing alternates
every eight request IDs. In the fault phase, API 0 has 504 normal calls
(5 ms). All 496 API 1 calls stall, including 124 that cancel 5 ms after
dispatch. API 1 otherwise takes 20 ms. Only the 496 injected calls are
excluded from the eligible subset. Compare within this run because the
fault scope differs from #74.

* apiShared lets either API use all 16 slots.
* apiCap limits API 1 to 12 across tenants, leaving four for API 0.
* apiBreaker uses those same caps plus an independent breaker per API.

The [breaker](../../../src/circuit.rs) counts three consecutive
dispatched deadline failures in completion order. A network success resets
the count. Queue expiry, cancellation, rejection and consumer delays do
not count. A dispatched call inherits the remaining deadline, so prior
queueing can still affect its outcome. After opening, reject new calls to
that API for 25 ms. Allow one real request to probe while others remain
blocked. Success closes the circuit and a dispatched timeout opens it
again. An abandoned probe releases the reservation for a new arrival.
Existing work runs to completion, cancellation or expiry. Ignore stale
completions after a state transition. No retries or synthetic requests.

Record each decision before admission. A probe can still fail admission.
Count timely breaker refusals as rejections, and report all blocked
decisions separately. Compare the breaker with both controls and the
cap with sharing. Require fewer API 0 rejections during the fault, no
increase in eligible rejections or total deadlines, no loss of API 1
recovery deliveries or either tenant's total deliveries and a paired
delivery ratio lower 95% bound of at least 0.99. This experiment changes
no library defaults.

### Circuit breaker results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51525128762)
at `950cdf4` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,080 KiB RAM. The pinned #74 images ran on separate
cores (service 0, generator 1) with 256 MiB each. Release fixture SHA-256
`c93c18f6e8fa5b55db900fbb69cb35a0bb3d686d04c3e584d960eed1608ce1d2`.
Maximum clock offset change was 1 ms. All 60 trials completed. Local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-breaker.jsonl.gz | node bench/workers/load/sustained.mjs --linux-breaker
```

Each arm received 100,000 arrivals. Rates, successful recovery p99 and
final service RSS are trial medians. Final RSS does not measure peak use.

| Policy | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Shared | 839.91 | 50,321 / 34,399 | 10,891 | 3,296 | 1,093 | 29.53 | 874 |
| Cap | 869.28 | 51,792 / 35,923 | 7,843 | 3,443 | 999 | 43.10 | 872 |
| Cap + breaker | 884.80 | 52,619 / 36,636 | 10,087 | 524 | 134 | 24.43 | 872 |

The eligible subset excludes 9,920 fault injections per arm. All deadline
misses and cancellations occurred in the injected group. The last two
columns each cover 10,080 eligible arrivals.

| Policy | Eligible delivered | Eligible rejected | Healthy API rejections during outage | Affected API deliveries during recovery |
| --- | ---: | ---: | ---: | ---: |
| Shared | 84,720 | 5,360 | 4,863 | 9,782 |
| Cap | 87,715 | 2,365 | 1,832 | 9,670 |
| Cap + breaker | 89,255 | 825 | 238 | 9,493 |

The breaker blocked 8,670 injected calls and 587 recovery calls, all
on API 1. Its 142 outage probes ended in 140 deadlines and two
cancellations. Each trial had one successful recovery probe. API 0 saw
no circuit blocks. Its 238 outage rejections still count against the
host. Compared with the cap alone, the breaker added 1,540 timely
deliveries but also 2,244 total rejections. A faster refusal during a
fault does not establish a successful delivery.

Median paired delivery ratios were 1.03515 for cap against shared
(95% bootstrap interval 1.03436–1.03553), 1.05320 for cap plus breaker
against shared (1.05199–1.05411) and 1.01761 for cap plus breaker
against cap (1.01638–1.01866). The breaker reduced healthy API
rejections during the outage by 95.1% against sharing, but API 1 lost
289 recovery deliveries against sharing and 177 against the cap.
Neither variant passed all criteria. Keep the breaker experimental.
A shared breaker assumes a common upstream failure domain. Tenant-specific
faults need separate evaluation before sharing state across tenants.

## Bounded waiting behind an open circuit

For #76 run `make load-linux-hold > target/hold.jsonl` and then
`node bench/workers/load/sustained.mjs --linux-hold < target/hold.jsonl`.
Use the #75 two-API outage, 16 shared slots, API 1 cap of 12, four
pool waiters and 32 result reservations per tenant. Run 20 randomized
triples at 1,000 arrivals/s. Compare immediate refusal (apiBreaker)
with four (hold4) or eight (hold8) additional waiting places per
tenant per API. Only the benchmark host changes.

Requests denied by the breaker can reserve a place synchronously in
a per-API FIFO, subject to their own tenant limit. Each holds a bounded
result reservation but no network or CPU grant. Wait at most 50 ms
within the original scheduled 100 ms deadline. The queue cannot
trigger a probe. As in #75, one new arrival after cooldown may probe
even when the FIFO is full. A successful probe wakes the head. Each
waiter releases its turn after synchronous pool admission or on drop.
New arrivals cannot bypass the drain. Completion order can differ.
A failed probe keeps the circuit open. No request is retried.

Record full queues as `full`, hold expiry as `holdEnd` and attempted
pool admission after release as `resumed`. A resumed request can still
fail pool admission or miss its deadline. Count timely refusals as
rejections and every late outcome as a deadline. The scenario is fixed
at scheduled arrival, so a held fault injection still stalls or cancels
if dispatched after recovery. Report actual deliveries separately.

Against immediate refusal, require fewer eligible rejections, more
API 1 recovery deliveries, no increase in API 0 outage rejections or
total deadlines, no loss of either tenant's timely deliveries and a
paired delivery ratio lower 95% bound of at least 0.99. Report p99 of
successful recovery calls and waiting costs even if these criteria pass.

### Bounded circuit waiting results, 2026-12-24 KST

The [ARM64 run](https://github.com/chrysaor/yuzuriha/actions/runs/51529872135)
at `9902f2a` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-V3
vCPUs and 16,324,084 KiB RAM. The pinned #75 images ran on separate
cores (service 0, generator 1) with 256 MiB each. Release fixture SHA-256
`4cbece19d22bb39dd03bbef56f5368fb18f84e8ad132e75e3347b400819dc296`.
Maximum clock offset change was 1 ms. All 60 trials completed. Local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-hold.jsonl.gz | node bench/workers/load/sustained.mjs --linux-hold
```

Each arm received 100,000 arrivals. Rates, recovery p99 for successful
calls and final service RSS are trial medians. Peak RSS was not sampled.

| Places | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms | Final RSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| None | 885.23 | 52,647 / 36,648 | 10,050 | 525 | 130 | 24.05 | 938 |
| 4 | 886.81 | 52,726 / 36,725 | 9,894 | 524 | 131 | 30.43 | 986 |
| 8 | 886.89 | 52,716 / 36,740 | 9,886 | 527 | 131 | 44.56 | 980 |

Exclude the 9,920 injected faults per arm for the eligible subset.
All deadline misses and cancellations were among injected faults.
The last two columns each cover 10,080 eligible arrivals.

| Places | Eligible delivered | Eligible rejected | Healthy API rejections during outage | Affected API deliveries during recovery |
| --- | ---: | ---: | ---: | ---: |
| None | 89,295 | 785 | 206 | 9,501 |
| 4 | 89,451 | 629 | 213 | 9,664 |
| 8 | 89,456 | 624 | 209 | 9,692 |

Of 2,743 calls held with four places, 2,593 expired at the hold limit
and 150 resumed and delivered. With eight, 5,145 of 5,455 expired and
310 resumed and delivered. Full queues immediately refused another
6,497 and 3,793 calls respectively. Hold expiry was a rejection in
every case, with median observed waits of 51.01 and 50.99 ms including
timer scheduling. Median waits until dispatch for resumed calls were
33.26 and 25.57 ms. All resumed deliveries occurred during recovery.
Gross resumed counts cannot be treated as incremental deliveries.
Eight places also saw 27 healthy API rejections during recovery,
compared with zero for four and immediate refusal.

Paired median delivery ratios against immediate refusal were 1.00173
for four (95% bootstrap interval 1.00144–1.00217) and 1.00190 for eight
(1.00114–1.00234). Eight against four was 1.00011 (0.99942–1.00051).
Both improved eligible deliveries but missed the healthy API rejection
criterion. Eight also added two deadlines. The small count differences
do not establish a causal regression. Keep the experiment host-only.

### Waiting only during a half-open probe

For #77 run `make load-linux-probe > target/probe.jsonl` followed by
`node bench/workers/load/sustained.mjs --linux-probe < target/probe.jsonl`.
Repeat the #76 workload and acceptance criteria in 20 randomized triples
of immediate refusal, continuous four-place waiting and `probe4`.
The last policy admits up to four waiters per tenant and API only while
a real probe is outstanding. Cooldown and arrivals during FIFO drain
return `blocked`. A full queue returns `full`. A failed or dropped probe
detaches its waiters immediately and wakes them outside the lock
(`probeEnd`). A successful probe releases the FIFO for admission. The
50 ms hold limit and original 100 ms deadline still apply. No retries.
Compare both candidates against immediate refusal and report the
paired comparison between waiting policies separately.

### Half-open waiting results, 2026-12-24 KST

[ARM64 run 51536691438](https://github.com/chrysaor/yuzuriha/actions/runs/51536691438)
at `fcad865` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,084 KiB RAM. The pinned images ran the service on core 0
and generator on core 1 with 256 MiB each. Release fixture SHA-256
`819587ebf5b80e051712542dbc46542d500db7939b83a96dcf286ff97c42343f`.
Maximum clock offset change was 1 ms. All 60 trials completed and local
replay matched the runner summary byte for byte.

```sh
gzip -dc bench/workers/load/linux-probe.jsonl.gz | node bench/workers/load/sustained.mjs --linux-probe
```

Each policy received 100,000 arrivals at 1,000/s with 16 network slots.
Eligible counts exclude 9,920 injected faults. Healthy API refusals during
the outage and affected API deliveries during recovery each cover 10,080
arrivals. Rates and recovery p99 for successful calls are trial medians.

| Policy | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 884.76 | 52,617 / 36,615 | 10,104 | 528 | 136 | 24.50 |
| Continuous | 886.40 | 52,718 / 36,706 | 9,922 | 521 | 133 | 30.69 |
| Probe only | 886.29 | 52,707 / 36,705 | 9,931 | 523 | 134 | 30.76 |

| Policy | Eligible rejected | Healthy outage refusals | Affected recovery deliveries | Full | Blocked | Hold expired | Probe ended unsuccessfully (waiters) | Resumed and delivered |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 848 | 247 | 9,479 | 0 | 9,260 | 0 | 0 | 0 |
| Continuous | 656 | 236 | 9,660 | 6,523 | 0 | 2,569 | 0 | 156 |
| Probe only | 668 | 242 | 9,654 | 5,058 | 1,787 | 1,120 | 1,130 | 160 |

All held calls that expired or lost their probe were rejected. Probe-only
waiting cut median time to dispatch among resumed calls from 32.78 to
16.24 ms. Median wait before probe failure or drop was 35.18 ms. Expiry
took 50.95 ms continuously and 50.96 ms with probe-only waiting, including
timer scheduling. Fewer expirations partly reflect earlier refusals.

Both policies met the #76 criteria against immediate refusal in this run.
Paired median delivery ratios were 1.00182 (95% bootstrap interval
1.00160–1.00236) for continuous waiting and 1.00192 (1.00135–1.00245)
for probe-only waiting. Probe only versus continuous was 0.99998
(0.99964–1.00033), with 12 more eligible refusals and similar recovery
p99. Neither waiting policy has demonstrated a consistent advantage
across hosts. Continuous waiting missed the healthy API gate in #76 on
Neoverse-V3. Keep both in the benchmark host.

### Half-open waiting based on lookup latency

For #78 use `make load-linux-timed > target/timed.jsonl` followed by
`node bench/workers/load/sustained.mjs --linux-timed < target/timed.jsonl`.
Use the #77 workload and 20 randomized triples of immediate refusal,
fixed 50 ms probe waiting and `timed4`. Both queues retain four places
per tenant per API. Snapshot the API's successful lookup estimate on
arrival, before starting the waiter. The first success seeds the estimate.
Later successes have weight 1/8 in an exponentially weighted moving
average in whole microseconds. Round up to milliseconds, add 5 ms and
cap at 45 ms (25 ms before any success). Exclude queue time, consumer
acknowledgement, cancellations and unfinished lookups. The original
deadline still applies. No dispatch reserve or retries are added.

Record the selected budget on every held request. Sum observed waits
ending in expiry or probe failure/drop across callers, excluding immediate
refusals and resumed work. This is cumulative caller time, not wall time.
Apply the #76 criteria against immediate refusal. To improve both measures
over fixed waiting, require fewer eligible refusals and less cumulative
unsuccessful waiting. This trace uses fixed simulated lookup durations
per API. Unit tests exercise changes in latency.

### Latency-based waiting results, 2026-12-24 KST

[ARM64 run 51545912538](https://github.com/chrysaor/yuzuriha/actions/runs/51545912538)
at `9efa504` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,084 KiB RAM. Service and generator used separate cores
(0 and 1) and 256 MiB each with the pinned images. Release fixture SHA-256
`218078c717ed7e707a0dac3a15d9ce8133c19511185989f60c81ba11d4ac5485`.
Maximum clock offset change was 1 ms. Local replay matched the runner
summary byte for byte across all 60 trials.

```sh
gzip -dc bench/workers/load/linux-timed.jsonl.gz | node bench/workers/load/sustained.mjs --linux-timed
```

Each policy received 100,000 arrivals at 1,000/s with 16 network slots.
Eligible counts exclude 9,920 injected faults. Healthy outage refusals
and affected recovery deliveries each cover 10,080 arrivals. Timely rates
and recovery p99 for successful requests are trial medians.

| Policy | Timely/s | Delivered T0 / T1 | Rejected | Deadline | Cancelled | Recovery p99 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 884.85 | 52,638 / 36,627 | 10,079 | 522 | 134 | 24.52 |
| Fixed | 886.53 | 52,711 / 36,717 | 9,911 | 532 | 129 | 31.09 |
| Dynamic | 886.47 | 52,709 / 36,716 | 9,922 | 527 | 126 | 30.70 |

| Policy | Eligible rejected | Healthy outage refusals | Affected recovery deliveries | Hold expired | Probe failed or dropped (waiters) | Resumed and delivered | Unsuccessful waiting (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 815 | 237 | 9,502 | 0 | 0 | 0 | 0 |
| Fixed | 652 | 223 | 9,651 | 1,120 | 1,135 | 160 | 99.63 |
| Dynamic | 655 | 245 | 9,670 | 3,210 | 846 | 160 | 93.17 |

The dynamic policy assigned 26 ms to 1,693 holds and 27 ms to 2,523.
Shorter holds freed places for more callers. Full-queue refusals fell
from 5,080 to 3,303 while expirations increased. All expired and detached
callers were rejected. Median time to expiry fell from 50.95 to 27.59 ms.
Cumulative unsuccessful waiting fell 6.5%, but three more eligible calls
were refused. The joint improvement criterion failed.

Paired median delivery ratios against immediate refusal were 1.00192
for fixed (95% bootstrap interval 1.00166–1.00219) and 1.00181 for dynamic
(1.00156–1.00203). Dynamic versus fixed was 0.99997 (0.99956–1.00028).
Both exceeded the immediate policy's deadline count. Dynamic waiting also
exceeded its healthy outage refusals. These small differences do not
establish a causal regression. Neither cleared all gates in this run.
Keep the policies in the benchmark host.

### Abrupt upstream latency shifts

For #79 run `make load-linux-swing > target/swing.jsonl` and
`node bench/workers/load/sustained.mjs --linux-swing < target/swing.jsonl`.
All three #78 policies now use the library circuit breaker. Only the host
estimates the waiting cutoff. Keep 20 randomized triples, 16 network slots,
a 12-slot cap for API 1, 1,000 arrivals/s and a 100 ms request deadline.
API 0 stays at 5 ms. API 1 switches between 5, 40, 500, 5 and 20 ms in
successive one-second phases. The skew phase favors tenant 0, and its
consumer takes another 30 ms in the last phase. The 500 ms calls replace
all injected stalls and cancellations. They cannot finish within budget.
Exclude only those calls from eligible refusals and deadline misses.
Compare healthy outage refusals, affected recovery deliveries, recovery
p99, and cumulative unsuccessful wait time under the #78 criteria.

### Latency shift results, 2026-12-24 KST

[ARM64 run 51549584100](https://github.com/chrysaor/yuzuriha/actions/runs/51549584100)
at `7c3d0ac` used Ubuntu 24.04, Linux 7.0.0-1020-azure, four Neoverse-N2
vCPUs and 16,324,080 KiB RAM. The service and generator used cores 0 and
1 respectively with 256 MiB each and the pinned images. Release fixture
SHA-256 `314213bff1e5c785e3a5742b04cd6fc56786737927fc18112ef08d26e28141a3`.
Maximum clock offset change was 1 ms. Local replay matched the runner
summary byte for byte across all 60 trials.

```sh
gzip -dc bench/workers/load/linux-swing.jsonl.gz | node bench/workers/load/sustained.mjs --linux-swing
```

Each arm received 100,000 arrivals. All 9,920 calls configured for 500 ms
were rejected or reached the deadline. None of the other 90,080 requests
missed the deadline. There were no cancellations. Rates and recovery p99
for successful calls are trial medians.

| Policy | Timely/s | Delivered T0 / T1 | Eligible rejected | 500 ms rejected | 500 ms deadline | Recovery p99 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 830.37 | 47,091 / 36,678 | 6,311 | 9,357 | 563 | 8.44 |
| Fixed | 830.99 | 47,108 / 36,743 | 6,229 | 9,358 | 562 | 8.63 |
| Estimated | 831.15 | 47,135 / 36,731 | 6,214 | 9,354 | 566 | 8.67 |

| Policy | Skew refusals API 0 / 1 | Healthy outage refusals | API 1 recovery deliveries | Expired holds | Detached waiters | Resumed and delivered | Unsuccessful waiting (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Immediate | 1,516 / 4,087 | 281 | 9,653 | 0 | 0 | 0 | 0 |
| Fixed | 1,540 / 4,092 | 277 | 9,760 | 1,120 | 1,120 | 111 | 99.56 |
| Estimated | 1,524 / 4,089 | 281 | 9,760 | 2,047 | 764 | 117 | 102.77 |

Fixed waiting met the #78 gates against immediate refusal. The paired
median delivery ratio was 1.00122 (95% bootstrap interval 1.00016–1.00179).
The estimated policy reached the 45 ms cap on all 2,928 holds after the
40 ms phase. Its ratio against immediate refusal was 1.00068
(0.99978–1.00240), with three more deadlines. Against fixed waiting it
was 1.00044 (0.99922–1.00088). It saved 15 eligible refusals but increased
cumulative unsuccessful waiting by 3.21 s. Keep estimation in the host.

For fixed waiting, 5,632 of 6,229 eligible refusals occurred during skew.
At 40 ms per lookup, 12 API 1 slots can sustain at most 300 such lookups
per second before overhead, below the 504 arrivals in that second.
Half-open waiting helps recovery but cannot supply sustained capacity.
These simulated sleeps measure admission under this trace only.
