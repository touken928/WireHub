"""Standard-library fixtures shared by WireHub test suites and benchmarks."""

import contextlib
import json
import os
import secrets
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_BINARY = ROOT / "target/debug/wirehub"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class CheckFailure(RuntimeError):
    pass


def request(
    url, token=None, method="GET", body=None, expected=200, timeout=8, headers=None
):
    headers = dict(headers or {})
    data = None
    if token:
        headers["Authorization"] = "Bearer " + token
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        response = HTTP.open(req, timeout=timeout)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        status, content = response.status, response.read()
        if response.headers.get("Cache-Control") != "no-store":
            raise CheckFailure(f"{method} response missing Cache-Control: no-store")
    if status != expected:
        raise CheckFailure(
            f"{method} {url.rsplit('/', 1)[-1]} returned HTTP {status}, expected {expected}"
        )
    if not content:
        return None
    try:
        return json.loads(content)
    except (json.JSONDecodeError, UnicodeDecodeError):
        return content.decode("utf-8", errors="replace")


class HubApi:
    """Typed HTTP client for a running WireHub instance."""

    def __init__(self, base_url, token):
        self.base_url = base_url.rstrip("/")
        self.token = token

    def request(
        self, path, method="GET", body=None, expected=200, timeout=8, headers=None, auth=True
    ):
        return request(
            self.base_url + path,
            self.token if auth else None,
            method=method,
            body=body,
            expected=expected,
            timeout=timeout,
            headers=headers,
        )

    def revision(self):
        return self.request("/api/config")["revision"]

    def setup(self, subnet, endpoint, persistent_keepalive=5):
        return self.request(
            "/api/settings",
            "POST",
            {
                "subnet": subnet,
                "endpoint": endpoint,
                "persistent_keepalive": persistent_keepalive,
            },
            expected=201,
        )

    def create_group(self, name):
        return self.request("/api/groups", "POST", {"name": name}, expected=201)

    def delete_group(self, group_id):
        return self.request(f"/api/groups/{group_id}", "DELETE", expected=204)

    def create_peer(self, name, group_id):
        return self.request(
            "/api/peers",
            "POST",
            {"name": name, "group_id": group_id},
            expected=201,
        )

    def peers(self):
        return self.request("/api/peers")

    def create_forward(
        self,
        name,
        protocol,
        target_peer_id,
        target_port,
        allowed_group_ids,
        listen_port,
        expected=201,
    ):
        body = {
            "name": name,
            "protocol": protocol,
            "target_peer_id": target_peer_id,
            "target_port": target_port,
            "listen_port": listen_port,
            "allowed_group_ids": allowed_group_ids,
        }
        return self.request("/api/forwards", "POST", body, expected=expected)

    def update_forward(self, forward, *, allowed_group_ids=None, name=None, listen_port=None):
        body = {
            "name": name if name is not None else forward["name"],
            "protocol": forward["protocol"],
            "target_peer_id": forward["target_peer_id"],
            "listen_port": (
                listen_port if listen_port is not None else forward["listen_port"]
            ),
            "target_port": forward["target_port"],
            "allowed_group_ids": (
                allowed_group_ids
                if allowed_group_ids is not None
                else forward["allowed_group_ids"]
            ),
        }
        return self.request(
            f"/api/forwards/{forward['id']}",
            "PUT",
            body,
            headers={"If-Match": f'"{self.revision()}"'},
        )

    def delete_forward(self, forward_id):
        return self.request(f"/api/forwards/{forward_id}", "DELETE", expected=204)

    def set_policy(self, changes, expected_revision=None, expected=200):
        revision = (
            expected_revision if expected_revision is not None else self.revision()
        )
        return self.request(
            "/api/policy",
            "PATCH",
            {"changes": changes},
            headers={"If-Match": f'"{revision}"'},
            expected=expected,
        )

    def set_group_acl(self, group_id, allowed_groups):
        return self.set_policy([{"group_id": group_id, "allowed_groups": allowed_groups}])

    def snapshot(self):
        return {
            path: self.request(f"/api/{path}")
            for path in ("settings", "groups", "peers", "forwards")
        }


def clean_environment():
    return {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("WIREHUB_")
    }


def wait_ready(process, label, url):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(
                f"{label} exited during startup (status {process.returncode})"
            )
        try:
            with HTTP.open(url, timeout=1) as response:
                if response.status == 200 and json.load(response).get("ok"):
                    return url.rsplit("/", 1)[0]
        except (OSError, urllib.error.URLError, ValueError):
            pass
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {label}")


@contextlib.contextmanager
def reserve_hub_port():
    # The Hub needs the same numeric port free for both TCP and UDP.
    for _ in range(100):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as tcp:
            tcp.bind(("127.0.0.1", 0))
            port = tcp.getsockname()[1]
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                try:
                    udp.bind(("0.0.0.0", port))
                except OSError:
                    continue
                yield port
                return
    raise RuntimeError("Could not allocate a TCP/UDP port for the Hub")


def stop_processes(processes):
    for process in reversed(processes):
        if process.poll() is None:
            process.terminate()
    deadline = time.monotonic() + 5
    for process in reversed(processes):
        try:
            process.wait(timeout=max(0.01, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


class Hub:
    def __init__(self, binary, directory, *, http_bind="127.0.0.1"):
        directory.mkdir(mode=0o700, exist_ok=True)
        self.directory = directory
        self.token = secrets.token_urlsafe(32)
        self.environment = clean_environment()
        with reserve_hub_port() as port:
            self.port = port
            self.environment.update(
                WIREHUB_PORT=str(port),
                WIREHUB_ADMIN_TOKEN=self.token,
                WIREHUB_HTTP_BIND=http_bind,
                WIREHUB_DB=str(directory / "wirehub.sqlite3"),
                WIREHUB_HUB_KEY=str(directory / "wirehub.key"),
            )
        self.url = f"http://127.0.0.1:{port}"
        self.api = HubApi(self.url, self.token)
        self.log = (directory / "process.log").open("wb")
        self._stopped = False
        try:
            self.process = subprocess.Popen(
                [str(binary)],
                cwd=directory,
                env=self.environment,
                stdin=subprocess.DEVNULL,
                stdout=self.log,
                stderr=self.log,
            )
        except BaseException:
            self.log.close()
            raise
        try:
            wait_ready(self.process, "Hub", url=self.url + "/api/health")
        except BaseException:
            self.stop(False)
            raise

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        if not self._stopped:
            self.stop(graceful=exc_type is None)

    def stop(self, graceful=True):
        if self._stopped:
            return 0.0
        self._stopped = True
        started = time.monotonic()
        if self.process.poll() is None:
            self.process.terminate()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
            raise RuntimeError("SIGTERM exceeded the bounded shutdown deadline")
        finally:
            self.log.close()
        if graceful and self.process.returncode != 0:
            raise CheckFailure(
                f"SIGTERM did not drain and exit successfully (code {self.process.returncode})"
            )
        return time.monotonic() - started


def write_report(output, report):
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


def run_cli(operation, failure_message):
    """Keep temporary state private and unwind resource contexts on interruption."""
    os.umask(0o077)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        operation()
    except KeyboardInterrupt:
        raise SystemExit(130) from None
    except Exception as error:
        detail = str(error) if isinstance(error, RuntimeError) else failure_message
        print(f"FAIL: {detail}", file=sys.stderr, flush=True)
        raise SystemExit(1) from None
