#!/bin/sh
# Build a local Linux test image using only the worker and its system libraries.
set -eu
test "$(uname -s)" = Linux
work=$(mktemp -d)
image=
cleanup() {
    rm -f "$work/worker" "$work/overlap" "$work/artifacts" "$work/libs" "$work/root.tar"
    rmdir "$work"
    if [ -n "$image" ]; then
        docker image rm "$image" >/dev/null
    fi
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP

cargo test --locked --manifest-path engine/Cargo.toml --lib --test supervisor \
    --no-run --message-format=json >"$work/artifacts"
worker=$(jq -ser '.[] | select(.target.name == "supervisor" and .executable != null) | .executable' "$work/artifacts")
strip -o "$work/worker" "$worker"
overlap=$(jq -ser '.[] | select(.target.name == "yuzuriha_engine" and .executable != null) | .executable' "$work/artifacts")
strip -o "$work/overlap" "$overlap"
chmod 755 "$work/worker" "$work/overlap"
ldd "$work/worker" >"$work/libs"
ldd "$work/overlap" >>"$work/libs"
# Preserve the absolute loader path and dereference distribution symlinks.
set -- worker overlap -C /
for path in $(awk '{for (i=1;i<=NF;i++) if ($i ~ /^\//) print $i}' "$work/libs" | sort -u); do
    case "$path" in
        /lib/*|/lib64/*|/usr/lib/*|/usr/lib64/*) set -- "$@" "${path#/}" ;;
        *) echo "Unexpected worker library path" >&2; exit 1 ;;
    esac
done
tar -chf "$work/root.tar" -C "$work" "$@"
image=$(docker import - <"$work/root.tar")
(cd "$work" && sha256sum worker overlap)
printf 'image_id=%s\n' "$image"
docker version --format 'docker_server={{.Server.Version}}'
sha256sum verification/cgroup.sh verification/engine-cgroup.sh engine/tests/supervisor/policy.rs
sh verification/cgroup.sh engine "$image"
