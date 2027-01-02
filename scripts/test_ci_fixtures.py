"""Synthetic fixture archives only: no compiled file is executed."""
from contextlib import ExitStack
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

MODULE = Path(__file__).with_name("ci_fixtures.py")
if MODULE.exists():
    spec = importlib.util.spec_from_file_location("ci_fixtures", MODULE)
    transport = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(transport)
else:
    transport = None


class FixtureTransport(unittest.TestCase):
    def setUp(self):
        self.addCleanup(patch.stopall)
        self.assertIsNotNone(transport, "Build-once fixture transport is missing; shards cannot restore the complete runtime")
        self.temp = self.enterContext(tempfile.TemporaryDirectory(prefix="mercury-ci-fixture-"))
        self.home = Path(self.temp)
        self.workspace = self.home / "workspace"
        self.workspace.mkdir()
        self.windows = sys.platform == "win32"
        suffix = ".exe" if self.windows else ""
        self.python_root = self.workspace / "target/python-runtime/pinned/python"
        python = self.python_root / ("python.exe" if self.windows else "bin/python3")
        self.env = {
            "PYO3_PYTHON": str(python),
            "MERCURY_PYTHON_HOST": str(self.workspace / ("target/debug/mercury-python-host" + suffix)),
            "MERCURY_TEST_DESKTOP_EXE": str(self.workspace / ("target/debug/mercury" + suffix)),
            "MERCURY_MCP_NATIVE_PEER": str(self.home / ("peer" + suffix)),
            "WARLOCK_MCP_TEST_EXE": str(self.home / ("warlock/bin/warlock-mcp" + suffix)),
            "LEXICON_ADAPTERS": str(self.home / "warlock/adapters"),
        }
        for key, value in self.env.items():
            path = Path(value)
            if key == "LEXICON_ADAPTERS":
                path = path / "rust/adapter.toml"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(("synthetic-file:" + key).encode())
        stdlib = self.python_root / "lib/python3.13/json/__init__.py"
        stdlib.parent.mkdir(parents=True)
        stdlib.write_bytes(b"# synthetic full standard library member")
        if not self.windows:
            config = self.python_root.parent / "pyo3-config.txt"
            config.write_text("synthetic config", encoding="utf-8")
            self.env["PYO3_CONFIG_FILE"] = str(config)
        self.archive = self.home / "fixtures.tar.gz"

    def bundle(self):
        return transport.bundle(self.workspace, self.archive, self.env)

    def test_full_runtime_hosts_and_warlock_are_bundled_without_native_execution(self):
        with patch("subprocess.run", side_effect=AssertionError("No native/process execution")):
            manifest = self.bundle()
        names = set(manifest["files"])
        self.assertIn("target/python-runtime/pinned/python/lib/python3.13/json/__init__.py", names)
        self.assertIn("target/ci-fixtures/warlock/adapters/rust/adapter.toml", names)
        self.assertIn("target/debug/mercury" + (".exe" if self.windows else ""), names)
        self.assertIn("target/debug/mercury-python-host" + (".exe" if self.windows else ""), names)
        with tarfile.open(self.archive) as archive:
            self.assertEqual(set(archive.getnames()), names | {"fixtures.json"})
            self.assertTrue(all(member.isfile() for member in archive))

    def test_restore_same_workspace_revalidates_identical_files_and_exports_local_paths(self):
        manifest = self.bundle()
        values, path_entries = transport.restore(self.workspace, self.archive)
        self.assertEqual(values["PYO3_PYTHON"], self.env["PYO3_PYTHON"])
        self.assertEqual(values["MERCURY_PYTHON_HOST"], self.env["MERCURY_PYTHON_HOST"])
        self.assertNotIn("MERCURY_MCP_NATIVE_PEER", values)
        self.assertEqual(values["MERCURY_CI_PEER_SHA256"], hashlib.sha256(Path(self.env["MERCURY_MCP_NATIVE_PEER"]).read_bytes()).hexdigest())
        self.assertTrue(Path(values["MERCURY_CI_PEER_INPUT"]).is_file())
        self.assertEqual(bool(path_entries), self.windows)
        for name, item in manifest["files"].items():
            self.assertEqual(hashlib.sha256((self.workspace / name).read_bytes()).hexdigest(), item["sha256"])

    def test_restore_refuses_different_absolute_workspace(self):
        self.bundle()
        other = self.home / "different"
        other.mkdir()
        with self.assertRaisesRegex(ValueError, "workspace"):
            transport.restore(other, self.archive)
        self.assertEqual(list(other.iterdir()), [])

    def test_existing_changed_file_is_not_overwritten(self):
        self.bundle()
        host = Path(self.env["MERCURY_PYTHON_HOST"])
        host.write_bytes(b"unrelated different contents")
        with self.assertRaisesRegex(ValueError, "Existing"):
            transport.restore(self.workspace, self.archive)
        self.assertEqual(host.read_bytes(), b"unrelated different contents")

    def rewrite(self, change):
        with tarfile.open(self.archive) as archive:
            entries = [(member, archive.extractfile(member).read()) for member in archive]
        replacement = self.home / "modified.tar.gz"
        with tarfile.open(replacement, "w:gz") as archive:
            for member, raw in change(entries):
                member.size = len(raw)
                archive.addfile(member, io.BytesIO(raw))
        return replacement

    def test_corrupt_file_bytes_are_rejected_before_exports(self):
        self.bundle()
        archive = self.rewrite(lambda entries: [(member, b"x" * len(raw) if member.name.endswith("adapter.toml") else raw) for member, raw in entries])
        with self.assertRaisesRegex(ValueError, "digest"):
            transport.restore(self.workspace, archive)

    def test_duplicate_traversal_unknown_or_link_member_is_rejected(self):
        self.bundle()
        def mutated(kind):
            def alter(entries):
                member = tarfile.TarInfo("../escape" if kind == "traversal" else "unknown")
                if kind == "link":
                    member.type, member.linkname = tarfile.SYMTYPE, "/outside"
                return entries + ([entries[-1]] if kind == "duplicate" else [(member, b"")])
            return alter
        for kind in ("duplicate", "traversal", "unknown", "link"):
            with self.subTest(kind=kind):
                archive = self.rewrite(mutated(kind))
                with self.assertRaises((ValueError, tarfile.TarError)):
                    transport.restore(self.workspace, archive)

    def test_missing_required_fixture_fails_not_silent_skip(self):
        Path(self.env["MERCURY_TEST_DESKTOP_EXE"]).unlink()
        with self.assertRaises((ValueError, OSError)):
            self.bundle()
        self.assertFalse(self.archive.exists())

    def test_missing_full_python_tree_is_rejected(self):
        self.env["PYO3_PYTHON"] = str(self.home / "system-python")
        Path(self.env["PYO3_PYTHON"]).write_bytes(b"not-in-bundled-runtime")
        with self.assertRaisesRegex(ValueError, "runtime"):
            self.bundle()

    def test_existing_archive_is_never_replaced(self):
        self.archive.write_bytes(b"keep")
        with self.assertRaises((ValueError, FileExistsError)):
            self.bundle()
        self.assertEqual(self.archive.read_bytes(), b"keep")

    def test_command_files_publish_only_validated_values(self):
        self.bundle()
        envfile, pathfile = self.home / "env", self.home / "path"
        envfile.write_text("", encoding="utf-8")
        pathfile.write_text("", encoding="utf-8")
        transport.publish(*transport.restore(self.workspace, self.archive), envfile, pathfile)
        self.assertIn("MERCURY_CI_PEER_SHA256=", envfile.read_text())
        self.assertNotIn("MERCURY_MCP_NATIVE_PEER=", envfile.read_text())
        with self.assertRaises(ValueError):
            transport.publish({"X": "injected\nBAD=yes"}, [], envfile, pathfile)

    def test_oversized_or_wrong_platform_manifest_is_rejected(self):
        self.bundle()
        def alter(entries):
            result = []
            for member, raw in entries:
                if member.name == "fixtures.json":
                    document = json.loads(raw)
                    document["system"] = "darwin"
                    raw = json.dumps(document).encode()
                result.append((member, raw))
            return result
        with self.assertRaisesRegex(ValueError, "platform"):
            transport.restore(self.workspace, self.rewrite(alter))


if __name__ == "__main__":
    unittest.main()
