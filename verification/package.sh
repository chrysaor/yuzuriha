#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
version=$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)
cargo package --locked --target-dir target
case_dir=$(mktemp -d "$PWD/target/consumer.XXXXXX")
cp -R verification/consumer/. "$case_dir/"
cd "$case_dir"
mkdir package
tar -xzf "../package/yuzuriha-$version.crate" -C package --strip-components=1
for required in LICENSE-MIT LICENSE-APACHE README.md CHANGELOG.md tests/fixtures/adaptive.trace; do
    test -s "package/$required"
done
test ! -d package/bench
test ! -d package/docs
for profile in minimum current; do
    cp "$profile.lock" Cargo.lock
    cargo +1.85.0 check --locked
    cargo +1.85.0 tree --locked -e normal --prefix none --no-dedupe -f '{p}|{f}' > tree.txt
    cat tree.txt
    awk -F'|' '
        /^tokio / && $2 == "sync,time" { tokio = 1; next }
        /^(pin-project-lite|yuzuriha|yuzuriha-consumer) / && $2 == "" { next }
        { print "unexpected dependency or features", $0; exit 1 }
        END { if (!tokio) exit 1 }
    ' tree.txt
done
cd package
cargo +1.85.0 test --locked
for example in examples/*.rs; do
    cargo +1.85.0 run --locked --example "$(basename "$example" .rs)"
done
cd "$case_dir"
sh ../../verification/migrate.sh "$case_dir"
