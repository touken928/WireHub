# Network kernel

Startup constructs a `Kernel` and gives the management service a cloneable `KernelHandle`.
The kernel owns snapshot compilation, command admission and activation.
Application code supplies the snapshot source and database transactions.
Production dependencies run in one direction.

```text
startup / management
    │
    ▼
kernel/mod.rs       public entry points and shared identity, delivery and stats types
    │
    ▼
runtime/            UDP event loop, WireGuard sessions and reload acknowledgements
    │
    ▼
dataplane/          compiled routes, authorization, flow state and pending deliveries
    │
    ▼
packet/             IPv4 and transport parsing, validation, rewriting and checksums
```

| Change | Start here |
| --- | --- |
| Socket events, timer scheduling, snapshot activation or shutdown | [runtime/mod.rs](runtime/mod.rs) |
| Configuration changes, activation results, status and statistics | [runtime/control.rs](runtime/control.rs) |
| WireGuard sessions, peer indexes or endpoint migration | [runtime/wireguard.rs](runtime/wireguard.rs) |
| Snapshot validation, peer/forward indexes or ACL bitmasks | [dataplane/snapshot.rs](dataplane/snapshot.rs) |
| Route selection, directed ACLs and delivery accounting | [dataplane/mod.rs](dataplane/mod.rs) |
| Pending packet budgets, deadlines or retry scans | [dataplane/pending.rs](dataplane/pending.rs) |
| Slab-backed flow table, reservations, quotas or revocation | [dataplane/flows.rs](dataplane/flows.rs) |
| TCP handshake and closing transitions | [dataplane/tcp.rs](dataplane/tcp.rs) |
| Zero-copy packet validation, rewriting and RFC 1624 checksums | [packet/mod.rs](packet/mod.rs) and [packet/checksum.rs](packet/checksum.rs) |
| Internal seeded fast hash maps/sets | [hash.rs](hash.rs) |

## Activation and lifecycle

`Kernel::initialize` takes a synchronous source of `NetworkSnapshot` values.
A blocking task reads and compiles the initial snapshot. Initialization installs
sessions and publishes counters before returning. A failed initial load prevents
HTTP startup.

`KernelHandle::apply_change` reserves bounded queue capacity before calling the
synchronous write closure. The closure returns a value and the revision from
the same transaction. The handle enqueues that revision before the next await.
Cancellation during acknowledgement leaves the queued command intact.

| Outcome | Meaning |
| --- | --- |
| `Unavailable` | No slot was reserved. The write closure never ran. |
| `Write` | The closure failed. Its slot was released without a command. |
| `Unconfirmed` | The transaction committed. Its revision is known but activation was rejected, timed out or interrupted. |
| `Activation` | The installed revision is at least the committed revision. Concurrent writes can make it newer. |

The event loop runs one load at a time. UDP and timers continue against the
last installed snapshot while the blocking task reads and compiles. Only the
event loop can install routes, reconcile flows and publish statistics before
acknowledging a command. The minimum accepted revision never decreases, even
after rejection. Source, validation, stale revision and installation errors
clear sessions and routes. Retries use exponential backoff. Peer provisioning
compensation and its durable journal belong to the application.

`KernelHandle::status()` samples phase, last successfully installed revision
and most recent activation error together. `Initialized` and `Running` are ready.
`Recovering` and `Stopped` are unavailable. Dropping the kernel publishes
`Stopped`. A blocking read already in progress may finish after shutdown,
but its result cannot install itself. Statistics are sampled separately.

## Protocol contract

`Packet<'a>` parses and validates IPv4 and transport headers directly over either
a borrowed mutable decryption buffer (`Packet::validate_in_place`) or an owned
`Vec<u8>` (`Packet::validate`). `DataPlane::route_in_place` verifies the
ingress peer's session ID, public key and assigned IP against the current
snapshot before IPv4 validation. Validation checks the source IP early, verifies
header and transport checksums, decrements TTL once with an O(1) RFC 1624
checksum update, and extracts a `Copy` `PacketMeta`.

The router consumes three `FlowKind` categories without a protocol trait:

- `FlowKind::Connection`: TCP/UDP packets use the shared reverse lookup and
  direct/forward flow allocation path. A new TCP flow requires an initial SYN
  without ACK.
- `FlowKind::Related`: ICMP errors may only use a committed live TCP/UDP mapping
  from the authenticated backend. A lookup miss is dropped; it cannot fall back
  to an ACL route, allocate a flow or refresh its idle timer.
- `FlowKind::Stateless`: ICMP Echo and other IPv4 protocols follow directed ACL
  routing without creating flow state.

`RewritePlan` distinguishes unchanged packets, ordinary address/port translation
and related-error translation. Untranslated and translated TCP/UDP packets
rewrite in place with O(1) incremental IPv4 and transport checksums, avoiding
per-packet allocations on the hot path; if a translated delivery is queued into
`PendingQueue` for a cold tunnel, the original bytes are restored on undo or
copied into an owned buffer. ICMP errors restore quoted addresses/ports and
correct available quoted checksums, including truncated quotes and IPv4 UDP
packets with checksum disabled.

## Flow lifecycle

The synchronous `DataPlane` in `dataplane/mod.rs` owns compiled routing
configuration, flows and the pending-delivery queue. `Flows` stores active
entries in a contiguous slab indexed by `FlowKey` in forward and reverse maps,
and enforces resource limits. A reservation is exclusive while new and holds a
direct slab slot for existing flows, avoiding extra hash lookups on commit.
Only successful delivery commits state or refreshes idle time. Generation checks
prevent expired or revoked reservations from restoring removed mappings. The
pending queue retains ingress and route provenance for revalidation, but never
retains a flow reservation. Retries revalidate against current policy.

A pending reverse key reserves its translated port without granting reply
access. Commit moves the mapping into the active reverse index. For translated
flows the reverse key also supplies the addresses and ports for subsequent
outbound rewrites. Timer sweeps skip the table until its earliest possible
expiry. A refresh can leave an early bound, which the next sweep corrects.

`packet` extracts TCP flags, sequence numbers and payload lengths into
`PacketMeta`. `dataplane/flows.rs` and `dataplane/tcp.rs` advance the handshake,
track FIN direction and apply the fixed RST/bidirectional-FIN grace period after
successful delivery.
Established TCP expires after 2 hours 4 minutes; incomplete TCP handshakes and
UDP expire after 60 seconds; closing TCP uses a fixed 30-second grace. Expiry
silently reclaims state. Limits remain 256 active plus pending flows per
initiating peer and 16,384 globally, across TCP and UDP.

Snapshot compilation builds dense peer storage, an O(1) `/24` host index,
pre-resolved forward target indices, and precompiled `GroupMask` bitsets for
direct ACLs and forward allowlists. Flow reconciliation compares the old and new
routing configurations using their existing forward indexes. Direct ACLs and
forward allowlists authorize separate paths. A service grant does not require
direct backend access. Acknowledged direct ACL revocation removes affected
direct flows; forward allowlist revocation removes affected forwarded flows,
including queued delivery. Authorized flows and authenticated tunnels survive
unrelated reloads; failed snapshots clear routing state and trigger retries.

Tests are organized alongside each layer: shared packet and fixture builders live in [test_support.rs](test_support.rs), packet tests in [packet/tests.rs](packet/tests.rs), dataplane, snapshot and flow tests in [dataplane/tests](dataplane/tests/mod.rs), and runtime, control and WireGuard scenarios in [runtime/tests](runtime/tests/mod.rs). HTTP handlers in `src/api` call `src/management` for use cases. SQLite transactions live in `src/storage`.

## Statistics and performance

The packet path updates private counters. Immutable `Arc<HashMap<...>>` snapshots
are published once per second, with immediate publication on configuration
installation or fail-closed transitions. Repeated management reads clone the Arc,
not every peer entry. Authenticated packet arrival never triggers a full-map
publication. Old readers retain an immutable sample; counters may lag delivery
by up to one normal sampling interval. Service selection uses compiled
(protocol, destination port) indexes, and queued forward provenance uses a
forward ID index. The forward table owns both indexes and their rules.
Untranslated and translated hot-path deliveries operate in place on the
caller's reusable packet buffer without per-packet allocation. Retries move
the packet out of the queue and preserve the initial deadline.

## Routing baseline

Run from the repository root:

```sh
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
python3 tests/performance.py --output /tmp/performance.json
```

The runner builds the release test executable, then measures only the benchmark
process using `wait4` resource usage. It records CPU model, architecture, OS,
compiler, wall time, CPU time and peak RSS. The 84 measurements cover 1/32/128/253
peers; 64/512/1280/1420-byte inner packets; TCP/UDP/ICMP direct routes; TCP/UDP
forward routes with 1,024 configured services; and per-peer/global capacity.
Each routing case warms 1,000 deliveries and measures 50,000 more. p50/p95/p99
measure synchronous ingress validation, checksum, routing preparation and
successful-delivery accounting, including allocation and latency instrumentation.

This is a single-thread plaintext routing baseline. It excludes WireGuard
cryptography, socket IO, client behavior, congestion and network RTT. Its inner
Mbit/s figures must not be used as encrypted network throughput claims. CI
uploads its own measurements; hardware differences make absolute timing gates
inappropriate. Capacity correctness is asserted and fails the test if violated.

The local baseline summarized below was obtained on
2026-10-04 (Asia/Shanghai), Apple M5, 10 logical CPUs, macOS 26.6.2 arm64,
Rust 1.97.1. The benchmark used 99.9% of one CPU, 27.2 MiB peak RSS, and 2.37 s
wall time. Across all packet sizes, protocols and modes:

| Peers | Routing throughput range (million packets/s) | Worst measured p99 (µs) |
| --- | --- | --- |
| 1 | 1.38–3.79 | 0.792 |
| 32 | 1.32–3.89 | 0.917 |
| 128 | 1.38–3.89 | 0.792 |
| 253 | 1.36–3.92 | 0.916 |

Capacity accepted 256, 8,192, 16,384 and 16,384 unique UDP flows respectively;
the remaining attempts were rejected. This confirms the shared 256-per-initiator
and 16,384-global limits under this matrix.

CI uploads raw JSON measurements. Compare runs on matching hardware and configurations.
