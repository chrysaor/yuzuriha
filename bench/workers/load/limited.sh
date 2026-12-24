#!/bin/sh
set -eu
: "${NODE_IMAGE:?Set NODE_IMAGE to a trusted local Node Alpine image ID}"
mkdir -p target
dir=$(mktemp -d "$PWD/target/load-fixture.XXXXXXXX")
trap 'rm -rf "$dir"' EXIT
trap 'exit 1' INT TERM HUP
mkdir -p "$dir/bench/workers/load" "$dir/typescript/examples"
sh bench/workers/load/build-linux.sh >"$dir/warm"
chmod 755 "$dir/warm"
cp bench/workers/load/node.mjs bench/workers/load/trace.mjs bench/workers/load/admission.mjs "$dir/bench/workers/load/"
case "$1" in
    --linux-smoke|--linux-sustained|--linux-width|--linux-peer|--linux-symmetric|--linux-reserve|--linux-learned|--linux-split|--linux-stalls|--linux-equal|--linux-live|--linux-fresh|--linux-breaker|--linux-hold|--linux-probe|--linux-timed|--linux-swing)
        cp bench/workers/load/generator.mjs bench/workers/load/limited.mjs "$dir/bench/workers/load/" ;;
esac
cp typescript/examples/lookup.ts "$dir/typescript/examples/"
chmod -R a+rX "$dir"
LOAD_DIR="$dir" node bench/workers/load/run.mjs "$1"
