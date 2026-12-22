# Local tenant API capacity study

## Scope

[Issue #33](https://github.com/chrysaor/yuzuriha/issues/33) · [Harness and counters](../../README.md#mixed-latency-tenant-api) · [All measured rows](samples.csv)

Measured on 2026-12-23 KST on macOS arm64 (Darwin 25.6.0), Apple M3 Max,
14 logical cores, 36 GiB RAM, AC power, Rust 1.100.0, release build using
the committed bench lockfile. Four Tokio workers ran both ends of the
HTTP/1 loopback connection. No enforced CPU or memory limits. The host
was shared and its load varied. These are short samples of the Rust
admission crate. No TLS, external network, JS execution or Node comparison.

The first eight profiles used the new driver on top of b18e93a with
a fixed 64/64 split. The last four used the same trace and measurement
logic after exposing the split as a parameter and sharing the HTTP
setup with a smoke test. The CSV adds the profile name and fills in
the original fixed A allocation for the earlier rows. A two-second pilot
was excluded. No performance threshold runs in CI.

## Reproduction

Run from the repository root after clearing any other API_* overrides.
Each command runs three rounds, rotating the starting policy, with a
second of warmup and three measured seconds per policy. The server holds
each call for 10, 50 or 200 ms. The default mix is 70%, 20%, 10% for
each customer. A offers 80% of the traffic. The added thread CPU per
call defaults to 125 µs before HTTP and 125 µs after the body check.

```sh
export API_SECONDS=3 API_ROUNDS=3 API_SLOTS=128 API_A_SLOTS=64
export API_A_PERCENT=80 API_CPU_US=250 API_MIX=70,20,10
unset API_B_MIX
for rate in 1500 3000 4000; do
    API_RATE=$rate make tenant-api > "rate-$rate.csv"
done
export API_RATE=4000
for cpu in 0 1000; do
    API_CPU_US=$cpu make tenant-api > "cpu-$cpu.csv"
done
API_MIX=80,10,10 make tenant-api > mix80.csv
API_B_MIX=100,0,0 make tenant-api > fast-b.csv
API_A_PERCENT=50 API_RATE=3000 make tenant-api > balanced.csv
API_CPU_US=2000 make tenant-api > cpu-2000.csv
for rate in 3000 4000; do
    API_A_SLOTS=96 API_RATE=$rate make tenant-api > "split-$rate.csv"
done
API_A_SLOTS=88 make tenant-api > reserve-40.csv
```

## Results

RPS is the median of three combined in-window completion rates with
the minimum and maximum in brackets. A and B percentages use all
scheduled arrivals per customer across three rounds, including drain.
Rates can slightly exceed the offered rate at window boundaries.
Latency shows the median per-round p99 among successful requests per
customer, measured from scheduled arrival. Lag is the largest per-row
generator p99. Times are in milliseconds.

| Profile | Policy | Successful calls/s | A success | B success | p99 A / B | Lag |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| balanced | Shared | 3001.3 [3001.0, 3001.3] | 100.00% | 100.00% | 202.2 / 202.2 | 1.0 |
| balanced | Dynamic | 3001.3 [3001.0, 3001.3] | 100.00% | 100.00% | 202.1 / 202.1 | 0.9 |
| balanced | Isolated | 3001.3 [3001.3, 3001.3] | 100.00% | 100.00% | 202.2 / 202.2 | 1.0 |
| cpu-0 | Shared | 3214.0 [3107.7, 3215.3] | 79.43% | 79.54% | 202.9 / 202.8 | 12.3 |
| cpu-0 | Dynamic | 2370.3 [2334.7, 2375.7] | 48.73% | 100.00% | 203.3 / 203.4 | 8.5 |
| cpu-0 | Isolated | 2378.7 [2352.3, 2411.0] | 49.42% | 100.00% | 204.2 / 204.1 | 5.7 |
| cpu-1000 | Shared | 3182.0 [3175.7, 3184.0] | 79.58% | 79.28% | 204.0 / 204.2 | 1.8 |
| cpu-1000 | Dynamic | 2417.7 [2398.7, 2441.7] | 50.63% | 100.00% | 203.4 / 203.2 | 1.0 |
| cpu-1000 | Isolated | 2410.3 [2397.0, 2452.0] | 50.63% | 100.00% | 203.6 / 203.4 | 1.1 |
| cpu-2000 | Shared | 1962.3 [1961.0, 1964.7] | 49.09% | 49.18% | 236.5 / 236.5 | 8.1 |
| cpu-2000 | Dynamic | 1956.7 [1948.3, 1964.0] | 36.17% | 100.00% | 224.4 / 223.7 | 5.5 |
| cpu-2000 | Isolated | 1962.3 [1958.7, 1963.7] | 36.32% | 100.00% | 223.2 / 222.4 | 5.0 |
| fast-b | Shared | 3758.7 [3754.7, 3760.0] | 93.99% | 93.75% | 202.2 / 12.7 | 1.2 |
| fast-b | Dynamic | 2354.0 [2349.7, 2365.3] | 48.64% | 100.00% | 202.3 / 12.3 | 2.1 |
| fast-b | Isolated | 2365.3 [2339.7, 2368.7] | 48.68% | 100.00% | 202.2 / 12.5 | 1.7 |
| mix80 | Shared | 3627.7 [3616.3, 3652.7] | 90.80% | 90.88% | 202.2 / 202.2 | 1.0 |
| mix80 | Dynamic | 2685.0 [2669.3, 2705.3] | 58.98% | 100.00% | 202.2 / 202.1 | 1.1 |
| mix80 | Isolated | 2675.7 [2673.0, 2689.3] | 58.75% | 100.00% | 202.2 / 202.2 | 1.0 |
| rate-1500 | Shared | 1500.7 [1500.7, 1500.7] | 100.00% | 100.00% | 202.1 / 202.1 | 2.0 |
| rate-1500 | Dynamic | 1500.7 [1500.0, 1500.7] | 100.00% | 100.00% | 202.2 / 202.2 | 1.0 |
| rate-1500 | Isolated | 1500.7 [1497.3, 1501.0] | 99.91% | 100.00% | 202.1 / 202.1 | 6.3 |
| rate-3000 | Shared | 2993.0 [2991.0, 3000.0] | 99.83% | 99.85% | 202.3 / 202.3 | 2.4 |
| rate-3000 | Dynamic | 2311.0 [2279.0, 2351.0] | 71.41% | 100.00% | 202.2 / 202.2 | 2.5 |
| rate-3000 | Isolated | 2310.0 [2212.0, 2342.7] | 70.36% | 100.00% | 202.2 / 202.2 | 1.3 |
| rate-4000 | Shared | 3224.0 [3199.3, 3224.3] | 80.40% | 80.39% | 202.2 / 202.2 | 1.0 |
| rate-4000 | Dynamic | 2361.3 [2358.0, 2383.3] | 49.01% | 100.00% | 202.1 / 202.1 | 1.0 |
| rate-4000 | Isolated | 2360.3 [2349.3, 2362.7] | 48.69% | 100.00% | 202.1 / 202.1 | 1.1 |
| reserve-40 | Shared | 3230.3 [3225.3, 3232.3] | 80.67% | 80.97% | 202.1 / 202.1 | 1.0 |
| reserve-40 | Dynamic | 2974.0 [2972.0, 2981.0] | 68.01% | 100.00% | 202.1 / 202.1 | 1.0 |
| reserve-40 | Isolated | 2980.7 [2971.0, 3010.0] | 68.37% | 100.00% | 202.2 / 202.2 | 1.0 |
| split-3000 | Shared | 3000.0 [2999.7, 3000.0] | 100.00% | 100.00% | 202.2 / 202.2 | 1.0 |
| split-3000 | Dynamic | 2996.3 [2995.7, 2997.0] | 99.86% | 100.00% | 202.1 / 202.1 | 1.0 |
| split-3000 | Isolated | 2996.7 [2996.0, 2997.0] | 99.86% | 100.00% | 202.2 / 202.2 | 1.0 |
| split-4000 | Shared | 3240.3 [3222.3, 3249.3] | 80.88% | 81.15% | 202.3 / 202.3 | 1.0 |
| split-4000 | Dynamic | 3183.0 [3180.7, 3183.3] | 74.90% | 98.26% | 202.2 / 202.2 | 1.0 |
| split-4000 | Isolated | 3163.0 [3160.7, 3189.7] | 74.56% | 98.21% | 202.2 / 202.2 | 0.9 |

## Choosing a partition

1. Start with each customer's offered calls/s times mean slot-holding
   seconds. Include both CPU slices and measured HTTP overhead. For B
   at 800 calls/s the nominal 37.25 ms demand is 29.8 slots. A 32-slot
   budget has little margin. The 96/32 isolated run rejected 1.79% of B.
   Reserving 40 slots for B admitted all 7,200 B calls across three runs
   while delivering about 2,981 combined successes/s. Equal halves also
   protected B but delivered about 2,360/s. These are sample outcomes.
2. Check the cost to the other tenant. At 4,000 offered calls/s the
   88/40 partition admitted 68.37% of A. Shared admission delivered about
   3,230/s in the same profile but admitted only 80.97% of B. With a zero
   queue, an idle slot can be borrowed before B arrives. Dynamic borrowing
   often resembled partitioning because 200 ms calls regularly crossed the
   100 ms threshold. A young burst can still borrow every slot.
3. Check CPU headroom separately. Four workers spending 2 ms per completed
   request have an idealized ceiling of 2,000/s before HTTP and runtime
   work. All three policies delivered about 1,960/s in that profile.
   Scheduling lag increased. Adding slots alone cannot buy more CPU time.

All 108 trials drained. No scheduled request expired, timed out or failed
in transport. Loss came from immediate admission rejection. Short windows,
deterministic arrivals, host contention and class selection under overload
limit extrapolation. Repeat with real arrival traces, remote service times
and retry budgets before sizing a deployment.
