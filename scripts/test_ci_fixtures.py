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
        self.home = Path(self.temp).resolve(strict=True)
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

    def test_clean_target_restores_full_runtime_and_hosts_at_identical_absolute_root(self):
        import shutil
        manifest = self.bundle()
        shutil.rmtree(self.workspace / "target")
        environment, paths = transport.restore(self.workspace, self.archive)
        for name, item in manifest["files"].items():
            self.assertEqual(hashlib.sha256((self.workspace / name).read_bytes()).hexdigest(), item["sha256"])
        self.assertEqual(environment["MERCURY_TEST_DESKTOP_EXE"], self.env["MERCURY_TEST_DESKTOP_EXE"])

    def test_posix_config_already_inside_python_tree_is_not_added_twice(self):
        from types import SimpleNamespace
        for key in ("MERCURY_PYTHON_HOST", "MERCURY_TEST_DESKTOP_EXE"):
            source = Path(self.env[key])
            path = source.with_suffix("") if source.suffix == ".exe" else source
            path.write_bytes(source.read_bytes())
            self.env[key] = str(path)
        config = self.python_root / "pyo3-config.txt"
        config.write_bytes(b"synthetic admitted in-runtime config")
        self.env["PYO3_CONFIG_FILE"] = str(config)
        with patch.object(transport, "sys", SimpleNamespace(platform="linux")):
            manifest = self.bundle()
        name = config.relative_to(self.workspace).as_posix()
        self.assertIn(name, manifest["files"])
        with tarfile.open(self.archive) as archive:
            self.assertEqual(archive.getnames().count(name), 1)

    def select_windows_transport(self):
        # Exercise the Windows path contract on either hosted OS, not the host's default branch.
        from types import SimpleNamespace
        for key in ("MERCURY_PYTHON_HOST", "MERCURY_TEST_DESKTOP_EXE"):
            source = Path(self.env[key])
            target = source if source.suffix == ".exe" else source.with_suffix(".exe")
            target.write_bytes(source.read_bytes())
            self.env[key] = str(target)
        self.enterContext(patch.object(transport, "sys", SimpleNamespace(platform="win32")))

    def test_source_case_aliases_are_refused_before_archive_creation(self):
        self.select_windows_transport()
        original = transport.source_files
        first, second = self.home / "first", self.home / "second"
        first.write_bytes(b"first")
        second.write_bytes(b"second")
        root = Path(self.env["WARLOCK_MCP_TEST_EXE"]).parent
        def aliases(directory):
            yield from original(directory)
            if directory == root:
                yield first, "case"
                yield second, "CASE"
        with patch.object(transport, "source_files", aliases), self.assertRaisesRegex(ValueError, "Colliding"):
            self.bundle()
        self.assertFalse(self.archive.exists())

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


    def add_payloads(self, additions, edit=None):
        def change(entries):
            document = json.loads(next(raw for member, raw in entries if member.name == "fixtures.json"))
            for name, raw in additions:
                document["files"][name] = {"sha256": hashlib.sha256(raw).hexdigest(), "size": len(raw), "mode": 0o644}
            if edit:
                edit(document)
            result = [(member, json.dumps(document).encode() if member.name == "fixtures.json" else raw)
                      for member, raw in entries]
            return result + [(tarfile.TarInfo(name), raw) for name, raw in additions]
        return self.rewrite(change)

    def test_windows_case_alias_and_file_parent_collisions_reject_before_writes(self):
        self.select_windows_transport()
        self.bundle()
        for names in (("target/case", "target/CASE"), ("target/file", "target/file/child")):
            with self.subTest(names=names):
                archive = self.add_payloads([(name, b"equal") for name in names])
                with patch.object(transport, "sys", type("Platform", (), {"platform": "win32"})), \
                     self.assertRaises(ValueError):
                    transport.restore(self.workspace, archive)
                self.assertFalse((self.workspace / names[0]).exists())

    def test_existing_regular_file_as_destination_parent_rejects_before_any_new_bytes(self):
        self.bundle()
        blocker = self.workspace / "target/existing-parent"
        blocker.write_bytes(b"keep existing regular file")
        archive = self.add_payloads([("target/new-before-conflict", b"new"), ("target/existing-parent/child", b"child")])
        error = None
        try:
            transport.restore(self.workspace, archive)
        except (OSError, ValueError) as caught:
            error = caught
        self.assertIsNotNone(error)
        self.assertFalse((self.workspace / "target/ci-fixtures").exists(), "Existing ancestor conflict was checked after fixture writes")
        self.assertFalse((self.workspace / "target/new-before-conflict").exists())
        self.assertEqual(blocker.read_bytes(), b"keep existing regular file")
        self.assertIsInstance(error, ValueError)

    def test_windows_reserved_or_ambiguous_components_are_rejected_without_opening(self):
        with patch.object(transport, "sys", type("Platform", (), {"platform": "win32"})):
            for name in ("target/a./child", "target/a /child", "target/NUL", "target/CON.txt", "target/a?b"):
                with self.subTest(name=name), self.assertRaises(ValueError):
                    transport.safe_name(name)

    def test_member_limit_stops_header_enumeration_before_all_headers(self):
        self.bundle()
        original, seen = tarfile.TarFile.next, set()
        def counted(archive):
            member = original(archive)
            if member is not None:
                seen.add(member.offset)
            return member
        with patch.object(transport, "MAX_FILES", 2), patch.object(tarfile.TarFile, "next", counted):
            with self.assertRaises(ValueError):
                transport.restore(self.workspace, self.archive)
        self.assertLessEqual(len(seen), 4)

    def test_aggregate_byte_limit_precedes_any_payload_hashing(self):
        self.bundle()
        archive = self.add_payloads([("target/large%d" % i, b"x" * 2048) for i in range(3)])
        with patch.object(transport, "MAX_TOTAL", 4096), patch.object(hashlib, "file_digest", wraps=hashlib.file_digest) as hashed:
            with self.assertRaisesRegex(ValueError, "byte limit"):
                transport.restore(self.workspace, archive)
        hashed.assert_not_called()

    def test_existing_posix_host_without_required_execute_mode_is_refused(self):
        self.bundle()
        host = Path(self.env["MERCURY_PYTHON_HOST"])
        name = host.relative_to(self.workspace).as_posix()
        archive = self.add_payloads([], lambda document: document["files"][name].update(mode=0o755,))
        original_stat = Path.stat
        def mode_missing(path, *args, **kwargs):
            value = original_stat(path, *args, **kwargs)
            if path == host:
                from types import SimpleNamespace
                return SimpleNamespace(st_mode=0o100644, st_size=value.st_size)
            return value
        from types import SimpleNamespace
        with patch.object(transport, "sys", SimpleNamespace(platform="linux")), patch.object(Path, "stat", mode_missing):
            with self.assertRaisesRegex(ValueError, "execute"):
                transport.require_executable_mode(host, {"mode": 0o755})
        # Independently require restore to invoke that permission seam before exports.
        with patch.object(transport, "require_executable_mode", create=True) as checker:
            checker.side_effect = ValueError("Existing fixture lacks required execute permission")
            with self.assertRaisesRegex(ValueError, "execute"):
                transport.restore(self.workspace, archive)
        self.assertEqual(host.read_bytes(), ("synthetic-file:MERCURY_PYTHON_HOST").encode())


if __name__ == "__main__":
    unittest.main()
