#!/bin/sh
# GNU time on Linux. Run from the repository root after a release build.
set -eu
test "$(ulimit -n)" -ge 16384
rss=$(mktemp)
trap 'rm -f "$rss"' EXIT
echo 'slots,delay,delivered_s,min_second,ok,rejected,expired,failed,dispatched,lag99_us,dispatch99_us,reply99_us,rss_kib'
measure() {
    row=$(/usr/bin/time -f '%M' -o "$rss" bench/target/release/queue_http "$1" "$2")
    printf '%s,%s\n' "$row" "$(cat "$rss")"
}
for delay in 50 200 mixed 500; do
    for slots in 64 256 1024 4096; do
        measure "$slots" "$delay"
    done
done
for slots in 6144 4096 6144; do
    measure "$slots" mixed
    measure "$slots" 500
done
