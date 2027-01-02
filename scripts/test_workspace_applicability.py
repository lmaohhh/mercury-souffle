"""Synthetic contract fixtures only; never invoke a compiler or the network."""
import copy
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest
from unittest import mock

import workspace_applicability as applicability


def identity_fixture():
    return {
        "commit": "1" * 40, "tree": "2" * 40,
        "parents": ["3" * 40, "4" * 40], "event_head": "4" * 40, "base": "3" * 40,
        "repository_id": 1503297397, "run_id": 123456789, "run_attempt": 2,
        "workflow_ref": "lmaohhh/mercury-souffle/.github/workflows/pr-check-tests.yml@refs/pull/88/merge",
        "job": "workspace",
    }


def toolchain_fixture():
    return {
        "channel": "stable",
        "rustc_vv": (
            "rustc 1.101.0 (aaaaaaaaa 2026-12-22)\n"
            "binary: rustc\ncommit-hash: " + "a" * 40 + "\n"
            "commit-date: 2026-12-22\nhost: x86_64-pc-windows-msvc\n"
            "release: 1.101.0\nLLVM version: 22.1.2\n"
        ),
        "cargo_v": "cargo 1.101.0 (bbbbbbbbb 2026-12-20)\n",
    }


def contract_fixture():
    # These literals intentionally do not derive the oracle from helper constants.
    return {
        "schema_version": 1,
        "identity": identity_fixture(),
        "toolchain": toolchain_fixture(),
        "recipe": {
            "target": "x86_64-pc-windows-msvc", "locked": True, "workspace": True,
            "default_features": True, "features": ["mercury-cliproxyapi-launcher/gateway"],
            "profiles": {"check": "dev", "test": "test"},
            "flags": {
                "RUSTFLAGS": "-C target-cpu=x86-64",
                "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS": "-C target-cpu=x86-64",
                "RUSTDOCFLAGS": "-C target-cpu=x86-64", "CARGO_ENCODED_RUSTFLAGS": "", "CARGO_ENCODED_RUSTDOCFLAGS": "",
            },
        },
    }


def log_fixture(contract=None):
    if contract is None:
        contract = contract_fixture()
    return "MERCURY_WORKSPACE_APPLICABILITY " + json.dumps(contract, separators=(",", ":")) + "\n"


class ExplicitBadSamples(unittest.TestCase):
    def test_duplicate_object_keys_are_rejected(self):
        bad = log_fixture().replace('"schema_version":1', '"schema_version":1,"schema_version":1', 1)
        with self.assertRaises(applicability.ContractSchemaError):
            applicability.parse_contract(bad, identity_fixture())

    def test_nonfinite_numbers_are_rejected(self):
        bad = log_fixture().replace('"schema_version":1', '"schema_version":NaN', 1)
        with self.assertRaises(applicability.ContractSchemaError):
            applicability.parse_contract(bad, identity_fixture())

    def test_optimized_profile_and_flags_are_rejected(self):
        for location, field, value in (
            ("profiles", "test", "release"),
            ("flags", "RUSTFLAGS", "-C target-cpu=znver4"),
        ):
            with self.subTest(field=field):
                bad = contract_fixture()
                bad["recipe"][location][field] = value
                with self.assertRaises(applicability.ContractSchemaError):
                    applicability.parse_contract(log_fixture(bad), identity_fixture())

    def test_wrong_attempt_is_not_applicable(self):
        bad = contract_fixture()
        bad["identity"]["run_attempt"] = 1
        with self.assertRaises(applicability.ContractIdentityError):
            applicability.parse_contract(log_fixture(bad), identity_fixture())

    def test_different_exact_compiler_is_not_reusable(self):
        actual = toolchain_fixture()
        actual["cargo_v"] = actual["cargo_v"].replace("bbbbbbbbb", "ccccccccc")
        with self.assertRaises(applicability.ToolchainMismatchError):
            applicability.compare_toolchain(contract_fixture(), actual)


class LogAndSchemaTests(unittest.TestCase):
    def parse(self, log):
        return applicability.parse_contract(log, identity_fixture())

    def test_plain_timestamp_crlf_and_utf8_noise(self):
        for stamp in ("", "2027-01-02T13:44:55Z ", "2027-01-02T13:44:55.1234567Z ",
                      "2027-01-02T13:44:55.123456789Z "):
            for newline in ("\n", "\r\n"):
                with self.subTest(stamp=stamp, newline=newline):
                    line = stamp + log_fixture().rstrip("\n") + newline
                    log = ("setup: café" + newline + line + "done" + newline).encode("utf-8")
                    self.assertEqual(self.parse(log), contract_fixture())

    def test_parser_needs_no_live_toolchain_even_on_ubuntu(self):
        with mock.patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "nightly"}, clear=True), \
             mock.patch.object(applicability, "record_toolchain", side_effect=AssertionError("live query")), \
             mock.patch("subprocess.run", side_effect=AssertionError("subprocess")):
            self.assertEqual(self.parse(log_fixture()), contract_fixture())

    def test_missing_duplicate_embedded_or_echoed_marker_rejected(self):
        for log in ("", "ordinary successful tests\n", log_fixture() * 2,
                    "echo " + log_fixture(), " " + log_fixture(),
                    log_fixture() + "MERCURY_WORKSPACE_APPLICABILITY\n",
                    log_fixture().replace("APPLICABILITY ", "APPLICABILITY", 1)):
            with self.subTest(log=log[:70]), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log)

    def test_invalid_or_non_github_timestamp_rejected(self):
        for stamp in ("2027-13-02T13:44:55Z ", "2027-02-30T13:44:55Z ",
                      "2027-01-02T25:44:55Z ", "2027-01-02T13:44:55+00:00 ",
                      "2027-01-02T13:44:55.1234567890Z ", "2027-01-02 "):
            with self.subTest(stamp=stamp), self.assertRaises(applicability.ContractSchemaError):
                self.parse(stamp + log_fixture())

    def test_malformed_json_and_utf8_rejected(self):
        prefix = "MERCURY_WORKSPACE_APPLICABILITY "
        for log in (b"\xff\n" + log_fixture().encode(), "\ud800\n" + log_fixture(),
                    "\ufeff" + log_fixture(), prefix + "{", prefix + "null",
                    prefix + "[]", prefix + '"text"', prefix + "{} garbage",
                    log_fixture().replace('"schema_version":1', '"schema_version":01', 1),
                    log_fixture().replace('"schema_version":1', '"schema_version":1,', 1)):
            with self.subTest(log=repr(log)[:80]), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log)

    def test_nested_and_escape_equivalent_duplicate_keys_rejected(self):
        text = log_fixture()
        for bad in (
            text.replace('"run_id":123456789', '"run_id":123456789,"run_\\u0069d":123456789', 1),
            text.replace('"locked":true', '"locked":true,"locked":true', 1),
            text.replace('"channel":"stable"', '"channel":"stable","channel":"stable"', 1),
        ):
            # The escaped spelling below is one JSON Unicode escape, not a literal backslash key.
            bad = bad.replace('run_\\u0069d', 'run_\u0069d')
            with self.subTest(bad=bad[:100]), self.assertRaisesRegex(applicability.ContractSchemaError, "Duplicate"):
                self.parse(bad)

    def test_floats_nonfinite_and_huge_integers_rejected(self):
        for token in ("NaN", "Infinity", "-Infinity", "1e999", "1.0", "1e0", "9" * 5000):
            with self.subTest(token=token[:10]), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log_fixture().replace('"schema_version":1', '"schema_version":' + token, 1))

    def test_deep_json_is_a_clear_schema_error(self):
        log = "MERCURY_WORKSPACE_APPLICABILITY " + "[" * 1500 + "0" + "]" * 1500
        with self.assertRaises(applicability.ContractSchemaError):
            self.parse(log)

    def test_exact_byte_bounds_and_neighbors(self):
        line = log_fixture().rstrip("\n")
        at_record_limit = line + " " * (applicability.MAX_RECORD_BYTES - len(line.encode()))
        self.assertEqual(self.parse(at_record_limit), contract_fixture())
        with self.assertRaisesRegex(applicability.ContractSchemaError, "Oversized contract marker"):
            self.parse(at_record_limit + " ")
        raw = log_fixture().encode()
        at_log_limit = b"#" * (applicability.MAX_LOG_BYTES - len(raw) - 1) + b"\n" + raw
        self.assertEqual(self.parse(at_log_limit), contract_fixture())
        with self.assertRaisesRegex(applicability.ContractSchemaError, "Oversized job log"):
            self.parse(at_log_limit + b"\n")
        with self.assertRaisesRegex(applicability.ContractSchemaError, "Oversized job log"):
            self.parse("é" * (applicability.MAX_LOG_BYTES // 2 + 1) + "\n" + line)

    def test_wrong_log_types_rejected(self):
        for log in (None, 1, {}, [], bytearray(log_fixture().encode())):
            with self.subTest(type=type(log)), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log)

    def test_unknown_missing_and_wrong_schema_fields(self):
        for changed in (True, 0, 2, "1", None):
            bad = contract_fixture()
            bad["schema_version"] = changed
            with self.subTest(schema=changed), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log_fixture(bad))
        for section in (None, "identity", "toolchain", "recipe"):
            base = contract_fixture()
            obj = base if section is None else base[section]
            for name in list(obj):
                bad = copy.deepcopy(base)
                selected = bad if section is None else bad[section]
                del selected[name]
                with self.subTest(section=section, missing=name), self.assertRaises(applicability.ContractSchemaError):
                    self.parse(log_fixture(bad))
            obj["unexpected"] = True
            with self.subTest(section=section, extra=True), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log_fixture(base))

    def test_identity_format_and_integer_types(self):
        for name, value in (
            ("commit", "a" * 39), ("tree", "A" * 40), ("event_head", " 4" * 20),
            ("base", None), ("parents", []), ("parents", ["3" * 40] * 2),
            ("parents", [True]), ("parents", ["3" * 40] * 3), ("parents", {}),
            ("repository_id", True), ("repository_id", 1503297398), ("run_id", True),
            ("run_id", "123456789"), ("run_id", 0), ("run_id", -1),
            ("run_attempt", 9223372036854775808), ("run_attempt", False),
            ("job", "another-job"), ("workflow_ref", "other/repo/.github/workflows/pr-check-tests.yml@refs/pull/88/merge"),
            ("workflow_ref", "lmaohhh/mercury-souffle/.github/workflows/pr-check-tests.yml@refs/heads/main"),
        ):
            bad = contract_fixture()
            bad["identity"][name] = value
            with self.subTest(name=name, value=value), self.assertRaises(applicability.ContractSchemaError):
                self.parse(log_fixture(bad))

    def test_every_exact_binding_compared(self):
        changes = {"commit": "5" * 40, "tree": "6" * 40, "event_head": "7" * 40,
                   "base": "8" * 40, "parents": ["9" * 40], "run_id": 123456790,
                   "run_attempt": 3,
                   "workflow_ref": identity_fixture()["workflow_ref"].replace("/88/", "/89/")}
        for name, value in changes.items():
            bad = contract_fixture()
            bad["identity"][name] = value
            with self.subTest(name=name), self.assertRaises(applicability.ContractIdentityError):
                self.parse(log_fixture(bad))

    def test_invalid_expected_binding_is_not_inferred_from_log(self):
        expected = identity_fixture()
        del expected["tree"]
        with self.assertRaisesRegex(applicability.ContractSchemaError, "identity"):
            applicability.parse_contract(log_fixture(), expected)

    def test_target_features_profiles_and_all_flags_are_exact(self):
        changes = [
            ((), "target", "x86_64-unknown-linux-gnu"), ((), "target", "aarch64-pc-windows-msvc"),
            ((), "locked", False), ((), "locked", 1), ((), "workspace", False),
            ((), "default_features", False), ((), "features", []),
            ((), "features", ["gateway"]), ((), "features", ["mercury-cliproxyapi-launcher/gateway", "embedded-herdr"]),
            ((), "unexpected", True), (("profiles",), "check", "release"),
            (("profiles",), "test", "release"), (("profiles",), "test", "dev"),
        ]
        flags = contract_fixture()["recipe"]["flags"]
        changes += [(("flags",), name, "-C target-cpu=native") for name in flags]
        changes += [(("flags",), "RUSTFLAGS", ""),
                    (("flags",), "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS", "-C target-cpu=znver4")]
        for path, name, value in changes:
            bad = contract_fixture()
            selected = bad["recipe"]
            for part in path:
                selected = selected[part]
            selected[name] = value
            with self.subTest(path=path, name=name, value=value), \
                 self.assertRaisesRegex(applicability.ContractSchemaError, "recipe"):
                self.parse(log_fixture(bad))

    def test_parsing_does_not_mutate_expected_binding(self):
        expected = identity_fixture()
        before = copy.deepcopy(expected)
        parsed = applicability.parse_contract(log_fixture(), expected)
        parsed["identity"]["parents"].append("9" * 40)
        self.assertEqual(expected, before)


class ToolchainValidationTests(unittest.TestCase):
    def test_wrong_channel_and_missing_version_fields(self):
        for channel in ("nightly", "beta", "stable-x86_64-pc-windows-msvc", "1.101.0", None):
            bad = contract_fixture()
            bad["toolchain"]["channel"] = channel
            with self.subTest(channel=channel), self.assertRaises(applicability.ContractSchemaError):
                applicability.parse_contract(log_fixture(bad), identity_fixture())
        for name in ("rustc_vv", "cargo_v"):
            for value in ("", None, [], "x" * (applicability.MAX_TOOLCHAIN_BYTES + 1)):
                bad = contract_fixture()
                bad["toolchain"][name] = value
                with self.subTest(name=name, value=repr(value)[:30]), \
                     self.assertRaises(applicability.ContractSchemaError):
                    applicability.parse_contract(log_fixture(bad), identity_fixture())

    def test_wrong_rustc_hosts_releases_or_inconsistent_full_identity(self):
        rustc = toolchain_fixture()["rustc_vv"]
        bad_versions = [
            rustc.replace("1.101.0", "1.101.0-nightly"), rustc.replace("1.101.0", "1.101.0-beta.1"),
            rustc.replace("release: 1.101.0", "release: 1.100.0"),
            rustc.replace("host: x86_64-pc-windows-msvc", "host: x86_64-pc-windows-gnu"),
            rustc.replace("host: x86_64-pc-windows-msvc", "host: x86_64-unknown-linux-gnu"),
            rustc.replace("host: x86_64-pc-windows-msvc", "host: aarch64-pc-windows-msvc"),
            rustc.replace("commit-hash: " + "a" * 40, "commit-hash: " + "b" * 40),
            rustc.replace("commit-date: 2026-12-22", "commit-date: 2026-12-23"),
            rustc.replace("2026-12-22", "2026-02-30"), rustc.replace("binary: rustc", "binary: other"),
            rustc + "host: x86_64-pc-windows-msvc\n", rustc + "unknown: value\n", rustc + "\n",
            rustc.replace("LLVM version: 22.1.2", "LLVM version: garbage"), rustc.replace("\n", "\r"),
            rustc.replace("binary: rustc", "binary: rüstc"),
        ]
        for version in bad_versions:
            bad = contract_fixture()
            bad["toolchain"]["rustc_vv"] = version
            with self.subTest(version=version[:80]), self.assertRaises(applicability.ContractSchemaError):
                applicability.parse_contract(log_fixture(bad), identity_fixture())

    def test_invalid_cargo_versions_rejected(self):
        for cargo in ("cargo 1.101.0-nightly (bbbbbbbbb 2026-12-20)\n",
                      "cargo 1.101.0-beta.1 (bbbbbbbbb 2026-12-20)\n",
                      "cargo 1.101.0 (unknown 2026-12-20)\n",
                      "cargo 1.101.0 (bbbbbbbbb 2026-02-30)\n",
                      toolchain_fixture()["cargo_v"] + "ignored line\n"):
            bad = contract_fixture()
            bad["toolchain"]["cargo_v"] = cargo
            with self.subTest(cargo=cargo), self.assertRaises(applicability.ContractSchemaError):
                applicability.parse_contract(log_fixture(bad), identity_fixture())

    def test_schema_accepts_stable_without_pretending_to_prove_latest(self):
        old = contract_fixture()
        old["toolchain"]["rustc_vv"] = old["toolchain"]["rustc_vv"].replace("1.101.0", "1.100.0")
        old["toolchain"]["cargo_v"] = old["toolchain"]["cargo_v"].replace("1.101.0", "1.100.0")
        parsed = applicability.parse_contract(log_fixture(old), identity_fixture())
        with self.assertRaisesRegex(applicability.ToolchainMismatchError, "updated local stable"):
            applicability.compare_toolchain(parsed, toolchain_fixture())

    def test_rust_patch_may_ship_unchanged_cargo_but_both_are_bound(self):
        changed = contract_fixture()
        changed["toolchain"]["rustc_vv"] = changed["toolchain"]["rustc_vv"].replace("1.101.0", "1.101.1")
        self.assertEqual(applicability.parse_contract(log_fixture(changed), identity_fixture()), changed)

    def test_matching_exact_stdout_passes_without_mutation(self):
        contract, actual = contract_fixture(), toolchain_fixture()
        before = copy.deepcopy((contract, actual))
        self.assertIsNone(applicability.compare_toolchain(contract, actual))
        self.assertEqual((contract, actual), before)

    def test_full_stdout_not_just_release_or_hash_is_compared(self):
        original = toolchain_fixture()
        changes = [
            ("rustc_vv", original["rustc_vv"].replace("1.101.0", "1.101.1")),
            ("rustc_vv", original["rustc_vv"].replace("a" * 40, "c" * 40).replace("aaaaaaaaa", "ccccccccc")),
            ("rustc_vv", original["rustc_vv"].replace("LLVM version: 22.1.2", "LLVM version: 22.1.3")),
            ("rustc_vv", original["rustc_vv"].replace("\n", "\r\n")),
            ("rustc_vv", original["rustc_vv"].rstrip("\n")),
            ("cargo_v", original["cargo_v"].replace("bbbbbbbbb", "ccccccccc")),
            ("cargo_v", original["cargo_v"].replace("2026-12-20", "2026-12-21")),
            ("cargo_v", original["cargo_v"].replace("\n", "\r\n")),
        ]
        for name, value in changes:
            actual = toolchain_fixture()
            actual[name] = value
            with self.subTest(name=name, value=value[:60]), \
                 self.assertRaisesRegex(applicability.ToolchainMismatchError, name):
                applicability.compare_toolchain(contract_fixture(), actual)

    def test_comparison_revalidates_both_operands(self):
        bad_contract, bad_actual = contract_fixture(), toolchain_fixture()
        bad_contract["recipe"]["features"] = []
        with self.assertRaises(applicability.ContractSchemaError):
            applicability.compare_toolchain(bad_contract, toolchain_fixture())
        bad_actual["extra"] = True
        with self.assertRaises(applicability.ContractSchemaError):
            applicability.compare_toolchain(contract_fixture(), bad_actual)


def portable_env_fixture():
    return {
        "RUSTUP_TOOLCHAIN": "stable", "RUSTFLAGS": "-C target-cpu=x86-64",
        "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS": "-C target-cpu=x86-64",
        "RUSTDOCFLAGS": "-C target-cpu=x86-64",
    }


class EffectiveCargoInputs(unittest.TestCase):
    def test_rejects_workspace_ancestor_and_cargo_home_overrides(self):
        with tempfile.TemporaryDirectory(prefix="mercury-cargo-inputs-") as temporary:
            root = Path(temporary)
            workspace = root / "ancestor/workspace"
            workspace.mkdir(parents=True)
            home = root / "home"
            cargo_home = root / "cargo-home"
            env = {"CARGO_HOME": str(cargo_home)}
            roots = {workspace / ".cargo", workspace.parent / ".cargo", cargo_home}
            self.assertTrue(roots <= applicability._configuration_roots(workspace, home, env))
            self.enterContext(mock.patch.object(applicability, "_configuration_roots", return_value=roots))
            for directory in (workspace / ".cargo", workspace.parent / ".cargo", cargo_home):
                directory.mkdir(exist_ok=True)
                for filename in ("config", "config.toml"):
                    path = directory / filename
                    for content in ('[build]\nrustc="another-compiler"\n',
                                    '[profile.test]\nopt-level=3\n',
                                    '[build]\ntarget="aarch64-pc-windows-msvc"\n',
                                    '[env]\nRUSTC="another-compiler"\n'):
                        path.write_text(content, encoding="utf-8")
                        with self.subTest(path=path, content=content), self.assertRaisesRegex(
                                applicability.ToolchainProbeError, "Cargo configuration"):
                            applicability.validate_build_inputs(workspace, home, env)
                    path.unlink()
            applicability.validate_build_inputs(workspace, home, env)

    def test_allows_transport_only_config_and_rejects_environment_profile_selection(self):
        with tempfile.TemporaryDirectory(prefix="mercury-cargo-inputs-") as temporary:
            root = Path(temporary)
            cargo = root / "cargo"
            cargo.mkdir()
            (cargo / "config.toml").write_text('[net]\ngit-fetch-with-cli=true\n', encoding="utf-8")
            env = {"CARGO_HOME": str(cargo)}
            self.enterContext(mock.patch.object(applicability, "_configuration_roots", return_value={cargo}))
            applicability.validate_build_inputs(root, root / "home", env)
            for name in ("CARGO_BUILD_PROFILE", "CARGO_PROFILE_TEST_OPT_LEVEL", "RUSTC", "CARGO_BUILD_TARGET"):
                with self.subTest(name=name), self.assertRaises(applicability.ToolchainProbeError):
                    applicability.validate_build_inputs(root, root / "home", dict(env, **{name: "release"}))


class ProbeAndEmitterTests(unittest.TestCase):
    def test_import_has_no_subprocess_or_selection_side_effect(self):
        spec = importlib.util.spec_from_file_location("isolated_contract_import", applicability.__file__)
        isolated = importlib.util.module_from_spec(spec)
        with mock.patch.dict(os.environ, {}, clear=True), \
             mock.patch("subprocess.run", side_effect=AssertionError("import subprocess")) as run:
            spec.loader.exec_module(isolated)
            run.assert_not_called()
            self.assertNotIn("RUSTUP_TOOLCHAIN", os.environ)

    def test_record_uses_plain_read_only_commands_stable_and_no_auto_install(self):
        expected = toolchain_fixture()
        expected["rustc_vv"] = expected["rustc_vv"].replace("\n", "\r\n")
        expected["cargo_v"] = expected["cargo_v"].replace("\n", "\r\n")
        completed = [subprocess.CompletedProcess([], 0, expected[name].encode("ascii"), b"")
                     for name in ("rustc_vv", "cargo_v")]
        with mock.patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "stable", "SENTINEL": "kept"}, clear=True), \
             mock.patch("subprocess.run", side_effect=completed) as run:
            self.assertEqual(applicability.record_toolchain(), expected)
            self.assertNotIn("RUSTUP_AUTO_INSTALL", os.environ)
        self.assertEqual([call.args[0] for call in run.call_args_list], [["rustc", "-vV"], ["cargo", "-V"]])
        for call in run.call_args_list:
            self.assertTrue(call.kwargs["check"])
            self.assertIs(call.kwargs["stdout"], subprocess.PIPE)
            self.assertIs(call.kwargs["stderr"], subprocess.PIPE)
            self.assertEqual(call.kwargs["timeout"], 30)
            self.assertFalse(call.kwargs.get("shell", False))
            self.assertNotIn("text", call.kwargs)  # Exact native newline bytes are retained.
            self.assertEqual(call.kwargs["env"]["RUSTUP_TOOLCHAIN"], "stable")
            self.assertEqual(call.kwargs["env"]["RUSTUP_AUTO_INSTALL"], "0")
            self.assertEqual(call.kwargs["env"]["SENTINEL"], "kept")

    def test_record_refuses_implicit_or_nonstable_selection_before_query(self):
        for environment in ({}, {"RUSTUP_TOOLCHAIN": "nightly"}, {"RUSTUP_TOOLCHAIN": "1.101.0"}):
            with self.subTest(environment=environment), mock.patch.dict(os.environ, environment, clear=True), \
                 mock.patch("subprocess.run") as run:
                with self.assertRaisesRegex(applicability.ToolchainProbeError, "RUSTUP_TOOLCHAIN=stable"):
                    applicability.record_toolchain()
                run.assert_not_called()

    def test_record_query_errors_are_clear_and_do_not_expose_stderr(self):
        failures = [OSError("synthetic missing program"),
                    subprocess.CalledProcessError(1, ["rustc"], stderr=b"do-not-include-stderr"),
                    subprocess.TimeoutExpired(["rustc"], 30)]
        for error in failures:
            with self.subTest(error=type(error)), mock.patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "stable"}, clear=True), \
                 mock.patch("subprocess.run", side_effect=error):
                with self.assertRaisesRegex(applicability.ToolchainProbeError, "read-only rustc") as raised:
                    applicability.record_toolchain()
                self.assertNotIn("do-not-include-stderr", str(raised.exception))

    def test_record_refuses_bad_version_stdout(self):
        for output in (b"", b"x" * (applicability.MAX_TOOLCHAIN_BYTES + 1), b"\xff", "not bytes"):
            with self.subTest(output=repr(output)[:20]), \
                 mock.patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "stable"}, clear=True), \
                 mock.patch("subprocess.run", return_value=subprocess.CompletedProcess([], 0, output, b"")):
                with self.assertRaises(applicability.ToolchainProbeError):
                    applicability.record_toolchain()
        expected = toolchain_fixture()
        completed = [subprocess.CompletedProcess([], 0, expected["rustc_vv"].replace(
                        "host: x86_64-pc-windows-msvc", "host: x86_64-unknown-linux-gnu").encode(), b""),
                     subprocess.CompletedProcess([], 0, expected["cargo_v"].encode(), b"")]
        with mock.patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "stable"}, clear=True), \
             mock.patch("subprocess.run", side_effect=completed):
            with self.assertRaisesRegex(applicability.ToolchainProbeError, "compiler host"):
                applicability.record_toolchain()

    def test_emitter_requires_explicit_portable_rustdocflags(self):
        environment = portable_env_fixture()
        del environment["RUSTDOCFLAGS"]
        with mock.patch.dict(os.environ, environment, clear=True), \
             mock.patch.object(applicability, "record_toolchain", return_value=toolchain_fixture()) as record:
            with self.assertRaisesRegex(applicability.ToolchainProbeError, "RUSTDOCFLAGS"):
                applicability.emit_contract(identity_fixture())
            record.assert_not_called()

    def test_emitter_roundtrip_one_line_and_no_input_mutation(self):
        identity = identity_fixture()
        original = copy.deepcopy(identity)
        with mock.patch.dict(os.environ, portable_env_fixture(), clear=True), \
             mock.patch.object(applicability, "record_toolchain", return_value=toolchain_fixture()) as record:
            line = applicability.emit_contract(identity)
        record.assert_called_once_with()
        self.assertTrue(line.startswith("MERCURY_WORKSPACE_APPLICABILITY "))
        self.assertNotIn("\n", line)
        self.assertNotIn("\r", line)
        self.assertLessEqual(len(line.encode()), applicability.MAX_RECORD_BYTES)
        self.assertEqual(applicability.parse_contract(line, original), contract_fixture())
        self.assertEqual(identity, original)

    def test_emitter_refuses_incomplete_identity_before_environment_or_query(self):
        identity = identity_fixture()
        del identity["commit"]
        with mock.patch.dict(os.environ, {}, clear=True), \
             mock.patch.object(applicability, "record_toolchain") as record:
            with self.assertRaises(applicability.ContractSchemaError):
                applicability.emit_contract(identity)
            record.assert_not_called()

    def test_emitter_rejects_missing_or_unsafe_explicit_portable_variables(self):
        for name in portable_env_fixture():
            for value in (None, "", "-C target-cpu=znver4"):
                environment = portable_env_fixture()
                if value is None:
                    del environment[name]
                else:
                    environment[name] = value
                with self.subTest(name=name, value=value), mock.patch.dict(os.environ, environment, clear=True), \
                     mock.patch.object(applicability, "record_toolchain") as record:
                    with self.assertRaisesRegex(applicability.ToolchainProbeError, name):
                        applicability.emit_contract(identity_fixture())
                    record.assert_not_called()

    def test_emitter_rejects_encoded_profile_or_wrapper_overrides(self):
        overrides = ["CARGO_ENCODED_RUSTFLAGS", "CARGO_ENCODED_RUSTDOCFLAGS", *applicability.FORBIDDEN_OVERRIDES,
                     "CARGO_PROFILE_DEV_OPT_LEVEL", "CARGO_PROFILE_TEST_OPT_LEVEL"]
        for name in overrides:
            environment = portable_env_fixture()
            environment[name] = "synthetic-override"
            with self.subTest(name=name), mock.patch.dict(os.environ, environment, clear=True), \
                 mock.patch.object(applicability, "record_toolchain") as record:
                with self.assertRaises(applicability.ToolchainProbeError):
                    applicability.emit_contract(identity_fixture())
                record.assert_not_called()

    def test_emitter_cannot_emit_invalid_toolchain_from_probe(self):
        bad = toolchain_fixture()
        bad["channel"] = "beta"
        with mock.patch.dict(os.environ, portable_env_fixture(), clear=True), \
             mock.patch.object(applicability, "record_toolchain", return_value=bad):
            with self.assertRaises(applicability.ContractSchemaError):
                applicability.emit_contract(identity_fixture())

    def test_recipe_commands_are_literal_normal_workspace_commands(self):
        prefix = ("cargo", "+stable")
        args = ("--locked", "--workspace", "--features", "mercury-cliproxyapi-launcher/gateway")
        self.assertEqual(applicability.STABLE_UPDATE_COMMAND, ("rustup", "update", "stable"))
        self.assertEqual(applicability.CHECK_COMMAND, (*prefix, "check", *args))
        self.assertEqual(applicability.COMPILE_COMMAND,
                         (*prefix, "test", *args, "--no-run", "--message-format=json-render-diagnostics"))
        self.assertEqual(applicability.LIST_COMMAND, (*prefix, "nextest", "list", *args, "--message-format", "json"))
        self.assertEqual(applicability.RUN_COMMAND,
                         (*prefix, "nextest", "run", *args, "--profile", "ci", "--no-fail-fast", "--retries", "0", "--no-tests", "fail"))
        self.assertEqual(applicability.DOCTEST_COMMAND, (*prefix, "test", *args, "--doc", "--no-fail-fast"))
        self.assertEqual(applicability.NORMAL_RECIPE, contract_fixture()["recipe"])
        self.assertEqual(applicability.PORTABLE_ENV, portable_env_fixture())


def _no_external_activity(event, arguments):
    if event.startswith(("subprocess.", "socket.")) or event in ("os.system", "os.posix_spawn", "os.spawn"):
        raise AssertionError("Synthetic contract suite forbids process/network activity: " + event)


if __name__ == "__main__":
    sys.addaudithook(_no_external_activity)
    unittest.main(verbosity=2)
