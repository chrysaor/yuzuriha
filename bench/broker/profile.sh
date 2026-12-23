#!/bin/sh
# Linux only. Use a local scratch image with the reviewed binary and its loader.
set -eu
scenario=${1:-profile}
root=$PWD
dir=$(mktemp -d)
image=
cleanup() {
    if [ -n "$image" ]; then docker image rm "$image" >/dev/null; fi
    (cd "$dir" && rm -f ca.key ca.pem server.key leaf.csr leaf.ext server.der ca.der key.der worker libs root.tar)
    rmdir "$dir"
}
trap cleanup EXIT
cd "$dir"
sh "$root/bench/broker/certs.sh"
if [ "${1:-}" = test ]; then
    "$2" --ignored verified_transport
    exit
fi
strip -o worker "$root/engine/target/release/examples/warm"
chmod 755 worker
ldd ./worker >libs
set -- worker server.der ca.der key.der -C /
for path in $(awk '{for(i=1;i<=NF;i++) if ($i ~ /^\//) print $i}' libs | sort -u); do
    case "$path" in
        /lib/*|/lib64/*|/usr/lib/*) set -- "$@" "${path#/}" ;;
        *) exit 1 ;;
    esac
done
tar --owner=65534 --group=65534 -chf root.tar "$@"
image=$(docker import - <root.tar)
failed=0
measure() {
    echo "case,$1,$2,$3"
    docker run --rm --pull=never --read-only --network none --user 65534:65534 \
        --cap-drop ALL --security-opt no-new-privileges --pids-limit 128 \
        --ulimit nofile=32768:32768 --ulimit core=0:0 --cpus 4 \
        --memory "$3"m --memory-swap "$3"m "$image" /worker "$1" 16 60 "$2" "$3" || {
            echo "failed,$1,$2,$3,$?"
            failed=1
        }
}
baseline=https
case "$scenario" in
    profile-streams)
        for mode in https-h2 h2-100 h2-250 h2-500 h2-500 h2-250 h2-100 https-h2; do
            measure "$mode" 8192 2048
        done
        exit "$failed"
        ;;
    profile-recovery) baseline=h2-delay; variant=h2-cut; set -- 8192 ;;
    profile-reuse) baseline=https-affine; variant=https-h2; set -- 8192 ;;
    profile-verifier) baseline=https-timed; variant=https-affine; set -- 8192 ;;
    profile-prime) variant=https-prime; set -- 64 2048 ;;
    profile-drain) variant=https-drain; set -- 64 2048 ;;
    profile-pressure) variant=https-drain; set -- 8192 ;;
    *) variant= ;;
esac
if [ -n "$variant" ]; then
    for steps do
        measure "$baseline" "$steps" 2048
        measure "$variant" "$steps" 2048
        measure "$variant" "$steps" 2048
        measure "$baseline" "$steps" 2048
    done
    exit "$failed"
fi
for order in '1 2 3 4 5' '5 4 3 2 1'; do
    for i in $order; do
        case $i in
            1) measure http 64 2048 ;;
            2) measure https 64 2048 ;;
            3) measure https 2048 2048 ;;
            4) measure https 2048 1280 ;;
            5) measure https 8192 2048 ;;
        esac
    done
done
exit "$failed"
