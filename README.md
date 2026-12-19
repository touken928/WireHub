<h1 align="center">WireHub</h1>

<p align="center">
  Connect your devices and manage your WireGuard network, group access, and service forwarding in your browser.
</p>

<p align="center">
  <a href="https://github.com/touken928/WireHub/actions/workflows/integration.yml"><img src="https://img.shields.io/github/actions/workflow/status/touken928/WireHub/integration.yml?branch=main&style=for-the-badge&label=CI" alt="CI"></a>
  <a href="https://github.com/touken928/WireHub/pkgs/container/wirehub"><img src="https://img.shields.io/badge/Docker-GHCR-2496ED?style=for-the-badge&logo=docker&logoColor=white" alt="Docker image"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge" alt="GPL-3.0"></a>
</p>

<p align="center">
  <img src="assets/overview.png" alt="WireHub dashboard" width="960">
</p>

[Quick start](#quick-start) · [Usage](#usage) · [Operations](#operations) · [Troubleshooting](#troubleshooting) · [Changelog](CHANGELOG.md)

## Features

- View peer activity and traffic.
- Add peers and download their WireGuard configurations.
- Connect groups by dragging to set one-way, two-way, and same-group access.
- Share peer services with selected groups through a single hub address.

## Quick start

WireHub supports native builds on Unix systems only. Windows is unsupported and is not built or tested.

### Docker

Save the following example as `compose.yml`.

```yaml
services:
  wirehub:
    image: ghcr.io/touken928/wirehub:1.6.0
    restart: unless-stopped
    environment:
      WIREHUB_ADMIN_TOKEN: ${WIREHUB_ADMIN_TOKEN:?Set WIREHUB_ADMIN_TOKEN to a long random secret}
    ports:
      - "127.0.0.1:51820:51820/tcp"
      - "51820:51820/udp"
    volumes:
      - ./data:/data
```

Set your own long random admin secret and start WireHub from the directory containing `compose.yml`:

```sh
sudo install -d -o 65532 -g 65532 -m 700 data
export WIREHUB_ADMIN_TOKEN='replace-with-a-long-random-secret'
docker compose up -d
```

You can also set `WIREHUB_ADMIN_TOKEN` in a local `.env` file beside `compose.yml`.
The `./data` directory beside `compose.yml` stores the database and Hub key across container updates.
The container runs as UID/GID `65532:65532`; the command above prepares that directory with the required ownership and permissions.

### Linux binary

Download the file for your platform from [GitHub Releases](https://github.com/touken928/WireHub/releases):

| Platform | File |
| --- | --- |
| Linux amd64 | `wirehub-vX.Y.Z-linux-amd64` |
| Linux arm64 | `wirehub-vX.Y.Z-linux-arm64` |

```sh
chmod +x wirehub-vX.Y.Z-linux-amd64
export WIREHUB_ADMIN_TOKEN='replace-with-a-long-random-secret'
./wirehub-vX.Y.Z-linux-amd64
```

Use the `linux-arm64` file on ARM servers.

The web UI is included. Run the binary from a dedicated folder and keep that folder's data when updating.

Open **[http://localhost:51820](http://localhost:51820)**, enter the same admin token, and click **Connect**.

For a remote server, run `ssh -L 51820:127.0.0.1:51820 user@server`, then open the address above in your local browser. The admin interface is available only on the server's loopback interface by default. Use an HTTPS reverse proxy for public access.

### Build from source on Unix

Install Rust, Node.js 22, pnpm 9.15.9, and a native C toolchain for the bundled SQLite dependency. Build on the Unix system where you intend to run WireHub:

```sh
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
cargo build --release --locked
export WIREHUB_ADMIN_TOKEN='replace-with-a-long-random-secret'
./target/release/wirehub
```

The frontend must be built first so its assets are embedded in the binary. Release binaries are built natively on Linux amd64 and arm64 runners.

### Initial setup

| Field | Value |
| --- | --- |
| **Subnet** | Defaults to `10.10.10.0/24`. Choose a range that does not overlap your existing networks. |
| **Endpoint** | Your server's public IP or domain with a port, such as `vpn.example.com:51820`. |
| **Keepalive** | Defaults to `25` seconds. |

Click **Create network** to finish setup. The subnet cannot be changed afterward. With the default subnet, the hub uses `10.10.10.1` and peers start at `10.10.10.2`. Allow UDP port `51820` on your server.

## Usage

### Add a peer

1. Open **Groups** and click **New group**.
2. Open **Peers**, click **New peer**, enter a name, and select a group.
3. Download the generated `.conf`, import it into a [WireGuard client](https://www.wireguard.com/install/), and connect.

Save the configuration when you create the peer; it is only provided once. If you lose it, delete and recreate the peer.

Live traffic updates every second while the page is visible. Slow requests time out and retry automatically; returning to the tab or reconnecting the network refreshes immediately. Traffic and runtime health refresh independently. During interruptions, the last received rate is labeled as reconnecting, and background intervals are rebaselined to avoid false spikes.

Traffic totals use the peer’s perspective: **Upload** is traffic from that peer to the hub; **Download** is traffic delivered by the hub to that peer.

The peer list is sorted by IP address. Use the pencil to rename a peer, or its access switch to disable and restore it. Disabled peers cannot connect or receive forwarded traffic; their original configuration remains valid when restored.

### Set access permissions

In **Groups**, drag from a connection handle on one group to another:

- **One way**: allow the source group to access the target group.
- **Both ways**: allow both groups to access each other.
- **Intra-group access**: enable this in the group details to allow peers in the same group to access each other.

Click **Save** to commit the ACL changes as one versioned batch. If another session changes the configuration, your draft is retained for explicit review against the latest server policy. The runtime indicator distinguishes persisted configuration from active configuration. Select a connection and press **Delete** to remove access. Access between peers is denied until explicitly allowed.

### Forward a service

In **Forwards**, click **New forward** and choose the target peer, TCP/UDP, Hub port, target port, and allowed groups. Allowed groups can use this service without group-to-group access in **Groups**. This grants access only to the configured protocol and port, not direct access to the target peer.

Use the edit button on a forward to change its name, protocol, Hub port, target port, target peer or allowed groups. Changes apply after saving. Leaving Allowed groups empty blocks all access.

For example, map **`10.10.10.1:8080`** to a peer's service at **`10.10.10.4:8000`** by setting Hub port to `8080` and target port to `8000`. Hub ports must be unique per protocol; TCP and UDP may share a numeric port, and multiple entries may point to the same backend service. These ports exist inside the WireGuard tunnel; no additional Docker port publication is needed.

### Settings and updates

Change Endpoint and Keepalive in **Settings**. Changes apply to configurations generated afterward.

Before updating, stop the service and create a verified database/hub-key pair backup. Then replace the binary or image while preserving state. Schema upgrades can prevent an older executable from reopening the same database; rollback requires restoring the pre-upgrade pair. See [backup and rollback](#database-and-hub-key-backups).

### Network compatibility

Generated configurations use `MTU = 1420`. The router accepts complete IPv4
packets, including DF, and rejects all fragments: first (MF), middle (MF + offset)
and final (offset). It does not reassemble fragments, fragment outgoing packets
or generate ICMP fragmentation-needed messages.

TCP endpoints should segment to their interface MTU. At an inner MTU of 1420,
UDP payloads can be at most **1392 bytes** without IPv4 options. On paths with
additional encapsulation, apply a smaller explicit client MTU such as 1280 and
verify the actual path. Existing client configurations must be updated manually.

ICMP Echo requires access in both directions. TCP and UDP replies use existing flow mappings.

### Runtime health and capacity

`/api/health` is a liveness check: it reports that the HTTP service is responding. `/api/ready` reports whether the UDP router has loaded and activated a valid runtime snapshot; it returns **503 Service Unavailable** while the router is unavailable or a reload/recovery has failed. A successful initial load—including an empty, not-yet-configured network—becomes ready. An invalid initial snapshot fails startup rather than starting a degraded router.

After a runtime reload fails, WireHub fails closed, reports the reload failure, and retries loading a complete snapshot with exponential backoff (1, 2, 4 seconds, up to 30 seconds). Readiness returns to healthy only after a complete valid snapshot is installed. UDP receive errors considered recoverable are logged by error category and do not take the router offline; fatal receive errors stop the router and mark it not ready. Logs and health responses do not include keys or packet contents.

Each peer is limited to **256 active plus pending flow entries**. Separately, the router's queued-delivery buffer is bounded to 256 packets and also enforces byte and time limits; excess queued work is dropped rather than growing without bound.

TCP flows that have completed the three-way handshake have an idle timeout of **2 hours 4 minutes**, following the established-connection baseline in [RFC 5382 section 5](https://www.rfc-editor.org/rfc/rfc5382.html#section-5). Incomplete TCP handshakes and UDP flows expire after **60 seconds** of inactivity. Successful FINs in both directions or an RST start a fixed **30-second** cleanup grace. Expired flows are silently reclaimed; use TCP keepalives or application heartbeats to retain an idle connection. WireGuard keepalives alone do not refresh business flows. Per-peer and global capacity limits still apply, and acknowledged revocation removes affected flows immediately, regardless of their timeout: Groups ACLs revoke direct access, while Forward allowed groups revoke service access.

Related ICMP destination-unreachable, time-exceeded, and parameter-problem errors from the authenticated backend are returned through existing live TCP/UDP mappings, with the quoted original packet restored. ICMP errors do not extend flow lifetimes or create new mappings.

The backend's network kernel is organized under [`src/kernel/`](src/kernel/README.md), which also documents the [routing benchmark](src/kernel/README.md#routing-baseline).

## Operations

### Configuration

| Variable | Default | Contract |
| --- | --- | --- |
| `WIREHUB_ADMIN_TOKEN` | none | Required, nonempty bearer secret; generate and store securely |
| `WIREHUB_PORT` | `51820` | Integer 1–65535; same numeric port for UDP tunnel and TCP HTTP |
| `WIREHUB_HTTP_BIND` | `127.0.0.1` | IPv4 listen address; use `0.0.0.0` for all interfaces |
| `WIREHUB_DB` | `wirehub.sqlite3` | Local regular database; one service instance per canonical path |
| `WIREHUB_HUB_KEY` | `wirehub.key` | Raw 32-byte private key, regular non-symlink file, exactly mode 0600 |
| `WIREHUB_BUILD_ID` | Git commit or `unknown` | Build-time only; release CI sets the full release commit SHA |

The container overrides bind to `0.0.0.0` and the two state paths to `/data/...`;
it requires an admin token. Mount persistent `/data`, and
allow at least **10 seconds** for stop grace (`docker stop --time 10 wirehub`).
SIGINT/SIGTERM stop new HTTP requests and drain existing requests for at most
8 seconds while the UDP router remains available. Then UDP stops. A deadline
expiry can interrupt outstanding responses; check persisted state before retrying.

Metadata commands never create or migrate state:

```sh
wirehub --version
wirehub --help
wirehub export-openapi > /tmp/wirehub-openapi.json
```

### HTTPS proxy deployment

For a native service keep HTTP on `127.0.0.1:51820`. An Nginx example (replace
the domain and install the corresponding TLS certificate/key):

```nginx
server {
    listen 443 ssl;
    server_name vpn.example.com;
    ssl_certificate /etc/letsencrypt/live/vpn.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/vpn.example.com/privkey.pem;
    location / {
        proxy_pass http://127.0.0.1:51820;
        proxy_set_header Host $host;
        proxy_set_header Authorization $http_authorization;
        proxy_connect_timeout 5s;
        proxy_read_timeout 30s;
        proxy_send_timeout 30s;
    }
}
```

The browser still supplies the WireHub bearer token. Restrict public access to
TCP 443 and UDP 51820; keep upstream TCP 51820 accessible only to the trusted
proxy. The Compose example publishes container HTTP on host loopback. UDP goes directly to the Hub. Forwarded headers do not replace bearer authentication.

### systemd service

For systemd use a dedicated account, a mode-0700 state directory, absolute state
paths and a protected environment file. A minimal unit:

```ini
[Unit]
Description=WireHub
After=network.target

[Service]
User=wirehub
Group=wirehub
WorkingDirectory=/var/lib/wirehub
EnvironmentFile=/etc/wirehub/environment
ExecStart=/usr/local/bin/wirehub serve
Restart=on-failure
TimeoutStopSec=10
UMask=0077
NoNewPrivileges=true

[Install]
WantedBy=multi-user.target
```

### Database and hub-key backups

Stop WireHub and keep the database and Hub key together. Use the backup utility
from the same source revision as your binary. It requires Python 3.11+ and
OpenSSL with X25519 support. It uses the SQLite backup API to include WAL data.

Run the repository utility as the service account, with a new backup destination:

```sh
python3 scripts/state-backup.py backup \
  --database /var/lib/wirehub/wirehub.sqlite3 \
  --key /var/lib/wirehub/wirehub.key \
  --output /secure-backups/wirehub-before-upgrade
python3 scripts/state-backup.py verify /secure-backups/wirehub-before-upgrade
```

The destination must not exist. The utility checks the instance lock, SQLite
integrity and matching public identity, writes mode-0600 files, then writes a
durable manifest with checksums, schema version and revision. The utility leaves the archive unencrypted. Protect it like a private key.

Keep the previous binary or image and the verified archive. After upgrading,
check `/api/ready`, authenticated `/api/status`, peer inventory and traffic.

To roll back, stop the new service and restore the **pre-upgrade pair into a new directory**.

```sh
python3 scripts/state-backup.py restore \
  --source /secure-backups/wirehub-before-upgrade \
  --output /var/lib/wirehub-restored
```

Point both state paths at the restored directory, preserve service ownership and
key mode `0600`, then start the previous binary. Rollback loses changes made
since the backup. Keep the stopped upgraded pair separately.

### Database compatibility

WireHub v1.6.0 uses schema 8. Version 1.4.0 uses schema 7.
Startup validates and upgrades canonical schemas 3–7 atomically. It preserves
Hub identity, configuration revisions, assigned addresses and existing peer
access settings. Peers from schemas before 7 start enabled. Legacy forwards
use their target port as the entry port. Unsupported or modified schemas fail
validation. An older binary requires its matching pre-upgrade backup.

In builds using schema 8, each new peer receives an independent random 32-byte WireGuard `PresharedKey` in its initial configuration. Existing peers keep their previous settings. WireHub stores these shared secrets in plaintext in SQLite for tunnel recovery. Protect the database and its backups as secrets.

WireHub permits only one service instance per database, regardless of the
configured UDP/HTTP port. The service holds an OS-released exclusive lock on
`<database-path>.wirehub.lock`; the empty sidecar file is intentionally kept
after shutdown or a crash and must not be deleted. Keep the database and lock
in a trusted, stable directory on a local filesystem with stable file locking.
Do not replace or move the database or lock while WireHub is running. Before
upgrading from an older version that does not honor this lock, stop that old
instance first. Hard-linked databases, SQLite URI and in-memory paths, and dangling database symlinks are unsupported.

Peer provisioning records its pending state without storing the private key. Pending peers are hidden from the peer inventory and cannot be forwarding targets. Cancelling an HTTP request during activation schedules peer removal and a cleanup reload; startup removes any remaining unfinished provisions before loading the router. Successful provisioning clears the pending marker before returning the one-time configuration. Save that response: delivery acknowledgement by the client is not tracked, so a lost response still requires deleting and recreating the peer.

### Hub-key security

Hub-key files are created exclusively with mode `0600`. Startup rejects symlinks, non-regular files, files with permissions other than `0600`, and keys that are not exactly 32 bytes. It checks the opened file's device and inode against the inspected path and validates permissions again before reading. Existing keys are never silently repaired or replaced.

Publication syncs an exclusive temporary file, creates a non-overwriting hard link, removes the temporary file, and syncs the parent directory. Store the key in a directory controlled by the account running WireHub on a filesystem that supports hard links and directory syncing. Back up `wirehub.sqlite3` and `wirehub.key` together, preserving mode `0600` when restoring the key.

### Runtime startup

The network kernel loads, validates, installs, and publishes the initial
persisted snapshot before HTTP is constructed or served. `Kernel::initialize`
returns an initialized kernel and a cloneable control handle. The handle
reports runtime status and per-peer statistics. Its `apply_change` method
reserves capacity before a configuration write and waits for the kernel to
install at least the transaction's revision. Reading and compiling a new
snapshot runs off the UDP event loop. The kernel is running while its `run` future is
being polled. If that future stops or is cancelled, readiness is cleared
automatically.

### Backend boundaries

| Module | Responsibility |
| --- | --- |
| [startup](src/startup/mod.rs) | Bind the hub identity, recover pending provisions and assemble the runtime and management service. |
| [api](src/api/mod.rs) | Authenticate HTTP requests, decode request DTOs, apply HTTP preconditions and format responses, errors and OpenAPI. |
| [management](src/management/mod.rs) | Coordinate configuration changes and activation, merge peer statistics and compensate interrupted provisioning. |
| [model](src/model/mod.rs) | Define shared network values, access rules, public configuration and internal runtime snapshots. |
| [storage](src/storage/mod.rs) | Own SQLite transactions, referential checks, revision increments and consistent reads. |
| [kernel](src/kernel/README.md) | Validate and install network snapshots, process packets and publish runtime status. |

The HTTP state holds authentication data and the management service. The service
owns the store and the kernel handle. Each write returns its result and revision
from the same transaction. Activation can acknowledge a newer revision when
another request commits before the snapshot is read. The original request still
gets its own committed value.

The public configuration excludes pending peers and preshared keys. The runtime
snapshot includes both so WireGuard can install a pending peer before its
one-time configuration is returned. Only the public view is serializable.

### Management API

[OpenAPI](openapi.json) documents bearer security, JSON errors and revision
preconditions. Management endpoints authenticate before extracting request bodies.
All `/api` responses use `Cache-Control: no-store`; public health/readiness checks
return `{ "ok": true/false }`. Other errors use:

```json
{"code":"revision_conflict","message":"Configuration changed. Reload and review before saving.","persisted_revision":12}
```

| Status / code | Handling |
| --- | --- |
| 401 `unauthorized` | Supply a valid `Authorization: Bearer …` |
| 400 `invalid_request`, `invalid_policy`, `invalid_revision`, `invalid_reference` | Correct input; no invalid write is committed |
| 404 `not_found`, `group_not_found` | Refresh inventory |
| 409 `revision_conflict` | Reload one `/api/config` snapshot; review preserved edits before saving |
| 409 `conflict`, `resource_in_use`, `setup_required`, `already_configured`, `address_pool_exhausted` | Resolve inventory/setup conflict |
| 413 / 415 / 422 | Body too large / JSON content type missing / schema mismatch |
| 428 `revision_required` | Legacy ACL API requires quoted `If-Match` revision |
| 500 `database_error`, `internal_error` | Inspect protected service logs and storage |
| 503 `runtime_unavailable` | Runtime reservation failed before this write; inspect status |
| 503 `activation_unconfirmed` | Saved write may be active later; read configuration and status before retrying |

`PUT /api/policy` accepts `expected_revision` and the entire batch of group ACL
changes. It commits once or rejects the batch. Successful responses include the
committed revision and installed revision. Legacy `PUT /api/groups/{id}/acl`
requires `If-Match: "12"` from `/api/config`; it uses the same atomic path.
For batch/settings saves the returned failure revision is transaction-specific.
For legacy inventory mutations an activation failure exposes the currently
observed persisted revision, which can include a concurrent later write.
Peer creation uses separate durable provisioning/cleanup; its 503 response can
indicate cleanup uncertainty. Inspect peer inventory before retrying. A lost
successful peer response requires deleting and recreating the peer to obtain a
new one-time private configuration.

## Troubleshooting

| Symptom | Check / action |
| --- | --- |
| HTTP bind fails | Use a valid local IPv4 address or `0.0.0.0`, and check whether the port is already in use |
| Database already in use | Stop the owning instance; do not remove its lock |
| Key identity/mode error | Restore the matching pair and mode 0600; never generate a replacement key over existing state |
| Schema error after rollback | Restore the original pre-upgrade pair, not just the old executable |
| Healthy HTTP but no forwarding | Check `/api/ready`, `/api/status`, handshake, forward protocol/port, allowed source group and destination service |
| Save conflict | Review fresh server policy; explicitly reapply or discard the draft |
| Save returns 503 | Check persisted/installed revisions before retrying; the UI blocks edits until activation is confirmed |
| Large UDP fails | Stay within path MTU; fragments are rejected, see [network compatibility](#network-compatibility) |
| Idle application stops | Use application/TCP heartbeats; WireGuard keepalive does not retain flow state |

## Releases

Each version tag publishes **Linux amd64 / arm64** binaries to GitHub Releases, along with **amd64 / arm64** Docker images. See [`v0`](https://github.com/touken928/WireHub/tree/v0) for the previous version.

See the [changelog](CHANGELOG.md) for version history.
