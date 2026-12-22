#!/bin/sh
# Reuse the exact consumer tests against a freshly extracted local package.
set -eu
cd "$(dirname "$0")/.."
dir=$1
test -f "$dir/package/Cargo.toml"
for name in fixed adaptive; do
    app=$dir/$name
    source=verification/downstream/$name
    mkdir "$app"
    cp -R "$source/tests" "$source/Cargo.lock" "$app/"
    sed 's|^yuzuriha = .*|yuzuriha = { path = "../package" }|' "$source/Cargo.toml" > "$app/Cargo.toml"
    grep -Fx 'yuzuriha = { path = "../package" }' "$app/Cargo.toml"
    # Resolve the local replacement only in the disposable copy.
    cargo +1.85.0 test --manifest-path "$app/Cargo.toml" --target-dir "$dir/target"
    cargo +1.85.0 tree --manifest-path "$app/Cargo.toml" --locked -i yuzuriha --prefix none > "$app/tree.txt"
    grep -F "($dir/package)" "$app/tree.txt"
done
