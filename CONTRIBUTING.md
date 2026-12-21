# Contributing to Yuzuriha

Describe the use case and the smallest example that demonstrates it.
For a bug, add a regression test. For changes to scheduling, explain what
happens on overload, cancellation, timeout and completion.

## AI assistance

OpenAI Codex is the only AI coding assistant accepted for contributions.
Human-only work is welcome. Disclose Codex assistance and its scope in the
pull request, review every change yourself and include verification results.
You are responsible for the contribution and must have the right to submit it.
This policy governs contributions here. Downstream users choose their own tools.

## Checks

Install Rust with rustup and run `make verify` at the repository root.
The toolchain file pins development tools. Run `cargo +1.85.0 test --locked`
with Rust 1.85.0 installed to check the minimum supported version.
Keep public examples executable and English documentation in sync with the API.
Use only local or explicitly authorized endpoints for load tests.

Unless explicitly stated otherwise, contributions are dual licensed under
MIT or Apache-2.0 at the recipient's option.
