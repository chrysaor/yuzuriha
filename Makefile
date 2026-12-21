.PHONY: verify fmt clippy test doc shift loopback

verify: fmt clippy test doc shift scheduler-smoke

fmt:
	cargo fmt --all --check
	cargo fmt --manifest-path bench/Cargo.toml --check

clippy:
	cargo clippy --locked --all-targets -- -D warnings
	cargo clippy --locked --manifest-path bench/Cargo.toml --all-features -- -D warnings

test:
	cargo test --locked --all-targets
	cargo test --locked --doc

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps

shift:
	cargo run --locked --example shift

loopback:
	cargo run --locked --release --manifest-path bench/Cargo.toml

.PHONY: scheduler-smoke
scheduler-smoke:
	cargo run --locked --manifest-path bench/Cargo.toml --bin scheduler -- --smoke > /dev/null
