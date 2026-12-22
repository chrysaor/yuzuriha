# Typed lookup across two tenants

From the repository root, run `make broker-check` with the pinned Rust
toolchain, Node.js 24 and permission to bind ephemeral loopback ports. The command
checks declaration drift, compiles the reviewed TypeScript actor with
Oxc, runs it in embedded V8 and repeats the HTTP scenarios in Node. Each
implementation starts its own servers and prints the same summary for
36 matched invocations (72 total). The Rust check also runs 12 separate
bridge probes outside these counts.

```text
denied=9 failed=18 completed=6 overloaded=1 deadline=1 cancelled=1 recovery=ok
```

## Contract

The [Rust contract](src/lib.rs) supplies the tool name, ID type and
return type for the [generated declaration](examples/lookup.d.ts).
The [actor](examples/lookup.ts) sees only the ID and one asynchronous
lookup. TypeScript uses `number` for the result. Rust requires an i32
and checks ownership and object identity before returning it to V8.
The host separately authenticates the synthetic principal, selects the
route and holds the credential. A declaration grants no authority. Both hosts check tenant membership
and the allowed object ID at request and reply validation. A matching
owner and ID in a reply cannot authorize an unknown tenant or foreign ID.

The [Rust bridge probes](tests/broker.rs) invoke each tenant's own ID
through a reviewed inspection actor. They check context keys and the
frozen tool surface, verify the expected integer on success and inspect
the exception before normal error mapping. Redirects, private error
bodies, wrong owners, extra fields and wrong value types must produce
the fixed lookup failure without synthetic credentials, private payload
markers or destinations in the inspected properties. Each probe checks
the bound route, one verified request, zero redirects and pool recovery.
These checks cover the fixture's explicit bridge surface. Untrusted
scripts remain disabled.

After changing the contract, regenerate the declaration from the root.
Oxc erases types. To check them separately, run the second command
with TypeScript 5.9.3 installed. The negative cases must also compile
with their expected errors.

```sh
cargo run --locked --manifest-path bench/broker/Cargo.toml --target-dir engine/target --example declarations > bench/broker/examples/lookup.d.ts
tsc --strict --noEmit --target es2022 bench/broker/examples/lookup.d.ts bench/broker/examples/lookup.ts bench/broker/tests/contract.ts
```

## Failure and recovery

- Eight invalid requests and one attempt to substitute an ID through the
  native op must cause zero HTTP requests. Holding the only route slot
  causes immediate overload, also with zero requests.
- For each tenant, the [service test](tests/broker.rs) checks a valid
  reply, redirect interception, a private error body, incorrect owner
  or ID, an extra field, wrong scalar type, an array and three size
  boundaries. Wire and decoded success bodies each have a 256-byte cap.
  The decoder reads at most one extra byte. Error bodies are discarded.
- The server verifies a request and deliberately withholds the response.
  One lookup reaches its one-second deadline. Another receives a host
  cancellation signal after verification and drops the HTTP future.
  Cancellation cannot undo a remote effect. Each case must restore the
  pool and allow an immediate successful lookup.
- Only fixed outcome categories and counts enter diagnostics. The
  reviewed actor maps known bridge error messages to fixed tags.
  These tags are diagnostic, never authorization inputs.

The unpublished fixture uses synthetic credentials and reviewed code.
No external destination or untrusted script is supported. The automated
checks do not measure setup time or establish an advantage over Node.
Independent clean-checkout trials are tracked in
[#30](https://github.com/chrysaor/yuzuriha/issues/30).

## Node comparison

Run `make broker-rust-check` or `make broker-node-check` separately
to isolate a failure. The Node check uses built-in modules only. The
[host](node-host.mjs) authorizes the principal before launching a fresh
[worker](node-worker.mjs) with an empty environment. The worker imports
the same TypeScript actor using Node's type stripping. A test flag lets
the bridge substitute a foreign ID. The host checks the requested ID
against the original grant before taking the route slot. Each route
has one slot and no queue. Only the host sends HTTP requests.

The [Node test](tests/node.mjs) repeats the two-tenant cases above.
It uses an independent validator for compact JSON with optional outer
whitespace. Requiring an exact serialization round trip rejects duplicate
keys and also excludes some valid JSON accepted by Rust, including
internal whitespace. The checks establish agreement on the fixture
cases only. Node worker threads share a process and require reviewed
code. The one-second host timer includes worker startup and cannot
preempt a blocked host event loop.

## Independent trial protocol

Use a fresh checkout per implementation at the same revision. Alternate
which implementation goes first across participants. Give each person
the same machine limits, toolchain versions, cache state and access to
these instructions. Record failed attempts and unfinished trials.

1. Start timing at checkout. Run the assigned command above and locate
   both successful tenant results in the test. Record setup time, manual
   commands and any fixes needed.
2. In a disposable checkout, have the facilitator set the server mode
   to 11 just before the first mode-0 call in the service loop (the Rust
   mode store or Node mode variable). Keep the expected result unchanged. Time diagnosis
   from the failing run until the participant identifies the withheld
   response and the host deadline.
3. Restore mode 0 and repeat the command. Stop recovery timing when the
   expected summary returns. Check rejection before HTTP, route ownership,
   redirect denial, both byte limits, cancellation, slot release and
   absence of private data in diagnostics. Record each check separately.
4. Count handwritten nonblank lines for the host and worker separately
   from test servers, generated declarations and the shared actor. Record
   paths and the counting method. Keep setup and build time separate from
   diagnosis and recovery.

Use one row per attempt. Keep identifiers anonymous and omit source,
payloads, credentials and endpoints from notes.

```text
participant,revision,implementation,order,platform,versions,cache,setup_s,build_s,diagnosis_s,recovery_s,manual_steps,glue_lines,failures,checks,notes
```

No independent participant results have been collected here. Test
duration cannot substitute for human setup or recovery time.
