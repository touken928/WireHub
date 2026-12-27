"""Process-level CLI, SIGTERM, corrupt-startup, and state-backup CLI acceptance."""

from contextlib import closing
import hashlib
import json
import os
import secrets
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from tests.common import DEFAULT_BINARY, ROOT, Hub, clean_env, free_hub_port

BACKUP_SCRIPT = ROOT / "scripts/state-backup.py"


def run_backup(*args):
    return subprocess.run(
        [sys.executable, str(BACKUP_SCRIPT), *map(str, args)],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def seed(api):
    api.setup("172.27.94.0/24", "127.0.0.1:51820", keepalive=25)
    group = api.create_group("ops-group")
    peer = api.create_peer("ops-peer", group["id"])["peer"]
    api.create_forward("ops-svc", "tcp", peer["id"], 8080, [group["id"]], 8080)
    return peer


def peer_psk(directory, peer_id):
    with closing(sqlite3.connect(directory / "wirehub.sqlite3")) as db:
        return db.execute(
            "SELECT psk FROM peer_psks WHERE peer_id=?", (peer_id,)
        ).fetchone()[0]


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
            seed(hub.api)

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

    def test_live_flock_and_unsafe_paths_rejected(self):
        src = self.dir / "source"
        with Hub(self.binary, src) as hub:
            seed(hub.api)
            before = hub.api.snapshot()
            out = self.dir / "live-backup"
            self.assertNotEqual(
                run_backup(
                    "backup", "--database", src / "wirehub.sqlite3", "--key", src / "wirehub.key", "--output", out
                ).returncode,
                0,
            )
            self.assertFalse(out.exists())

        # Simulate crash residue hardlink on key file; Hub must still restart cleanly.
        key = src / "wirehub.key"
        os.link(key, src / f".key.{secrets.token_hex(8)}.tmp")
        with Hub(self.binary, src) as restarted:
            self.assertEqual(restarted.api.snapshot(), before)

        db_hardlink = self.dir / "db-alias.sqlite3"
        os.link(src / "wirehub.sqlite3", db_hardlink)
        key_symlink = self.dir / "key-link"
        key_symlink.symlink_to(key)
        loose_key = self.dir / "loose.key"
        shutil.copyfile(key, loose_key)
        loose_key.chmod(0o644)

        for idx, (db_arg, key_arg) in enumerate(
            ((db_hardlink, key), (src / "wirehub.sqlite3", key_symlink), (src / "wirehub.sqlite3", loose_key))
        ):
            out = self.dir / f"bad-{idx}"
            self.assertNotEqual(
                run_backup("backup", "--database", db_arg, "--key", key_arg, "--output", out).returncode,
                0,
            )
            self.assertFalse(out.exists())

    def test_paired_backup_verify_and_restore_cli(self):
        src = self.dir / "source"
        with Hub(self.binary, src) as hub:
            peer = seed(hub.api)
            before = hub.api.snapshot()

        original_psk = peer_psk(src, peer["id"])
        self.assertEqual(len(original_psk), 32)

        archive = self.dir / "archive"
        res = run_backup(
            "backup", "--database", src / "wirehub.sqlite3", "--key", src / "wirehub.key", "--output", archive
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(run_backup("verify", archive).returncode, 0)
        self.assertEqual(json.loads((archive / "manifest.json").read_text())["schema_version"], 8)

        # Exclusive destinations must never be overwritten.
        self.assertNotEqual(
            run_backup(
                "backup", "--database", src / "wirehub.sqlite3", "--key", src / "wirehub.key", "--output", archive
            ).returncode,
            0,
        )

        restored = self.dir / "restored"
        self.assertEqual(run_backup("restore", "--source", archive, "--output", restored).returncode, 0)
        self.assertNotEqual(run_backup("restore", "--source", archive, "--output", restored).returncode, 0)
        self.assertEqual(peer_psk(restored, peer["id"]), original_psk)

        with Hub(self.binary, restored) as hub:
            self.assertEqual(hub.api.snapshot(), before)

        # Mismatched hub key must fail even with recomputed manifest SHA-256.
        tampered = self.dir / "tampered"
        shutil.copytree(archive, tampered)
        (tampered / "wirehub.key").write_bytes(secrets.token_bytes(32))
        manifest = json.loads((tampered / "manifest.json").read_text())
        manifest["sha256"]["wirehub.key"] = hashlib.sha256(
            (tampered / "wirehub.key").read_bytes()
        ).hexdigest()
        (tampered / "manifest.json").write_text(json.dumps(manifest))

        bad_restore = self.dir / "bad-restore"
        self.assertNotEqual(run_backup("restore", "--source", tampered, "--output", bad_restore).returncode, 0)
        self.assertFalse(bad_restore.exists())


if __name__ == "__main__":
    unittest.main()
