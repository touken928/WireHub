"""Minimal stdlib HTTP client and process fixture shared by WireHub E2E suites."""

import json
import os
import secrets
import socket
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_BINARY = ROOT / "target/debug/wirehub"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http_json(
    url, *, token=None, method="GET", body=None, expected=200, timeout=8, headers=None
):
    hdrs = dict(headers or {})
    if token:
        hdrs["Authorization"] = f"Bearer {token}"
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        hdrs["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        resp = HTTP.open(req, timeout=timeout)
    except urllib.error.HTTPError as err:
        resp = err
    with resp:
        status, raw = resp.status, resp.read()
        if resp.headers.get("Cache-Control") != "no-store":
            raise AssertionError(f"{method} {url} missing Cache-Control: no-store")
    if status != expected:
        raise AssertionError(f"{method} {url} -> HTTP {status}, expected {expected}")
    if not raw:
        return None
    return json.loads(raw)


class HubApi:
    def __init__(self, base_url, token):
        self.base = base_url.rstrip("/")
        self.token = token

    def req(self, method, path, body=None, *, expected=200, headers=None, auth=True):
        return http_json(
            self.base + path,
            token=self.token if auth else None,
            method=method,
            body=body,
            expected=expected,
            headers=headers,
        )

    def revision(self):
        return self.req("GET", "/api/config")["revision"]

    def setup(self, subnet, endpoint, keepalive=5):
        return self.req(
            "POST",
            "/api/settings",
            {"subnet": subnet, "endpoint": endpoint, "persistent_keepalive": keepalive},
            expected=201,
        )

    def create_group(self, name):
        return self.req("POST", "/api/groups", {"name": name}, expected=201)

    def delete_group(self, group_id):
        return self.req("DELETE", f"/api/groups/{group_id}", expected=204)

    def create_peer(self, name, group_id):
        return self.req(
            "POST", "/api/peers", {"name": name, "group_id": group_id}, expected=201
        )

    def create_forward(
        self, name, proto, target_peer_id, target_port, allowed_group_ids, listen_port
    ):
        return self.req(
            "POST",
            "/api/forwards",
            {
                "name": name,
                "protocol": proto,
                "target_peer_id": target_peer_id,
                "target_port": target_port,
                "listen_port": listen_port,
                "allowed_group_ids": allowed_group_ids,
            },
            expected=201,
        )

    def update_forward(self, fwd, **overrides):
        body = {
            k: overrides.get(k, fwd[k])
            for k in (
                "name",
                "protocol",
                "target_peer_id",
                "listen_port",
                "target_port",
                "allowed_group_ids",
            )
        }
        return self.req(
            "PUT",
            f"/api/forwards/{fwd['id']}",
            body,
            headers={"If-Match": f'"{self.revision()}"'},
        )

    def delete_forward(self, fwd_id):
        return self.req("DELETE", f"/api/forwards/{fwd_id}", expected=204)

    def set_policy(self, changes):
        return self.req(
            "PATCH",
            "/api/policy",
            {"changes": changes},
            headers={"If-Match": f'"{self.revision()}"'},
        )

    def snapshot(self):
        return {
            name: self.req("GET", f"/api/{name}")
            for name in ("settings", "groups", "peers", "forwards")
        }


def clean_env():
    return {k: v for k, v in os.environ.items() if not k.startswith("WIREHUB_")}


def free_hub_port():
    for _ in range(100):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as tcp:
            tcp.bind(("127.0.0.1", 0))
            port = tcp.getsockname()[1]
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                try:
                    udp.bind(("0.0.0.0", port))
                except OSError:
                    continue
                return port
    raise RuntimeError("Could not allocate a free TCP+UDP port")


def wait_ready(url, *, process=None, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if process is not None and process.poll() is not None:
            raise RuntimeError(f"Process exited early (code {process.returncode})")
        try:
            if http_json(url, timeout=1).get("ok"):
                return
        except (OSError, AssertionError, ValueError):
            pass
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {url}")


class Hub:
    def __init__(self, binary, directory, *, http_bind="127.0.0.1"):
        directory.mkdir(mode=0o700, exist_ok=True)
        self.dir = directory
        self.port = free_hub_port()
        self.token = secrets.token_urlsafe(32)
        env = clean_env()
        env.update(
            WIREHUB_PORT=str(self.port),
            WIREHUB_ADMIN_TOKEN=self.token,
            WIREHUB_HTTP_BIND=http_bind,
            WIREHUB_DB=str(directory / "wirehub.sqlite3"),
            WIREHUB_HUB_KEY=str(directory / "wirehub.key"),
        )
        self.url = f"http://127.0.0.1:{self.port}"
        self.api = HubApi(self.url, self.token)
        self._log = (directory / "hub.log").open("wb")
        self._stopped = False
        try:
            self.proc = subprocess.Popen(
                [str(binary)],
                cwd=directory,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=self._log,
                stderr=self._log,
            )
            wait_ready(self.url + "/api/health", process=self.proc)
        except BaseException:
            self.stop(graceful=False)
            raise

    def __enter__(self):
        return self

    def __exit__(self, exc_type, *_):
        if not self._stopped:
            self.stop(graceful=exc_type is None)

    def stop(self, graceful=True):
        if self._stopped:
            return 0.0
        self._stopped = True
        started = time.monotonic()
        try:
            if getattr(self, "proc", None) is not None:
                if self.proc.poll() is None:
                    self.proc.terminate()
                try:
                    self.proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait()
                    raise RuntimeError("SIGTERM exceeded bounded shutdown deadline")
                if graceful and self.proc.returncode != 0:
                    raise AssertionError(f"Non-zero SIGTERM exit: {self.proc.returncode}")
        finally:
            self._log.close()
        return time.monotonic() - started
