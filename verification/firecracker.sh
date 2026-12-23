#!/bin/sh
# Opt-in ARM64 guest smoke test. Never select or change the default context.
set -eu
mode=${1:-smoke}
case "$mode" in
    smoke) guest_mib=128; container_mem=256m ;;
    v8|warm) guest_mib=512; container_mem=768m ;;
    *) exit 2 ;;
esac
docker_fc() {
    docker --context colima-yuzuriha "$@"
}

image=busybox@sha256:f9007078e71733edbd64ace99a0e8bd605222ac8a106685e81f1afc0240359a6
check_guest() {
    awk -v mode="$mode" '
        { sub(/\r$/, "") }
        /^YUZURIHA_GUEST_READY$/ { ready = 1 }
        ready && /reboot: Power down$/ { shutdown = 1 }
        shutdown && /Firecracker exiting successfully[.] exit_code=0$/ { ok = 1 }
        ok && /^YUZURIHA_WARM_OK$/ { warm = 1 }
        ok && (mode != "warm" || warm) && /^YUZURIHA_V8_DOUBLE_OK$/ { doubled = 1 }
        ok && (mode == "smoke" || doubled) && /^YUZURIHA_VSOCK_OK$/ { exchanged = 1 }
        END { exit !exchanged }
    '
}

mkdir -p target/firecracker
target=aarch64-unknown-linux-musl
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
cargo build --locked --release --target "$target" --target-dir target/firecracker/build \
    --manifest-path verification/vsock/Cargo.toml
cd target/firecracker
work=$(mktemp -d "$PWD/boot.XXXXXX")
id=
started=no
cleanup() {
    status=$?
    trap - EXIT
    trap '' INT TERM HUP
    if [ -n "$id" ]; then docker_fc rm -f "$id" >/dev/null || status=1; fi
    cd / || status=1
    rm -rf "$work" "$work.log" || status=1
    if [ "$started" = yes ]; then
        colima stop yuzuriha || status=1
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP

fetch() {
    if [ ! -f "$1" ]; then
        curl -fsSL --max-time 600 --retry 2 "$2" -o "$work/download"
        mv "$work/download" "$1"
    fi
    printf '%s  %s\n' "$3" "$1" | shasum -a 256 -c -
}
fetch fc.tgz https://github.com/firecracker-microvm/firecracker/releases/download/v1.19.0/firecracker-v1.19.0-aarch64.tgz \
    73ff6d342a3a318c8c233325dbcbc422ee40713ea174d53c190bf76cd2f6d19d
fetch kernel https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/aarch64/vmlinux-6.1.155 \
    e3544b10603acbf3db492cb52e000d22ba202cb4b63b9add027565683e11c591

tar -xOf fc.tgz release-v1.19.0-aarch64/firecracker-v1.19.0-aarch64 > "$work/firecracker"
chmod 755 "$work/firecracker"
cp kernel "$work/kernel"
cp "build/$target/release/vsock-probe" "$work/probe"
if [ "$mode" != smoke ]; then
    # ARM64 V8 needs __clear_cache, which the self-contained Rust linker lacks.
    fetch gcc.deb https://deb.debian.org/debian/pool/main/g/gcc-12-cross/libgcc-12-dev-arm64-cross_12.2.0-14cross1_all.deb \
        ff1324e262bae2c3aad685c2ed52bd531ab0a2a337a0fe35c3b720947d55b2ba
    tar -xOf gcc.deb data.tar.xz | tar -xJOf - ./usr/lib/gcc-cross/aarch64-linux-gnu/12/libgcc.a > libgcc.a
    RUSTY_V8_ARCHIVE_SHA256=7ce87b62fb255d922c232852517847ee990b8f7d232299f54b45c854306e4edf \
        CARGO_PROFILE_DEV_DEBUG=0 cargo rustc --locked --target "$target" --target-dir build \
        --manifest-path ../../engine/Cargo.toml --example vsock -- -C strip=symbols -C link-arg="$PWD/libgcc.a"
    cp "build/$target/debug/examples/vsock" "$work/guest"
else
    cp "$work/probe" "$work/guest"
fi
cd "$work"
# Only stop a profile this test owns. Never disrupt an existing session.
test "$(colima list | awk '$1 == "yuzuriha" {print $2}')" = Stopped || {
    echo "Expected a stopped yuzuriha profile" >&2
    exit 1
}
started=yes
colima start yuzuriha --activate=false
id=$(docker_fc create --network none "$image" true)
docker_fc cp "$id:/bin/busybox" busybox
docker_fc rm "$id" >/dev/null
id=
guest_arg=guest
if [ "$mode" = warm ]; then guest_arg=warm; fi
cat > init <<INIT
#!/busybox sh
/busybox mount -t devtmpfs devtmpfs /dev || exit 1
/busybox mount -t proc proc /proc || exit 1
echo YUZURIHA_GUEST_READY
/guest $guest_arg || exit 1
exec /busybox poweroff -f
INIT
chmod 755 init busybox
mkdir proc dev
printf 'busybox\ninit\nguest\nproc\ndev\n' | cpio -o -H newc > initrd
cat > vm.json <<JSON
{
  "boot-source": {
    "kernel_image_path": "/boot/kernel",
    "initrd_path": "/boot/initrd",
    "boot_args": "console=ttyS0 quiet panic=1 reboot=k rdinit=/init"
  },
  "drives": [],
  "vsock": {"guest_cid": 3, "uds_path": "/run/guest.sock"},
  "machine-config": {"vcpu_count": 1, "mem_size_mib": $guest_mib}
}
JSON

set --
if [ "$mode" != smoke ]; then set -- "$mode"; fi
id=$(docker_fc create --network none --read-only --cap-drop ALL \
    --security-opt no-new-privileges --device /dev/kvm --cpus 1 \
    --memory "$container_mem" --memory-swap "$container_mem" --pids-limit 32 --ulimit core=0 \
    --mount "type=bind,src=$work,dst=/boot,readonly" \
    --tmpfs /run:rw,noexec,nosuid,nodev,size=1m "$image" \
    timeout -s KILL 30 /boot/probe "$@")
docker_fc start -a "$id" > "$work.log" 2>&1 || { cat "$work.log"; exit 1; }
cat "$work.log"
test "$(docker_fc inspect -f '{{.State.ExitCode}} {{.State.OOMKilled}}' "$id")" = '0 false'
check_guest < "$work.log" || {
    echo "Missing $mode guest, shutdown or vsock evidence" >&2
    exit 1
}
