# Observe an admission pool

Run [the example](../examples/observe.rs) with `cargo run --example observe`.
It uses a paused test clock to produce one rejection, cancellation, success,
upstream error and deadline. The final gauges return to zero.

Use configured tenant and upstream indices as bounded labels. Never label
metrics with request IDs, raw URLs, arbitrary identities or error text.
Avoid per-route series if the tenant-by-upstream product is too large.
Export active, above-base and queued counts as gauges. Count one terminal
outcome per offer. At any instant the difference between offers and outcomes
is unresolved work. At shutdown join all spawned work before reconciling.

Measure from submission to operation entry using a monotonic clock. This
includes admission work, time in the queue and executor scheduling. A grant
can already count as active before its first poll. An expired unpolled ticket
can still count as queued. On main, the unreleased
`AdaptivePool::try_start_with_wait` reports time from enqueue to promotion
for queued operations that start. A direct grant receives `None`. Count
expired and cancelled requests separately. Version 0.2.0 supports the
submission-to-entry measurement above.

Start with one snapshot per second per pool, skip missed ticks, and export
after the call returns. Tune to the service's latency budget. Snapshotting
copies the route matrix under the scheduler lock. In the [local baseline](../bench/results/e50f325/README.md)
with 32 tenants and 16 routes, four workers repeatedly taking snapshots had
a p99 range of 46,875–58,792 ns. In the same configuration taking a snapshot
every 64 grants moved observed p99 from 19,542–22,541 ns to 23,833–29,042 ns.
These are local observations. Measure the impact before sampling more often.

Watch offered demand and completion rate together. If offers continue and
successes stop, a missing latency percentile is an absence of samples.
Check queue depth, active occupancy, age of outstanding work, deadline and
rejection rates. A flat full pool can indicate stalled upstreams or undriven
futures. A zero queue can mean immediate rejection is configured.
