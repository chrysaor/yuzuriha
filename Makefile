.PHONY: verify fmt clippy test doc shift loopback

verify: fmt clippy test doc vsock-check shift scheduler-smoke typescript-check queue-check
	node verification/firecracker-report.mjs
	node bench/workers/load/check.mjs
	node bench/workers/load/sustained-check.mjs
	gzip -dc bench/workers/load/paired.jsonl.gz | node bench/workers/load/report.mjs --paired > /dev/null
	gzip -dc bench/workers/load/limited.jsonl.gz | node bench/workers/load/report.mjs --limited > /dev/null
	gzip -dc bench/workers/load/limited-policy.jsonl.gz | node bench/workers/load/report.mjs --limited-policy > /dev/null
	gzip -dc bench/workers/load/limited-queue.jsonl.gz | node bench/workers/load/report.mjs --limited-queue > /dev/null
	gzip -dc bench/workers/load/limited-headroom.jsonl.gz | node bench/workers/load/report.mjs --limited-headroom > /dev/null

.PHONY: queue-check
queue-check:
	cargo test --locked --manifest-path bench/Cargo.toml --bin queue_http
	cargo run --locked --example worker_queue
	cargo run --locked --example queue_wait
	cargo fmt --manifest-path bench/queue/Cargo.toml --check
	cargo clippy --locked --manifest-path bench/queue/Cargo.toml --all-targets --all-features -- -D warnings
	cargo test --locked --manifest-path bench/queue/Cargo.toml
	cargo test --locked --manifest-path bench/queue/Cargo.toml --features sqlite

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
	cargo test --locked --manifest-path bench/Cargo.toml --bin warm
	cargo test --locked --manifest-path bench/Cargo.toml --bin handoff
	cargo test --locked --manifest-path bench/Cargo.toml --bin tenant_api

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps

shift:
	cargo run --locked --example shift

loopback:
	cargo run --locked --release --manifest-path bench/Cargo.toml

.PHONY: scheduler-smoke
scheduler-smoke:
	cargo run --locked --manifest-path bench/Cargo.toml --bin scheduler -- --smoke > /dev/null

.PHONY: downstream-check
downstream-check:
	@set -e; for app in fixed adaptive; do \
		manifest=verification/downstream/$$app/Cargo.toml; \
		cargo fmt --manifest-path $$manifest --check; \
		cargo clippy --manifest-path $$manifest --locked --all-targets -- -D warnings; \
		cargo +1.85.0 test --manifest-path $$manifest --locked; \
	done

.PHONY: consumer
consumer:
	sh verification/package.sh

.PHONY: security
security:
	cargo deny --locked --manifest-path verification/vsock/Cargo.toml --config deny.toml check
	cargo deny --locked --manifest-path bench/queue/Cargo.toml --config deny.toml check
	cargo deny --locked check
	cargo deny --locked --manifest-path bench/Cargo.toml --config deny.toml check
	cargo deny --locked --manifest-path typescript/Cargo.toml --config deny.toml check

.PHONY: typescript-check
typescript-check:
	cargo fmt --manifest-path typescript/Cargo.toml --check
	cargo clippy --locked --manifest-path typescript/Cargo.toml --all-targets -- -D warnings
	cargo test --locked --manifest-path typescript/Cargo.toml
	node typescript/tests/fixture.mjs

.PHONY: engine-check engine-security
engine-check:
	cargo fmt --manifest-path engine/Cargo.toml --check
	cargo clippy --locked --manifest-path engine/Cargo.toml --features isolate-probe --all-targets -- -D warnings
	cargo test --locked --manifest-path engine/Cargo.toml -- --show-output
	cargo test --locked --manifest-path engine/Cargo.toml --features isolate-probe --example vsock
	cargo test --locked --manifest-path engine/Cargo.toml --features isolate-probe --lib isolate_probe::tests
	cargo test --locked --manifest-path engine/Cargo.toml --features isolate-probe --test isolate_probe
	cargo run --locked --manifest-path engine/Cargo.toml --example run
	cargo run --locked --manifest-path engine/Cargo.toml --example lookup
	cargo run --locked --manifest-path engine/Cargo.toml --example prepared

engine-security: check-engine-deps check-broker-deps

.PHONY: check-engine-deps check-broker-deps
check-engine-deps: manifest=engine/Cargo.toml
check-broker-deps: manifest=bench/broker/Cargo.toml
check-engine-deps check-broker-deps:
	@test "$$(date -u +%Y%m%d)" -le 20270131 || { echo "Review RUSTSEC-2024-0436 before continuing"; exit 1; }
	@cargo tree --manifest-path $(manifest) --locked -i paste --depth 1 --prefix none | grep -Fx 'v8 v158.1.0'
	@cargo tree --manifest-path $(manifest) --locked -i paste --depth 0 --prefix none | grep -Fx 'paste v1.0.15 (proc-macro)'
	cargo deny --locked --manifest-path $(manifest) --config engine/deny.toml check

.PHONY: broker-check broker-node-check broker-rust-check
broker-check: broker-rust-check broker-node-check

broker-node-check:
	node --test bench/broker/tests/node.mjs

broker-rust-check:
	cargo test --manifest-path bench/broker/Cargo.toml --target-dir engine/target --locked --example warm
	cargo test --manifest-path bench/broker/Cargo.toml --target-dir engine/target --locked --example compute
	cargo fmt --manifest-path bench/broker/Cargo.toml --check
	cargo clippy --manifest-path bench/broker/Cargo.toml --target-dir engine/target --locked --all-targets -- -D warnings
	cargo test --manifest-path bench/broker/Cargo.toml --target-dir engine/target --locked -- --show-output

.PHONY: isolation-check
isolation-check:
	sh verification/isolation.sh
	cargo test --locked --test isolation
	$(MAKE) engine-check
	case "$$(uname -s)" in Darwin|Linux) cargo test --locked --manifest-path engine/Cargo.toml --test supervisor -- --resident ;; esac
	$(MAKE) broker-check
	@echo "Reviewed fixture checks passed. Untrusted execution remains disabled."

.PHONY: worker-smoke worker-sample
worker-smoke worker-sample:
	@cargo build --locked --release --manifest-path engine/Cargo.toml --example measure
	@node bench/workers/run.mjs $(if $(filter worker-smoke,$@),--smoke)

.PHONY: cgroup-check
cgroup-check:
	sh verification/cgroup.sh

LOAD_TARGETS := load-smoke load-sample load-paired load-protection load-policy \
                load-node-policy load-node-queue load-node-burst load-node-pressure \
                load-node-recovery load-node-reserved load-node-five load-node-elastic
.PHONY: $(LOAD_TARGETS)
$(LOAD_TARGETS):
	@node bench/workers/load/check.mjs
	@cargo build --locked --release --manifest-path bench/Cargo.toml --bin warm
	@node bench/workers/load/policy-check.mjs
	@node bench/workers/load/run.mjs --$(patsubst load-%,%,$@)

.PHONY: load-limited load-limited-smoke load-linux-smoke load-linux-sustained load-linux-width load-linux-peer load-linux-symmetric load-linux-reserve load-linux-learned load-linux-split load-linux-stalls load-linux-equal load-linux-live load-linux-fresh load-linux-breaker load-linux-hold load-linux-probe load-linux-timed load-linux-swing load-limited-sustained load-limited-policy load-limited-queue load-limited-headroom
load-limited load-limited-smoke load-linux-smoke load-linux-sustained load-linux-width load-linux-peer load-linux-symmetric load-linux-reserve load-linux-learned load-linux-split load-linux-stalls load-linux-equal load-linux-live load-linux-fresh load-linux-breaker load-linux-hold load-linux-probe load-linux-timed load-linux-swing load-limited-sustained load-limited-policy load-limited-queue load-limited-headroom:
	@node bench/workers/load/check.mjs
	@sh bench/workers/load/limited.sh --$(patsubst load-%,%,$@)

.PHONY: engine-cgroup-check
engine-cgroup-check:
	sh verification/engine-cgroup.sh

.PHONY: tenant-api
tenant-api:
	@cargo run --release --locked --manifest-path bench/Cargo.toml --bin tenant_api

.PHONY: firecracker-smoke
firecracker-smoke:
	sh verification/firecracker.sh

.PHONY: vsock-check
vsock-check:
	cargo fmt --manifest-path verification/vsock/Cargo.toml --check
	cargo clippy --locked --manifest-path verification/vsock/Cargo.toml --all-targets -- -D warnings
	cargo test --locked --manifest-path verification/vsock/Cargo.toml

.PHONY: firecracker-v8
firecracker-v8:
	sh verification/firecracker.sh v8

.PHONY: firecracker-warm
firecracker-warm:
	sh verification/firecracker.sh warm

.PHONY: firecracker-compare
firecracker-compare:
	sh verification/firecracker.sh compare

.PHONY: firecracker-isolates
firecracker-isolates:
	sh verification/firecracker.sh isolates

.PHONY: firecracker-refill
firecracker-refill:
	sh verification/firecracker.sh refill

.PHONY: firecracker-headroom
firecracker-headroom:
	sh verification/firecracker.sh headroom

.PHONY: firecracker-serial
firecracker-serial:
	sh verification/firecracker.sh serial

.PHONY: firecracker-paired
firecracker-paired:
	sh verification/firecracker.sh paired
