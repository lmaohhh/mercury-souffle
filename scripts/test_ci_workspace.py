"""Synthetic orchestration boundaries, never run Cargo, nextest or native fixtures."""
from contextlib import redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
import zipfile

import ci_workspace as ci
from test_workspace_applicability import identity_fixture, toolchain_fixture


class WorkspaceOrchestration(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="mercury-ci-workspace-")))
        self.workspace = self.home / "repo"
        self.workspace.mkdir()
        self.temp = self.home / "tmp"
        self.temp.mkdir()
        self.enterContext(patch.dict(os.environ, {"GITHUB_WORKSPACE": str(self.workspace), "RUNNER_TEMP": str(self.temp),
            "GITHUB_RUN_ID": "123456789", "GITHUB_RUN_ATTEMPT": "2"}, clear=True))
        self.process = self.enterContext(patch.object(ci.subprocess, "run", side_effect=AssertionError("Unexpected process execution")))
        self.enterContext(patch.object(ci.subprocess, "check_output", side_effect=AssertionError("Unexpected compiler query")))

    def test_stage_timing_records_real_callback_result_and_duration_without_new_artifact(self):
        self.assertTrue(callable(getattr(ci, "timed_stage", None)), "Missing fine-grained receive-stage clock")
        expected = object()
        callback = Mock(return_value=expected)
        with patch.object(ci.time, "perf_counter", side_effect=[100.0, 102.5]), redirect_stdout(io.StringIO()) as output:
            actual = ci.timed_stage("fixture-restore", callback, "arg", named="value")
        self.assertIs(actual, expected)
        callback.assert_called_once_with("arg", named="value")
        lines = output.getvalue().splitlines()
        self.assertEqual(len(lines), 1)
        self.assertTrue(lines[0].startswith("MERCURY_CI_STAGE "))
        self.assertEqual(json.loads(lines[0].removeprefix("MERCURY_CI_STAGE ")),
            {"schema_version": 1, "stage": "fixture-restore", "elapsed_seconds": 2.5,
             "success": True, "run_id": "123456789", "run_attempt": "2"})
        self.assertFalse((self.temp / "workspace-shard-evidence").exists())

    def test_stage_timing_preserves_original_failure_and_reports_failure(self):
        self.assertTrue(callable(getattr(ci, "timed_stage", None)), "Missing fine-grained receive-stage clock")
        problem = ValueError("SYNTHETIC_RESTORE_FAILURE")
        with patch.object(ci.time, "perf_counter", side_effect=[10.0, 11.25]), redirect_stdout(io.StringIO()) as output:
            with self.assertRaises(ValueError) as caught:
                ci.timed_stage("fixture-restore", Mock(side_effect=problem))
        self.assertIs(caught.exception, problem)
        row = json.loads(output.getvalue().removeprefix("MERCURY_CI_STAGE "))
        self.assertFalse(row["success"])
        self.assertEqual(row["elapsed_seconds"], 1.25)
        self.assertNotIn("SYNTHETIC_RESTORE_FAILURE", output.getvalue())

    def test_archive_retains_locked_normal_features_without_second_test_build(self):
        with patch.object(ci.applicability, "validate_build_inputs"), patch.object(ci, "phase") as phase:
            ci.archive_tests()
        self.assertEqual(phase.call_count, 1)
        name, argv, output = phase.call_args.args
        self.assertEqual(name, "compile-workspace-tests")
        self.assertEqual(argv[:9], ["cargo", "+stable", "nextest", "archive", "--locked", "--workspace", "--features",
                                  "mercury-cliproxyapi-launcher/gateway", "--profile"])
        self.assertIn("--cargo-message-format=json-render-diagnostics", argv)
        self.assertNotIn("--no-run", argv)
        self.assertEqual(Path(output).name, "workspace-artifacts.jsonl")

    def test_listing_scopes_custom_harness_tripwires_and_does_not_compile(self):
        archive = self.temp / "tests.tar.zst"
        out = self.temp / "listing.json"
        self.process.side_effect = None
        ci.list_archive(archive, self.workspace, out)
        argv = self.process.call_args.args[0]
        env = self.process.call_args.kwargs["env"]
        self.assertEqual(argv[:3], ["cargo-nextest", "nextest", "list"])
        self.assertNotIn("--workspace", argv)
        self.assertNotIn("--locked", argv)
        self.assertNotIn("--features", argv)
        self.assertEqual(env["MERCURY_CI_LIST_ONLY"], "discovery")
        self.assertEqual(env["MERCURY_TEST_REPORT_PROCESS"], "worker")
        self.assertNotIn("MERCURY_CI_LIST_ONLY", os.environ)

    def fixtures(self):
        values = {name: "synthetic-present" for name in ("MERCURY_MCP_NATIVE_PEER", "MERCURY_PYTHON_HOST",
                    "MERCURY_TEST_DESKTOP_EXE", "WARLOCK_MCP_TEST_EXE", "LEXICON_ADAPTERS", "PYO3_PYTHON")}
        self.enterContext(patch.dict(os.environ, values))

    def test_all_eight_execution_commands_reuse_only_the_archive_without_cargo_selectors(self):
        self.fixtures()
        with patch.object(ci, "phase") as phase:
            for index in range(1, 9):
                ci.run_shard(index)
        self.assertEqual(phase.call_count, 8)
        for index, call in enumerate(phase.call_args_list, 1):
            name, argv = call.args
            self.assertEqual(name, "execute-workspace-shard")
            self.assertEqual(argv[:3], ["cargo-nextest", "nextest", "run"])
            self.assertEqual(argv[argv.index("--partition") + 1], f"slice:{index}/8")
            self.assertIn("--extract-overwrite", argv)
            self.assertEqual(argv[-5:], ["--no-fail-fast", "--retries", "0", "--no-tests", "fail"])
            for forbidden in ("--workspace", "--features", "--locked", "--run-ignored", "--release"):
                self.assertNotIn(forbidden, argv)

    def test_shards_refuse_unapproved_plan_or_missing_runtime_or_discovery_poison(self):
        with patch.object(ci, "phase") as phase:
            for value in (None, 0, 9, True, "1"):
                with self.subTest(index=value), self.assertRaises(ValueError):
                    ci.run_shard(value)
            with self.assertRaisesRegex(ValueError, "fixture"):
                ci.run_shard(1)
            self.fixtures()
            for key in ("MERCURY_CI_LIST_ONLY", "MERCURY_TEST_REPORT_PROCESS", "GATEWAY_STATUS_REPORT_URL"):
                with patch.dict(os.environ, {key: "poison"}), self.assertRaisesRegex(ValueError, "poison"):
                    ci.run_shard(1)
            phase.assert_not_called()

    def diagnostic_scenario(self, *, first_exit=0, listing_exit=0, listing_names=None, first_summary=None):
        cases = ("output::single_delta_retains_exact_raw_entry_without_rejected_live_text",
                 "output::redirected_request_retains_failed_piece_on_its_original_entry_only")
        calls = []
        def response(argv, **kwargs):
            calls.append((list(argv), kwargs))
            case = next(arg for arg in argv if arg.startswith("output::"))
            listing = "--list" in argv
            first = case == cases[0]
            code = listing_exit if listing and first else first_exit if first and not listing else 0
            if listing:
                names = listing_names if first and listing_names is not None else [case]
                output = "".join(name + ": test\n" for name in names)
                if code:
                    output += "SYNTHETIC_LISTING_FAILURE\n"
            else:
                summary = first_summary if first and first_summary is not None else (
                    "FAILED. 0 passed; 1 failed; 0 ignored;" if code else "ok. 1 passed; 0 failed; 0 ignored;")
                output = ("SYNTHETIC_FIRST_ASSERTION\n" if first else "SYNTHETIC_SECOND_OBSERVATION\n") + "test result: " + summary + "\n"
            return subprocess.CompletedProcess(argv, code, output)
        def check_output(argv, **kwargs):
            result = response(argv, **kwargs)
            if result.returncode:
                raise subprocess.CalledProcessError(result.returncode, argv, output=result.stdout)
            return result.stdout
        error = None
        with patch.object(ci.subprocess, "run", side_effect=response), \
             patch.object(ci.subprocess, "check_output", side_effect=check_output), redirect_stdout(io.StringIO()) as output:
            try:
                ci.diagnostics()
            except (ValueError, subprocess.SubprocessError) as caught:
                error = caught
        return cases, calls, output.getvalue(), error

    def test_diagnostics_retain_failed_output_and_continue_both_exact_observations(self):
        cases, calls, output, error = self.diagnostic_scenario(first_exit=101)
        self.assertIsNotNone(error, "A failed diagnostic must still fail the producer")
        executed = [next(arg for arg in argv if arg.startswith("output::")) for argv, _ in calls if "--nocapture" in argv]
        self.assertEqual(executed, list(cases))
        self.assertIn("SYNTHETIC_FIRST_ASSERTION", output)
        self.assertIn("SYNTHETIC_SECOND_OBSERVATION", output)

    def test_diagnostics_merge_and_print_listing_and_execution_output(self):
        cases, calls, output, error = self.diagnostic_scenario()
        self.assertIsNone(error)
        self.assertEqual(len(calls), 4)
        self.assertTrue(all(kwargs.get("stdout") == subprocess.PIPE and kwargs.get("stderr") == subprocess.STDOUT
                            for _, kwargs in calls))
        for case in cases:
            self.assertIn(case + ": test", output)
        self.assertIn("SYNTHETIC_SECOND_OBSERVATION", output)

    def test_diagnostics_listing_failure_preserves_output_and_continues_next_case(self):
        cases, calls, output, error = self.diagnostic_scenario(listing_exit=101)
        self.assertIsNotNone(error)
        executed = [next(arg for arg in argv if arg.startswith("output::")) for argv, _ in calls if "--nocapture" in argv]
        self.assertEqual(executed, [cases[1]])
        self.assertIn("SYNTHETIC_LISTING_FAILURE", output)
        self.assertIn("SYNTHETIC_SECOND_OBSERVATION", output)

    def test_diagnostics_wrong_selector_or_partial_summary_remains_failure(self):
        for options in ({"listing_names": ["unrelated"]}, {"first_summary": "ok. 0 passed; 0 failed; 0 ignored;"}):
            with self.subTest(options=options):
                cases, calls, output, error = self.diagnostic_scenario(**options)
                self.assertIsNotNone(error)
                self.assertIn("SYNTHETIC_SECOND_OBSERVATION", output)

    def test_compiler_stdout_bytes_and_line_endings_are_preserved(self):
        fixture = toolchain_fixture()
        fixture["rustc_vv"] = fixture["rustc_vv"].replace("\n", "\r\n")
        with patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "stable"}), \
             patch.object(ci.subprocess, "check_output", side_effect=[fixture["rustc_vv"].encode(), fixture["cargo_v"].encode()]) as probe:
            self.assertEqual(ci.capture_toolchain(), fixture)
        self.assertEqual(probe.call_count, 2)
        self.assertTrue(all(call.kwargs["env"]["RUSTUP_AUTO_INSTALL"] == "0" for call in probe.call_args_list))

    def test_aggregate_never_claims_the_local_runner_compiler_built_tests(self):
        identity = identity_fixture()
        verified = {"producer_toolchain": toolchain_fixture(), "coverage": {"executed": 8}, "inputs": []}
        fake = SimpleNamespace(validate_aggregate=Mock(return_value=verified))
        with patch.dict(sys.modules, ci_fanout=fake), patch.object(ci.release_gate, "identity", return_value=identity), \
             patch.object(ci.release_gate, "Api", return_value=object()), \
             patch.object(ci.applicability, "record_toolchain", side_effect=AssertionError("Wrong compiler")), \
             redirect_stdout(io.StringIO()) as output:
            ci.aggregate("windows-2022")
        contract = ci.applicability.parse_contract(output.getvalue(), identity)
        self.assertEqual(contract["toolchain"], verified["producer_toolchain"])
        self.assertEqual(fake.validate_aggregate.call_count, 1)
        self.assertTrue((self.temp / "workspace-coverage.json").is_file())

    def test_incomplete_aggregate_emits_no_marker_or_success_receipt(self):
        fake = SimpleNamespace(validate_aggregate=Mock(side_effect=ValueError("missing eighth shard")))
        with patch.dict(sys.modules, ci_fanout=fake), patch.object(ci.release_gate, "identity", return_value=identity_fixture()), \
             patch.object(ci.release_gate, "Api", return_value=object()), redirect_stdout(io.StringIO()) as output:
            with self.assertRaisesRegex(ValueError, "eighth"):
                ci.aggregate("windows-2022")
        self.assertNotIn(ci.applicability.MARKER, output.getvalue())
        self.assertFalse((self.temp / "workspace-coverage.json").exists())

    def payload(self):
        stream = io.BytesIO()
        with zipfile.ZipFile(stream, "w") as archive:
            for name in ci.PAYLOAD_FILES:
                archive.writestr(name, b"synthetic:" + name.encode())
        raw = stream.getvalue()
        digest = "sha256:" + hashlib.sha256(raw).hexdigest()
        metadata = {"id": 71, "name": "workspace-payload-windows-2022-123456789-2", "expired": False,
                    "digest": digest, "workflow_run": {"id": 123456789}, "size_in_bytes": len(raw)}
        class Response(io.BytesIO):
            pass
        api = SimpleNamespace(token="SYNTHETIC-NOT-A-CREDENTIAL", get=Mock(return_value=metadata),
                              opener=SimpleNamespace(open=Mock(return_value=Response(raw))))
        return api, metadata, digest

    def test_payload_download_checks_api_identity_zip_digest_and_exact_layout(self):
        api, metadata, digest = self.payload()
        destination = self.temp / "payload"
        ci.download_payload(api, "windows-2022", 71, digest, destination)
        self.assertEqual({p.name for p in destination.iterdir()}, ci.PAYLOAD_FILES)
        self.assertEqual(api.get.call_count, 1)
        self.assertEqual(api.opener.open.call_count, 1)

    def test_cross_attempt_or_wrong_id_payload_is_refused_before_download(self):
        for field, value in (("id", 72), ("name", "workspace-payload-windows-2022-123456789-1"),
                             ("expired", True), ("digest", "sha256:" + "0" * 64),
                             ("workflow_run", {"id": 123456788}), ("size_in_bytes", ci.MAX_PAYLOAD_BYTES + 1)):
            with self.subTest(field=field):
                api, meta, digest = self.payload()
                meta[field] = value
                with self.assertRaises(ValueError):
                    ci.download_payload(api, "windows-2022", 71, digest, self.temp / field)
                api.opener.open.assert_not_called()


if __name__ == "__main__":
    unittest.main()
