#!/bin/sh
# Stage only reviewed inputs. The build container gets no network or host writes.
set -eu
case "${RUST_IMAGE:-}" in
    sha256:*) ;;
    *) echo 'Set RUST_IMAGE to a trusted local Rust Alpine image ID' >&2; exit 1 ;;
esac
test "$(docker image inspect --format '{{.Id}}' "$RUST_IMAGE")" = "$RUST_IMAGE"
mkdir -p target
work=$(mktemp -d "$PWD/target/load-build.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' INT TERM HUP
mkdir -p "$work/bench/src/bin" "$work/.cargo"
cp -R src README.md Cargo.toml "$work/"
cp bench/Cargo.toml bench/Cargo.lock "$work/bench/"
mkdir -p "$work/examples/split"
cp examples/split/stages.rs "$work/examples/split/"
mkdir -p "$work/bench/src/bin/warm"
cp bench/src/bin/warm/breaker.rs "$work/bench/src/bin/warm/"
cp bench/src/bin/warm.rs "$work/bench/src/bin/"
# Cargo resolves the manifest's default-run target even for --bin warm.
cp bench/src/main.rs "$work/bench/src/"
cargo vendor --offline --locked --manifest-path bench/Cargo.toml "$work/vendor" >/dev/null
cat >"$work/.cargo/config.toml" <<'TOML'
[source.crates-io]
replace-with = "local"
[source.local]
directory = "/work/vendor"
TOML
# The builder drops DAC override and needs read access on native Linux too.
chmod -R a+rX "$work"
docker run --pull=never --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,src=$work,dst=/work,readonly" -w /work \
    --entrypoint sh "$RUST_IMAGE" -ec '
    cargo build --offline --locked --release --manifest-path bench/Cargo.toml --bin warm --target-dir /tmp/build >&2
    cat /tmp/build/release/warm
'
