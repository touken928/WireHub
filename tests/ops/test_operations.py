"""Process-level CLI, startup, shutdown, flock, backup, and migration acceptance."""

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
import sys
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

    def test_readonly_cli_and_release_version(self):
        subprocess.run(
            [sys.executable, str(ROOT / "scripts/check-release.py"), "--binary", str(self.binary)],
            check=True,
        )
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

    def test_management_contract_and_atomic_edits(self):
        with Hub(self.binary, self.dir / "hub") as hub:
            api = hub.api
            self.assertFalse(api.request("/api/settings")["configured"])
            group, peer = seed_inventory(api)
            other = api.create_group("other")
            before = api.revision()
            path = f"/api/peers/{peer['id']}"
            patch = {"name": "moved", "enabled": False, "group_id": other["id"]}
            api.request(path, "PATCH", dict(patch, group_id="missing"), expected=400)
            self.assertEqual(api.revision(), before)
            self.assertEqual(api.peers()[0]["name"], peer["name"])
            updated = api.request(path, "PATCH", patch)
            self.assertEqual({k: updated[k] for k in patch}, patch)
            self.assertEqual(api.revision(), before + 1)

            changes = [{"group_id": group["id"], "allowed_groups": [other["id"]]}]
            api.request("/api/policy", "PATCH", {"changes": changes}, expected=400)
            conflict = api.set_policy(changes, expected_revision=before, expected=409)
            self.assertEqual(conflict["code"], "revision_conflict")
            self.assertEqual(api.revision(), before + 1)
            result = api.set_policy(changes)
            self.assertEqual(result["revision"], before + 2)
            self.assertEqual(result["applied_revision"], result["revision"])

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

    def test_schema_5_to_8_migration_and_immutable_archive(self):
        source = self.dir / "source"
        with Hub(self.binary, source) as hub:
            seed_inventory(hub.api)
            before = hub.api.snapshot()

        # Downgrade the temporary fixture to canonical schema 5.
        with closing(sqlite3.connect(source / "wirehub.sqlite3")) as db:
            db.executescript(
                "DROP TABLE peer_psks; DROP TABLE disabled_peers;"
                "ALTER TABLE forwards RENAME TO forwards_new;"
                # Match WireHub's canonical schema 5 DDL verbatim for exact schema validation.
                "CREATE TABLE forwards("
                "id TEXT PRIMARY KEY,name TEXT NOT NULL,protocol TEXT NOT NULL,"
                "target_peer_id TEXT NOT NULL REFERENCES peers(id) ON DELETE CASCADE,"
                "target_port INTEGER NOT NULL,allowed TEXT NOT NULL,"
                "UNIQUE(protocol,target_port));"
                "INSERT INTO forwards(id, name, protocol, target_peer_id, target_port, allowed) "
                "SELECT id, name, protocol, target_peer_id, target_port, allowed FROM forwards_new;"
                "DROP TABLE forwards_new;"
            )
            db.execute("PRAGMA user_version=5")
            db.commit()

        archive = self.dir / "schema-5-archive"
        BACKUP.backup(source / "wirehub.sqlite3", source / "wirehub.key", archive)
        self.assertEqual(BACKUP.verify(archive)["schema_version"], 5)
        archive_hashes = {
            name: hashlib.sha256((archive / name).read_bytes()).hexdigest()
            for name in ("wirehub.sqlite3", "wirehub.key", "manifest.json")
        }

        upgraded = self.dir / "upgraded"
        BACKUP.restore(archive, upgraded)
        with Hub(self.binary, upgraded) as hub:
            self.assertEqual(hub.api.snapshot(), before)
            with closing(sqlite3.connect(upgraded / "wirehub.sqlite3")) as db:
                self.assertEqual(
                    db.execute("PRAGMA user_version").fetchone()[0], 8
                )
            hub.api.request(
                "/api/settings",
                "PUT",
                {"endpoint": "after-upgrade.example:51820", "persistent_keepalive": 15},
            )

        self.assertEqual(
            archive_hashes,
            {
                name: hashlib.sha256((archive / name).read_bytes()).hexdigest()
                for name in archive_hashes
            },
        )


if __name__ == "__main__":
    unittest.main()
