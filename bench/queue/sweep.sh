#!/bin/sh
# GNU time on Linux. Run from the repository root after a release build.
set -eu
test "$(ulimit -n)" -ge 16384
rss=$(mktemp)
trap 'rm -f "$rss"' EXIT
if [ "${1:-sweep}" != sweep ]; then
    test "$(ulimit -n)" -ge 32768
    echo 'run,mode,tenant,phase,delivered_s,min_second,ok,rejected,expired,http503,errors,dispatched,lag99_us,dispatch99_us,reply99_us,seconds,rss_kib'
    run=0
    modes="shared isolated isolated shared shared isolated"
    if [ "$1" = governor ]; then
        modes="isolated short dynamic pressure short pressure isolated dynamic pressure dynamic short isolated"
    fi
    if [ "$1" = compute ]; then
        modes="http single batch wait single wait http batch wait batch single http"
    fi
    if [ "$1" = warm ]; then
        modes="cold warm single wait warm wait cold single wait single warm cold"
    fi
    for mode in $modes; do
        run=$((run+1))
        if [ "$1" = compute ] || [ "$1" = warm ]; then
            binary=compute
            case "$mode" in warm|cold) binary=warm ;; esac
            rows=$(/usr/bin/time -f '%M' -o "$rss" "engine/target/release/examples/$binary" "$mode")
            rows=$(printf '%s\n' "$rows" | sed "s/^short,/$mode,/")
        else
            rows=$(/usr/bin/time -f '%M' -o "$rss" bench/target/release/queue_http outage "$mode")
        fi
        printf '%s\n' "$rows" | awk -v run="$run" -v rss="$(cat "$rss")" '{ print run "," $0 "," rss } END { if (NR != 4) exit 1 }'
    done
    exit 0
fi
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
