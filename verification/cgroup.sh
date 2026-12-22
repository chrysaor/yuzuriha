#!/bin/sh
# Optional host check using a local Node image. No mounts or image pulls.
set -eu
image=${NODE_IMAGE:?Set NODE_IMAGE to a trusted local Node image ID}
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
    id=$(docker create --pull=never --network none --read-only --cap-drop ALL \
        --security-opt no-new-privileges --user 65534:65534 --pids-limit 32 \
        --memory 96m --memory-swap 96m --cpus 1 --entrypoint node "$image" -e '
        const fs = require("node:fs");
        const read = name => fs.readFileSync("/sys/fs/cgroup/" + name, "utf8").trim();
        if (read("memory.max") !== "100663296" || read("memory.swap.max") !== "0")
            process.exit(2);
        fs.writeSync(1, "ready\n");
        const bytes = new Uint8Array(Number(process.argv[1]) * 1024 * 1024);
        bytes.fill(1);
        fs.writeSync(1, String(41 + bytes[bytes.length - 1]) + "\n");
    ' "$1")
    docker start "$id" >/dev/null
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        state=$(docker inspect --format '{{.State.Status}} {{.State.OOMKilled}} {{.State.ExitCode}}' "$id")
        case "$state" in
            exited*) break ;;
            *) sleep 1 ;;
        esac
    done
    output=$(docker logs "$id")
    printf 'buffer_mib=%s state=%s output=%s\n' "$1" "$state" "$output"
    test "$state" = "$2"
    test "$output" = "$3"
    cleanup
}

probe 128 'exited true 137' 'ready'
probe 1 'exited false 0' 'ready
42'
