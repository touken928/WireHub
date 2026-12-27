# Changelog

## 1.8.0 release

- Redesign the kernel dataplane hot path, streamline routing indexes and backend
  dependencies, and consolidate forward writes and configuration snapshots.
- Consolidate the management HTTP API by removing the legacy `/api/setup`,
  `/api/groups/{id}/acl`, and `/api/peers/{id}/group` endpoints in favor of
  `/api/settings`, `PATCH /api/policy`, and `PATCH /api/peers/{id}`, with
  standardized JSON error responses in OpenAPI. Database schema 8 is unchanged.
- Streamline the web UI by routing all API access through the unified
  `useWireHub` layer, reducing redundant graph layout and polling work, and
  deduplicating styles across pages and dialogs.
- Simplify README setup instructions and Docker build configuration, and update
  tests for Rust 1.101 Clippy compatibility.

## 1.7.0 release

- Upgrade the group policy canvas with smooth Bezier edges, midpoint directional
  arrows, memoized edge rendering and a left-to-right topological layered
  auto-layout.
- Refine sidebar navigation sizing and compact TCP/UDP protocol badges in the
  Forwards list.
- Refactor backend modules into cleanly separated management, API, storage,
  startup and kernel layers, and unify the test suites under Python `unittest`.

## 1.6.0 release

- Redesign the web UI with a zero-scroll shell, streamlined navigation and
  refreshed overview, peers, groups, forwards and settings pages.
- Allow forward access rules to grant every enabled peer, including future
  groups, via the `["*"]` wildcard and an "All peers" option in the forward
  dialog.

## 1.5.0 release

- Record a peer-initiated handshake only after receiving authenticated data or
  a keepalive under the new session key. An unanswered initiation no longer
  counts as a recent handshake.

- Generate an independent WireGuard preshared key for each new peer. Existing
  peers continue to use their current configurations.
- Upgrade schemas 3–7 to schema 8 and include preshared keys in paired backups.
  Protect the database and backups as secrets. Restore the pre-upgrade pair
  before returning to a binary that only supports schema 7.

## 1.4.0 release

- Align the Peers panel across desktop and narrow screens, sort peers by numeric
  IP address, and support renaming individual peers with validation and feedback.
- Disable and restore individual peers without changing their IP, keys, group or
  forward definitions. Disabling removes the live tunnel and routes; restoring
  reuses the original client configuration.
- Display upload and download totals from the peer's perspective consistently in
  the Peers panel and Overview.
- Refresh live traffic every second independently of runtime health, with request
  timeouts, bounded retries, and immediate refresh on page or network recovery.
  Preserve history during interruptions and avoid spikes or whole-chart gaps
  when peers are added, removed or have their counters reset.
- Upgrade canonical database schemas 3–6 atomically to schema 7. Existing peers
  start enabled, and backup/restore supports the new access state. Preserve the
  verified pre-upgrade database/Hub-key pair for rollback to v1.3.0 or earlier.
- Upgrade bundled SQLite through rusqlite 0.41.1 / libsqlite3-sys 0.39.1, Tokio to
  1.53.3 and rustix to 1.1.6 to address dependency security advisories, while
  preserving the Rust 1.89 minimum requirement.

## 1.3.0 release

- Refine peer creation and provisioning panels with aligned device details,
  consistent spacing and responsive layouts matching the management UI.
- Import new peer configurations by scanning a locally generated QR code in the
  WireGuard app, alongside the existing copy and download options.
- Preserve one-time configuration dismissal protection until the configuration
  is retained or the user confirms import with **Done**.
- Preserve database schema 6 and the existing peer API contract.
- Reuse frontend artifacts, cache build dependencies and run endurance checks in
  parallel; version tags trigger one gated release workflow with current notes.

## 1.2.0 release

- Select the Hub entry port independently of the target port, for example
  `10.10.10.1:8080` → `10.10.10.4:8000`, for both TCP and UDP.
- Reserve each Hub port per protocol, allowing multiple entries to the same
  backend service and TCP/UDP entries with the same numeric port.
- Edit either port in place; activation removes affected active and queued NAT
  mappings. Replies retain the correct Hub entry port.
- Display forwards as aligned horizontal rows, with separate entry and target
  addresses, compact access groups and responsive controls.
- Upgrade canonical schemas 3–5 atomically to 6, preserving existing forward
  entry ports, configuration revisions and Hub identity. Legacy API requests
  without `listen_port` continue to use `target_port` for both sides.
- Extend paired-backup support to schema 6. Rollback to v1.1.0 requires restoring
  the verified pre-upgrade database/key pair.

## 1.1.0 release

- Edit forwards in place: name, protocol, port, target peer and allowed groups.
  Updates require a configuration revision and wait for runtime activation.
- Authorize forwarded services independently through their allowed groups.
  Direct peer access still requires a Groups ACL. Removing a forward grant
  revokes active and queued forwarded traffic; changing direct ACLs does not.
- Simplify Groups to canvas-based links and compact member details.
- Isolate forward form state, fix duplicate cards during refresh/create races,
  and keep keyboard focus inside dialogs while loading.
- Simplify reply routing and index forward rules once per flow reconciliation.
- Preserve database schema 5. Review existing forward allowlists before upgrade:
  their service grants now apply even when direct group access is denied.

## 1.0.1 release

- Remove the non-loopback HTTP startup restriction and the proxy-mode environment
  variable. IPv4 bind validation and required admin-token authentication remain.
- Provide a Compose deployment using the pinned 1.0.1 image and `./data:/data`,
  with a single command to prepare the non-root container's data directory.
- Exercise non-loopback startup without an additional opt-in in operations
  acceptance and remove the old variable from container acceptance workflows.
- Keep API behavior and database schema 5 unchanged from 1.0.0.

## 1.0.0 release

- Bound pending packet retries and drain queued traffic after target authentication.
- Retry interrupted peer provisioning cleanup and support paired backups of
  atomically published Hub keys.
