<h1 align="center">WireHub</h1>

<p align="center">
  A self-hosted WireGuard hub with a web UI for managing devices, group access, and port forwarding.
</p>

<p align="center">
  <a href="https://github.com/touken928/WireHub/actions/workflows/integration.yml"><img src="https://img.shields.io/github/actions/workflow/status/touken928/WireHub/integration.yml?branch=main&style=for-the-badge&label=CI" alt="CI"></a>
  <a href="https://github.com/touken928/WireHub/pkgs/container/wirehub"><img src="https://img.shields.io/badge/Docker-GHCR-2496ED?style=for-the-badge&logo=docker&logoColor=white" alt="Docker image"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-blue?style=for-the-badge" alt="GPL-3.0"></a>
</p>

<p align="center">
  <img src="assets/overview.png" alt="WireHub dashboard" width="960">
</p>

## Quick start

Choose Docker Compose or a Linux binary. Both include the web UI. Allow inbound
**UDP 51820** for WireGuard. Keep **TCP 51820** private for administration.

Generate a long random token in your password manager. In the shell you use to
start WireHub, enter it at the prompt (Bash).

```bash
read -rsp 'Admin token: ' WIREHUB_ADMIN_TOKEN
echo
export WIREHUB_ADMIN_TOKEN
```

### Docker Compose

Save this as `compose.yml` in a new directory.

```yaml
services:
  wirehub:
    image: ghcr.io/touken928/wirehub:1.8.0
    restart: unless-stopped
    environment:
      WIREHUB_ADMIN_TOKEN: ${WIREHUB_ADMIN_TOKEN:?Set WIREHUB_ADMIN_TOKEN}
    ports:
      - "127.0.0.1:51820:51820/tcp"
      - "51820:51820/udp"
    volumes:
      - ./data:/data
```

Prepare the persistent directory for the container user and start WireHub.

```sh
sudo install -d -o 65532 -g 65532 -m 700 data
docker compose up -d
```

Compose can also read `WIREHUB_ADMIN_TOKEN` from a private `.env` beside `compose.yml`.

### Linux binary

Download the amd64 or arm64 binary from [GitHub Releases](https://github.com/touken928/WireHub/releases).
Rename it to `wirehub` and run it from a dedicated directory where it can store its database and key.

```sh
chmod +x wirehub
./wirehub
```

## Connect your first device

1. Open [http://127.0.0.1:51820](http://127.0.0.1:51820) and enter your admin token.
   For a remote server, first run `ssh -N -L 51820:127.0.0.1:51820 user@server` on your computer.
2. Choose a private IPv4 `/24` that does not overlap your LAN. The default is `10.10.10.0/24`, with the hub at `10.10.10.1`. **The subnet is permanent.**
3. Set **Endpoint** to the address your devices can reach, such as `vpn.example.com:51820`. Click **Create network**.
4. Create a group in **Groups**, then select **Peers → New peer** and assign the device to that group.
5. Download the `.conf` and import it into a [WireGuard client](https://www.wireguard.com/install/), or scan the QR code.

**Save the peer configuration immediately.** WireHub shows it only once.
If you lose it, delete and recreate the peer. Endpoint and keepalive changes
in **Settings** apply to newly generated configurations.

## Control access

Peers have no access to each other by default.

- **Connect groups.** In **Groups**, drag from the source group to the destination, select **One way** or **Both ways**, then click **Save**. Enable **Intra-group access** for devices in the same group.
- **Share one service.** In **Forwards → New forward**, choose the protocol, hub port, target peer, target port, and allowed groups. A forward works independently of direct group access. An empty allowlist blocks everyone.

For example, forward TCP port `8080` on the hub to port `8000` on peer `10.10.10.4`.
Allowed devices connect to `10.10.10.1:8080` through the tunnel. No extra Docker port is needed.

## Configuration

| Variable | Native default | Purpose |
| --- | --- | --- |
| `WIREHUB_ADMIN_TOKEN` | Required | Web UI and API bearer token |
| `WIREHUB_PORT` | `51820` | WireGuard UDP and HTTP TCP port |
| `WIREHUB_HTTP_BIND` | `127.0.0.1` | HTTP listen address |
| `WIREHUB_DB` | `wirehub.sqlite3` | SQLite database |
| `WIREHUB_HUB_KEY` | `wirehub.key` | Hub private key, mode `0600` |

The container stores both files in `/data` and binds HTTP to `0.0.0.0` internally.
The Compose example publishes HTTP only on host loopback. Use an HTTPS reverse
proxy if you need remote browser access without SSH.

## Database and hub-key backups

**Stop WireHub before upgrading.** Back up the database and hub key together.
The database contains peer preshared keys. Keep the unencrypted backup private.

Run [state-backup.py](scripts/state-backup.py) from the matching release as the
service user with Python 3.11+ and OpenSSL with X25519 support. Adjust the paths
for your installation and choose a new output directory.

```sh
python3 scripts/state-backup.py backup --database data/wirehub.sqlite3 \
  --key data/wirehub.key --output backup
python3 scripts/state-backup.py verify backup
```

After verification, update the image or binary and check `/api/ready`.
To roll back, stop WireHub and restore the pre-upgrade pair into a new directory.

```sh
python3 scripts/state-backup.py restore --source backup --output restored
```

Point the previous release at the restored files. Changes made after the backup will be lost.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| No handshake | Check the public endpoint, UDP port, and firewall. |
| Connected but unreachable | Check group direction and save changes. Ping requires access in both directions. |
| Forward unavailable | Check the allowed group, protocol, target port, and service on the target peer. |
| Save interrupted | Compare persisted and applied revisions in authenticated `/api/status` before retrying. |
| Database in use | Stop the other instance. Leave the lock file in place. |
| Large packets dropped | WireHub rejects IPv4 fragments. Lower the client MTU if the path requires it. |

## Build from source

On Unix, install Rust 1.89+, a C toolchain, Node.js 22, and pnpm 9.15.9.
Build the frontend first so the Rust binary embeds it.

```sh
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
cargo build --release --locked
```

Run `./target/release/wirehub` with `WIREHUB_ADMIN_TOKEN` set.

[OpenAPI](openapi.json) · [Network kernel](src/kernel/README.md) · [Frontend](frontend/README.md) · [Changelog](CHANGELOG.md)
