# Typed lookup across two tenants

From the repository root, run `make broker-check` with the pinned Rust
toolchain and permission to bind ephemeral loopback ports. The command
checks declaration drift, compiles the reviewed TypeScript actor with
Oxc, runs it in V8 and tests the HTTP boundary. It starts its own servers.
A successful run includes this summary of 36 invocations.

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
route and holds the credential. A declaration grants no authority.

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
