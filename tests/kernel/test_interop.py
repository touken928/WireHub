"""Real Linux-kernel WireGuard E2E interop suite in disposable Docker containers."""

import hashlib
import json
import os
import secrets
import subprocess
import time
import unittest

from tests.common import ROOT, HubApi, wait_ready

SUBNET = "172.27.91.0/24"
HUB_IP = "172.27.91.1"
FWD_PORT = 28080
SVC_PORT = 18080


def docker(*args, stdin=None):
    res = subprocess.run(
        ["docker", *args], input=stdin, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )
    if res.returncode != 0:
        raise RuntimeError(f"docker {args[0]} failed (exit {res.returncode}): {res.stderr.strip()}")
    return res.stdout.strip()


class Agent:
    def __init__(self, container):
        self.name = container

    def call(self, action, body=None):
        raw = docker(
            "exec", "-i", self.name, "python3", "/agent.py", action,
            stdin=json.dumps(body) if body is not None else "",
        )
        return json.loads(raw)

    def wait_daemon(self):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            try:
                docker("exec", self.name, "test", "-S", "/tmp/agent.sock")
                return
            except RuntimeError:
                time.sleep(0.1)
        raise RuntimeError(f"Timed out waiting for agent in {self.name}")

    def probe(self, proto, target, port=SVC_PORT, payload=None):
        body = {"protocol": proto, "target": target, "port": port}
        if payload is not None:
            body["payload"] = payload
        return self.call("probe", body)

    def tcp_open(self, target, port=FWD_PORT):
        res = self.call("tcp_open", {"target": target, "port": port})
        if not res.get("ok"):
            raise AssertionError(f"tcp_open failed: {res}")
        return res["id"]

    def tcp_exchange(self, cid, payload=None, *, num_bytes=None, timeout=None):
        body = {"id": cid}
        if payload is not None:
            body["payload"] = payload
        if num_bytes is not None:
            body["bytes"] = num_bytes
        if timeout is not None:
            body["timeout"] = timeout
        return self.call("tcp_exchange", body)

    def tcp_close(self, cid):
        self.call("tcp_close", {"id": cid})


class KernelInteropTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if os.environ.get("WIREHUB_SKIP_DOCKER_BUILD") != "1":
            docker("build", "-t", "wirehub:interop-hub", "-f", "docker/Dockerfile", str(ROOT))
            docker("build", "-t", "wirehub:interop-client", str(ROOT / "tests/kernel"))

        suffix = secrets.token_hex(6)
        cls.network = f"wirehub-interop-{suffix}"
        cls.hub_name = f"wirehub-hub-{suffix}"
        cls.containers = []
        token = secrets.token_urlsafe(32)

        docker("network", "create", cls.network)
        try:
            cls._start_cluster(suffix, token)
        except Exception:
            cls.tearDownClass()
            raise

    @classmethod
    def _start_cluster(cls, suffix, token):
        docker(
            "run", "-d", "--rm", "--name", cls.hub_name, "--network", cls.network,
            "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
            "--tmpfs", "/data:rw,mode=0700,uid=65532,gid=65532",
            "-p", "127.0.0.1::51820/tcp", "-e", f"WIREHUB_ADMIN_TOKEN={token}",
            "wirehub:interop-hub",
        )
        cls.containers.append(cls.hub_name)
        hub_url = "http://" + docker("port", cls.hub_name, "51820/tcp")
        wait_ready(hub_url + "/api/ready", timeout=15)

        cls.api = HubApi(hub_url, token)
        endpoint = f"{cls.hub_name}:51820"
        cls.api.setup(SUBNET, endpoint, keepalive=5)

        cls.ga, cls.gb, cls.gc = (cls.api.create_group(n)["id"] for n in ("A", "B", "C"))
        cls.api.set_policy([
            {"group_id": cls.ga, "allowed_groups": []},
            {"group_id": cls.gb, "allowed_groups": []},
            {"group_id": cls.gc, "allowed_groups": [cls.gb]},
        ])

        provisions = [
            cls.api.create_peer(n, gid) for n, gid in zip(("A", "B", "C"), (cls.ga, cls.gb, cls.gc))
        ]
        cls.ip_a = provisions[0]["peer"]["ipv4"]
        cls.ip_b = provisions[1]["peer"]["ipv4"]
        cls.peer_b = provisions[1]["peer"]["id"]

        cls.agents = []
        for idx, prov in enumerate(provisions):
            cname = f"wirehub-client-{idx}-{suffix}"
            docker(
                "run", "-d", "--rm", "--name", cname, "--network", cls.network,
                "--cap-drop", "ALL", "--cap-add", "NET_ADMIN", "--cap-add", "NET_RAW",
                "--security-opt", "no-new-privileges", "wirehub:interop-client",
            )
            cls.containers.append(cname)
            agent = Agent(cname)
            agent.wait_daemon()
            cfg = prov["config"]
            if idx == 0:
                relay = agent.call("relay_start", {"target_host": cls.hub_name, "target_port": 51820})
                assert relay.get("ok"), f"relay_start failed: {relay}"
                cfg = cfg.replace(f"Endpoint = {endpoint}", f"Endpoint = {relay['endpoint']}")
            res = agent.call("configure", {"config": cfg})
            assert res.get("ok"), f"agent {idx} configure failed: {res}"
            cls.agents.append(agent)

        cls.a, cls.b, cls.c = cls.agents
        cls.a.call("serve", {"address": cls.ip_a, "port": SVC_PORT})
        cls.b.call("serve", {"address": cls.ip_b, "port": SVC_PORT})
        cls.forwards = {
            proto: cls.api.create_forward(
                f"kernel-{proto}", proto, cls.peer_b, SVC_PORT, [cls.ga], FWD_PORT
            )
            for proto in ("tcp", "udp")
        }
        time.sleep(0.2)

    @classmethod
    def tearDownClass(cls):
        for name in reversed(getattr(cls, "containers", [])):
            subprocess.run(["docker", "rm", "-f", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if hasattr(cls, "network"):
            subprocess.run(["docker", "network", "rm", cls.network], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def setUp(self):
        self.api.set_policy([
            {"group_id": self.ga, "allowed_groups": []},
            {"group_id": self.gb, "allowed_groups": []},
            {"group_id": self.gc, "allowed_groups": [self.gb]},
        ])
        for proto, fwd in list(self.forwards.items()):
            self.forwards[proto] = self.api.update_forward(
                fwd, name=f"kernel-{proto}", listen_port=FWD_PORT, allowed_group_ids=[self.ga]
            )
        self.a.call("relay_impair", {"enabled": False})

    def test_01_handshakes(self):
        self.assertTrue(self.a.probe("udp", HUB_IP, FWD_PORT)["ok"])
        self.assertTrue(self.c.probe("udp", self.ip_b, SVC_PORT)["ok"])

        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            peers = self.api.req("GET", "/api/peers")
            if len(peers) == 3 and all(p.get("last_handshake_unix", 0) > 0 for p in peers):
                break
            time.sleep(0.2)
        else:
            self.fail("Timed out waiting for handshakes from all three kernel peers")

        for agent in self.agents:
            self.assertGreater(agent.call("status")["latest_handshake"], 0)

    def test_02_forward_isolation_and_multi_entry(self):
        for proto in ("tcp", "udp"):
            self.assertFalse(self.a.probe(proto, self.ip_b, SVC_PORT)["ok"])
            self.assertFalse(self.a.probe(proto, HUB_IP, FWD_PORT + 1)["ok"])
            self.assertTrue(self.a.probe(proto, HUB_IP, FWD_PORT)["ok"])
            self.assertFalse(self.c.probe(proto, HUB_IP, FWD_PORT)["ok"])

        self.assertTrue(self.c.probe("udp", self.ip_b, SVC_PORT)["ok"])

        alts = []
        try:
            for proto in ("tcp", "udp"):
                alts.append(
                    self.api.create_forward(f"alt-{proto}", proto, self.peer_b, SVC_PORT, [self.ga], FWD_PORT + 3)
                )
                for port in (FWD_PORT, FWD_PORT + 3):
                    self.assertTrue(self.a.probe(proto, HUB_IP, port, f"entry-{port}")["ok"])
        finally:
            for fwd in alts:
                self.api.delete_forward(fwd["id"])

    def test_03_directional_acl_and_icmp(self):
        self.api.set_policy([{"group_id": self.ga, "allowed_groups": [self.gb]}])
        for proto in ("tcp", "udp"):
            self.assertTrue(self.a.probe(proto, self.ip_b, SVC_PORT)["ok"])
            self.assertFalse(self.b.probe(proto, self.ip_a, SVC_PORT)["ok"])
        self.assertFalse(self.a.probe("icmp", self.ip_b)["ok"])
        self.assertFalse(self.b.probe("icmp", self.ip_a)["ok"])

        self.api.set_policy([{"group_id": self.gb, "allowed_groups": [self.ga]}])
        self.assertTrue(self.a.probe("icmp", self.ip_b)["ok"])
        self.assertTrue(self.b.probe("icmp", self.ip_a)["ok"])
        self.assertTrue(self.b.probe("tcp", self.ip_a, SVC_PORT)["ok"])

        self.api.set_policy([{"group_id": self.gb, "allowed_groups": []}])
        self.assertFalse(self.b.probe("tcp", self.ip_a, SVC_PORT)["ok"])

    def test_04_mtu_boundaries_and_fragmentation(self):
        for size in (1200, 1392):
            self.assertTrue(self.a.probe("udp", HUB_IP, FWD_PORT, "x" * size)["ok"])
        self.assertFalse(self.a.probe("udp", HUB_IP, FWD_PORT, "frag-" + "x" * 1400)["ok"])

    def test_05_reload_bulk_and_port_migration(self):
        cid = self.a.tcp_open(HUB_IP, FWD_PORT)
        try:
            self.forwards["tcp"] = self.api.update_forward(self.forwards["tcp"], name="renamed-tcp")
            self.assertTrue(self.a.tcp_exchange(cid, "after-rename")["ok"])

            unrelated = self.api.create_group("unrelated-reload")
            self.api.delete_group(unrelated["id"])
            self.assertTrue(self.a.tcp_exchange(cid, "after-reload")["ok"])

            bulk = self.a.tcp_exchange(cid, num_bytes=1 << 20, timeout=60)
            self.assertTrue(bulk["ok"] and bulk["bytes"] == 1 << 20, f"1 MiB TCP failed: {bulk}")

            moved = FWD_PORT + 2
            for proto in ("tcp", "udp"):
                self.forwards[proto] = self.api.update_forward(self.forwards[proto], listen_port=moved)
                self.assertFalse(self.a.probe(proto, HUB_IP, FWD_PORT)["ok"])
                self.assertTrue(self.a.probe(proto, HUB_IP, moved)["ok"])
            self.assertFalse(self.a.tcp_exchange(cid, "stale-port")["ok"])
        finally:
            self.a.tcp_close(cid)

    def test_06_impairment_and_nat_migration(self):
        cid = self.a.tcp_open(HUB_IP, FWD_PORT)
        try:
            self.a.call("relay_impair", {"enabled": True})
            res = self.a.tcp_exchange(cid, num_bytes=256 << 10, timeout=60)
            stats = self.a.call("relay_impair", {"enabled": False})
            self.assertTrue(res["ok"] and res["bytes"] == 256 << 10, f"Impaired TCP failed: {res}")
            self.assertGreater(stats["dropped"], 0)
            self.assertGreater(stats["reordered"], 0)

            self.assertTrue(self.a.call("relay_migrate")["ok"])
            self.assertTrue(
                self.a.tcp_exchange(cid, "nat-" + secrets.token_hex(8), timeout=5)["ok"]
            )
        finally:
            self.a.tcp_close(cid)

    def test_07_live_revocation_and_zero_leakage(self):
        self.api.set_policy([{"group_id": self.ga, "allowed_groups": [self.gb]}])
        cid = self.a.tcp_open(HUB_IP, FWD_PORT)
        try:
            self.assertTrue(self.a.tcp_exchange(cid, "before-revoke")["ok"])

            # Revoking direct ACL blocks direct flows without interrupting forwards.
            self.api.set_policy([{"group_id": self.ga, "allowed_groups": []}])
            self.assertTrue(self.a.tcp_exchange(cid, "after-direct-revoke")["ok"])
            for proto in ("tcp", "udp"):
                self.assertFalse(self.a.probe(proto, self.ip_b, SVC_PORT)["ok"])
                self.assertTrue(self.a.probe(proto, HUB_IP, FWD_PORT)["ok"])

            # Revoking forward allowlist cuts the live TCP flow with zero backend leakage.
            original_id = self.forwards["tcp"]["id"]
            for proto, fwd in list(self.forwards.items()):
                self.forwards[proto] = self.api.update_forward(fwd, allowed_group_ids=[])
            denied = "revoked-" + secrets.token_hex(12)
            self.assertFalse(self.a.tcp_exchange(cid, denied)["ok"])
            for proto in ("tcp", "udp"):
                self.assertFalse(self.a.probe(proto, HUB_IP, FWD_PORT, denied)["ok"])

            self.assertTrue(self.c.probe("tcp", self.ip_b, SVC_PORT)["ok"])
            denied_hash = hashlib.sha256(denied.encode()).hexdigest()
            self.assertTrue(
                all(item["sha256"] != denied_hash for item in self.b.call("status")["arrivals"])
            )

            # Regranting on the same forward identity restores access.
            self.forwards["tcp"] = self.api.update_forward(self.forwards["tcp"], allowed_group_ids=[self.ga])
            self.assertEqual(self.forwards["tcp"]["id"], original_id)
            self.assertTrue(self.a.probe("tcp", HUB_IP, FWD_PORT)["ok"])
        finally:
            self.a.tcp_close(cid)


if __name__ == "__main__":
    unittest.main()
