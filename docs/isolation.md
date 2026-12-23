# Host-selected isolation

Design and validation plan for [#49](https://github.com/chrysaor/yuzuriha/issues/49).
The published Rust pool keeps its current API and dependency graph. Only
cooperative tasks belong in it directly. The separate engine accepts reviewed
fixtures. **Reject untrusted execution before compilation** until independent
[qualification](https://github.com/chrysaor/yuzuriha/issues/23) and explicit
approval for the exact deployment. No profile below has that approval.

## What must remain separate?

Assume a caller can forge tenant hints, submit expensive inputs and race
cancellation. For future hostile workloads, assume the guest and its reports
can be compromised. Protect other tenants' data, broker authority and capacity.
Trust the authenticator, registry, broker, deployment controller and host
verifier. A compromised host or control plane invalidates their evidence.
Shared hardware timing channels and upstream availability remain risks.

| Boundary | Protects against | Residual exposure and cost | Yuzuriha support | Qualified for hostile code |
| --- | --- | --- | --- | --- |
| Logical admission | Excess concurrent calls on configured routes | Shared memory and executor, small accounting cost | Published Rust pool | No |
| Fresh V8 isolate | Accidental reuse of JS globals and heap state | Shared native process, isolate startup and heap | Reviewed experiment | No |
| Constrained OS process | Direct address-space sharing and process crashes | Shared kernel, inherited handles, IPC and process memory | Linux limit tests only | No |
| [gVisor](https://gvisor.dev/docs/architecture_guide/security/) | Direct exposure to much of the host syscall interface | Sandbox and host bugs, syscall compatibility and overhead | Proposed | No |
| Firecracker microVM | Sharing a guest kernel across domains when each has its own VM | KVM, VMM and host exposure, boot and guest RAM | Proposed | No |
| Dedicated node | Co-residency with other customer domains on that node | Shared management plane and network, idle capacity | Proposed placement constraint | No |

Compose constraints explicitly. A dedicated node can still require a microVM.
A sandbox cannot substitute for a required guest kernel. Every backend still
needs bounded admission and a broker that authorizes each operation.

## Optional host adapter

Rust sketch for a separate host package. Only trusted startup code constructs
the registry and backend handles. The authentication layer mints opaque
principals. The caller supplies a bounded payload, never a pool handle.

```rust,ignore
enum Backend { Cooperative, FreshV8, Process, GVisor, KataFirecracker, Firecracker }
struct Policy { required: Controls, backend: Backend }
struct Registry {
    defaults: Policy,
    tenants: Map<Principal, (TenantId, DomainId, AdditionalControls, Option<Backend>)>,
    epoch: Epoch,
}
enum Denied {
    UnknownPrincipal, UntrustedDisabled, Unsupported, Unqualified,
    MissingEvidence, StaleEvidence, Mismatch, Revoked, Expired, Overloaded,
}
trait HostDispatch {
    fn try_dispatch(&self, who: &AuthenticatedPrincipal, job: BoundedJob,
                    deadline: Instant) -> Result<PendingTurn, Denied>;
}
```

1. Resolve the principal in a bounded registry. Unknown identities get no
   default tenant. Resolve code digest, trust class and permitted operations
   from the host catalog. Reject untrusted code even if a VM is available.
2. Union mandatory host, workload and tenant controls. Pick the configured
   tenant backend or the host default when no override exists. Require that
   exact backend to satisfy every control and the approved deployment tuple.
   Reject conflicts. For example, if the default is fresh V8 and tenant B
   requires a guest kernel, B needs an explicit VM mapping. Removing it
   denies B while tenant A can continue on fresh V8.
3. Reserve bounded tenant and global work, input and reply bytes synchronously.
   Return an owning future. Dropping it before first poll releases all
   reservations. Bound provisioning separately and use one absolute deadline
   through queueing, launch, verification, execution and delivery. Perform
   I/O, callbacks, wakeups and awaits outside scheduler locks.
4. Require an authenticated host observer to bind a fresh challenge to the
   domain, policy epoch, backend, node boot ID, instance ID, worker generation,
   image and runtime digests, effective resource and network controls, and
   expiry. Check against the approved manifest and the actual dispatch
   channel. A guest assertion, label or requested runtime alone is insufficient.
   Reject absent, replayed, expired or inconsistent evidence before sending
   code, data or grants. Never queue a fallback to a weaker backend.
5. Serialize dispatch commitment and revocation at the host gateway. Consume
   the one-use challenge and recheck deadline, evidence lease, generation
   and current policy in that transition. Fence old channels on restart.
   Revalidate at each broker call and completion. Return generic denials
   externally and count typed causes internally without recording payloads.

## Revocation and reuse

Key workers, connection pools, TLS tickets and caches by tenant, trust domain,
epoch and backend instance generation. Include destination, credential version
and TLS policy for connections. Disable cross-key HTTP/2 coalescing and session
resumption. Keep secrets in the broker. Bind each one-use grant to the key,
turn, operation, object and deadline. Never share mutable heaps, backing stores,
writable disks or post-secret snapshots. Keep fresh isolates until
[#29](https://github.com/chrysaor/yuzuriha/issues/29) clears reuse.

On policy change, close admission for the old epoch, revoke grants, reject
queued turns and cancel running work. Drain connections, discard tickets,
destroy old instances and erase private scratch storage. Require new evidence
before reopening. Drop releases caller reservations once. Transfer any live
external work to a bounded supervisor until joined or killed, keeping its
physical quota charged. Quarantine on failed teardown. Discard late replies
without releasing a successor's permits. Never replay an uncertain write.

## Deployment candidates

- **Kubernetes with Kata and Firecracker.** Prefer this trial where operators
  already manage Kubernetes. Pin a [RuntimeClass](https://kubernetes.io/docs/concepts/containers/runtime-class/)
  and [Kata Firecracker handler](https://github.com/kata-containers/kata-containers/blob/main/docs/how-to/how-to-use-kata-containers-with-firecracker.md).
  Restrict changes with RBAC and admission checks. Use one domain per pod VM,
  protected node labels, taints and verified KVM nodes. Reserve pod overhead.
  Deny privileged pods, host namespaces, host mounts and service account
  tokens. Correlate pod UID and CRI sandbox with the actual VMM process,
  guest image and cgroup on the node. Reject a handler pointing to another
  hypervisor. Require an enforcing [network plugin](https://kubernetes.io/docs/concepts/services-networking/network-policies/),
  default-deny ingress and egress, and host filtering for node and metadata
  access. Probe enforcement before admitting traffic. Permit only the broker.
- **Standalone Firecracker.** Prefer this trial for a fixed Linux fleet with
  a trusted lifecycle supervisor. Follow the [production host guidance](https://github.com/firecracker-microvm/firecracker/blob/main/docs/prod-host-setup.md).
  Verify KVM, pinned kernel and rootfs, jailer identity, seccomp, cgroup
  limits, private API socket and per-VM network namespace. Filter TAP traffic
  on the host and allow only authenticated broker traffic. The operator owns
  scheduling, patching, orphan cleanup and replacement after crashes.

For either trial, start with synthetic fixtures on isolated nodes. On drift,
failed probes or budget violations, stop dispatch and drain as above. Restore
only a previously approved manifest that still satisfies current requirements,
repeat probes and issue fresh leases. Otherwise keep the affected route closed.

## Acceptance tests for a future adapter

Use explicit barriers at admission, dispatch commitment and completion.
Collect broker invocation counts, denial kinds, instance identities and final
quota balances from trusted observers.

| Inject | Required observation |
| --- | --- |
| Forge B's tenant or backend in A's input, then submit an unknown principal | A retains A's policy. Unknown caller gets no reservation. |
| Replay a lease after restart, omit evidence, change the handler, expire a lease while queued | Distinct internal denial, zero guest payloads and broker calls. |
| Revoke just before commitment and just after it | First sends nothing. Second drains, rejects late grants and discards stale replies. |
| Drop unpolled, cancel during boot, stall teardown, exhaust memory or lose the VM | Bounded counts, no downgrade, no new physical slot until cleanup. |
| Alternate A and B with identical object IDs and origins | No shared marker, ticket, connection, secret or accepted foreign grant. |
| Repeat [#47](https://github.com/chrysaor/yuzuriha/issues/47) stream saturation and [#48](https://github.com/chrysaor/yuzuriha/issues/48) eviction, settings and disconnect tests across epochs | Healthy peers progress within budget. No stale stream reuse or duplicate write. |
| Remove network enforcement or place another domain on a dedicated node | Failed preflight closes the route before user traffic. |

Follow [#31](https://github.com/chrysaor/yuzuriha/issues/31) separately for
each deployment. Pre-register correctness, resource and latency budgets.
Record hardware, host and guest revisions, policy digest, CPU quota, memory,
tenant mix and queue limits. Randomize repeated matched trials with an isolated
generator. Separate cold request-to-verified-ready and first-reply time from
warm throughput. Measure idle and peak host memory per domain including the
VMM, guest allocation and safe density. Report successful replies/s, p50/p95/p99,
rejections, timeouts and recovery under slow tools, stalls and restarts.
Publish failures, raw trials and uncertainty. A fast run cannot waive a failed
security check.

## Local ARM64 boot check

[The smoke test](../verification/firecracker.sh) exercises a single reviewed
guest on Apple Silicon. Run it from a trusted checkout shared with Colima.
It needs Docker CLI, Colima with VZ nested virtualization, curl, shasum,
tar, cpio and the pinned Rust toolchain. Use a dedicated, stopped profile. For initial setup only,
create it on a supported Mac and check for the KVM device.

```sh
rustup target add aarch64-unknown-linux-musl
colima start yuzuriha --vm-type vz --nested-virtualization --cpu 4 --memory 4 --activate=false
colima ssh --profile yuzuriha -- ls -l /dev/kvm
colima stop yuzuriha
```

Run `make firecracker-smoke` with exclusive use of that profile. The test
checks SHA-256 pins for [Firecracker](https://github.com/firecracker-microvm/firecracker/releases/tag/v1.19.0)
and the [upstream CI guest kernel](https://github.com/firecracker-microvm/firecracker/blob/main/docs/getting-started.md)
under `target/firecracker` before starting the profile. Delete a mismatched
cache entry and investigate upstream changes before updating any pin. The
kernel pin records the downloaded bytes without independent provenance
verification. Docker pulls BusyBox by ARM64 digest on first use.

The script targets only `colima-yuzuriha`, removes its containers and stops
the profile on exit. After a host crash or forced kill, check `colima list`
and run `colima stop yuzuriha` if needed. This opt-in check is separate from
`make verify` and CI. It exercises neither a tenant workload nor production
jailer, broker, policy verification or cross-domain isolation.

### One request over virtio-vsock

The [Rust probe](../verification/vsock/src/main.rs) runs on both sides of
the VM boundary. The host is the Linux container running Firecracker.
It binds a Unix listener on a private 1 MiB tmpfs before launching the VMM.
Guest CID 3 connects to host CID 2 on port 5050. [Firecracker](https://github.com/firecracker-microvm/firecracker/blob/main/docs/vsock.md)
forwards that connection to `/run/guest.sock_5050`. No IP network is enabled.

Each frame has a one-byte tag and a big-endian 64-bit value. The host sends
`Q` with a fresh value from Linux urandom. The guest answers `R` with that
value plus one modulo 2⁶⁴. Only a matching result earns an `A` carrying the
original value. The guest waits for this acknowledgement before powering off.
One 30-second container watchdog covers launch, accept, exchange and shutdown.
There is no retry. This detects a stale fixed response. It provides no
authentication, authorization or evidence of a trustworthy guest.

Run `make vsock-check` on macOS or Linux for the stream tests without KVM.
These run under `make verify` as well. The separate verification package
uses Linux-only socket2 for safe AF_VSOCK construction. The published pool
has no new dependencies. The full VM check requires `make firecracker-smoke`.

### Observed boot

On an M3 Max with macOS 26.6.2, Colima 0.10.3 (4 CPUs, 4 GiB, VZ),
Firecracker 1.19.0 booted Linux 6.1.155 with one vCPU and 128 MiB.
The network-disabled container had one CPU, 256 MiB, no extra swap and a
32-task limit. The guest had an initramfs containing BusyBox and the Rust probe, with no block drive.
Within the 30-second container timeout the test observed, in order:

1. PID 1 printed `YUZURIHA_GUEST_READY`.
2. The guest kernel reported `reboot: Power down`.
3. Firecracker reported a clean exit.
4. The Rust host printed `YUZURIHA_VSOCK_OK` after validating the response
   and reaping the VMM. Docker returned zero without an OOM kill.

The run logged cache topology, PCI option and SELinux deprecation warnings.
The profile stopped and the original Docker context remained active.

### Reviewed TypeScript in the guest

After the same setup, run `make firecracker-v8` with the profile stopped.
This boots a fresh guest for one request. The [guest example](../engine/examples/vsock.rs)
embeds [double.ts](../engine/examples/double.ts). It transforms TypeScript
and executes the async export inside the guest using `Trust::Reviewed` and
the engine's five-second deadline. No script, trust setting or tool grant
travels on the wire.

The [protocol](../verification/vsock/src/lib.rs) uses a distinct `D` request
with a random 52-bit unsigned integer. Doubling the largest input still
produces an exact JavaScript integer. The guest rejects larger inputs before
execution. It parses the JSON result as an unsigned integer and sends `R`.
The host computes the expected double independently and acknowledges only
a match. Any execution error ends the exchange without a result. The host
requires guest power down, successful VMM exit and both
`YUZURIHA_V8_DOUBLE_OK` and `YUZURIHA_VSOCK_OK`.

The script builds a static ARM64 musl guest in the dev profile without
debug information. It pins the compressed [V8 158.1.0 archive](https://github.com/denoland/rusty_v8/releases/tag/v158.1.0)
and [Debian ARM64 cross library](https://deb.debian.org/debian/pool/main/g/gcc-12-cross/)
by SHA-256. macOS bsdtar extracts libgcc.a locally for V8's ARM64
`__clear_cache` reference. No system package installation is needed.
The lightweight smoke test skips both downloads.

On the same M3 Max setup the V8 check passed with one vCPU, 512 MiB guest
RAM and a 768 MiB container limit. The guest mounts its own devtmpfs and
procfs. The network, task, swap and 30-second watchdog limits remain the
same. These are test settings, with no minimum-memory or throughput claim.
`make engine-check` also exercises the module at zero, 21 and the maximum
input without KVM. The VM test remains opt-in. A correct reply provides
no attestation, and untrusted execution remains disabled.

### One warm VM in a reviewed domain

With the same prerequisites, run `make firecracker-warm` once per boot.
The host selects the [warm fixture](../engine/examples/warm.ts) before launch.
One guest process handles exactly 16 serial turns over a single connection.
Every turn transforms the module and creates a fresh V8 isolate. The module
rejects a pre-existing global marker, installs one containing the input and
checks it after an await. This checks one JavaScript property. It cannot
detect residual native memory, shared credentials or other side channels.

A `W` request combines a random 48-bit session value with a four-bit turn
number, starting at zero. The guest requires the same session and the next
turn before executing. The host verifies the doubled value before sending
the acknowledgement. The guest checks that acknowledgement before accepting
the next turn. Any error terminates the session without retry. The five-second
engine deadline applies per invocation and the 30-second container watchdog
covers the entire run. The final `YUZURIHA_WARM_OK` requires VMM exit.

This is a single-slot experiment with no caller-provided code, parallel
dispatch or cross-tenant assignment. Keep production reuse gated by
[#29](https://github.com/chrysaor/yuzuriha/issues/29) and untrusted code
disabled under [#23](https://github.com/chrysaor/yuzuriha/issues/23).

#### Timing boundaries

The host measures from just before spawning Firecracker to accepting the
guest connection. This excludes builds, Colima startup and container setup.
Each exchange runs from the host request write through response validation
and the acknowledgement write. It excludes waiting for the guest to read
that acknowledgement and excludes shutdown. Turn zero includes the first
engine initialization. The other 15 turns still pay for fresh isolates.

On 2026-12-24 KST, four separate warm runs completed all 64 turns on an
M3 Max running macOS 26.6.2 and Colima 0.10.3 (VZ, 4 CPUs, 4 GiB).
Each used Firecracker 1.19.0, ARM64 Linux 6.1.155, one vCPU, 512 MiB guest
RAM and the same 768 MiB container limits as the single V8 check. Rust
1.100.0 built the host in release mode and the guest in the dev profile
with debug information disabled. No external API or additional tenant
participated. The machine was shared with other workloads.

The median of the 60 subsequent exchanges was 126.85 ms
(range 64.05–291.40 ms). These serial samples share four VMs. They do
not establish sustained throughput or a speedup against another service.

Two separate single-turn V8 checks failed while a local build was running.
The first lost its connection before receiving a full reply. After adding
redacted guest diagnostics, the second reported an engine deadline before
disconnecting. The cause of the first failure remains unknown. The same
single-turn check and warm run 4 passed after the build with both timeouts
unchanged. Run the VM checks separately from builds to reduce contention.
The lightweight smoke check also passed.

Raw host timings in microseconds

| Phase | Boot 1 | Boot 2 | Boot 3 | Boot 4 |
| --- | ---: | ---: | ---: | ---: |
| Launch to accept | 5272143 | 5231825 | 10854315 | 4946902 |
| Turn 0 | 3265304 | 3561991 | 3498553 | 2759803 |
| Turn 1 | 136877 | 178442 | 214987 | 117857 |
| Turn 2 | 145470 | 124975 | 138102 | 119737 |
| Turn 3 | 119324 | 142326 | 143636 | 95829 |
| Turn 4 | 129696 | 133207 | 135602 | 94650 |
| Turn 5 | 110923 | 146853 | 115666 | 103990 |
| Turn 6 | 139733 | 243314 | 93435 | 105401 |
| Turn 7 | 115314 | 291401 | 104395 | 106664 |
| Turn 8 | 112977 | 193324 | 120384 | 102933 |
| Turn 9 | 124301 | 161043 | 134540 | 99177 |
| Turn 10 | 131904 | 155733 | 157774 | 111129 |
| Turn 11 | 109825 | 184567 | 116705 | 111226 |
| Turn 12 | 133276 | 145391 | 120655 | 119236 |
| Turn 13 | 131994 | 223015 | 135613 | 105869 |
| Turn 14 | 138093 | 177086 | 128734 | 112473 |
| Turn 15 | 102134 | 64048 | 145643 | 100344 |

### Release and prepared TypeScript comparison

Run `make firecracker-compare` with the same dedicated profile stopped and
no concurrent builds. The script finishes both builds before starting
Colima. It runs nine fresh guests sequentially, then stops the profile
even on failure. Each boot gets a fresh container, the same reviewed
[warm.ts](../engine/examples/warm.ts) and a single 16-turn session.
The host binary always uses the release profile.

| Arm | Guest build | TypeScript transformation |
| --- | --- | --- |
| A | Dev, debug information disabled | Every turn |
| B | Release | Every turn |
| C | Same binary as B | Once before connecting |

C reuses only the immutable output of `PreparedActor::prepare`. All arms
still create fresh isolates, check the global marker, verify the result
and use the five-second turn deadline and 30-second container watchdog.
The guest reports `prepare_us` in C. That time is already included in the
host's launch-to-accept measurement. Adding it again would double count it.

The [predeclared comparison](https://github.com/chrysaor/yuzuriha/issues/55)
rotates ABC, BCA and CAB to place each arm first, second and third once.
The unit of comparison is one boot. Take the median of turns 1 through 15,
keeping launch and turn 0 separate. Within each block compare B with A and
C with B. Compute the percentage reduction as 100 × (1 − new / baseline).
Keep failed boots visible and omit incomplete pairs. No replacement runs.

#### Local results, 2026-12-24 KST

The [raw timings in microseconds](../bench/results/firecracker/warm.csv)
cover 144 verified turns across nine boots. The M3 Max ran macOS 26.6.2,
Colima 0.10.3 with VZ (4 CPUs, 4 GiB), Firecracker 1.19.0 and ARM64
Linux 6.1.155. Rust 1.100.0 built the musl guests with the same pinned
V8 archive. Each VM had one vCPU and 512 MiB in a network-disabled
one-CPU, 768 MiB container. No external calls or concurrent turns ran.

Each column below is the median of three boot-level measurements, in ms.
The last column takes the median of turns 1–15 within each boot first.

| Arm | Launch to accept | Preparation inside launch | Turn 0 | Subsequent turns |
| --- | ---: | ---: | ---: | ---: |
| A · dev | 2845.11 | — | 1742.05 | 73.42 |
| B · release | 2608.51 | — | 1427.64 | 57.91 |
| C · release, prepared | 2709.49 | 83.20 | 1330.32 | 58.04 |

Release reduced subsequent exchange latency in all three blocks. The paired
reductions were 21.36%, 12.18% and 23.90%. Preparing once had mixed results
against release with per-turn transformation. The paired reductions were
−4.09%, 4.27% and 4.16%. The median paired change can differ from the ratio
of column medians because pairing preserves the order of the blocks.

Use release for further measurements. These three blocks offer little
evidence for changing the preparation default on this small fixture.
The dev baseline also varied between this run and the earlier experiment.
Compare arms within this run only. The figures do not predict production
throughput, external API latency or multi-tenant isolation.

A setup attempt stopped before boot due to a temporary filename collision.
The [first comparison batch](../bench/results/firecracker/invalid-exit-check.csv)
is retained separately. A malformed shell condition prevented validation
of container exit and OOM status on all nine boots. The table includes only
the complete batch after correcting that check. No individual boot was
rerun within either batch.

### Single-use runtime creation

Run `make firecracker-isolates` after the same ARM64 setup, with the dedicated
profile stopped and builds idle. The [experiment](../engine/src/isolate_probe.rs)
requires the unpublished engine's `isolate-probe` feature. It only runs
the embedded [marker fixture](../engine/examples/warm.ts). The protocol
cannot select source code, a tool grant or a different trust domain.

Both arms prepare TypeScript once and initialize the V8 platform before
connecting. Each runtime stays on a dedicated thread and receives at most
one input. The synchronous owner waits for a checked result and joins the
thread before replying. An error retires the batch. Dropping it disconnects
and joins workers that never received input. The existing promise limit,
five-second invocation deadline and 30-second container watchdog remain
in force. The external watchdog covers setup and teardown as well.

- **Demand (A)** builds one runtime after receiving each request.
- **Stock (B)** builds four runtimes serially before connecting. Requests
  4, 8 and 12 (zero-based) each pay for a full synchronous refill. Nothing
  is replenished in the background. No used isolate returns to the pool.

The guest records `runtime_us` around the runtime factory, including extension
configuration and `JsRuntime::try_new`. That includes V8 isolate creation
and Deno initialization. It excludes thread and Tokio setup, module loading,
invocation and teardown. The value belongs to the slot consumed by that turn,
which may have been built earlier. Do not subtract it from the same row's
host exchange time. Guest `setup_us` includes initial stock and is already
inside host launch-to-accept time. Samples are printed after the last ACK.

The [comparison plan](https://github.com/chrysaor/yuzuriha/issues/56) uses
AB, BA and AB with 16 verified exchanges per boot. Compare boot medians
over turns 1–15, including all refills. The count below 10 ms uses every
exchange, including turn zero. Build time, VM startup and shutdown are
outside the exchange timer.

#### Single-use results, 2026-12-24 KST

The [96 raw samples](../bench/results/firecracker/isolates.csv) came from
six fresh Firecracker 1.19.0 VMs on an M3 Max running macOS 26.6.2 and
Colima 0.10.3 (VZ, 4 CPUs, 4 GiB). Each ARM64 Linux 6.1.155 guest had one
vCPU and 512 MiB in a 768 MiB, one-CPU container with networking disabled.
Rust 1.100.0 built both sides in release mode. There were no external
calls, tools, overlapping requests or other tenants in the fixture.

Times are in milliseconds. Runtime and exchange columns show medians over
turns 1–15. Launch includes setup. All 16 replies per boot were correct.

| Boot | Arm | Launch | Guest setup | Turn 0 | Runtime | Exchange | Below 10 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | Demand | 2875.31 | 205.49 | 1330.43 | 41.23 | 48.98 | 0/16 |
| 2 | Stock | 3821.46 | 1497.84 | 110.59 | 42.54 | 4.31 | 11/16 |
| 3 | Stock | 3763.34 | 1420.55 | 113.83 | 44.48 | 4.54 | 11/16 |
| 4 | Demand | 2678.34 | 220.33 | 1324.74 | 50.65 | 58.37 | 0/16 |
| 5 | Demand | 2730.48 | 199.27 | 1131.87 | 47.37 | 57.43 | 0/16 |
| 6 | Stock | 4154.97 | 1505.56 | 111.64 | 47.01 | 4.62 | 11/16 |

The median of the three exchange medians fell from 57.43 to 4.54 ms.
The cost moved into startup and refills. Only 33 of 48 stock exchanges
finished below 10 ms. The nine refills took 173.68–220.09 ms (median
198.36 ms). Across all 45 post-first exchanges per arm, mean latency
went from 55.80 to 43.07 ms while nearest-rank p95 rose from 77.04 to
199.49 ms. Synchronous refills are a poor fit for a 10 ms latency budget.

These are observations from three short sessions per arm on nested
virtualization. They do not qualify a sustained rate, an availability
guarantee or a production security boundary. Keep the default unchanged.

### Background replenishment and guest memory, 2026-12-24 KST

Run `make firecracker-refill` with the same stopped profile and idle host
as above. The [144 samples](../bench/results/firecracker/refill.csv)
cover nine fresh release VMs in ABC, BCA, CAB order. All nine completed
16 serial exchanges with correct replies on the same M3 Max, VZ, kernel,
Firecracker and Rust versions as the single-use experiment. Each guest
had one vCPU and 512 MiB, with the same container limits and embedded
`warm.ts`. No boots were replaced.

A waits until the stock is empty and refills synchronously. B starts a
replacement after joining each consumed worker. C adds a memory budget to
B. All three prefill before accepting, cap starting, ready and active
isolates together at four, and discard each isolate after one turn.
Background construction can overlap exchanges, so runtime construction
times cannot be subtracted from exchange times to estimate transport cost.

| Arm | Median (ms) | Mean (ms) | p95 (ms) | Max (ms) | Below 10 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| A · Stock | 4.514 | 44.034 | 202.226 | 227.238 | 33/48 |
| B · Background | 3.271 | 33.967 | 157.934 | 174.982 | 31/48 |
| C · Adaptive | 9.992 | 43.169 | 172.181 | 209.697 | 23/48 |

Latency statistics pool turns 1–15 from each boot (45 observations per
arm, nearest-rank p95 at rank 43). The last column includes turn 0.
B reduced observed p95 by 21.9% relative to A, yet fewer exchanges met
10 ms. C selected four on every dispatch (409,576–413,040 KiB available).
Its three boots had 11, 3 and 9 exchanges below 10 ms. These short runs
cannot separate the cost of sampling memory from scheduling variability.

C reads guest Linux `MemAvailable` at setup, before dispatch and before
each non-final refill. It reserves 96 MiB and allows one slot per full
64 MiB left, with no credit for memory already held. These experimental
allowances provide no allocation guarantee. VM and container limits still
apply. Missing, invalid or insufficient memory retires the batch. A refill
failure preserves an already completed reply within deadline and never
replays it. CSV targets show the pre-dispatch budget before limiting
construction to remaining work. Fixed arms leave available memory blank.

Run `make firecracker-headroom` separately for the
[32 smaller-guest samples](../bench/results/firecracker/headroom.csv).
The 384 MiB VM selected two slots (287,196–288,256 KiB available) and
the 320 MiB VM selected one (225,900–226,620 KiB). Both completed all
16 turns. These runs check sizing across boots. The engine tests inject
changing observations within a batch. Neither experiment establishes a
sustained rate or a 10 ms guarantee. Production defaults and the isolation
gates in #23 and #29 remain unchanged.

### One replacement at a time, 2026-12-24 KST

Run `make firecracker-serial` using the same ARM64 setup and stopped
profile. This isolates the *number of concurrent constructors* as the
policy change. A uses fixed background replenishment. B checks the FIFO
tail for readiness without waiting. If it is still starting, B defers
replenishment until the next completed turn. Otherwise it starts at most
one replacement. Only dispatch waits for an unfinished slot. A lost
readiness signal retires the batch. Both arms prefill four single-use
isolates and cap all starting, ready and active slots together at four.

The [96 exchanges](../bench/results/firecracker/serial.csv) used six
fresh release VMs in AB BA AB order. Every boot succeeded on the first
attempt. Each VM ran 16 serial turns of the same prepared `warm.ts` on
one vCPU with 512 MiB, using the host, container limits and toolchain
above. Statistics pool the 45 post-first exchanges per arm (p95 at rank
43). The last column includes the first exchange of each boot.

| Arm | Median (ms) | Mean (ms) | p95 (ms) | Max (ms) | Below 10 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| A · Background | 7.745 | 38.599 | 160.515 | 167.221 | 26/48 |
| B · One replacement | 54.662 | 48.948 | 71.357 | 90.029 | 5/48 |

B reduced observed p95 by 55.5%, but the median rose sevenfold. Once
the initial stock runs low, a single constructor can leave the next
request waiting for most of a runtime build. These timings include
scheduling and transport. They cannot attribute a specific fraction to
CPU contention. Keep this policy experimental. Neither arm consistently
met 10 ms, and this serial workload cannot qualify sustained throughput.

### Two concurrent replacements, 2026-12-24 KST

Run `make firecracker-paired` with the same stopped ARM64 profile. A
allows four unfinished replacements, B one and C two. All keep the same
four-slot ceiling, initial prefill and FIFO. In B and C the owner polls
each readiness signal without blocking before spending the remaining
construction budget. A later slot may finish first. It cannot jump ahead
of an earlier request or hide an unfinished constructor.

The [comparison plan](https://github.com/chrysaor/yuzuriha/issues/61)
used all six orderings (ABC BCA CAB CBA BAC ACB). Each letter represents
a fresh 512 MiB, one-vCPU release VM running the same prepared `warm.ts`
for 16 serial turns on the M3 Max setup above. All 18 boots succeeded
with 288 correct replies and no reruns. The [raw CSV](../bench/results/firecracker/paired.csv)
contains one row per exchange. Recompute the following table with
`node verification/firecracker-report.mjs` without starting a VM.

Median, mean and nearest-rank p95 exclude turn 0. Each boot contributes
15 observations (p95 equals its maximum), each arm 90 (rank 86). Times
round to the nearest microsecond. Counts below 10 ms include turn 0.

| Boot | Median (ms) | Mean (ms) | p95 (ms) | Below 10 ms |
| --- | ---: | ---: | ---: | ---: |
| 1 A | 2.963 | 32.520 | 165.512 | 11/16 |
| 2 B | 48.702 | 43.896 | 64.713 | 1/16 |
| 3 C | 22.318 | 34.839 | 93.087 | 7/16 |
| 4 B | 51.551 | 47.140 | 63.876 | 0/16 |
| 5 C | 23.087 | 36.611 | 81.463 | 6/16 |
| 6 A | 3.506 | 39.372 | 181.937 | 9/16 |
| 7 C | 9.663 | 35.844 | 112.305 | 8/16 |
| 8 A | 4.495 | 36.590 | 188.155 | 10/16 |
| 9 B | 53.307 | 47.281 | 67.003 | 1/16 |
| 10 C | 24.280 | 41.133 | 102.294 | 7/16 |
| 11 B | 57.973 | 63.762 | 187.002 | 1/16 |
| 12 A | 3.253 | 41.168 | 223.937 | 9/16 |
| 13 B | 52.946 | 52.879 | 144.292 | 0/16 |
| 14 A | 5.322 | 35.247 | 151.531 | 9/16 |
| 15 C | 10.570 | 35.222 | 95.558 | 7/16 |
| 16 A | 5.783 | 45.255 | 214.637 | 8/16 |
| 17 C | 35.891 | 62.480 | 225.378 | 7/16 |
| 18 B | 53.006 | 48.170 | 66.991 | 1/16 |
| A | 3.696 | 38.359 | 181.937 | 56/96 |
| B | 52.889 | 50.521 | 74.173 | 4/96 |
| C | 22.205 | 41.022 | 117.412 | 42/96 |

C missed the predeclared criterion. Against A, p95 improved by 35.5%,
but median latency rose from 3.696 to 22.205 ms and 14 fewer exchanges
finished below 10 ms. B had the lowest pooled p95 and only four fast
exchanges. None of these caps consistently achieved a 10 ms budget.
Keep the policies experimental. The test measures short serial exchanges
on nested virtualization and makes no sustained throughput claim.
