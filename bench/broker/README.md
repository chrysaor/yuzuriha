# Two-tenant HTTP boundary test

`make broker-check` runs one Rust-owned V8 test against ephemeral loopback
listeners. This unpublished test package has its own graph so the ordinary
benchmarks never link V8. `make engine-security` checks both engine graphs.

The fixture receives a synthetic authenticated principal separately from
the request. Only the lookup tool, one authorized ID and a fixed POST
destination are valid. Each tenant has a distinct credential and route.
The Rust callback verifies the grant through the engine and sends only the
object ID. The script never receives the token or request metadata.

Seven invalid requests and an attempt to substitute an ID through the native
op must result in zero HTTP requests. For each tenant the remaining cases
exercise a valid reply, a 307 to a capture listener, an error carrying a
synthetic private payload, the wrong owner, the wrong object, an extra
field, the wrong scalar type and three byte boundaries. Wire and decoded
success bodies each have a 256-byte limit. The decoder reads at most one
additional byte to detect overflow. Error bodies are discarded. Audit
records and counters contain only fixed categories.

These limits and synthetic records serve this fixture. No production
credential provider, external destination or untrusted script is supported.
