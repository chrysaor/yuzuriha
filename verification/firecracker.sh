#!/bin/sh
# Opt-in ARM64 guest smoke test. Never select or change the default context.
set -eu
docker_fc() {
    docker --context colima-yuzuriha "$@"
}

image=busybox@sha256:f9007078e71733edbd64ace99a0e8bd605222ac8a106685e81f1afc0240359a6
check_guest() {
    awk '
        { sub(/\r$/, "") }
        /^YUZURIHA_GUEST_READY$/ { ready = 1 }
        ready && /reboot: Power down$/ { shutdown = 1 }
        shutdown && /Firecracker exiting successfully[.] exit_code=0$/ { ok = 1 }
        ok && /^YUZURIHA_VSOCK_OK$/ { exchanged = 1 }
        END { exit !exchanged }
    '
}

mkdir -p target/firecracker
target=aarch64-unknown-linux-musl
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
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
cat > init <<'INIT'
#!/busybox sh
echo YUZURIHA_GUEST_READY
/probe guest || exit 1
exec /busybox poweroff -f
INIT
chmod 755 init busybox
printf 'busybox\ninit\nprobe\n' | cpio -o -H newc > initrd
cat > vm.json <<'JSON'
{
  "boot-source": {
    "kernel_image_path": "/boot/kernel",
    "initrd_path": "/boot/initrd",
    "boot_args": "console=ttyS0 quiet panic=1 reboot=k rdinit=/init"
  },
  "drives": [],
  "vsock": {"guest_cid": 3, "uds_path": "/run/guest.sock"},
  "machine-config": {"vcpu_count": 1, "mem_size_mib": 128}
}
JSON

id=$(docker_fc create --network none --read-only --cap-drop ALL \
    --security-opt no-new-privileges --device /dev/kvm --cpus 1 \
    --memory 256m --memory-swap 256m --pids-limit 32 --ulimit core=0 \
    --mount "type=bind,src=$work,dst=/boot,readonly" \
    --tmpfs /run:rw,noexec,nosuid,nodev,size=1m "$image" \
    timeout -s KILL 30 /boot/probe)
docker_fc start -a "$id" > "$work.log" 2>&1 || { cat "$work.log"; exit 1; }
cat "$work.log"
test "$(docker_fc inspect -f '{{.State.ExitCode}} {{.State.OOMKilled}}' "$id")" = '0 false'
check_guest < "$work.log" || {
    echo "Missing guest readiness, power down, clean Firecracker exit or vsock exchange" >&2
    exit 1
}
