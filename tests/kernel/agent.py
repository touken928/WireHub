"""In-container Linux kernel WireGuard daemon for E2E interop testing."""

import collections
import configparser
import hashlib
import heapq
import json
import os
import secrets
import select
import socket
import subprocess
import sys
import threading
import time

SOCK_PATH = "/tmp/agent.sock"
PROBE_TIMEOUT = 5


def run_cmd(*args, stdin=None):
    return subprocess.check_output(args, input=stdin, text=True).strip()


def configure_wg(text):
    cfg = configparser.ConfigParser(interpolation=None)
    cfg.optionxform = str
    cfg.read_string(text)
    address = cfg["Interface"].pop("Address")
    mtu = cfg["Interface"].pop("MTU", "1420")
    allowed = cfg["Peer"]["AllowedIPs"]
    stripped = (
        "[Interface]\n"
        + "".join(f"{k} = {v}\n" for k, v in cfg["Interface"].items())
        + "[Peer]\n"
        + "".join(f"{k} = {v}\n" for k, v in cfg["Peer"].items())
    )
    run_cmd("ip", "link", "add", "wg0", "type", "wireguard")
    run_cmd("wg", "setconf", "wg0", "/dev/stdin", stdin=stripped)
    run_cmd("ip", "addr", "add", address, "dev", "wg0")
    run_cmd("ip", "link", "set", "wg0", "mtu", mtu, "up")
    run_cmd("ip", "route", "add", allowed, "dev", "wg0")
    return {"ok": True}


class Relay:
    """Deterministic UDP NAT relay with packet drop, delay, reorder, and port migration."""

    def __init__(self, host, port):
        self.hub = socket.getaddrinfo(host, port, socket.AF_INET, socket.SOCK_DGRAM)[0][4]
        self.front = self._udp("127.0.0.1")
        self.back = self._udp("0.0.0.0")
        self.endpoint = f"127.0.0.1:{self.front.getsockname()[1]}"
        self.client = None
        self.enabled = False
        self.stopped = threading.Event()
        self.lock = threading.Lock()
        self.packets = self.dropped = self.reordered = 0
        threading.Thread(target=self._run, daemon=True).start()

    @staticmethod
    def _udp(host):
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.bind((host, 0))
        s.setblocking(False)
        return s

    def migrate(self):
        with self.lock:
            old = self.back
            self.back = self._udp("0.0.0.0")
            port = self.back.getsockname()[1]
            old.close()
            return port

    def stats(self):
        return {
            "endpoint": self.endpoint,
            "packets": self.packets,
            "dropped": self.dropped,
            "reordered": self.reordered,
        }

    def _run(self):
        pending, seq = [], 0
        while not self.stopped.is_set():
            with self.lock:
                socks = [self.front, self.back]
            try:
                ready, _, _ = select.select(socks, [], [], 0.005)
            except (OSError, ValueError):
                continue
            for sock in ready:
                try:
                    data, sender = sock.recvfrom(65535)
                except OSError:
                    continue
                outbound = sock is self.front
                if outbound:
                    self.client = sender
                elif sender != self.hub:
                    continue
                seq += 1
                delay = 0.0
                # WireGuard transport data packets begin with little-endian type 4.
                if self.enabled and data[:4] == b"\x04\x00\x00\x00":
                    self.packets += 1
                    if self.packets % 20 == 0:
                        self.dropped += 1
                        continue
                    delay = 0.012
                    if self.packets % 7 == 0:
                        delay += 0.030
                        self.reordered += 1
                heapq.heappush(pending, (time.monotonic() + delay, seq, outbound, data))
            now = time.monotonic()
            while pending and pending[0][0] <= now:
                _, _, outbound, data = heapq.heappop(pending)
                with self.lock:
                    try:
                        if outbound:
                            self.back.sendto(data, self.hub)
                        elif self.client:
                            self.front.sendto(data, self.client)
                    except OSError:
                        pass

    def close(self):
        self.stopped.set()
        self.front.close()
        self.back.close()


def bulk_payload(size):
    return bytes((i * 31 + 17) & 255 for i in range(size))


def tcp_exchange(conn, payload, timeout):
    """Full-duplex send/receive echo verification under one total deadline."""
    deadline = time.monotonic() + timeout
    expected = memoryview(payload)
    sent = received = 0
    conn.setblocking(False)
    try:
        while sent < len(payload) or received < len(payload):
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return {"ok": False, "bytes": received}
            r, w, _ = select.select(
                [conn] if received < len(payload) else [],
                [conn] if sent < len(payload) else [],
                [],
                remaining,
            )
            if r:
                try:
                    chunk = conn.recv(min(65536, len(payload) - received))
                except BlockingIOError:
                    continue
                if not chunk or chunk != expected[received : received + len(chunk)]:
                    return {"ok": False, "bytes": received}
                received += len(chunk)
            if w:
                try:
                    sent += conn.send(expected[sent : sent + 65536])
                except BlockingIOError:
                    continue
    except OSError:
        return {"ok": False, "bytes": received}
    return {"ok": sent == received == len(payload), "bytes": received}


def probe(req):
    proto = req["protocol"]
    target = req["target"]
    port = req.get("port", 18080)
    payload = req.get("payload", "kernel-wg").encode()
    try:
        if proto == "icmp":
            subprocess.run(
                ["ping", "-c", "1", "-W", "2", target],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=True,
            )
            return {"ok": True}
        if proto == "tcp":
            with socket.create_connection((target, port), timeout=PROBE_TIMEOUT) as conn:
                return tcp_exchange(conn, payload, PROBE_TIMEOUT)
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            udp.settimeout(2)
            udp.setsockopt(socket.IPPROTO_IP, 10, 0)  # IP_MTU_DISCOVER = IP_PMTUDISC_DONT
            udp.sendto(payload, (target, port))
            return {"ok": udp.recv(65535) == payload}
    except (OSError, subprocess.CalledProcessError):
        return {"ok": False}


class Daemon:
    def __init__(self):
        self.lock = threading.Lock()
        self.arrivals = collections.deque(maxlen=256)
        self.conns = {}
        self.relay = None

    def _record(self, data):
        digest = hashlib.sha256(data).hexdigest()
        with self.lock:
            self.arrivals.append({"bytes": len(data), "sha256": digest})

    def _start_echo(self, address, port):
        def tcp_client(conn):
            with conn:
                while chunk := conn.recv(65536):
                    self._record(chunk)
                    conn.sendall(chunk)

        def tcp_loop():
            with socket.socket() as s:
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                s.bind((address, port))
                s.listen()
                while True:
                    conn, _ = s.accept()
                    threading.Thread(target=tcp_client, args=(conn,), daemon=True).start()

        def udp_loop():
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
                s.bind((address, port))
                while True:
                    data, sender = s.recvfrom(65535)
                    self._record(data)
                    s.sendto(data, sender)

        threading.Thread(target=tcp_loop, daemon=True).start()
        threading.Thread(target=udp_loop, daemon=True).start()
        return {"ok": True}

    def dispatch(self, action, body):
        body = body or {}
        if action == "configure":
            return configure_wg(body["config"])
        if action == "serve":
            return self._start_echo(body["address"], int(body["port"]))
        if action == "probe":
            return probe(body)
        if action == "relay_start":
            with self.lock:
                if self.relay:
                    self.relay.close()
                self.relay = Relay(body["target_host"], int(body["target_port"]))
                return {"ok": True, "endpoint": self.relay.endpoint}
        if action == "relay_impair":
            with self.lock:
                self.relay.enabled = bool(body["enabled"])
                return {"ok": True, **self.relay.stats()}
        if action == "relay_migrate":
            with self.lock:
                return {"ok": True, "port": self.relay.migrate()}
        if action == "tcp_open":
            try:
                conn = socket.create_connection(
                    (body["target"], int(body["port"])), timeout=PROBE_TIMEOUT
                )
            except OSError:
                return {"ok": False}
            cid = secrets.token_hex(8)
            with self.lock:
                self.conns[cid] = conn
            return {"ok": True, "id": cid}
        if action == "tcp_exchange":
            with self.lock:
                conn = self.conns.get(body["id"])
            if conn is None:
                return {"ok": False}
            payload = (
                bulk_payload(body["bytes"])
                if body.get("bytes")
                else body["payload"].encode()
            )
            timeout = body.get("timeout", 60 if body.get("bytes") else 2)
            return tcp_exchange(conn, payload, timeout)
        if action == "tcp_close":
            with self.lock:
                conn = self.conns.pop(body["id"], None)
            if conn is not None:
                conn.close()
            return {"ok": True}
        if action == "status":
            hs = run_cmd("wg", "show", "wg0", "latest-handshakes")
            with self.lock:
                arrivals = list(self.arrivals)
            return {
                "latest_handshake": max((int(l.split()[-1]) for l in hs.splitlines()), default=0),
                "arrivals": arrivals,
            }
        raise ValueError(f"Unknown action: {action}")

    def serve_forever(self):
        if os.path.exists(SOCK_PATH):
            os.unlink(SOCK_PATH)
        os.umask(0o077)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as srv:
            srv.bind(SOCK_PATH)
            srv.listen(16)
            while True:
                conn, _ = srv.accept()
                threading.Thread(target=self._handle, args=(conn,), daemon=True).start()

    def _handle(self, conn):
        with conn:
            line = conn.makefile("r", encoding="utf-8").readline()
            if not line:
                return
            try:
                req = json.loads(line)
                res = self.dispatch(req["action"], req.get("body"))
            except Exception as err:
                res = {"ok": False, "error": type(err).__name__}
            conn.sendall((json.dumps(res) + "\n").encode("utf-8"))


def call_daemon(action, body):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.connect(SOCK_PATH)
        sock.sendall((json.dumps({"action": action, "body": body}) + "\n").encode("utf-8"))
        return json.loads(sock.makefile("r", encoding="utf-8").readline())


if __name__ == "__main__":
    if sys.argv[1] == "daemon":
        Daemon().serve_forever()
    else:
        raw = sys.stdin.read().strip()
        print(json.dumps(call_daemon(sys.argv[1], json.loads(raw) if raw else None)))
