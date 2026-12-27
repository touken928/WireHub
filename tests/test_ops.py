"""Process-level CLI, SIGTERM, and corrupt-startup acceptance."""

from contextlib import closing
import os
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests.common import DEFAULT_BINARY, Hub, clean_env, free_hub_port


class OperationsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        os.umask(0o077)
        cls.binary = Path(os.environ.get("WIREHUB_BINARY", DEFAULT_BINARY)).resolve()
        if not cls.binary.is_file():
            raise unittest.SkipTest(f"WireHub binary not built: {cls.binary}")

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="wirehub-ops-")
        self.dir = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def test_readonly_cli_leaves_cwd_clean(self):
        cwd = self.dir / "readonly"
        cwd.mkdir()
        env = clean_env()
        for arg in ("--version", "--help", "export-openapi"):
            subprocess.run(
                [str(self.binary), arg],
                cwd=cwd,
                env=env,
                stdout=subprocess.DEVNULL,
                check=True,
            )
        self.assertEqual(list(cwd.iterdir()), [])

    def test_bind_and_graceful_sigterm(self):
        with Hub(self.binary, self.dir / "hub", http_bind="0.0.0.0") as hub:
            self.assertTrue(hub.api.req("GET", "/api/health", auth=False)["ok"])
            self.assertTrue(hub.api.req("GET", "/api/ready", auth=False)["ok"])
            elapsed = hub.stop(graceful=True)
        self.assertLess(elapsed, 10.0)

    def test_corrupt_snapshot_fails_before_http(self):
        state = self.dir / "corrupt"
        with Hub(self.binary, state) as hub:
            hub.api.setup("172.27.94.0/24", f"127.0.0.1:{hub.port}", keepalive=25)
            group = hub.api.create_group("corrupt")
            hub.api.create_peer("bad-key", group["id"])

        db_path = state / "wirehub.sqlite3"
        with closing(sqlite3.connect(db_path)) as db:
            db.execute("UPDATE peers SET public_key = 'not-base64!'")
            db.commit()

        port = free_hub_port()
        env = clean_env()
        env.update(
            WIREHUB_PORT=str(port),
            WIREHUB_HTTP_BIND="127.0.0.1",
            WIREHUB_ADMIN_TOKEN=secrets.token_urlsafe(32),
            WIREHUB_DB=str(db_path),
            WIREHUB_HUB_KEY=str(state / "wirehub.key"),
        )
        proc = subprocess.run(
            [str(self.binary)],
            cwd=state,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=10,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("initial snapshot", proc.stdout)
        self.assertIn("invalid network configuration", proc.stdout)
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            self.assertNotEqual(probe.connect_ex(("127.0.0.1", port)), 0)


if __name__ == "__main__":
    unittest.main()
