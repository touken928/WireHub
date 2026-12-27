"""Real Linux-kernel WireGuard E2E interop suite in disposable Docker containers."""

import hashlib
import json
import os
import secrets
import subprocess
import time
import unittest

from tests.support import ROOT, HubApi, request

SUBNET = "172.27.91.0/24"
HUB_TUNNEL_IP = "172.27.91.1"
FORWARD_PORT = 28080
BACKEND_PORT = 18080


def docker(*args, input_text=None):
    result = subprocess.run(
        ["docker", *args],
        input=input_text,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if result.returncode != 0:
        raise RuntimeError(f"docker {args[0]} failed (exit {result.returncode})")
    return result.stdout.strip()


class KernelClient:
    """RPC handle to a Linux-kernel WireGuard container running /client.py daemon."""

    def __init__(self, container_name):
        self.name = container_name

    def call(self, action, body=None):
        raw = docker(
            "exec",
            "-i",
            self.name,
            "python3",
            "/client.py",
            action,
            input_text=json.dumps(body) if body is not None else "",
        )
        return json.loads(raw)

    def wait_daemon(self):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            try:
                docker(
                    "exec",
                    self.name,
                    "test",
                    "-S",
                    "/tmp/client.sock",
                )
                return
            except RuntimeError:
                time.sleep(0.1)
        raise RuntimeError(f"Timed out waiting for daemon in {self.name}")

    def probe(self, protocol, target, port=BACKEND_PORT, payload=None, num_bytes=None):
        body = {"protocol": protocol, "target": target, "port": port}
        if payload is not None:
            body["payload"] = payload
        if num_bytes is not None:
            body["bytes"] = num_bytes
        return self.call("probe", body)

    def tcp_open(self, target, port=FORWARD_PORT):
        res = self.call("tcp_open", {"target": target, "port": port})
        if not res.get("ok"):
            raise AssertionError(f"tcp_open failed: {res}")
        return res["id"]

    def tcp_exchange(self, conn_id, payload=None, num_bytes=None, timeout=None):
        body = {"id": conn_id}
        if payload is not None:
            body["payload"] = payload
        if num_bytes is not None:
            body["bytes"] = num_bytes
        if timeout is not None:
            body["timeout"] = timeout
        return self.call("tcp_exchange", body)

    def tcp_close(self, conn_id):
        self.call("tcp_close", {"id": conn_id})

    def status(self):
        return self.call("status")


class KernelInteropTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if os.environ.get("WIREHUB_SKIP_DOCKER_BUILD") != "1":
            docker(
                "build", "-t", "wirehub:interop-hub", "-f", "docker/Dockerfile", str(ROOT)
            )
            docker(
                "build", "-t", "wirehub:interop-client", str(ROOT / "tests/linux-kernel")
            )

        cls.suffix = secrets.token_hex(6)
        cls.network = f"wirehub-interop-{cls.suffix}"
        cls.hub_name = f"wirehub-hub-{cls.suffix}"
        cls.containers = []
        cls.token = secrets.token_urlsafe(32)

        docker("network", "create", cls.network)
        try:
            cls._start_cluster()
        except Exception:
            cls.tearDownClass()
            raise

    @classmethod
    def _start_cluster(cls):
        docker(
            "run",
            "-d",
            "--rm",
            "--name",
            cls.hub_name,
            "--network",
            cls.network,
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--tmpfs",
            "/data:rw,mode=0700,uid=65532,gid=65532",
            "-p",
            "127.0.0.1::51820/tcp",
            "-e",
            "WIREHUB_ADMIN_TOKEN=" + cls.token,
            "wirehub:interop-hub",
        )
        cls.containers.append(cls.hub_name)
        hub_url = "http://" + docker("port", cls.hub_name, "51820/tcp")
        for _ in range(100):
            try:
                if request(hub_url + "/api/ready")["ok"]:
                    break
            except OSError:
                pass
            time.sleep(0.1)
        else:
            raise RuntimeError("Kernel interop hub startup timed out")

        cls.api = HubApi(hub_url, cls.token)
        cls.endpoint = f"{cls.hub_name}:51820"
        cls.api.setup(SUBNET, cls.endpoint, persistent_keepalive=5)

        groups = [cls.api.create_group(name) for name in ("A", "B", "C")]
        cls.ga, cls.gb, cls.gc = (g["id"] for g in groups)
        cls.api.set_policy(
            [
                {"group_id": cls.ga, "allowed_groups": []},
                {"group_id": cls.gb, "allowed_groups": []},
                {"group_id": cls.gc, "allowed_groups": [cls.gb]},
            ]
        )

        cls.provisions = [
            cls.api.create_peer(name, gid)
            for name, gid in zip(("A", "B", "C"), (cls.ga, cls.gb, cls.gc))
        ]
        cls.ip_a = cls.provisions[0]["peer"]["ipv4"]
        cls.ip_b = cls.provisions[1]["peer"]["ipv4"]
        cls.peer_b_id = cls.provisions[1]["peer"]["id"]

        cls.clients = []
        for idx, provision in enumerate(cls.provisions):
            cname = f"wirehub-client-{idx}-{cls.suffix}"
            docker(
                "run",
                "-d",
                "--rm",
                "--name",
                cname,
                "--network",
                cls.network,
                "--cap-drop",
                "ALL",
                "--cap-add",
                "NET_ADMIN",
                "--cap-add",
                "NET_RAW",
                "--security-opt",
                "no-new-privileges",
                "wirehub:interop-client",
            )
            cls.containers.append(cname)
            client = KernelClient(cname)
            client.wait_daemon()
            config = provision["config"]
            if idx == 0:
                relay = client.call(
                    "relay_start", {"target_host": cls.hub_name, "target_port": 51820}
                )
                assert relay.get("ok"), f"relay_start failed: {relay}"
                config = config.replace(
                    "Endpoint = " + cls.endpoint, "Endpoint = " + relay["endpoint"]
                )
            res = client.call("configure", {"config": config})
            assert res.get("ok"), f"Kernel client {idx} configure failed: {res}"
            cls.clients.append(client)

        cls.a, cls.b, cls.c = cls.clients
        cls.a.call("serve", {"address": cls.ip_a, "port": BACKEND_PORT})
        cls.b.call("serve", {"address": cls.ip_b, "port": BACKEND_PORT})

        cls.forwards = {}
        for proto in ("tcp", "udp"):
            cls.forwards[proto] = cls.api.create_forward(
                f"kernel-{proto}",
                proto,
                cls.peer_b_id,
                BACKEND_PORT,
                [cls.ga],
                listen_port=FORWARD_PORT,
            )
        time.sleep(0.2)

    @classmethod
    def tearDownClass(cls):
        for name in reversed(getattr(cls, "containers", [])):
            subprocess.run(
                ["docker", "rm", "-f", name],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        if hasattr(cls, "network"):
            subprocess.run(
                ["docker", "network", "rm", cls.network],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )

    def _reset_baseline_policy(self):
        self.api.set_policy(
            [
                {"group_id": self.ga, "allowed_groups": []},
                {"group_id": self.gb, "allowed_groups": []},
                {"group_id": self.gc, "allowed_groups": [self.gb]},
            ]
        )
        for proto, fwd in list(self.forwards.items()):
            self.forwards[proto] = self.api.update_forward(
                fwd,
                name=f"kernel-{proto}",
                listen_port=FORWARD_PORT,
                allowed_group_ids=[self.ga],
            )
        self.a.call("relay_impair", {"enabled": False})

    def setUp(self):
        self._reset_baseline_policy()

    def test_01_handshakes_and_config_contract(self):
        for provision in self.provisions:
            conf = provision["config"]
            self.assertIn("PrivateKey = ", conf)
            self.assertIn("MTU = 1420", conf)
            self.assertEqual(conf.count("AllowedIPs = "), 1)
            self.assertIn(f"AllowedIPs = {SUBNET}", conf)
            self.assertIn(f"Endpoint = {self.endpoint}", conf)
            self.assertIn("PersistentKeepalive = 5", conf)

        # Trigger traffic from all three clients so all handshakes complete.
        self.assertTrue(self.a.probe("udp", HUB_TUNNEL_IP, FORWARD_PORT)["ok"])
        self.assertTrue(self.c.probe("udp", self.ip_b, BACKEND_PORT)["ok"])

        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            peers = self.api.peers()
            if len(peers) == 3 and all(p.get("last_handshake_unix", 0) > 0 for p in peers):
                break
            time.sleep(0.2)
        else:
            self.fail("Timed out waiting for handshakes from all three kernel peers")

        for client in self.clients:
            self.assertGreater(client.status()["latest_handshake"], 0)

    def test_02_forward_isolation_and_multi_entry(self):
        for proto in ("tcp", "udp"):
            self.assertFalse(
                self.a.probe(proto, self.ip_b, BACKEND_PORT)["ok"],
                "Forward grant must not admit direct peer access",
            )
            self.assertFalse(
                self.a.probe(proto, HUB_TUNNEL_IP, FORWARD_PORT + 1)["ok"],
                "Unconfigured forward port must be denied",
            )
            self.assertTrue(
                self.a.probe(proto, HUB_TUNNEL_IP, FORWARD_PORT)["ok"],
                f"Authorized {proto} forward failed without direct ACL",
            )
            self.assertFalse(
                self.c.probe(proto, HUB_TUNNEL_IP, FORWARD_PORT)["ok"],
                f"Unauthorized group C {proto} forward succeeded",
            )

        # Group C can reach B directly even without forward access.
        self.assertTrue(self.c.probe("udp", self.ip_b, BACKEND_PORT)["ok"])

        # Two independent entry ports can share one backend without mixing reverse NAT.
        alternates = []
        try:
            for proto in ("tcp", "udp"):
                alternates.append(
                    self.api.create_forward(
                        f"alt-{proto}",
                        proto,
                        self.peer_b_id,
                        BACKEND_PORT,
                        [self.ga],
                        listen_port=FORWARD_PORT + 3,
                    )
                )
                for port in (FORWARD_PORT, FORWARD_PORT + 3):
                    self.assertTrue(
                        self.a.probe(proto, HUB_TUNNEL_IP, port, f"entry-{port}")["ok"]
                    )
        finally:
            for fwd in alternates:
                self.api.delete_forward(fwd["id"])

    def test_03_directional_acl_and_icmp(self):
        self.api.set_group_acl(self.ga, [self.gb])
        for proto in ("tcp", "udp"):
            self.assertTrue(self.a.probe(proto, self.ip_b, BACKEND_PORT)["ok"])
            self.assertFalse(self.b.probe(proto, self.ip_a, BACKEND_PORT)["ok"])
        self.assertFalse(
            self.a.probe("icmp", self.ip_b)["ok"],
            "Stateless ICMP reply must require reverse ACL",
        )
        self.assertFalse(self.b.probe("icmp", self.ip_a)["ok"])

        self.api.set_group_acl(self.gb, [self.ga])
        self.assertTrue(self.a.probe("icmp", self.ip_b)["ok"])
        self.assertTrue(self.b.probe("icmp", self.ip_a)["ok"])
        self.assertTrue(self.b.probe("tcp", self.ip_a, BACKEND_PORT)["ok"])

        self.api.set_group_acl(self.gb, [])
        self.assertFalse(self.b.probe("tcp", self.ip_a, BACKEND_PORT)["ok"])

    def test_04_mtu_boundaries_and_fragmentation(self):
        for size in (1200, 1392):
            self.assertTrue(
                self.a.probe("udp", HUB_TUNNEL_IP, FORWARD_PORT, "x" * size)["ok"],
                f"MTU-safe {size}-byte UDP failed",
            )
        self.assertFalse(
            self.a.probe(
                "udp", HUB_TUNNEL_IP, FORWARD_PORT, "fragmented-" + "x" * 1400
            )["ok"],
            "Fragmented UDP unexpectedly traversed router",
        )

    def test_05_forward_edit_rename_and_port_migration(self):
        conn_id = self.a.tcp_open(HUB_TUNNEL_IP, FORWARD_PORT)
        try:
            self.forwards["tcp"] = self.api.update_forward(
                self.forwards["tcp"], name="renamed-tcp"
            )
            self.assertTrue(self.a.tcp_exchange(conn_id, "after-rename")["ok"])

            # Move entry port: old entry & live TCP mapping must be revoked.
            moved_port = FORWARD_PORT + 2
            for proto in ("tcp", "udp"):
                self.forwards[proto] = self.api.update_forward(
                    self.forwards[proto], listen_port=moved_port
                )
                self.assertFalse(self.a.probe(proto, HUB_TUNNEL_IP, FORWARD_PORT)["ok"])
                self.assertTrue(self.a.probe(proto, HUB_TUNNEL_IP, moved_port)["ok"])
            self.assertFalse(self.a.tcp_exchange(conn_id, "stale-port")["ok"])
        finally:
            self.a.tcp_close(conn_id)

        # Edit allowlist to empty and regrant on the same forward identity.
        moved_port = self.forwards["tcp"]["listen_port"]
        conn_id = self.a.tcp_open(HUB_TUNNEL_IP, moved_port)
        try:
            original_id = self.forwards["tcp"]["id"]
            self.forwards["tcp"] = self.api.update_forward(
                self.forwards["tcp"], allowed_group_ids=[]
            )
            self.assertFalse(self.a.tcp_exchange(conn_id, "revoked")["ok"])
            self.assertFalse(self.a.probe("tcp", HUB_TUNNEL_IP, moved_port)["ok"])

            self.forwards["tcp"] = self.api.update_forward(
                self.forwards["tcp"], allowed_group_ids=[self.ga]
            )
            self.assertEqual(self.forwards["tcp"]["id"], original_id)
            self.assertTrue(self.a.probe("tcp", HUB_TUNNEL_IP, moved_port)["ok"])
        finally:
            self.a.tcp_close(conn_id)

    def test_06_persistent_tcp_reload_and_bulk_integrity(self):
        conn_id = self.a.tcp_open(HUB_TUNNEL_IP, FORWARD_PORT)
        try:
            self.assertTrue(self.a.tcp_exchange(conn_id, "before-reload")["ok"])
            unrelated = self.api.create_group("unrelated-reload")
            self.api.delete_group(unrelated["id"])
            self.assertTrue(self.a.tcp_exchange(conn_id, "after-reload")["ok"])

            transfer = self.a.tcp_exchange(conn_id, num_bytes=1 << 20, timeout=60)
            self.assertTrue(
                transfer["ok"] and transfer["bytes"] == 1 << 20,
                f"1 MiB persistent TCP failed: {transfer}",
            )
        finally:
            self.a.tcp_close(conn_id)

    def test_07_impairment_and_nat_migration(self):
        conn_id = self.a.tcp_open(HUB_TUNNEL_IP, FORWARD_PORT)
        try:
            self.a.call("relay_impair", {"enabled": True})
            impaired = self.a.tcp_exchange(conn_id, num_bytes=256 << 10, timeout=60)
            stats = self.a.call("relay_impair", {"enabled": False})
            self.assertTrue(
                impaired["ok"] and impaired["bytes"] == 256 << 10,
                f"Impaired 256 KiB TCP transfer failed: {impaired}",
            )
            self.assertGreater(stats["dropped"], 0)
            self.assertGreater(stats["reordered"], 0)

            self.assertTrue(self.a.call("relay_migrate")["ok"])
            recovered = self.a.tcp_exchange(
                conn_id, "nat-migrated-" + secrets.token_hex(8), timeout=5
            )
            self.assertTrue(
                recovered["ok"],
                f"Persistent TCP did not recover after NAT migration: {recovered}",
            )
        finally:
            self.a.tcp_close(conn_id)

    def test_08_live_revocation_and_zero_leakage(self):
        self.api.set_group_acl(self.ga, [self.gb])
        conn_id = self.a.tcp_open(HUB_TUNNEL_IP, FORWARD_PORT)
        try:
            self.assertTrue(self.a.tcp_exchange(conn_id, "live-before-revoke")["ok"])

            # Revoking direct group ACL must block direct flows without disrupting forwards.
            self.api.set_group_acl(self.ga, [])
            self.assertTrue(self.a.tcp_exchange(conn_id, "after-direct-revoke")["ok"])
            for proto in ("tcp", "udp"):
                self.assertFalse(self.a.probe(proto, self.ip_b, BACKEND_PORT)["ok"])
                self.assertTrue(self.a.probe(proto, HUB_TUNNEL_IP, FORWARD_PORT)["ok"])

            # Revoking forward allowlist must immediately tear down the live TCP socket.
            for proto, fwd in list(self.forwards.items()):
                self.forwards[proto] = self.api.update_forward(
                    fwd, allowed_group_ids=[]
                )
            denied_payload = "revoked-kernel-" + secrets.token_hex(12)
            self.assertFalse(self.a.tcp_exchange(conn_id, denied_payload)["ok"])
            for proto in ("tcp", "udp"):
                self.assertFalse(
                    self.a.probe(proto, HUB_TUNNEL_IP, FORWARD_PORT, denied_payload)["ok"]
                )

            # Unaffected peer C direct TCP still succeeds.
            self.assertTrue(self.c.probe("tcp", self.ip_b, BACKEND_PORT)["ok"])

            # Backend must never have observed the revoked payload.
            denied_hash = hashlib.sha256(denied_payload.encode()).hexdigest()
            arrivals = self.b.status()["arrivals"]
            self.assertTrue(all(item["sha256"] != denied_hash for item in arrivals))
        finally:
            self.a.tcp_close(conn_id)


if __name__ == "__main__":
    unittest.main()
