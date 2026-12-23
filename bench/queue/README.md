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
