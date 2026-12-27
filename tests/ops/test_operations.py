"""Process-level CLI, startup, shutdown, flock, and paired backup acceptance."""

from contextlib import closing
import hashlib
import importlib.util
import json
import os
import secrets
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

from tests.support import (
    DEFAULT_BINARY,
    ROOT,
    Hub,
    clean_environment,
    reserve_hub_port,
    stop_processes,
)

SPEC = importlib.util.spec_from_file_location(
    "state_backup", ROOT / "scripts/state-backup.py"
)
BACKUP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BACKUP)


def hub_binary():
    return Path(os.environ.get("WIREHUB_BINARY", DEFAULT_BINARY)).resolve()


def seed_inventory(api):
    api.setup("172.27.94.0/24", "127.0.0.1:51820", persistent_keepalive=25)
    group = api.create_group("backup-group")
    peer = api.create_peer("backup-peer", group["id"])["peer"]
    api.create_forward(
        "backup-service", "tcp", peer["id"], 8080, [group["id"]], listen_port=8080
    )
    return group, peer


def peer_psk(directory, peer_id):
    with closing(sqlite3.connect(directory / "wirehub.sqlite3")) as db:
        return db.execute(
            "SELECT psk FROM peer_psks WHERE peer_id=?", (peer_id,)
        ).fetchone()[0]


class OperationsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        os.umask(0o077)
        cls.binary = hub_binary()
        if not cls.binary.is_file():
            raise unittest.SkipTest(f"WireHub binary not built: {cls.binary}")

    def setUp(self):
        self._temp = tempfile.TemporaryDirectory(prefix="wirehub-ops-")
        self.dir = Path(self._temp.name)

    def tearDown(self):
        self._temp.cleanup()

    def test_readonly_cli_leaves_cwd_clean(self):
        readonly = self.dir / "readonly"
        readonly.mkdir()
        env = clean_environment()
        for args in (["--version"], ["--help"], ["export-openapi"]):
            subprocess.run(
                [str(self.binary), *args],
                cwd=readonly,
                env=env,
                stdout=subprocess.DEVNULL,
                check=True,
            )
        self.assertEqual(list(readonly.iterdir()), [])

    def test_non_loopback_bind_and_graceful_sigterm(self):
        with Hub(self.binary, self.dir / "hub", http_bind="0.0.0.0") as hub:
            self.assertTrue(hub.api.request("/api/health", auth=False)["ok"])
            self.assertTrue(hub.api.request("/api/ready", auth=False)["ok"])
            elapsed = hub.stop(graceful=True)
        self.assertLess(elapsed, 10.0)

    def test_invalid_initial_snapshot_fails_before_http(self):
        state_dir = self.dir / "invalid-startup"
        with Hub(self.binary, state_dir) as hub:
            hub.api.setup("172.23.45.0/24", f"127.0.0.1:{hub.port}")
            group = hub.api.create_group("invalid-startup")
            hub.api.create_peer("invalid-key", group["id"])

        db_path = state_dir / "wirehub.sqlite3"
        with closing(sqlite3.connect(db_path)) as db:
            db.execute(
                "UPDATE peers SET public_key = ? WHERE id = (SELECT id FROM peers LIMIT 1)",
                ("not-base64!",),
            )
            db.commit()

        env = clean_environment()
        with reserve_hub_port() as port:
            env.update(
                WIREHUB_PORT=str(port),
                WIREHUB_HTTP_BIND="127.0.0.1",
                WIREHUB_ADMIN_TOKEN=secrets.token_urlsafe(32),
                WIREHUB_DB=str(db_path),
                WIREHUB_HUB_KEY=str(state_dir / "wirehub.key"),
            )

        log_path = self.dir / "invalid-startup.log"
        with log_path.open("wb") as log:
            process = subprocess.Popen(
                [str(self.binary)],
                cwd=state_dir,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
            )
            try:
                deadline = time.monotonic() + 10
                while process.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.05)
                self.assertIsNotNone(process.poll(), "Process did not exit on bad snapshot")
                self.assertNotEqual(process.returncode, 0)
            finally:
                stop_processes([process])

        output = log_path.read_text(encoding="utf-8", errors="replace")
        self.assertIn("initial snapshot", output)
        self.assertIn("invalid network configuration", output)
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            self.assertNotEqual(probe.connect_ex(("127.0.0.1", port)), 0)

    def test_live_flock_excludes_backup_and_rejects_unsafe_paths(self):
        source = self.dir / "source"
        with Hub(self.binary, source) as hub:
            seed_inventory(hub.api)
            before = hub.api.snapshot()
            unsafe_out = self.dir / "unsafe-live-backup"
            with self.assertRaises((ValueError, OSError, sqlite3.Error)):
                BACKUP.backup(
                    source / "wirehub.sqlite3", source / "wirehub.key", unsafe_out
                )
            self.assertFalse(unsafe_out.exists())

        # A crash between link(2) and unlink(2) may leave a key publication hardlink.
        key = source / "wirehub.key"
        os.link(key, source / f".key.{secrets.token_hex(8)}.tmp")
        with Hub(self.binary, source) as restarted:
            self.assertEqual(restarted.api.snapshot(), before)

        # Database hardlinks, key symlinks, and world-readable keys must be rejected.
        db_alias = self.dir / "db-hardlink.sqlite3"
        os.link(source / "wirehub.sqlite3", db_alias)
        with self.assertRaises((ValueError, OSError, sqlite3.Error)):
            BACKUP.backup(db_alias, key, self.dir / "db-hardlink-backup")

        key_symlink = self.dir / "key-symlink"
        key_symlink.symlink_to(key)
        with self.assertRaises((ValueError, OSError)):
            BACKUP.secure_read(key_symlink, key=True)

        insecure_key = self.dir / "insecure.key"
        shutil.copyfile(key, insecure_key)
        insecure_key.chmod(0o644)
        with self.assertRaises((ValueError, OSError)):
            BACKUP.secure_read(insecure_key, key=True)

        self.assertEqual(key.stat().st_nlink, 2)

    def test_schema_8_paired_backup_verify_and_restore(self):
        source = self.dir / "source"
        with Hub(self.binary, source) as hub:
            _, peer = seed_inventory(hub.api)
            before = hub.api.snapshot()

        original_psk = peer_psk(source, peer["id"])
        self.assertEqual(len(original_psk), 32)

        archive = self.dir / "schema-8-backup"
        BACKUP.backup(source / "wirehub.sqlite3", source / "wirehub.key", archive)
        metadata = BACKUP.verify(archive)
        self.assertEqual(metadata["schema_version"], 8)

        # Overwriting an existing archive or restore target must fail.
        with self.assertRaises((ValueError, OSError)):
            BACKUP.backup(source / "wirehub.sqlite3", source / "wirehub.key", archive)

        restored = self.dir / "schema-8-restored"
        BACKUP.restore(archive, restored)
        with self.assertRaises((ValueError, OSError)):
            BACKUP.restore(archive, restored)

        self.assertEqual(peer_psk(restored, peer["id"]), original_psk)
        with Hub(self.binary, restored) as hub:
            self.assertEqual(hub.api.snapshot(), before)

        # Mismatched hub key pair must fail even if manifest SHA-256 is recomputed.
        tampered = self.dir / "tampered"
        shutil.copytree(archive, tampered)
        (tampered / "wirehub.key").write_bytes(secrets.token_bytes(32))
        manifest = json.loads((tampered / "manifest.json").read_text())
        manifest["sha256"]["wirehub.key"] = hashlib.sha256(
            (tampered / "wirehub.key").read_bytes()
        ).hexdigest()
        (tampered / "manifest.json").write_text(json.dumps(manifest))
        bad_restore = self.dir / "bad-restore"
        with self.assertRaises((ValueError, OSError, sqlite3.Error)):
            BACKUP.restore(tampered, bad_restore)
        self.assertFalse(bad_restore.exists())


if __name__ == "__main__":
    unittest.main()
