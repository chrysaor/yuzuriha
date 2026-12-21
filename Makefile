.PHONY: verify fmt clippy test doc shift loopback

verify: fmt clippy test doc shift scheduler-smoke typescript-check

fmt:
	cargo fmt --all --check
	cargo fmt --manifest-path bench/Cargo.toml --check

clippy:
	cargo clippy --locked --all-targets -- -D warnings
	cargo clippy --locked --manifest-path bench/Cargo.toml --all-targets --all-features -- -D warnings

test:
	cargo test --locked --all-targets
	cargo test --locked --doc
	cargo test --locked --manifest-path bench/Cargo.toml --bin yuzuriha-loopback -- --skip local_accounting
	cargo test --locked --manifest-path bench/Cargo.toml --bin handoff

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps

shift:
	cargo run --locked --example shift

loopback:
	cargo run --locked --release --manifest-path bench/Cargo.toml

.PHONY: scheduler-smoke
scheduler-smoke:
	cargo run --locked --manifest-path bench/Cargo.toml --bin scheduler -- --smoke > /dev/null

.PHONY: consumer
consumer:
	sh verification/package.sh

.PHONY: security
security:
	cargo deny --locked check
	cargo deny --locked --manifest-path bench/Cargo.toml --config deny.toml check
	cargo deny --locked --manifest-path typescript/Cargo.toml --config deny.toml check

.PHONY: typescript-check
typescript-check:
	cargo fmt --manifest-path typescript/Cargo.toml --check
	cargo clippy --locked --manifest-path typescript/Cargo.toml --all-targets -- -D warnings
	cargo test --locked --manifest-path typescript/Cargo.toml
	node typescript/tests/fixture.mjs
