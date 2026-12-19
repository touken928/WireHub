"""Linux kernel WireGuard daemon & helper inside a disposable NET_ADMIN container."""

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
from pathlib import Path

TCP_PROBE_TIMEOUT = 5
TCP_BULK_TIMEOUT = 60
CONTROL_SOCKET = "/tmp/client.sock"
ARRIVALS_FILE = Path("/tmp/arrivals.jsonl")


def command(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def configure(text):
    config = configparser.ConfigParser(interpolation=None)
    config.optionxform = str
    config.read_string(text)
    address = config["Interface"].pop("Address")
    mtu = config["Interface"].pop("MTU", "1420")
    allowed = config["Peer"]["AllowedIPs"]
    # wg accepts keys/peer settings only. Addresses, MTU and routes belong to iproute2.
    stripped = "[Interface]\n" + "".join(
        f"{key} = {value}\n" for key, value in config["Interface"].items()
    )
    stripped += "[Peer]\n" + "".join(
        f"{key} = {value}\n" for key, value in config["Peer"].items()
    )
    command("ip", "link", "add", "wg0", "type", "wireguard")
    subprocess.run(
        ["wg", "setconf", "wg0", "/dev/stdin"], input=stripped, text=True, check=True
    )
    command("ip", "addr", "add", address, "dev", "wg0")
    command("ip", "link", "set", "wg0", "mtu", mtu, "up")
    command("ip", "route", "add", allowed, "dev", "wg0")
    return {"ok": True}


class Relay:
    """In-container UDP NAT relay with deterministic WireGuard transport impairment."""

    def __init__(self, target_host, target_port):
        info = socket.getaddrinfo(target_host, target_port, socket.AF_INET, socket.SOCK_DGRAM)
        self.hub = info[0][4]
        self.front = self._socket("127.0.0.1")
        self.back = self._socket("0.0.0.0")
        self.endpoint = f"127.0.0.1:{self.front.getsockname()[1]}"
        self.client = None
        self.enabled = False
        self.stopped = threading.Event()
        self.lock = threading.Lock()
        self.packets = self.dropped = self.delayed = self.reordered = 0
        self.error = None
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    @staticmethod
    def _socket(bind_host):
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.bind((bind_host, 0))
        sock.setblocking(False)
        return sock

    def migrate(self):
        with self.lock:
            old = self.back
            self.back = self._socket("0.0.0.0")
            port = self.back.getsockname()[1]
            old.close()
            return port

    def stats(self):
        return {
            "endpoint": self.endpoint,
            "enabled": self.enabled,
            "packets": self.packets,
            "dropped": self.dropped,
            "delayed": self.delayed,
            "reordered": self.reordered,
        }

    def _run(self):
        pending = []
        serial = 0
        try:
            while not self.stopped.is_set():
                with self.lock:
                    sockets = [self.front, self.back]
                try:
                    readable, _, _ = select.select(sockets, [], [], 0.005)
                except (OSError, ValueError):
                    continue  # A deliberate NAT migration closed the old outlet.
                for sock in readable:
                    try:
                        data, sender = sock.recvfrom(65535)
                    except (OSError, BlockingIOError):
                        continue
                    outbound = sock is self.front
                    if outbound:
                        self.client = sender
                    elif sender != self.hub:
                        continue
                    serial += 1
                    delay = 0.0
                    # WireGuard transport data packets start with little-endian type 4.
                    if self.enabled and data[:4] == b"\x04\x00\x00\x00":
                        self.packets += 1
                        if self.packets % 20 == 0:
                            self.dropped += 1
                            continue
                        delay = 0.012
                        self.delayed += 1
                        if self.packets % 7 == 0:
                            delay += 0.030
                            self.reordered += 1
                    heapq.heappush(
                        pending, (time.monotonic() + delay, serial, outbound, data)
                    )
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
        except Exception as error:
            self.error = error

    def close(self):
        self.stopped.set()
        self.thread.join(timeout=2)
        self.front.close()
        self.back.close()


_arrivals_lock = threading.Lock()


def record(data):
    entry = json.dumps(
        {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    )
    with _arrivals_lock:
        with ARRIVALS_FILE.open("a") as output:
            output.write(entry + "\n")


def start_serve(address, port):
    def tcp_client(connection):
        with connection:
            while True:
                data = connection.recv(65536)
                if not data:
                    break
                record(data)
                connection.sendall(data)

    def tcp_loop():
        with socket.socket() as tcp:
            tcp.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            tcp.bind((address, port))
            tcp.listen()
            while True:
                connection, _ = tcp.accept()
                threading.Thread(
                    target=tcp_client, args=(connection,), daemon=True
                ).start()

    def udp_loop():
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            udp.bind((address, port))
            while True:
                data, sender = udp.recvfrom(65535)
                record(data)
                udp.sendto(data, sender)

    threading.Thread(target=tcp_loop, daemon=True).start()
    threading.Thread(target=udp_loop, daemon=True).start()
    return {"ok": True}


def _tcp_exchange(connection, payload, timeout, started=None):
    """Full-duplex exchange on an established socket under one total deadline."""
    started = started if started is not None else time.monotonic()
    deadline = started + timeout
    sent = received = 0
    error = None
    expected = memoryview(payload)
    connection.setblocking(False)
    try:
        while sent < len(payload) or received < len(payload):
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError
            readable, writable, _ = select.select(
                [connection] if received < len(payload) else [],
                [connection] if sent < len(payload) else [],
                [],
                remaining,
            )
            if readable:
                try:
                    part = connection.recv(min(65536, len(payload) - received))
                except BlockingIOError:
                    continue
                if not part:
                    error = "premature_eof"
                    break
                matches = part == expected[received : received + len(part)]
                received += len(part)
                if not matches:
                    error = "integrity_mismatch"
                    break
            if writable:
                try:
                    sent += connection.send(expected[sent : sent + 65536])
                except BlockingIOError:
                    continue
    except TimeoutError:
        error = "timeout"
    except OSError:
        error = "io_error"
    return {
        "ok": error is None and sent == received == len(payload),
        "bytes": received,
        "sent_bytes": sent,
        "expected_bytes": len(payload),
        "seconds": time.monotonic() - started,
        "phase": "transfer",
        "error": error,
    }


def tcp_probe(target, port, payload, timeout):
    """Exchange on one fresh socket under a total deadline, including all progress."""
    started = time.monotonic()
    try:
        with socket.create_connection(
            (target, port), timeout=min(TCP_PROBE_TIMEOUT, timeout)
        ) as connection:
            return _tcp_exchange(connection, payload, timeout, started=started)
    except TimeoutError:
        error = "timeout"
    except OSError:
        error = "connection_error"
    return {
        "ok": False,
        "bytes": 0,
        "sent_bytes": 0,
        "expected_bytes": len(payload),
        "seconds": time.monotonic() - started,
        "phase": "connect",
        "error": error,
    }


def bulk_payload(size):
    return bytes((i * 31 + 17) & 255 for i in range(size))


def probe(req):
    protocol = req["protocol"]
    target = req["target"]
    port = req.get("port", 18080)
    payload = req.get("payload", "kernel-wireguard").encode()
    started = time.monotonic()
    try:
        if protocol == "icmp":
            subprocess.run(
                ["ping", "-c", "1", "-W", "2", target],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=True,
            )
        elif protocol == "tcp":
            bulk = bool(req.get("bytes"))
            if bulk:
                payload = bulk_payload(req["bytes"])
            return tcp_probe(
                target, port, payload, TCP_BULK_TIMEOUT if bulk else TCP_PROBE_TIMEOUT
            )
        else:
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                udp.settimeout(2)
                udp.setsockopt(
                    socket.IPPROTO_IP, 10, 0
                )  # IP_MTU_DISCOVER = IP_PMTUDISC_DONT
                udp.sendto(payload, (target, port))
                if udp.recv(65535) != payload:
                    raise OSError("integrity mismatch")
        return {
            "ok": True,
            "bytes": len(payload),
            "seconds": time.monotonic() - started,
        }
    except (OSError, subprocess.CalledProcessError):
        return {"ok": False}


class Daemon:
    def __init__(self):
        self.lock = threading.Lock()
        self.tcp_conns = {}
        self.relay = None

    def dispatch(self, action, body):
        body = body or {}
        if action == "configure":
            return configure(body["config"])
        if action == "serve":
            return start_serve(body["address"], int(body["port"]))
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
                port = self.relay.migrate()
                return {"ok": True, "port": port}
        if action == "tcp_open":
            try:
                conn = socket.create_connection(
                    (body["target"], int(body["port"])),
                    timeout=body.get("timeout", TCP_PROBE_TIMEOUT),
                )
            except OSError:
                return {"ok": False, "error": "connection_error"}
            conn_id = secrets.token_hex(8)
            with self.lock:
                self.tcp_conns[conn_id] = conn
            return {"ok": True, "id": conn_id}
        if action == "tcp_exchange":
            with self.lock:
                conn = self.tcp_conns.get(body["id"])
            if conn is None:
                return {"ok": False, "error": "unknown_connection"}
            payload = (
                bulk_payload(body["bytes"])
                if body.get("bytes")
                else body["payload"].encode()
            )
            timeout = body.get(
                "timeout", TCP_BULK_TIMEOUT if body.get("bytes") else 2
            )
            return _tcp_exchange(conn, payload, timeout)
        if action == "tcp_close":
            with self.lock:
                conn = self.tcp_conns.pop(body["id"], None)
            if conn is not None:
                conn.close()
            return {"ok": True}
        if action == "status":
            handshakes = command("wg", "show", "wg0", "latest-handshakes")
            rows = (
                [
                    json.loads(line)
                    for line in ARRIVALS_FILE.read_text().splitlines()
                ]
                if ARRIVALS_FILE.exists()
                else []
            )
            return {
                "latest_handshake": max(
                    (int(line.split()[-1]) for line in handshakes.splitlines()),
                    default=0,
                ),
                "arrivals": rows[-256:],
                "kernel": command("uname", "-r"),
                "wireguard_tools": command("wg", "--version"),
                "relay": self.relay.stats() if self.relay else None,
            }
        raise ValueError(f"Unknown action: {action}")

    def serve_forever(self):
        if os.path.exists(CONTROL_SOCKET):
            os.unlink(CONTROL_SOCKET)
        os.umask(0o077)
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.bind(CONTROL_SOCKET)
            sock.listen(16)
            while True:
                conn, _ = sock.accept()
                threading.Thread(
                    target=self._handle_conn, args=(conn,), daemon=True
                ).start()

    def _handle_conn(self, conn):
        with conn:
            reader = conn.makefile("r", encoding="utf-8")
            line = reader.readline()
            if not line:
                return
            try:
                req = json.loads(line)
                result = self.dispatch(req["action"], req.get("body"))
            except Exception as error:
                result = {"ok": False, "error": type(error).__name__}
            conn.sendall((json.dumps(result) + "\n").encode("utf-8"))


def call_daemon(action, body):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.connect(CONTROL_SOCKET)
        sock.sendall((json.dumps({"action": action, "body": body}) + "\n").encode("utf-8"))
        reader = sock.makefile("r", encoding="utf-8")
        return json.loads(reader.readline())


if __name__ == "__main__":
    action = sys.argv[1]
    if action == "daemon":
        Daemon().serve_forever()
    else:
        raw = sys.stdin.read().strip()
        body = json.loads(raw) if raw else None
        print(json.dumps(call_daemon(action, body)))
