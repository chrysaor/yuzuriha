#!/bin/sh
# Print only selected build facts. Never dump host environment or credentials.
set -eu
cd "$(dirname "$0")/.."
echo "Untrusted execution disabled. No independent approval or verified OS sandbox."
echo "Effective V8 sandbox and native build flags unverified. No in-process CPU or RSS ceiling."
date -u '+utc=%Y-%m-%dT%H:%M:%SZ'
git rev-parse --verify HEAD
changes=$(git status --porcelain --untracked-files=normal)
if [ -n "$changes" ]; then
    echo "Local modifications present. HEAD alone cannot reproduce this run."
fi
uname -srm
rustc -Vv
for manifest in engine/Cargo.toml bench/broker/Cargo.toml; do
    echo "$manifest"
    cargo tree --locked --manifest-path "$manifest" -i v8 --depth 1 --prefix none -f '{p} features={f}'
    cargo tree --locked --manifest-path "$manifest" -i deno_core --depth 0 --prefix none -f '{p} features={f}'
done
