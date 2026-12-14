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
  <img src="docs/assets/overview.png" alt="WireHub dashboard" width="960">
</p>

## Features

- View peer activity and traffic.
- Add peers and download their WireGuard configurations.
- Connect groups by dragging to set one-way, two-way, and same-group access.
- Share peer services with selected groups through a single hub address.

## Quick start

WireHub supports native builds on Unix systems only. Windows is unsupported and is not built or tested.

### Docker

Save the following as [`compose.yml`](compose.yml), or use the file included in this repository:

```yaml
services:
  wirehub:
    image: ghcr.io/touken928/wirehub:1.4.0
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

Before updating, stop the service and create a verified database/hub-key pair backup. Then replace the binary or image while preserving state. Schema upgrades can prevent an older executable from reopening the same database; rollback requires restoring the pre-upgrade pair. See [operations and release instructions](docs/operations.md).

### Runtime health and capacity

`/api/health` is a liveness check: it reports that the HTTP service is responding. `/api/ready` reports whether the UDP router has loaded and activated a valid runtime snapshot; it returns **503 Service Unavailable** while the router is unavailable or a reload/recovery has failed. A successful initial load—including an empty, not-yet-configured network—becomes ready. An invalid initial snapshot fails startup rather than starting a degraded router.

After a runtime reload fails, WireHub fails closed, reports the reload failure, and retries loading a complete snapshot with exponential backoff (1, 2, 4 seconds, up to 30 seconds). Readiness returns to healthy only after a complete valid snapshot is installed. UDP receive errors considered recoverable are logged by error category and do not take the router offline; fatal receive errors stop the router and mark it not ready. Logs and health responses do not include keys or packet contents.

Each peer is limited to **256 active plus pending flow entries**. Separately, the router's queued-delivery buffer is bounded to 256 packets and also enforces byte and time limits; excess queued work is dropped rather than growing without bound.

TCP flows that have completed the three-way handshake have an idle timeout of **2 hours 4 minutes**, following the established-connection baseline in [RFC 5382 section 5](https://www.rfc-editor.org/rfc/rfc5382.html#section-5). Incomplete TCP handshakes and UDP flows expire after **60 seconds** of inactivity. Successful FINs in both directions or an RST start a fixed **30-second** cleanup grace. Expired flows are silently reclaimed; use TCP keepalives or application heartbeats to retain an idle connection. WireGuard keepalives alone do not refresh business flows. Per-peer and global capacity limits still apply, and acknowledged revocation removes affected flows immediately, regardless of their timeout: Groups ACLs revoke direct access, while Forward allowed groups revoke service access.

Related ICMP destination-unreachable, time-exceeded, and parameter-problem errors from the authenticated backend are returned through existing live TCP/UDP mappings, with the quoted original packet restored. ICMP errors do not extend flow lifetimes or create new mappings.

The backend's network kernel is organized under [`src/kernel/`](src/kernel/README.md), with shared protocol interfaces for TCP, UDP and ICMP, common flow management, and WireGuard routing.

---

Each version tag publishes **Linux amd64 / arm64** binaries to GitHub Releases, along with **amd64 / arm64** Docker images. See [`v0`](https://github.com/touken928/WireHub/tree/v0) for the previous version.
# Database and hub-key backups

WireHub permits only one service instance per database, regardless of the
configured UDP/HTTP port. The service holds an OS-released exclusive lock on
`<database-path>.wirehub.lock`; the empty sidecar file is intentionally kept
after shutdown or a crash and must not be deleted. Keep the database and lock
in a trusted, stable directory on a local filesystem with stable file locking.
Do not replace or move the database or lock while WireHub is running. Before
upgrading from an older version that does not honor this lock, stop that old
instance first. Hard-linked databases, SQLite URI and in-memory paths, and
dangling database symlinks are unsupported. The lock identifies an active
service instance; it is not part of the database/hub-key backup identity.

Building the service requires Rust 1.89 or newer for the standard-library file
locking API. This minimum requirement does not imply that every Rust release
has been independently tested.

Each new peer receives an independent random 32-byte WireGuard `PresharedKey` in its initial configuration. Existing peers keep their previous settings. WireHub stores these shared secrets in plaintext in SQLite for tunnel recovery. Protect the database and its backups as secrets.

This release (`1.4.0`) uses strict schema version 8. Canonical version 3, 4, 5, 6 and 7 databases are validated and upgraded atomically. Existing forwards keep their entry ports (`listen_port` is backfilled from `target_port`); configuration, revision and Hub identity are preserved. Peer access defaults to enabled during migration. Peers can be renamed or disabled individually; disabling removes their live tunnel and routes while preserving their address, key, group and forward definitions for restoration. Older or structurally drifted databases are rejected. Version 8 databases require a binary with schema 8 support; rollback requires the pre-upgrade database/key pair. At startup, WireHub binds the hub private-key file to the public identity persisted in SQLite; network setup does not create or bind that identity. Back up the SQLite database and hub private-key file together as an immutable identity pair. Restoring only one half can make startup fail because the persisted public identity must match the private key. Schema drift detection includes unexpected SQLite statistics tables and index objects.

Peer provisioning records its pending state without storing the private key. Pending peers are hidden from the peer inventory and cannot be forwarding targets. Cancelling an HTTP request during activation schedules peer removal and a cleanup reload; startup removes any remaining unfinished provisions before loading the router. Successful provisioning clears the pending marker before returning the one-time configuration. Save that response: delivery acknowledgement by the client is not tracked, so a lost response still requires deleting and recreating the peer.

## Hub-key security

Hub-key files are created exclusively with mode `0600`. Startup rejects symlinks, non-regular files, files with permissions other than `0600`, and keys that are not exactly 32 bytes. It checks the opened file's device and inode against the inspected path and validates permissions again before reading. Existing keys are never silently repaired or replaced.

Publication syncs an exclusive temporary file, creates a non-overwriting hard link, removes the temporary file, and syncs the parent directory. Store the key in a directory controlled by the account running WireHub on a filesystem that supports hard links and directory syncing. Back up `wirehub.sqlite3` and `wirehub.key` together, preserving mode `0600` when restoring the key.
# Runtime startup

The network kernel loads, validates, installs, and publishes the initial
persisted snapshot before HTTP is constructed or served. `Kernel::initialize`
returns an initialized kernel and a cloneable, read-only control handle;
readiness, acknowledged configuration reload, and per-peer runtime statistics
are exposed through that handle. The kernel is running while its `run` future is
being polled. If that future stops or is cancelled, readiness is cleared
automatically.

## Release readiness and verification

See [release verification](docs/release.md) for acceptance status and reproducible checks, [operations](docs/operations.md) for deployment, network compatibility and backup/restore, and [performance](docs/performance.md) for the routing baseline and measurement limits.
