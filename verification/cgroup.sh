#!/bin/sh
# Fixed Node or Rust worker in a local image. No mounts or image pulls.
set -eu
if [ "${1:-}" = engine ]; then
    image=${2:?Missing local worker image}
    entry=/worker
else
    image=${NODE_IMAGE:?Set NODE_IMAGE to a trusted local Node image ID}
    entry=node
fi
id=
cleanup() {
    if [ -n "$id" ]; then
        docker rm -f "$id" >/dev/null
        id=
    fi
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP

probe() {
    size=$1
    expected_state=$2
    expected_output=$3
    pids=${4:-32}
    if [ "$entry" = /worker ]; then
        set -- --ulimit cpu=1:3 --ulimit core=0:0 --entrypoint "$entry" "$image" "cgroup-$size"
    else
        set -- --entrypoint "$entry" "$image" -e '
        const fs = require("node:fs");
        const read = name => fs.readFileSync("/sys/fs/cgroup/" + name, "utf8").trim();
        if (read("memory.max") !== "100663296" || read("memory.swap.max") !== "0")
            process.exit(2);
        fs.writeSync(1, "ready\n");
        const bytes = new Uint8Array(Number(process.argv[1]) * 1024 * 1024);
        bytes.fill(1);
        fs.writeSync(1, String(41 + bytes[bytes.length - 1]) + "\n");
    ' "$size"
    fi
    id=$(docker create --pull=never --network none --read-only --cap-drop ALL \
        --security-opt no-new-privileges --user 65534:65534 --pids-limit "$pids" \
        --memory 96m --memory-swap 96m --cpus 1 "$@")
    docker start "$id" >/dev/null
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        state=$(docker inspect --format '{{.State.Status}} {{.State.OOMKilled}} {{.State.ExitCode}}' "$id")
        case "$state" in
            exited*) break ;;
            *) sleep 1 ;;
        esac
    done
    output=$(docker logs "$id")
    printf 'case=%s pids=%s state=%s output=%s\n' "$size" "$pids" "$state" "$output"
    test "$state" = "$expected_state"
    if [ "$size" = overlap ] && [ "$pids" = 32 ]; then
        # An empty libtest filter also exits zero. Require the named case.
        printf '%s\n' "$output" | grep -Fx "$expected_output"
        for case_name in panic_after_write_retires_worker_before_queued_retry \
            panic_during_cancellation_retires_before_queued_write \
            cancelling_a_pending_operation_keeps_the_worker_available; do
            printf '%s\n' "$output" | grep -Fx "test overlap::mailbox::tests::$case_name ... ok"
        done
    else
        test "$output" = "$expected_output"
    fi
    cleanup
}

probe 128 'exited true 137' 'ready'
probe 1 'exited false 0' 'ready
42'

if [ "$entry" = /worker ]; then
    # A stricter but different policy must fail before the first lookup.
    probe guard-healthy 'exited false 78' '' 24
    probe overlap 'exited false 78' '' 24
    probe overlap 'exited false 0' 'test overlap::peer_finishes_while_lookup_is_held ... ok'
    probe guard-buffers 'exited false 30' 'ready'
    probe guard-promises 'exited false 31' 'ready'
    probe guard-output 'exited false 32' 'ready'
    probe guard-heap 'exited false 33' 'ready'
    probe guard-healthy 'exited false 0' 'ready
42'
fi
