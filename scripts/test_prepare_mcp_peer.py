#!/usr/bin/env python3
"""Stdlib mechanism tests: native compiler, WinAPI and subprocesses are NOT run."""
from __future__ import annotations

from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("mercury_prepare_mcp_peer", Path(__file__).with_name("prepare-mcp-peer.py"))
peer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(peer)


class Fixture(unittest.TestCase):
    def setUp(self):
        # Callers set TMPDIR/TEMP/TMP to the private setup tree in hosted suites.
        # These unit fixtures are retained, not presented as native build evidence.
        self.home = Path(tempfile.mkdtemp(prefix="mercury-peer-unit-"))
        self.repo = self.home / "repo"
        self.source = self.repo / peer.SOURCE
        self.source.parent.mkdir(parents=True)
        self.source.write_text("// synthetic parser fixture\nfn main() {}\n", encoding="utf-8")
        self.envfile = self.home / "github-env"
        self.envfile.write_text("EXISTING=value\n", encoding="utf-8")
        self.root = self.home / "new-private-build"

    def plan(self, **kwargs):
        return peer.make_plan(self.repo, self.root, self.envfile, **kwargs)

    def test_portable_standalone_edition_and_exact_absolute_environment(self):
        plan = self.plan()
        self.assertEqual(plan["command"][:3], ["rustc", "+stable", "--edition=2024"])
        self.assertIn("--crate-type=bin", plan["command"])
        self.assertIn("target-cpu=x86-64", plan["command"])
        self.assertNotIn("cargo", plan["command"])
        self.assertEqual(set(plan["environment"]), {"MERCURY_MCP_NATIVE_PEER", "TMP", "TEMP", "TMPDIR"})
        self.assertEqual(plan["environment"]["MERCURY_MCP_NATIVE_PEER"], plan["executable"])
        self.assertTrue(all(Path(value).is_absolute() for value in plan["environment"].values()))
        self.assertFalse(self.root.exists())
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_windows_owns_link_output_instead_of_accepting_linker_defaults(self):
        plan = self.plan(system="win32", machine="AMD64")
        binary = Path(plan["executable"])
        calls = []
        payload = b"synthetic output\x00\x1a\n\xff"

        def create(path):
            path.mkdir()
            return "mock"

        def opener(name, flags):
            self.assertEqual(Path(name), binary)
            self.assertTrue(flags & os.O_EXCL)
            calls.append("create")
            return os.open(name, flags, 0o600)

        def compile_fake(command, **options):
            self.assertNotIn(str(binary), command, "linker must not create the exported path")
            self.assertEqual(command[command.index("-o") + 1], "-")
            self.assertIn("linker=C:/MOCK/link.exe", command)
            self.assertTrue(options["check"])
            self.assertEqual(options["timeout"], 120)
            self.assertFalse(options.get("text"))
            self.assertEqual(options["cwd"], Path(plan["output_root"]))
            self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")
            self.assertTrue(binary.is_file())
            calls.append(options["stdout"])
            calls[-1].write(payload)

        def verify(path, **options):
            if path == binary:
                self.assertTrue(calls[-1].closed)
                self.assertTrue(options["protected"])
                self.assertEqual(path.read_bytes(), payload)
                calls.append("verified")
            return "mock"

        with patch.object(peer.sys, "platform", "win32"), \
             patch.object(peer, "create_private_directory", create), patch.object(peer, "verify_private", verify), \
             patch.object(peer, "_private_windows_opener", opener, create=True), \
             patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), \
             patch.object(peer.subprocess, "run", compile_fake):
            receipt = peer.prepare(plan)
        self.assertEqual(calls[::2], ["create", "verified"])
        self.assertEqual(receipt["executable_sha256"], peer.sha256(binary))
        self.assertEqual(receipt["executable_bytes"], len(payload))
        self.assertIn("MERCURY_MCP_NATIVE_PEER=" + str(binary) + "\n", self.envfile.read_text())

    def test_windows_existing_output_is_never_compiled_over_or_exported(self):
        plan = self.plan(system="win32", machine="AMD64")
        binary = Path(plan["executable"])

        def create(path):
            path.mkdir()
            if path.name == "test-tmp":
                binary.write_bytes(b"race winner")
            return "mock"

        with patch.object(peer.sys, "platform", "win32"), \
             patch.object(peer, "create_private_directory", create), patch.object(peer, "verify_private", return_value="mock"), \
             patch.object(peer, "_private_windows_opener", os.open, create=True), \
             patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), \
             patch.object(peer.subprocess, "run", side_effect=AssertionError("compiler could overwrite existing path")) as run:
            with self.assertRaises(FileExistsError):
                peer.prepare(plan)
            run.assert_not_called()
        self.assertEqual(binary.read_bytes(), b"race winner")
        self.assertFalse((binary.parent / "setup.json").exists())
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_windows_plan_is_exe_and_msvc_not_installer_cpu(self):
        plan = self.plan(system="win32", machine="AMD64")
        self.assertTrue(plan["executable"].endswith(".exe"))
        self.assertEqual(plan["compiler_environment"], "vcvars64")
        self.assertNotIn("znver4", " ".join(plan["command"]))
        self.assertNotIn("native", " ".join(plan["command"]).split("target-cpu=")[-1].split()[0])

    def test_posix_arm_plan_remains_portable(self):
        plan = self.plan(system="darwin", machine="arm64")
        self.assertIn("target-cpu=generic", plan["command"])
        self.assertFalse(plan["executable"].endswith(".exe"))

    def test_relative_paths_rejected_without_normalizing_them(self):
        for args in [("repo", self.root, self.envfile), (self.repo, "out", self.envfile), (self.repo, self.root, "env")]:
            with self.subTest(args=args), self.assertRaisesRegex(ValueError, "absolute native path"):
                peer.make_plan(*args)

    def test_existing_directory_or_file_refused_without_acl_edits(self):
        self.root.mkdir()
        with patch.object(peer, "create_private_directory") as create:
            with self.assertRaisesRegex(ValueError, "must be NEW"):
                self.plan()
            create.assert_not_called()
        other = self.home / "existing-file"
        other.write_text("do not alter", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "must be NEW"):
            peer.make_plan(self.repo, other, self.envfile)
        self.assertEqual(other.read_text(), "do not alter")

    def test_missing_source_is_failure_not_skip(self):
        missing = self.home / "empty-repo"
        missing.mkdir()
        with self.assertRaises(FileNotFoundError):
            peer.make_plan(missing, self.root, self.envfile)
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_control_character_and_checkout_output_rejected(self):
        with self.assertRaisesRegex(ValueError, "control character"):
            peer.absolute_path(str(self.root) + "\nINJECTED=value")
        with self.assertRaisesRegex(ValueError, "outside the checkout"):
            peer.make_plan(self.repo, self.repo / "private", self.envfile)

    def test_unsupported_platform_or_cpu_is_failure(self):
        for kwargs in [dict(system="unknown"), dict(machine="unknown"), dict(system="win32", machine="arm64")]:
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                self.plan(**kwargs)

    def test_read_only_cli_plan_never_builds_or_exports(self):
        with patch.object(peer, "prepare", side_effect=AssertionError("must not build")), redirect_stdout(io.StringIO()) as output:
            self.assertEqual(peer.main(["--repo", str(self.repo), "--output-root", str(self.root),
                                        "--github-env", str(self.envfile), "--plan"]), 0)
        self.assertIn("NOT RUN (plan only)", output.getvalue())
        self.assertFalse(self.root.exists())
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_unknown_arguments_and_missing_env_parameter_fail(self):
        with redirect_stdout(io.StringIO()), patch("sys.stderr", io.StringIO()):
            with self.assertRaises(SystemExit) as caught:
                peer.parser().parse_args(["--repo", str(self.repo), "--output-root", str(self.root)])
            self.assertEqual(caught.exception.code, 2)
            with self.assertRaises(SystemExit):
                peer.parser().parse_args(["--repo", str(self.repo), "--output-root", str(self.root),
                                          "--github-env", str(self.envfile), "--allow-untrusted"])

    @staticmethod
    def emit(plan, options, data):
        if "stdout" in options:
            options["stdout"].write(data)
        else:
            Path(plan["executable"]).write_bytes(data)

    def mock_setup(self, run):
        self.enterContext(patch.object(peer, "_private_windows_opener", os.open, create=True))
        events = []
        def create(path):
            events.append("private-create")
            path.mkdir(mode=0o700)
            return "MOCK-CURRENT-USER-DACL"
        def verify(path, **kwargs):
            self.assertTrue(Path(path).exists())
            events.append("private-verify:" + Path(path).name)
            return "MOCK-CURRENT-USER-DACL"
        def compiler(*args, **kwargs):
            events.append("compiler")
            self.assertEqual(events[0], "private-create")
            self.assertIn("private-verify:test-tmp", events)
            self.assertEqual(kwargs["timeout"], 120)
            return run(*args, **kwargs)
        return events, create, verify, compiler

    def test_test_tmp_must_use_the_same_private_constructor_as_the_root(self):
        plan = self.plan()
        root = Path(plan["output_root"])
        events, create, verify, compiler = self.mock_setup(lambda *a, **k: self.emit(plan, k, b"dummy"))
        with patch.object(peer, "create_private_directory", side_effect=create) as make, \
             patch.object(peer, "verify_private", side_effect=verify), \
             patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), \
             patch.object(peer.subprocess, "run", compiler):
            peer.prepare(plan)
        self.assertEqual([call.args for call in make.call_args_list], [(root,), (root / "test-tmp",)])
        self.assertEqual(events[:4], ["private-create", "private-create", "private-verify:test-tmp", "compiler"])

    def test_acl_rejection_identifies_the_stage_without_exporting(self):
        self.enterContext(patch.object(peer, "_private_windows_opener", os.open, create=True))
        error = ValueError("Fixture owner/DACL is not current-user-only")
        for stage in ("root", "test-tmp", "executable"):
            with self.subTest(stage=stage):
                plan = peer.make_plan(self.repo, self.home / ("private-" + stage), self.envfile)

                def create(path):
                    if stage == ("test-tmp" if path.name == "test-tmp" else "root"):
                        raise error
                    path.mkdir()
                    return "mock"
                def verify(path, **options):
                    if path == Path(plan["executable"]):
                        raise error
                    return "mock"
                def compile_fake(*args, **options):
                    self.emit(plan, options, b"dummy")
                with patch.object(peer, "create_private_directory", create), \
                     patch.object(peer, "verify_private", verify), \
                     patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), \
                     patch.object(peer.subprocess, "run", compile_fake):
                    with self.assertRaisesRegex(ValueError, stage + ": Fixture owner/DACL"):
                        peer.prepare(plan)
                self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_rejected_test_tmp_never_compiles_or_exports(self):
        plan = self.plan()
        root = Path(plan["output_root"])
        def deny_child(path):
            if path == root / "test-tmp":
                raise ValueError("private test-tmp refused")
            self.assertEqual(path, root)
            path.mkdir()
            return "mock-root"
        with patch.object(peer, "create_private_directory", side_effect=deny_child), \
             patch.object(peer, "verify_private", return_value="mock"), \
             patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), \
             patch.object(peer.subprocess, "run", side_effect=AssertionError("compiler reached before protected test-tmp")) as compiler:
            with self.assertRaisesRegex(ValueError, "private test-tmp refused"):
                peer.prepare(plan)
        compiler.assert_not_called()
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_mocked_boundary_compiles_only_after_private_creation_and_exports_last(self):
        plan = self.plan()
        def compile_fake(command, **kwargs):
            # Explicit synthetic output for setup plumbing, NOT a native fixture.
            self.emit(plan, kwargs, b"synthetic-not-an-executable")
        events, create, verify, compiler = self.mock_setup(compile_fake)
        with patch.object(peer, "create_private_directory", create), patch.object(peer, "verify_private", verify), \
             patch.object(peer, "msvc_environment", return_value=({"Path": "MOCK"}, "C:/MOCK/VC/Tools/MSVC/link.exe")), \
             patch.object(peer.subprocess, "run", compiler):
            receipt = peer.prepare(plan)
        self.assertEqual(events[-1], "private-verify:" + Path(plan["executable"]).name)
        text = self.envfile.read_text()
        self.assertIn("MERCURY_MCP_NATIVE_PEER=" + plan["executable"] + "\n", text)
        self.assertEqual(receipt["peer_execution"], "not performed")
        self.assertEqual(Path(plan["output_root"], "native_peer.rs").read_bytes(), self.source.read_bytes())

    def test_mocked_compiler_failure_never_exports(self):
        def fail(command, **kwargs):
            raise subprocess.CalledProcessError(9, command)
        events, create, verify, compiler = self.mock_setup(fail)
        with patch.object(peer, "create_private_directory", create), patch.object(peer, "verify_private", verify), \
             patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), patch.object(peer.subprocess, "run", compiler):
            with self.assertRaises(subprocess.CalledProcessError):
                peer.prepare(self.plan())
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")
        self.assertTrue(self.root.exists(), "failed owned build evidence is retained")

    def test_mocked_compiler_success_without_output_is_failure(self):
        events, create, verify, compiler = self.mock_setup(lambda *args, **kwargs: None)
        with patch.object(peer, "create_private_directory", create), patch.object(peer, "verify_private", verify), \
             patch.object(peer, "msvc_environment", return_value=({}, "C:/MOCK/link.exe")), patch.object(peer.subprocess, "run", compiler):
            with self.assertRaisesRegex(ValueError, "no native fixture"):
                peer.prepare(self.plan())
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")

    def test_source_drift_is_rejected_before_private_creation(self):
        plan = self.plan()
        self.source.write_text("// changed\n", encoding="utf-8")
        with patch.object(peer, "create_private_directory") as create:
            with self.assertRaisesRegex(ValueError, "source changed"):
                peer.prepare(plan)
            create.assert_not_called()


class PrebuiltTests(unittest.TestCase):
    plan = Fixture.plan

    def setUp(self):
        Fixture.setUp(self)
        # Hosted Windows TEMP can use RUNNER~1 while the planner resolves to
        # runneradmin. Match that canonical parent before building mock targets.
        self.home = self.home.resolve(strict=True)
        self.repo = self.home / "repo"
        self.source = self.repo / peer.SOURCE
        self.envfile = self.home / "github-env"
        self.root = self.home / "new-private-build"
        self.prebuilt = self.home / "transported-peer.bin"
        self.payload = b"synthetic transported peer\x00\x1a\n\xff"
        self.prebuilt.write_bytes(self.payload)
        self.digest = hashlib.sha256(self.payload).hexdigest()
        # A materialization/plan must never discover MSVC, compile, or call real
        # WinAPI, even when exercising the Windows branch on a non-Windows host.
        for name in ("msvc_environment", "windows_api"):
            self.enterContext(patch.object(peer, name, side_effect=AssertionError(name + " forbidden")))
        self.compiler = self.enterContext(patch.object(peer.subprocess, "run", side_effect=AssertionError("compiler/subprocess forbidden")))

    def test_fixture_parent_aliases_match_canonical_plan_and_mock_targets(self):
        # A lexical parent alias models TEMP's differing spelling without links
        # or WinAPI. Both names refer to the same real directory.
        actual = self.home / "canonical-fixture"
        actual.mkdir()
        bridge = self.home / "alias-parent"
        bridge.mkdir()
        alias = bridge / ".." / actual.name
        fixture = PrebuiltTests()
        try:
            with patch.object(tempfile, "mkdtemp", return_value=str(alias)):
                fixture.setUp()
            plan = fixture.plan(system="win32", machine="AMD64")
            self.assertEqual(fixture.home, actual)
            self.assertEqual(fixture.root, Path(plan["output_root"]))
            self.assertEqual(fixture.repo, Path(plan["repo"]))
            self.assertEqual(fixture.envfile, Path(plan["github_env"]))
        finally:
            fixture.doCleanups()

    def argv(self, *extra):
        return ["--repo", str(self.repo), "--output-root", str(self.root),
                "--github-env", str(self.envfile), *extra]

    def test_read_only_prebuilt_plan_accepts_paired_digest_without_materialization(self):
        with patch.object(peer, "prepare", side_effect=AssertionError("must not compile")), \
             patch.object(peer, "materialize", side_effect=AssertionError("must not copy"), create=True), \
             patch.object(peer, "create_private_directory", side_effect=AssertionError("must not create")), \
             redirect_stdout(io.StringIO()) as output, patch("sys.stderr", io.StringIO()):
            try:
                result = peer.main(self.argv("--plan", "--prebuilt", str(self.prebuilt), "--prebuilt-sha256", self.digest))
            except SystemExit as error:
                self.fail(f"read-only plan must accept paired prebuilt arguments; exit={error.code}")
        self.assertEqual(result, 0)
        receipt = json.loads(output.getvalue())
        self.assertEqual(receipt["prebuilt"], str(self.prebuilt))
        self.assertEqual(receipt["prebuilt_sha256"], self.digest)
        self.assertEqual(receipt["materialization"], "NOT RUN (plan only)")
        self.assertIn("NOT RUN", receipt["native_compilation"])
        self.assertFalse(self.root.exists())
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")
        self.compiler.assert_not_called()


    def install_transport_boundary(self, plan, *, after_create=None, after_verify=None):
        events = []

        def create(path):
            self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")
            path.mkdir(mode=0o700)
            events.append(("create", path))
            if after_create:
                after_create(path)
            return "MOCK-CURRENT-USER-DACL"

        def verify(path, **options):
            self.assertTrue(path.exists())
            self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")
            events.append(("verify", path, options))
            if after_verify:
                after_verify(path, options)
            return "MOCK-CURRENT-USER-DACL"

        def opener(name, flags):
            self.assertTrue(flags & os.O_EXCL)
            self.assertTrue(flags & os.O_CREAT)
            events.append(("protected-open", Path(name)))
            return os.open(name, flags, 0o600)

        self.enterContext(patch.object(peer.sys, "platform", plan["system"]))
        self.enterContext(patch.object(peer, "create_private_directory", side_effect=create))
        self.enterContext(patch.object(peer, "verify_private", side_effect=verify))
        self.enterContext(patch.object(peer, "_private_windows_opener", side_effect=opener))
        # Unix mechanism exercised synthetically on Windows: no claim about real
        # mode enforcement here; the opener test below pins both 0700 operations.
        if os.name == "nt":
            self.enterContext(patch.object(peer.os, "fchmod", create=True))
        return events

    def assert_not_exported(self):
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n")
        self.compiler.assert_not_called()

    def test_materialize_windows_protected_new_copy_truthful_receipt_and_export_last(self):
        plan = self.plan(system="win32", machine="AMD64")
        executable = Path(plan["executable"])
        setup = self.root / "setup.json"
        events = self.install_transport_boundary(plan)
        original_publish = peer.publish_environment

        def publish(path, values):
            verified = {event[1] for event in events if event[0] == "verify"}
            self.assertTrue({self.root, self.root / "test-tmp", executable, setup} <= verified)
            stored = json.loads(setup.read_text())
            self.assertEqual(stored["materialization"], "completed")
            self.assertEqual(stored["executable_sha256"], self.digest)
            events.append(("publish", path))
            return original_publish(path, values)

        with patch.object(peer, "prepare", side_effect=AssertionError("must not compile")), \
             patch.object(peer, "publish_environment", side_effect=publish):
            receipt = peer.materialize(plan, self.prebuilt, self.digest)
        self.assertEqual(receipt, json.loads(setup.read_text()))
        self.assertEqual(events[-1], ("publish", self.envfile))
        self.assertEqual([event[1] for event in events if event[0] == "create"], [self.root, self.root / "test-tmp"])
        self.assertEqual([event[1] for event in events if event[0] == "protected-open"], [executable, setup])
        self.assertTrue(all(event[2]["protected"] for event in events if event[0] == "verify"))
        self.assertEqual(executable.read_bytes(), self.payload)
        self.assertEqual(self.prebuilt.read_bytes(), self.payload)
        self.assertEqual(receipt["source_sha256"], hashlib.sha256(self.source.read_bytes()).hexdigest())
        self.assertEqual(receipt["prebuilt"], str(self.prebuilt))
        self.assertEqual(receipt["prebuilt_sha256"], self.digest)
        self.assertEqual(receipt["executable_sha256"], self.digest)
        self.assertEqual(receipt["executable_bytes"], len(self.payload))
        self.assertEqual(receipt["command"], [])
        self.assertEqual(receipt["compiler_environment"], "not used (prebuilt transport)")
        self.assertEqual(receipt["native_compilation"], "not performed (prebuilt transport)")
        self.assertEqual(receipt["materialization"], "completed")
        self.assertEqual(receipt["peer_execution"], "not performed")
        self.assertFalse((self.root / "native_peer.rs").exists(), "no needless compile/source-copy path")
        self.assertEqual(self.envfile.read_text(), "EXISTING=value\n" + "".join(f"{key}={value}\n" for key, value in plan["environment"].items()))
        self.compiler.assert_not_called()

    def test_materialize_unix_uses_exclusive_0700_output_without_windows_opener(self):
        plan = self.plan(system="linux", machine="x86_64")
        self.install_transport_boundary(plan)
        with patch.object(peer, "_private_windows_opener", side_effect=AssertionError("not Windows")), \
             patch.object(peer, "_private_posix_opener", wraps=peer._private_posix_opener) as create:
            receipt = peer.materialize(plan, self.prebuilt, self.digest)
        self.assertEqual([Path(call.args[0]) for call in create.call_args_list], [Path(plan["executable"]), self.root / "setup.json"])
        self.assertTrue(all(call.args[1] & os.O_EXCL for call in create.call_args_list))
        self.assertEqual(Path(plan["executable"]).read_bytes(), self.payload)
        self.assertEqual(receipt["native_compilation"], "not performed (prebuilt transport)")
        self.compiler.assert_not_called()

    def test_cli_dispatches_prebuilt_to_materialize_never_prepare(self):
        plan = self.plan()
        self.install_transport_boundary(plan)
        with patch.object(peer, "prepare", side_effect=AssertionError("must not compile")), redirect_stdout(io.StringIO()) as output:
            self.assertEqual(peer.main(self.argv("--prebuilt", str(self.prebuilt), "--prebuilt-sha256", self.digest)), 0)
        self.assertEqual(json.loads(output.getvalue())["materialization"], "completed")
        self.assertEqual(Path(plan["executable"]).read_bytes(), self.payload)
        self.compiler.assert_not_called()

    def test_cli_requires_paired_exact_digest_including_plan_mode_without_writes(self):
        cases = [(["--prebuilt", str(self.prebuilt)], "paired"),
                 (["--prebuilt-sha256", self.digest], "paired")]
        for value in ("", self.digest[:-1], self.digest + "0", "g" * 64, self.digest + "\n", " " + self.digest, self.digest.upper()):
            cases.append((["--prebuilt", str(self.prebuilt), "--prebuilt-sha256", value], "SHA256"))
        for flags, message in cases:
            with self.subTest(flags=flags), redirect_stdout(io.StringIO()), patch("sys.stderr", io.StringIO()) as errors, \
                 patch.object(peer, "create_private_directory") as create:
                with self.assertRaises(SystemExit) as caught:
                    peer.main(self.argv("--plan", *flags))
                self.assertEqual(caught.exception.code, 1)
                self.assertIn(message, errors.getvalue())
                create.assert_not_called()
        self.assertFalse(self.root.exists())
        self.assert_not_exported()

    def test_plan_validates_prebuilt_file_and_digest_without_any_writes(self):
        for value, digest, message in ((self.prebuilt, "0" * 64, "SHA256 mismatch"),
                                       ("relative-peer", self.digest, "absolute native path"),
                                       (self.home, self.digest, "regular")):
            with self.subTest(value=value), redirect_stdout(io.StringIO()), patch("sys.stderr", io.StringIO()) as errors, \
                 patch.object(peer, "create_private_directory") as create:
                with self.assertRaises(SystemExit) as caught:
                    peer.main(self.argv("--plan", "--prebuilt", str(value), "--prebuilt-sha256", digest))
                self.assertEqual(caught.exception.code, 1)
                self.assertIn(message, errors.getvalue())
                create.assert_not_called()
        self.assertFalse(self.root.exists())
        self.assert_not_exported()

    def test_wrong_hash_empty_missing_directory_or_relative_source_never_creates_private_objects(self):
        empty = self.home / "empty-peer"
        empty.touch()
        for value, digest, failure, message in (
                (self.prebuilt, "0" * 64, ValueError, "SHA256 mismatch"),
                (empty, hashlib.sha256(b"").hexdigest(), ValueError, "nonempty"),
                (self.home, self.digest, ValueError, "regular"),
                (self.home / "missing", self.digest, FileNotFoundError, ""),
                ("relative-peer", self.digest, ValueError, "absolute native path"),
                (self.prebuilt, "f" * 63, ValueError, "SHA256")):
            with self.subTest(value=value), patch.object(peer, "create_private_directory") as create:
                with self.assertRaisesRegex(failure, message):
                    peer.materialize(self.plan(), value, digest)
                create.assert_not_called()
        self.assertFalse(self.root.exists())
        self.assert_not_exported()

    @staticmethod
    def changed_metadata(metadata, **changes):
        from types import SimpleNamespace
        fields = {key: getattr(metadata, key) for key in dir(metadata) if key.startswith("st_")}
        return SimpleNamespace(**{**fields, **changes})

    def test_symlink_and_reparse_sources_or_parents_are_rejected_before_private_creation(self):
        import stat
        lstat = Path.lstat
        for target in (self.prebuilt, self.prebuilt.parent):
            for kind in ("symlink", "reparse"):
                def metadata(path, **options):
                    result = lstat(path, **options)
                    if path == target:
                        return self.changed_metadata(result, **({"st_mode": stat.S_IFLNK | 0o700} if kind == "symlink" else {"st_file_attributes": 0x400}))
                    return result
                with self.subTest(target=target.name, kind=kind), patch.object(peer.Path, "lstat", metadata), \
                     patch.object(peer, "create_private_directory") as create:
                    with self.assertRaisesRegex(ValueError, "Symlink/reparse"):
                        peer.materialize(self.plan(), self.prebuilt, self.digest)
                    create.assert_not_called()
        self.assert_not_exported()

    def test_standalone_source_drift_is_refused_before_private_creation(self):
        plan = self.plan()
        self.source.write_bytes(b"// drift before transport\n")
        with patch.object(peer, "create_private_directory") as create:
            with self.assertRaisesRegex(ValueError, "source changed"):
                peer.materialize(plan, self.prebuilt, self.digest)
            create.assert_not_called()
        self.assert_not_exported()


    def test_existing_root_after_plan_is_not_reacled_or_exported(self):
        plan = self.plan()
        self.root.mkdir()
        sentinel = self.root / "winner"
        sentinel.write_bytes(b"untouched")
        with patch.object(peer, "verify_private", side_effect=AssertionError("must not read/re-ACL winner")), \
             patch.object(peer.os, "chmod", side_effect=AssertionError("must not chmod winner")):
            with self.assertRaisesRegex(ValueError, "existing fixture directory"):
                peer.materialize(plan, self.prebuilt, self.digest)
        self.assertEqual(sentinel.read_bytes(), b"untouched")
        self.assertEqual(sorted(path.name for path in self.root.iterdir()), ["winner"])
        self.assert_not_exported()

    def test_new_root_race_winner_is_never_repaired_or_exported(self):
        plan = self.plan()
        def race(path):
            path.mkdir()
            (path / "winner").write_bytes(b"race winner")
            raise FileExistsError("synthetic root creation race")
        with patch.object(peer, "create_private_directory", side_effect=race), \
             patch.object(peer, "verify_private", side_effect=AssertionError("must not repair winner")):
            with self.assertRaisesRegex(FileExistsError, "root creation race"):
                peer.materialize(plan, self.prebuilt, self.digest)
        self.assertEqual((self.root / "winner").read_bytes(), b"race winner")
        self.assert_not_exported()

    def test_executable_and_setup_race_winners_are_not_overwritten_or_exported(self):
        for leaf in ("executable", "setup.json"):
            with self.subTest(leaf=leaf):
                root = self.home / ("race-" + leaf)
                plan = peer.make_plan(self.repo, root, self.envfile, system="win32", machine="AMD64")
                winner = Path(plan["executable"]) if leaf == "executable" else root / leaf
                def create(path):
                    if path.name == "test-tmp":
                        winner.write_bytes(b"unchanged race winner")
                self.install_transport_boundary(plan, after_create=create)
                with self.assertRaises(FileExistsError):
                    peer.materialize(plan, self.prebuilt, self.digest)
                self.assertEqual(winner.read_bytes(), b"unchanged race winner")
                self.assert_not_exported()

    def test_preexisting_test_tmp_race_winner_is_not_reused_or_exported(self):
        plan = self.plan()
        def create(path):
            path.mkdir()
            if path == self.root:
                (path / "test-tmp").mkdir()
                (path / "test-tmp" / "winner").write_bytes(b"untouched temp")
            return "mock"
        with patch.object(peer, "create_private_directory", side_effect=create), \
             patch.object(peer, "verify_private", return_value="mock"):
            with self.assertRaises(FileExistsError):
                peer.materialize(plan, self.prebuilt, self.digest)
        self.assertEqual((self.root / "test-tmp/winner").read_bytes(), b"untouched temp")
        self.assert_not_exported()

    def test_private_constructor_and_each_readback_rejection_never_export(self):
        for stage in ("root-create", "test-tmp-create", "root", "test-tmp", "executable", "setup"):
            with self.subTest(stage=stage):
                root = self.home / ("deny-" + stage)
                plan = peer.make_plan(self.repo, root, self.envfile, system="win32", machine="AMD64")
                target = {"root": root, "test-tmp": root / "test-tmp", "executable": Path(plan["executable"]), "setup": root / "setup.json"}.get(stage)
                def deny(path, options):
                    if path == target:
                        raise ValueError("synthetic current-user permission refusal")
                self.install_transport_boundary(plan, after_verify=deny)
                def denied_create(path):
                    label = "root-create" if path == root else "test-tmp-create"
                    if label == stage:
                        raise ValueError("synthetic current-user permission refusal")
                    path.mkdir()
                    return "mock"
                with patch.object(peer, "create_private_directory", side_effect=denied_create):
                    with self.assertRaisesRegex(ValueError, "(?:root|test-tmp|executable|setup): synthetic current-user permission refusal"):
                        peer.materialize(plan, self.prebuilt, self.digest)
                self.assert_not_exported()

    def test_source_bytes_or_metadata_drift_during_copy_is_rejected_without_export(self):
        copy = peer.shutil.copyfileobj
        for kind in ("standalone", "prebuilt-bytes", "prebuilt-metadata"):
            with self.subTest(kind=kind):
                self.source.write_bytes(b"// stable provenance\nfn main() {}\n")
                self.prebuilt.write_bytes(self.payload)
                plan = peer.make_plan(self.repo, self.home / ("drift-" + kind), self.envfile)
                self.install_transport_boundary(plan)
                def drift(source, destination, *args, **options):
                    copy(source, destination, *args, **options)
                    if kind == "standalone":
                        self.source.write_bytes(b"// modified during transport\n")
                    elif kind == "prebuilt-bytes":
                        with self.prebuilt.open("ab") as output:
                            output.write(b"drift")
                    else:
                        before = self.prebuilt.stat()
                        os.utime(self.prebuilt, ns=(before.st_atime_ns, before.st_mtime_ns + 1000000000))
                with patch.object(peer.shutil, "copyfileobj", side_effect=drift):
                    with self.assertRaisesRegex(ValueError, "(?:source changed|Prebuilt source changed)"):
                        peer.materialize(plan, self.prebuilt, self.digest)
                self.assert_not_exported()

    def test_path_or_handle_ctime_only_drift_is_rejected_but_cross_api_ctime_difference_is_allowed(self):
        copy, lstat, fstat = peer.shutil.copyfileobj, Path.lstat, os.fstat
        for kind in ("path", "handle", "different-apis"):
            with self.subTest(kind=kind):
                envfile = self.home / (kind + "-env")
                # Each subtest has its own command file because the passing
                # cross-API sibling deliberately publishes only after validation.
                envfile.write_text("EXISTING=value\n")
                self.envfile = envfile
                root = self.home / ("stamp-" + kind)
                plan = peer.make_plan(self.repo, root, self.envfile)
                self.install_transport_boundary(plan)
                copied = []
                def stamp_path(path, **options):
                    result = lstat(path, **options)
                    if path == self.prebuilt and kind == "path" and copied:
                        return self.changed_metadata(result, st_ctime_ns=result.st_ctime_ns + 1)
                    return result
                def stamp_handle(descriptor):
                    result = fstat(descriptor)
                    if kind == "different-apis" or (kind == "handle" and copied):
                        return self.changed_metadata(result, st_ctime_ns=result.st_ctime_ns + 23)
                    return result
                def copied_now(*args, **options):
                    copy(*args, **options)
                    copied.append(True)
                with patch.object(peer.Path, "lstat", stamp_path), patch.object(peer.os, "fstat", side_effect=stamp_handle), \
                     patch.object(peer.shutil, "copyfileobj", side_effect=copied_now):
                    if kind == "different-apis":
                        self.assertEqual(peer.materialize(plan, self.prebuilt, self.digest)["materialization"], "completed")
                    else:
                        with self.assertRaisesRegex(ValueError, "Prebuilt source changed"):
                            peer.materialize(plan, self.prebuilt, self.digest)
                        self.assert_not_exported()
                self.compiler.assert_not_called()

    def test_corrupt_copied_bytes_or_readback_mutation_never_export(self):
        copy = peer.shutil.copyfileobj
        for kind in ("copy", "readback"):
            with self.subTest(kind=kind):
                plan = peer.make_plan(self.repo, self.home / ("corrupt-" + kind), self.envfile)
                binary = Path(plan["executable"])
                def mutate(path, options):
                    if kind == "readback" and path == binary:
                        path.write_bytes(b"corrupt after ACL readback")
                self.install_transport_boundary(plan, after_verify=mutate)
                def corrupt(source, destination, *args, **options):
                    if kind == "copy":
                        destination.write(b"corrupt copy")
                    else:
                        copy(source, destination, *args, **options)
                with patch.object(peer.shutil, "copyfileobj", side_effect=corrupt):
                    with self.assertRaisesRegex(ValueError, "Transported peer differs"):
                        peer.materialize(plan, self.prebuilt, self.digest)
                self.assert_not_exported()

    def test_unix_output_opener_enforces_exclusive_0700_and_closes_failed_handles(self):
        flags = os.O_CREAT | os.O_EXCL | os.O_WRONLY
        with patch.object(peer.os, "open", return_value=41) as create, \
             patch.object(peer.os, "fchmod", create=True) as chmod, patch.object(peer.os, "close") as close:
            with self.assertRaisesRegex(ValueError, "Exclusive"):
                peer._private_posix_opener("unused", flags & ~os.O_EXCL)
            create.assert_not_called()
            self.assertEqual(peer._private_posix_opener("unused", flags), 41)
            create.assert_called_once_with("unused", flags | getattr(os, "O_NOFOLLOW", 0), 0o700)
            chmod.assert_called_once_with(41, 0o700)
            close.assert_not_called()
        with patch.object(peer.os, "open", return_value=42), \
             patch.object(peer.os, "fchmod", side_effect=PermissionError("synthetic chmod refusal"), create=True), \
             patch.object(peer.os, "close") as close:
            with self.assertRaises(PermissionError):
                peer._private_posix_opener("unused", flags)
            close.assert_called_once_with(42)


    def test_initial_hashing_drift_and_opened_identity_mismatch_never_create_private_outputs(self):
        digest, fstat = peer.hashlib.file_digest, os.fstat
        for kind in ("hashing-drift", "opened-identity"):
            with self.subTest(kind=kind):
                self.prebuilt.write_bytes(self.payload)
                def drift(stream, algorithm):
                    result = digest(stream, algorithm)
                    if kind == "hashing-drift":
                        before = self.prebuilt.stat()
                        os.utime(self.prebuilt, ns=(before.st_atime_ns, before.st_mtime_ns + 1000000000))
                    return result
                def different_handle(descriptor):
                    result = fstat(descriptor)
                    return self.changed_metadata(result, st_ino=result.st_ino + 1) if kind == "opened-identity" else result
                with patch.object(peer.hashlib, "file_digest", side_effect=drift), \
                     patch.object(peer.os, "fstat", side_effect=different_handle), \
                     patch.object(peer, "create_private_directory") as create:
                    with self.assertRaisesRegex(ValueError, "Prebuilt source changed"):
                        peer.materialize(self.plan(), self.prebuilt, self.digest)
                    create.assert_not_called()
                self.assertFalse(self.root.exists())
                self.assert_not_exported()

    def test_same_byte_source_identity_change_during_copy_never_exports(self):
        lstat, copy = Path.lstat, peer.shutil.copyfileobj
        copied = []
        def changed_path(path, **options):
            result = lstat(path, **options)
            return self.changed_metadata(result, st_ino=result.st_ino + 1) if path == self.prebuilt and copied else result
        def copy_then_replace_identity(*args, **options):
            copy(*args, **options)
            copied.append(True)
        plan = self.plan()
        self.install_transport_boundary(plan)
        with patch.object(peer.Path, "lstat", changed_path), patch.object(peer.shutil, "copyfileobj", side_effect=copy_then_replace_identity):
            with self.assertRaisesRegex(ValueError, "Prebuilt source changed"):
                peer.materialize(plan, self.prebuilt, self.digest)
        self.assertEqual(self.prebuilt.read_bytes(), self.payload, "identity drift is not a byte-difference check")
        self.assert_not_exported()

    def test_final_receipt_readback_source_drift_or_receipt_mutation_never_exports(self):
        for kind in ("standalone", "prebuilt", "receipt"):
            with self.subTest(kind=kind):
                self.source.write_bytes(b"// final provenance\nfn main() {}\n")
                self.prebuilt.write_bytes(self.payload)
                plan = peer.make_plan(self.repo, self.home / ("final-" + kind), self.envfile)
                reached = []
                def mutate(path, options):
                    if path.name == "setup.json":
                        reached.append(True)
                        if kind == "standalone":
                            self.source.write_bytes(b"// changed at receipt boundary\n")
                        elif kind == "prebuilt":
                            with self.prebuilt.open("ab") as output:
                                output.write(b"late source change")
                        else:
                            path.write_text("{}\n", encoding="utf-8")
                self.install_transport_boundary(plan, after_verify=mutate)
                message = {"standalone": "source changed", "prebuilt": "Prebuilt source changed", "receipt": "setup readback differs"}[kind]
                with self.assertRaisesRegex(ValueError, message):
                    peer.materialize(plan, self.prebuilt, self.digest)
                self.assertEqual(reached, [True])
                self.assert_not_exported()

    def test_protected_file_opener_permission_refusal_never_exports(self):
        for leaf in ("executable", "setup"):
            with self.subTest(leaf=leaf):
                root = self.home / ("opener-deny-" + leaf)
                plan = peer.make_plan(self.repo, root, self.envfile, system="win32", machine="AMD64")
                target = Path(plan["executable"]) if leaf == "executable" else root / "setup.json"
                self.install_transport_boundary(plan)
                def deny(name, flags):
                    if Path(name) == target:
                        raise PermissionError("synthetic protected output refusal")
                    return os.open(name, flags, 0o600)
                with patch.object(peer, "_private_windows_opener", side_effect=deny):
                    with self.assertRaisesRegex(PermissionError, "protected output refusal"):
                        peer.materialize(plan, self.prebuilt, self.digest)
                self.assertFalse(target.exists())
                self.assert_not_exported()


class WindowsParserTests(unittest.TestCase):
    SID = "S-1-5-21-101-202-303-1001"

    def test_current_user_only_protected_acl_and_inherited_file_acl(self):
        root = f"O:{self.SID}D:P(A;OICI;FA;;;{self.SID})"
        self.assertEqual(peer.validate_acl_sddl(root, self.SID, directory=True, protected=True), root)
        child = f"O:{self.SID}D:AI(A;ID;FA;;;{self.SID})"
        self.assertEqual(peer.validate_acl_sddl(child, self.SID, directory=False, protected=False), child)

    def test_owner_dacl_diagnostics_are_bounded_and_do_not_disclose_principals(self):
        directory = f"O:{self.SID}D:P(A;OICI;FA;;;{self.SID})"
        for sddl, expected in (
            (directory.replace("O:" + self.SID, "O:BA"), "owner=administrators"),
            (directory.replace("O:" + self.SID, "O:LA"), "owner=alias"),
            (directory.replace("O:" + self.SID, "O:S-1-5-99"), "owner=other"),
            (directory + "(A;;FA;;;WD)", "aces=2"),
            (directory.replace("FA", "FR"), "full=False"),
            (directory.replace(";;;" + self.SID, ";;;BA"), "trustee=administrators"),
            (directory.replace(";;;" + self.SID, ";;;LA"), "trustee=alias"),
            ("not a descriptor", "owner=unknown"),
        ):
            with self.subTest(expected=expected):
                with self.assertRaisesRegex(ValueError, "owner/DACL") as failure:
                    peer.validate_acl_sddl(sddl, self.SID, directory=True, protected=True)
                message = str(failure.exception)
                self.assertNotIn("S-1-", message)
                self.assertNotIn(sddl, message)
                self.assertLess(len(message), 200)
                self.assertIn(expected, message)

    def test_extra_principal_wrong_owner_null_unprotected_or_inherit_only_acl_rejected(self):
        accepted = f"O:{self.SID}D:P(A;OICI;FA;;;{self.SID})"
        bad = [accepted + "(A;OICI;FA;;;WD)", accepted.replace("D:P", "D:"),
               accepted.replace("OICI", "OICIIO"), accepted.replace("FA", "FR"),
               accepted.replace("O:" + self.SID, "O:BA"), f"O:{self.SID}D:NO_ACCESS_CONTROL"]
        for sddl in bad:
            with self.subTest(sddl=sddl), self.assertRaises(ValueError):
                peer.validate_acl_sddl(sddl, self.SID, directory=True, protected=True)

    def test_msvc_environment_parser_keeps_equals_and_requires_x64_libs(self):
        raw = "=C:=C:\\ignored\nPath=C:\\VS\\bin;C:\\Windows\nLIB=C:\\VS\\lib\nINCLUDE=C:\\VS\\include\nVSCMD_ARG_TGT_ARCH=x64\nA=x=y\n"
        parsed = peer.parse_msvc_environment(raw)
        self.assertEqual(parsed["A"], "x=y")
        self.assertNotIn("", parsed)
        for mutation in [raw.replace("x64", "x86"), raw.replace("LIB=", "OTHER=")]:
            with self.assertRaises(ValueError):
                peer.parse_msvc_environment(mutation)


class WindowsApiBoundaryTests(unittest.TestCase):
    setUp = Fixture.setUp

    def test_protected_file_opener_transfers_only_new_handles_and_cleans_up_on_error(self):
        import ctypes
        from types import SimpleNamespace
        opener = getattr(peer, "_private_windows_opener", None)
        self.assertTrue(callable(opener), "missing exclusive Win32 output constructor")
        sid = WindowsParserTests.SID
        target = str(self.home / "output.exe")
        flags = os.O_CREAT | os.O_EXCL | os.O_WRONLY
        for mode in ("success", "exists", "descriptor", "transfer"):
            with self.subTest(mode=mode):
                events = []

                def convert(sddl, revision, output, size):
                    self.assertEqual((sddl, revision), (f"O:{sid}D:P(A;;FA;;;{sid})", 1))
                    events.append("descriptor")
                    if mode == "descriptor":
                        return False
                    output._obj.value = 57
                    return True

                def create(name, access, share, attrs, creation, attributes, template):
                    self.assertEqual((name, access, share, creation, attributes, template),
                                     (target, 0x40000000, 0, 1, 0x80, None))
                    self.assertEqual(attrs._obj.descriptor, 57)
                    self.assertEqual(attrs._obj.length, ctypes.sizeof(attrs._obj))
                    self.assertFalse(attrs._obj.inherit)
                    events.append("create")
                    return ctypes.c_void_p(-1).value if mode == "exists" else 83

                def transfer(handle, crt_flags):
                    self.assertEqual(handle, 83)
                    self.assertTrue(crt_flags & os.O_BINARY)
                    self.assertTrue(crt_flags & os.O_NOINHERIT)
                    events.append("transfer")
                    if mode == "transfer":
                        raise OSError("mock conversion failure")
                    return 47

                def check(result):
                    if not result:
                        raise OSError("mock creation failure")

                kernel = SimpleNamespace(CreateFileW=create, LocalFree=lambda d: events.append(("free", d.value)),
                                         CloseHandle=lambda h: events.append(("close", h)) or True)
                security = SimpleNamespace(ConvertStringSecurityDescriptorToSecurityDescriptorW=convert)
                with patch.object(peer, "windows_api", return_value=(kernel, security)), \
                     patch.object(peer, "current_sid", return_value=sid), patch.object(peer, "wincheck", check), \
                     patch.dict(sys.modules, msvcrt=SimpleNamespace(open_osfhandle=transfer)), \
                     patch.object(os, "O_BINARY", 0x8000, create=True), patch.object(os, "O_NOINHERIT", 0x80, create=True):
                    with self.assertRaises(ValueError):
                        opener(target, flags & ~os.O_EXCL)
                    if mode == "success":
                        self.assertEqual(opener(target, flags), 47)
                    else:
                        with self.assertRaises(OSError):
                            opener(target, flags)
                expected = ["descriptor"]
                if mode != "descriptor":
                    expected.extend(["create", ("free", 57)])
                if mode in ("success", "transfer"):
                    expected.append("transfer")
                if mode == "transfer":
                    expected.append(("close", 83))
                self.assertCountEqual(events, expected)

    def test_atomic_creation_passes_protected_descriptor_before_compiler_or_readback(self):
        from types import SimpleNamespace
        events = []
        sid = WindowsParserTests.SID
        def descriptor(sddl, revision, output, size):
            self.assertEqual(sddl, f"O:{sid}D:P(A;OICI;FA;;;{sid})")
            output._obj.value = 1234
            events.append("descriptor")
            return True
        def create(path, attributes):
            self.assertEqual(path, str(self.root))
            self.assertEqual(attributes._obj.descriptor, 1234)
            self.assertFalse(attributes._obj.inherit)
            events.append("create-with-private-dacl")
            return True
        kernel = SimpleNamespace(CreateDirectoryW=create, LocalFree=lambda value: events.append("free-descriptor"))
        security = SimpleNamespace(ConvertStringSecurityDescriptorToSecurityDescriptorW=descriptor)
        with patch.object(peer.os, "name", "nt"), patch.object(peer, "windows_api", return_value=(kernel, security)), \
             patch.object(peer, "current_sid", return_value=sid), patch.object(peer, "verify_private", return_value="mock-readback") as verify:
            self.assertEqual(peer.create_private_directory(self.root), "mock-readback")
            verify.assert_called_once_with(self.root, directory=True, protected=True)
        self.assertEqual(events, ["descriptor", "create-with-private-dacl", "free-descriptor"])

    def test_atomic_creation_failure_never_reacls_or_reads_back_existing_race_winner(self):
        from types import SimpleNamespace
        events = []
        def descriptor(sddl, revision, output, size):
            output._obj.value = 1234
            return True
        def check(result):
            if not result:
                raise OSError("mock ERROR_ALREADY_EXISTS")
        kernel = SimpleNamespace(CreateDirectoryW=lambda *args: False, LocalFree=lambda value: events.append("freed"))
        security = SimpleNamespace(ConvertStringSecurityDescriptorToSecurityDescriptorW=descriptor)
        with patch.object(peer.os, "name", "nt"), patch.object(peer, "windows_api", return_value=(kernel, security)), \
             patch.object(peer, "current_sid", return_value=WindowsParserTests.SID), patch.object(peer, "wincheck", check), \
             patch.object(peer, "verify_private") as verify:
            with self.assertRaisesRegex(OSError, "ERROR_ALREADY_EXISTS"):
                peer.create_private_directory(self.root)
            verify.assert_not_called()
        self.assertEqual(events, ["freed"])

    def _alias_readback(self, *, directory=True, owner_matches=True, trustee_matches=True,
                         count=1, ace_type=0, mask=0x1f01ff, acl_present=True, acl_valid=True,
                         flags=None, control=None, size=None, conversion_ok=True):
        import ctypes
        import struct
        from types import SimpleNamespace

        # LA is a synthetic display spelling, not evidence of the runner's identity.
        sid = "S-1-5-21-101-202-303-500"
        other = "S-1-5-21-101-202-303-501"
        flags = ("OICI" if directory else "ID") if flags is None else flags
        control = ("P" if directory else "AI") if control is None else control
        rendered = f"O:LAD:{control}(A;{flags};FA;;;LA)"
        encoded = ctypes.create_unicode_buffer(rendered)
        sid_data = struct.pack("<BB6s5I", 1, 5, (5).to_bytes(6, "big"), 21, 101, 202, 303, 500 if trustee_matches else 501)
        header = struct.pack("<BBHI", ace_type, 3 if directory else 16, size if size is not None else 8 + len(sid_data), mask)
        ace = ctypes.create_string_buffer(header + sid_data)
        strings = {1001: ctypes.create_unicode_buffer(sid if owner_matches else other),
                   ctypes.addressof(ace) + 8: ctypes.create_unicode_buffer(sid if trustee_matches else other)}
        allocated, freed, queried = [], [], []

        def get_security(path, kind, fields, owner, group, dacl, sacl, output):
            self.assertEqual((kind, fields), (1, 5))
            if owner is not None:
                owner._obj.value = 1001
            if dacl is not None and acl_present:
                dacl._obj.value = 1002
            output._obj.value = 1003
            allocated.append(1003)
            return 0

        def convert(descriptor, revision, fields, output, length):
            self.assertEqual((descriptor.value, revision, fields), (1003, 1, 5))
            output._obj.value = ctypes.addressof(encoded)
            allocated.append(output._obj.value)
            return True

        def info(acl, output, length, mode):
            self.assertEqual((acl.value, length, mode), (1002, 12, 2))
            output._obj[0] = count
            output._obj[1] = 8 + len(header) + len(sid_data)
            return True

        def get_ace(acl, index, output):
            self.assertEqual((acl.value, index), (1002, 0))
            output._obj.value = ctypes.addressof(ace)
            return True

        def numeric(pointer, output):
            queried.append(pointer.value)
            if not conversion_ok:
                return False
            output._obj.value = ctypes.addressof(strings[pointer.value])
            allocated.append(output._obj.value)
            return True

        def check(ok):
            if not ok:
                raise OSError("synthetic Win32 refusal")

        kernel = SimpleNamespace(LocalFree=lambda p: freed.append(p.value))
        security = SimpleNamespace(
            GetNamedSecurityInfoW=get_security, ConvertSecurityDescriptorToStringSecurityDescriptorW=convert,
            IsValidAcl=lambda p: acl_valid and p.value == 1002, GetAclInformation=info, GetAce=get_ace,
            IsValidSid=lambda p: p.value in strings, GetLengthSid=lambda p: len(sid_data),
            ConvertSidToStringSidW=numeric)
        try:
            with patch.object(peer.os, "name", "nt"), patch.object(peer, "windows_api", return_value=(kernel, security)), \
                 patch.object(peer, "current_sid", return_value=sid), patch.object(peer, "wincheck", check):
                result = peer.verify_private(self.envfile, directory=directory, protected=directory)
            self.assertCountEqual(queried, list(strings))
            self.assertEqual(result, rendered)
        finally:
            self.assertCountEqual(freed, allocated)

    def test_alias_readback_checks_both_real_sids_for_private_directory_and_file(self):
        for directory in (True, False):
            with self.subTest(directory=directory):
                try:
                    self._alias_readback(directory=directory)
                except ValueError as error:
                    self.fail(f"Sole current-user grant was rejected: {error}")

    def test_display_alias_cannot_establish_owner_or_trustee_identity(self):
        for change in ({"owner_matches": False}, {"trustee_matches": False}, {"count": 2},
                       {"count": 0}, {"ace_type": 1}, {"mask": 0x120089}, {"size": 8},
                       {"acl_present": False}, {"acl_valid": False}, {"control": ""},
                       {"flags": "OICIIO"}, {"flags": ""}):
            with self.subTest(change=change), self.assertRaises(ValueError) as caught:
                self._alias_readback(**change)
            self.assertNotIn("S-1-", str(caught.exception))

    def test_alias_readback_does_not_fall_back_on_conversion_error(self):
        with self.assertRaises(OSError):
            try:
                self._alias_readback(conversion_ok=False)
            except ValueError as error:
                self.fail(f"Readback never reached binary identity validation: {error}")

    def test_acl_readback_uses_actual_returned_descriptor_and_rejects_extra_principal(self):
        import ctypes
        from types import SimpleNamespace
        sid = WindowsParserTests.SID
        for extra in ("", "(A;OICI;FA;;;WD)"):
            encoded = ctypes.create_unicode_buffer(f"O:{sid}D:P(A;OICI;FA;;;{sid})" + extra)
            freed = []
            def get_security(path, kind, fields, owner, group, dacl, sacl, output):
                self.assertEqual(fields, 5)
                output._obj.value = 1234
                return 0
            def convert(descriptor, revision, fields, output, length):
                self.assertEqual(descriptor.value, 1234)
                output._obj.value = ctypes.addressof(encoded)
                return True
            kernel = SimpleNamespace(LocalFree=lambda value: freed.append(value))
            security = SimpleNamespace(GetNamedSecurityInfoW=get_security, ConvertSecurityDescriptorToStringSecurityDescriptorW=convert)
            with self.subTest(extra=bool(extra)), patch.object(peer.os, "name", "nt"), \
                 patch.object(peer, "windows_api", return_value=(kernel, security)), patch.object(peer, "current_sid", return_value=sid):
                if extra:
                    with self.assertRaisesRegex(ValueError, "owner/DACL"):
                        peer.verify_private(self.envfile, directory=True, protected=True)
                else:
                    self.assertIn("D:P", peer.verify_private(self.envfile, directory=True, protected=True))
            self.assertEqual(len(freed), 2)

    def test_msvc_linker_discovery_uses_installed_toolchain_not_git_link(self):
        from types import SimpleNamespace
        programs = self.home / "Program Files (x86)"
        vswhere = programs / "Microsoft Visual Studio/Installer/vswhere.exe"
        vswhere.parent.mkdir(parents=True)
        vswhere.write_bytes(b"synthetic-vswhere-not-executed")
        installation = self.home / "VS"
        batch = installation / "VC/Auxiliary/Build/vcvars64.bat"
        batch.parent.mkdir(parents=True)
        batch.write_text("synthetic-not-executed", encoding="utf-8")
        linker = installation / "VC/Tools/MSVC/fixture/bin/Hostx64/x64/link.exe"
        linker.parent.mkdir(parents=True)
        linker.write_bytes(b"synthetic-linker-not-executed")
        environment = "Path=C:\\VS\\bin\nLIB=C:\\VS\\lib\nINCLUDE=C:\\VS\\include\nVSCMD_ARG_TGT_ARCH=x64\n"
        with patch.dict(peer.os.environ, {"ProgramFiles(x86)": str(programs), "SystemRoot": str(self.home / "Windows")}), \
             patch.object(peer.subprocess, "run", side_effect=[SimpleNamespace(stdout=str(installation) + "\n"), SimpleNamespace(stdout=environment)]) as run, \
             patch.object(peer.shutil, "which", return_value=str(linker)):
            actual, selected = peer.msvc_environment()
        # A hosted TEMP entry can use an 8.3 alias; discovery returns the resolved path.
        self.assertEqual(Path(selected), linker.resolve(strict=True))
        self.assertTrue(Path(selected).samefile(linker))
        self.assertEqual(actual["VSCMD_ARG_TGT_ARCH"], "x64")
        self.assertEqual(run.call_args_list[0].args[0][0], str(vswhere))
        self.assertEqual(run.call_args_list[0].kwargs["timeout"], 30)
        self.assertIn('/d /s /c ""', run.call_args_list[1].args[0])
        self.assertIn('vcvars64.bat" >nul && set"', run.call_args_list[1].args[0])
        self.assertEqual(run.call_args_list[1].kwargs["timeout"], 60)

    def test_msvc_discovery_rejects_git_bash_linker(self):
        from types import SimpleNamespace
        programs = self.home / "programs"
        vswhere = programs / "Microsoft Visual Studio/Installer/vswhere.exe"
        vswhere.parent.mkdir(parents=True)
        vswhere.write_bytes(b"synthetic")
        installation = self.home / "VS"
        batch = installation / "VC/Auxiliary/Build/vcvars64.bat"
        batch.parent.mkdir(parents=True)
        batch.write_bytes(b"synthetic")
        git_link = self.home / "Git/usr/bin/link.exe"
        git_link.parent.mkdir(parents=True)
        git_link.write_bytes(b"synthetic")
        environment = "Path=fixture\nLIB=fixture\nINCLUDE=fixture\nVSCMD_ARG_TGT_ARCH=x64\n"
        with patch.dict(peer.os.environ, {"ProgramFiles(x86)": str(programs), "SystemRoot": str(self.home / "Windows")}), \
             patch.object(peer.subprocess, "run", side_effect=[SimpleNamespace(stdout=str(installation) + "\n"), SimpleNamespace(stdout=environment)]), \
             patch.object(peer.shutil, "which", return_value=str(git_link)):
            with self.assertRaisesRegex(ValueError, "non-MSVC linker"):
                peer.msvc_environment()


if __name__ == "__main__":
    unittest.main(verbosity=2)