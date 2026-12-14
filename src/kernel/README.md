# Network kernel

All network runtime code lives in this directory. The public kernel boundary is
`Kernel::initialize` plus `Kernel::run`; initialization loads and validates a
complete snapshot before the application can start HTTP. The returned cloned
`KernelHandle` exposes readiness, acknowledged reload, and immutable peer
statistics without exposing runtime channels or mutable state. Initialization
loads and installs a valid snapshot and publishes stats before readiness becomes
true. The kernel is initialized at that point; it is running only while its
`run` future is being polled. Dropping or terminating that future clears
readiness.

| Module | Responsibility |
| --- | --- |
| `ipv4.rs` | Strict IPv4 envelope validation, authenticated source validation and one ingress TTL decrement |
| `protocol/` | TCP, UDP and ICMP implementations selected through a closed enum and static dispatch |
| `checksum.rs` | IPv4/ICMP checksums, transport pseudo-header checksums and incremental correction of quoted packets |
| `flows/` | Shared direct/forward allocation, reverse indices, delivery reservations, quotas, expiry and revocation |
| `dataplane.rs` / `dataplane/tests.rs` | Synchronous routing and pending-delivery state, with its unit tests |
| `policy.rs` | Directed group ACLs, forward authorization and assigned source-address checks |
| `runtime.rs` / `control.rs` | WireGuard packet routing, lifecycle readiness, acknowledged reload and peer statistics |
| `snapshot.rs` | Typed runtime snapshot compilation and service/identity forwarding indexes |
| `../network.rs` | Shared subnet, endpoint and keepalive validation |

## Protocol contract

`TransportPacket` dispatches parsing, association and rewriting to TCP, UDP or
ICMP through a closed enum and static dispatch; there is no protocol trait.
IPv4 validation precedes transport parsing, and invalid packets are rejected
before routing.

The router consumes three association types:

- `Connection`: TCP/UDP packets use the shared reverse lookup and direct/forward
  flow allocation path. A new TCP flow requires an initial SYN without ACK.
- `Related`: ICMP errors may only use a committed live TCP/UDP mapping from the
  authenticated backend. A lookup miss is dropped; it cannot fall back to an ACL
  route, allocate a flow or refresh its idle timer.
- `Stateless`: ICMP Echo and other IPv4 protocols follow directed ACL routing
  without creating flow state.

`RewritePlan` distinguishes unchanged packets, ordinary address/port translation
and related-error translation. Each protocol rejects incompatible rewrite plans.
Protocol code updates transport contents and checksums; the IPv4 envelope then
updates addresses and its checksum without decrementing TTL again. ICMP errors
also restore quoted addresses/ports and correct available quoted checksums,
including truncated quotes and IPv4 UDP packets with checksum disabled.

## Flow lifecycle

The synchronous `DataPlane` in `dataplane.rs` owns compiled routing configuration,
flows and the pending-delivery queue. `Flows` owns indices and resource limits. A reservation is exclusive while new,
and it must be completed with the actual delivery result. Only successful
delivery commits state or refreshes idle time. Generation checks prevent expired
or revoked reservations from restoring removed mappings. The pending queue
retains ingress and route provenance for revalidation, but never retains a flow
reservation; retries revalidate against current policy.

`FlowState::on_delivered` and `deadline` delegate lifecycle behavior to protocol
implementations. TCP owns handshake tracking, FIN direction tracking and the
fixed RST/bidirectional-FIN grace period. UDP owns its idle timeout. Established
TCP expires after 2 hours 4 minutes; incomplete TCP handshakes and UDP expire
after 60 seconds; closing TCP uses a fixed 30-second grace. Expiry silently
reclaims state. Limits remain 256 active plus pending flows per initiating peer
and 16,384 globally, across TCP and UDP.

Snapshot reconciliation supplies borrowed `PeerPolicy` views, so flow management
does not depend on WireGuard tunnel objects. Direct ACLs and forward allowlists
authorize separate paths: a service grant never requires direct backend access.
Acknowledged direct ACL revocation removes affected direct flows; forward
allowlist revocation removes affected forwarded flows, including queued delivery.
Forward rule IDs are indexed once per reconciliation instead of scanned for
every active flow. Authorized flows and authenticated tunnels survive
unrelated reloads; failed snapshots clear routing state and trigger retries.

Tests live beside their respective modules. HTTP management and persistence stay
in `src/api` and `src/storage`; configuration revision and activation contracts are documented in the main API specification.
Reload commands are bounded and serialized with packet processing. A reload
loads the newest persisted snapshot when the kernel handles it; rejected loads
fail closed and retry with backoff. Readiness belongs to the kernel lifecycle
and becomes false when its run future is dropped or terminates.

## Statistics and performance

The packet path updates private counters. Immutable `Arc<HashMap<...>>` snapshots
are published once per second, with immediate publication on configuration
installation or fail-closed transitions. Repeated management reads clone the Arc,
not every peer entry. Authenticated packet arrival never triggers a full-map
publication. Old readers retain an immutable sample; counters may lag delivery
by up to one normal sampling interval. Service selection uses compiled
(protocol, destination port) indexes, and queued forward provenance uses a
forward ID index. Both indexes are replaced with the routing snapshot.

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
