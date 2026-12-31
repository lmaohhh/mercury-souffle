#!/usr/bin/env python3
"""Stdlib mechanism tests: native compiler, WinAPI and subprocesses are NOT run."""
from __future__ import annotations

from contextlib import redirect_stdout
import importlib.util
import io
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
