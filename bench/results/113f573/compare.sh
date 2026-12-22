#!/bin/sh
# Run from the repository root on macOS. Use separate build directories.
set -eu
base=e50f3258a302196a104b4c00f04bdb6a83db5a9d
head=113f5735c6081c94a5b282b3f0fa6a03e5b756e4
root=$1
second=current
if [ "${3:-}" = candidate ]; then
    base=$head
    second=candidate
fi
case "$2" in
build)
    mkdir -p "$root"
    for name in base "$second"; do
        rev=$base
        if [ "$name" = current ]; then rev=$head; fi
        dir=$root/$name
        mkdir "$dir"
        git archive "$rev" Cargo.toml README.md src | tar -xf - -C "$dir"
        git archive "$head" bench/Cargo.toml bench/Cargo.lock bench/src | tar -xf - -C "$dir"
        if [ "$name" = candidate ]; then
            patch -d "$dir" -p1 < bench/results/113f573/scan.patch
        fi
        cargo build --release --locked --manifest-path "$dir/bench/Cargo.toml" --bin scheduler --bin handoff
        cp "$dir/bench/target/release/scheduler" "$dir/timed"
        cp "$dir/bench/target/release/handoff" "$dir/handoff"
        cargo build --release --locked --manifest-path "$dir/bench/Cargo.toml" --bin scheduler --features stats_alloc
        cp "$dir/bench/target/release/scheduler" "$dir/allocation"
    done
    ;;
measure)
    mkdir "$root/raw"
    for pair in 1 2 3; do
        order="base $second"
        if [ "$pair" = 2 ]; then order="$second base"; fi
        for name in $order; do
            label=current
            if [ "$name" = base ]; then label=base; fi
            prefix="$root/raw/$label-$pair"
            for n in 1 4; do
                WORKERS=$n /usr/bin/time -l "$root/$name/timed" > "$prefix-w$n.jsonl" 2> "$prefix-w$n.time"
            done
            "$root/$name/handoff" > "$prefix-handoff.txt"
            WORKERS=1 "$root/$name/allocation" > "$prefix-alloc.jsonl"
        done
    done
    ;;
*) exit 2 ;;
esac
