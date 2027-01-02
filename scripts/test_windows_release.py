#!/usr/bin/env python3
"""Offline release metadata and synthetic Windows artifact contract checks."""
from pathlib import Path
import hashlib
import plistlib
import runpy
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]


class ReleaseMetadata(unittest.TestCase):
    def test_workspace_and_bundle_versions_agree(self):
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        version = manifest["workspace"]["package"]["version"]
        lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
        applications = {}
        for path in (ROOT / "crates").rglob("Cargo.toml"):
            package = tomllib.loads(path.read_text(encoding="utf-8")).get("package", {})
            if package.get("version") == {"workspace": True}:
                applications[package["name"]] = version
        local = {p["name"]: p["version"] for p in lock["package"]
                 if "source" not in p and p["name"] in applications}
        self.assertEqual(local, applications)
        with (ROOT / "packaging/macos/Info.plist").open("rb") as source:
            self.assertEqual(plistlib.load(source)["CFBundleShortVersionString"], version)


class WorkflowContract(unittest.TestCase):
    def test_stable_update_failure_cannot_be_hidden_by_version_logging(self):
        import os
        import re
        import shutil
        bash = shutil.which("bash")
        if os.name == "nt" and (git := shutil.which("git")):
            root = Path(git).resolve().parent
            bash = next((str(p) for p in (root / "bash.exe", root.parent / "bin/bash.exe") if p.is_file()), bash)
        self.assertIsNotNone(bash, "Bash is required for the CI shell contract")
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            source = path.read_text(encoding="utf-8")
            for step in re.split(r"(?m)^      - ", source)[1:]:
                if "rustup update stable" not in step or "rustc -vV" not in step:
                    continue
                with self.subTest(workflow=path.name, step=step.splitlines()[0]):
                    if "shell: pwsh" in step:
                        lines = step.splitlines()
                        update = next(i for i, line in enumerate(lines) if "rustup update stable" in line)
                        self.assertIn("$LASTEXITCODE", lines[update + 1])
                        continue
                    self.assertIn("shell: bash", step, "multiline setup needs an explicit fail-fast shell")
                    body = step.split("run: |\n", 1)[1]
                    body = "\n".join(line[10:] for line in body.splitlines() if line.startswith("          "))
                    stubs = "rustup() { return 73; }; rustc() { return 0; }; cargo() { return 0; }; "
                    result = subprocess.run([bash, "--noprofile", "--norc", "-e", "-o", "pipefail", "-c", stubs + body],
                                            capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode, 73, result.stdout + result.stderr)

    def test_future_builds_select_rolling_stable_not_the_runner_default(self):
        import re
        toolchain_path = ROOT / "rust-toolchain.toml"
        self.assertTrue(toolchain_path.is_file(), "the repository must select rolling stable")
        toolchain = tomllib.loads(toolchain_path.read_text(encoding="utf-8"))
        self.assertEqual(toolchain["toolchain"]["channel"], "stable")
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            source = path.read_text(encoding="utf-8")
            if not re.search(r"\b(?:cargo|rustc|rustup) ", source):
                continue
            with self.subTest(workflow=path.name):
                self.assertRegex(source, r"(?m)^env:\n(?:  [^\n]*\n)*?  RUSTUP_TOOLCHAIN: stable$")
                self.assertTrue("rustup update stable" in source or
                                "rustup toolchain install stable" in source)
        docker = (ROOT / "Dockerfile").read_text(encoding="utf-8")
        self.assertIn("FROM rust:bookworm AS builder", docker)
        self.assertNotRegex(docker, r"FROM rust:\d")

    def test_zen4_release_reuses_pr_workspace_tests_not_another_dev_suite(self):
        source = (ROOT / ".github/workflows/zen4-windows.yml").read_text(encoding="utf-8")
        for test_only in ("cargo +stable check --locked --workspace", "cargo +stable test --locked --workspace",
                          "scripts/prepare-mcp-peer.py", "scripts/test_prepare_mcp_peer.py",
                          "warlock-test", "MERCURY_TEST_DESKTOP_EXE"):
            with self.subTest(test_only=test_only):
                self.assertNotIn(test_only, source)
        for retained in ("rustup update stable", "rustup target add --toolchain stable x86_64-pc-windows-msvc",
                         "scripts/python-runtime.ps1", "scripts/test_windows_release.py",
                         "scripts/test_cua_payload.py", "scripts/test_release_publication.py",
                         "cargo build --locked -p mercury-python-host", "scripts/package-windows.ps1",
                         "MERCURY_PYTHON_PROBE_HOST:", "-CheckOnly", "scripts/stage-windows-release.py",
                         "scripts/publish-windows-release.py"):
            with self.subTest(retained=retained):
                self.assertIn(retained, source)
        self.assertNotIn("Swatinem/rust-cache@", source)
        self.assertNotIn("already compiled for the workspace tests", source)
        payload = source.split("- name: Build the Zen 4 installer payload", 1)[1].split("      - ", 1)[0]
        self.assertEqual(source.count("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: -C target-cpu=znver4"), 1)
        self.assertIn("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: -C target-cpu=znver4", payload)
        pr = (ROOT / ".github/workflows/pr-check-tests.yml").read_text(encoding="utf-8")
        for command in ("cargo +stable check --locked --workspace --features mercury-cliproxyapi-launcher/gateway",
                        "cargo +stable test --locked --workspace --features mercury-cliproxyapi-launcher/gateway --no-run",
                        "cargo +stable nextest list --locked --workspace --features mercury-cliproxyapi-launcher/gateway",
                        "cargo +stable nextest run --locked --workspace --features mercury-cliproxyapi-launcher/gateway",
                        "cargo +stable test --locked --workspace --features mercury-cliproxyapi-launcher/gateway --doc --no-fail-fast",
                        "--retries 0 --no-tests fail", "--junit target/nextest/ci/junit.xml"):
            self.assertIn(command, pr)

    def test_workspace_applicability_matches_executed_pr_recipe(self):
        import workspace_applicability as applicability
        pr = (ROOT / ".github/workflows/pr-check-tests.yml").read_text(encoding="utf-8")
        flat = " ".join(pr.split())
        for command in (applicability.CHECK_COMMAND, applicability.COMPILE_COMMAND,
                        applicability.LIST_COMMAND, applicability.RUN_COMMAND, applicability.DOCTEST_COMMAND):
            self.assertIn(" ".join(command), flat)
        self.assertIn("          fetch-depth: 2", pr)
        self.assertIn("scripts/release_gate.py workspace", pr)
        self.assertLess(pr.index("scripts/release_gate.py workspace-inputs"),
                        pr.index("scripts/prepare-mcp-peer.py"))
        self.assertLess(pr.index("Run the full workspace doctests separately"),
                        pr.index("scripts/release_gate.py workspace --output"))
        for name, value in applicability.PORTABLE_ENV.items():
            self.assertIn(f"{name}: {value}", pr)
        release = (ROOT / ".github/workflows/zen4-windows.yml").read_text(encoding="utf-8")
        self.assertIn("--match-workspace-toolchain", release)

    def test_release_downloads_use_manifest_derived_staging(self):
        for workflow in ("zen4-windows.yml", "build.yml"):
            with self.subTest(workflow=workflow):
                source = (ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8")
                self.assertIn("scripts/stage-windows-release.py", source)
                self.assertIn("--target-cpu znver4", source)
                self.assertIn("steps.windows_release.outputs.artifact_name", source)
                self.assertIn("path: dist/release/*", source)
                self.assertIn("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: -C target-cpu=znver4", source)

    def test_tag_checks_override_tuned_default_with_portable_execution(self):
        import re
        source = (ROOT / ".github/workflows/build.yml").read_text(encoding="utf-8")
        build = source.split("\n  build:\n", 1)[1].split("\n  mutants:\n", 1)[0]
        steps = re.split(r"(?m)^      - ", build)[1:]
        for signature in (
            "cargo check --locked --workspace --features mercury-cliproxyapi-launcher/gateway",
            "cargo +stable build --locked -p mercury-desktop --bin mercury",
            "cargo test --locked --workspace --features mercury-cliproxyapi-launcher/gateway --no-fail-fast",
            "cargo build --locked -p mercury-gateway --bin mercury-gateway -p mercury-engine --example composer_classifier",
        ):
            with self.subTest(signature=signature):
                selected = [step for step in steps if signature in step]
                self.assertEqual(len(selected), 1)
                self.assertIn("\n        env:\n", selected[0])
                self.assertIn("          CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: -C target-cpu=x86-64\n", selected[0])
        self.assertIn("      CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: -C target-cpu=znver4\n", build)

    def test_cua_identity_checkout_includes_merge_parents(self):
        # A depth-one checkout makes git show --format=%P return no parents.
        source = (ROOT / ".github/workflows/cua-check.yml").read_text(encoding="utf-8")
        steps = source.split("\n    steps:\n", 1)[1].split("\n      - ")
        checkouts = [step for step in steps if "uses: actions/checkout@" in step]
        emitters = [step for step in steps if "scripts/release_gate.py identity --output" in step]
        self.assertEqual((len(checkouts), len(emitters)), (1, 1))
        self.assertLess(steps.index(checkouts[0]), steps.index(emitters[0]))
        self.assertIn("          persist-credentials: false", checkouts[0].splitlines())
        depths = [line.split(":", 1)[1].strip() for line in checkouts[0].splitlines()
                  if line.startswith("          fetch-depth:")]
        self.assertEqual(len(depths), 1, "checkout must fetch the tested commit's parents")
        self.assertTrue(depths[0].isdecimal() and int(depths[0]) != 1, depths)

    def test_cua_supplier_token_is_scoped_to_each_staging_step(self):
        import re
        for workflow in ("cua-check.yml", "cua-installer.yml", "zen4-windows.yml"):
            with self.subTest(workflow=workflow):
                source = (ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8")
                steps = re.split(r"(?m)^      - ", source)[1:]
                staging = [s for s in steps if "run: ./scripts/package-windows.ps1" in s
                           or "./scripts/package-windows.ps1 -CuaCheckOnly" in s]
                self.assertEqual(len(staging), 1)
                self.assertIn("          MERCURY_CUA_GITHUB_TOKEN: ${{ github.token }}", staging[0])
                self.assertEqual(source.count("MERCURY_CUA_GITHUB_TOKEN:"), 1)

    def test_large_release_proof_uses_runner_event_file_not_windows_environment(self):
        for name in ("zen4-windows.yml", "cua-installer.yml"):
            with self.subTest(workflow=name):
                source = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
                self.assertNotIn("RELEASE_GATE_JSON:", source)
                self.assertIn("      release_gate_json:", source)
                self.assertIn("scripts/release_gate.py gate", source)
        gate_source = (ROOT / "scripts/release_gate.py").read_text(encoding="utf-8")
        self.assertIn('os.environ["GITHUB_EVENT_PATH"]', gate_source)
        publisher = (ROOT / "scripts/publish-windows-release.py").read_text(encoding="utf-8")
        self.assertIn("proof_bytes = release_proof_bytes()", publisher)

    def test_matched_performance_is_manual_only_and_not_run_ci(self):
        source = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        triggers = source.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertEqual([line.strip() for line in triggers.splitlines() if line.strip()], ["workflow_dispatch:"])
        self.assertNotIn("run-ci", source)
        self.assertNotIn("github.event.pull_request", source)
        self.assertIn("group: cua-wrapper-perf-${{ github.run_id }}", source)
        self.assertIn("cancel-in-progress: false", source)
        condition = source.split("    if: >-\n", 1)[1].split("    runs-on:", 1)[0]
        self.assertEqual(" ".join(condition.split()),
            "github.repository == 'lmaohhh/mercury-souffle' && github.event_name == 'workflow_dispatch'")
        self.assertIn("CANDIDATE_SHA: ${{ github.sha }}", source)
        self.assertIn("ref: ${{ github.sha }}", source)
        self.assertNotIn("continue-on-error", source)

    def test_matched_suite_uses_pinned_archive_and_all_mechanism_suites(self):
        text = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        checks = text.split("- name: Check the native fixture and matched supervisor mechanisms", 1)[1].split("- name:", 1)[0]
        self.assertIn("fetch-depth: 0", text)
        self.assertIn("git --no-replace-objects archive --format=tar", checks)
        self.assertIn("aefd73e97b35ac14609ce793649243578d1956ba -- crates/gateway/src/cua.rs crates/engine/src/mcp.rs", checks)
        self.assertIn("$env:MERCURY_CUA_TEST_BASE_ARCHIVE", checks)
        commands = [line.strip() for line in checks.splitlines() if line.strip()]
        for script in ('scripts/test_prepare_mcp_peer.py', 'scripts/test_cua_wrapper_perf_build.py', 'scripts/test_cua_wrapper_perf_deadline.py', 'scripts/test_cua_wrapper_perf.py',
                       'scripts/test_cua_wrapper_perf_accounting.py', 'scripts/test_cua_wrapper_perf_evidence.py', 'scripts/test_cua_wrapper_perf_ownership.py'):
            with self.subTest(script=script):
                command = "& $env:PYO3_PYTHON -B " + script
                self.assertEqual(commands.count(command), 1)
                self.assertIn("if ($LASTEXITCODE -ne 0) { throw", commands[commands.index(command) + 1])
        self.assertLess(checks.index("git --no-replace-objects archive"), checks.index("scripts/test_cua_wrapper_perf.py"))
        self.assertLess(text.index(checks), text.index("--stage build"))

    def test_matched_native_probes_fail_fast_before_ordinary_compilation(self):
        text = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        steps = [s.strip() for s in text.splitlines() if s.strip()]
        probe = '& $env:PYO3_PYTHON -B scripts/cua_wrapper_perf.py --_preflight-check "$env:PROBE_ROOT"'
        self.assertEqual(steps.count(probe), 1)
        self.assertIn("if ($LASTEXITCODE -ne 0) { throw", steps[steps.index(probe) + 1])
        self.assertLess(text.index(probe), text.index("cargo +stable test"))
        self.assertLess(text.index(probe), text.index("--stage build"))
        self.assertLess(text.index("--stage build"), text.index("--stage measure"))
        self.assertLess(text.index("--stage measure"), text.index("--stage verify"))

    def test_failed_early_job_probe_has_a_public_receipt_without_private_files(self):
        source = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        probe = source.split("- name: Exercise Windows Job supervision", 1)[1].split("- name:", 1)[0]
        upload = source.split("uses: actions/upload-artifact@", 1)[1]
        receipt = "cua-preflight-failure.json"
        self.assertIn("${{ runner.temp }}/" + receipt, upload)
        self.assertNotIn("PROBE_ROOT", upload)
        self.assertNotIn("cua-probes-", upload)
        self.assertIn("if-no-files-found: error", upload)
        self.assertIn("[System.IO.FileMode]::CreateNew", probe)
        self.assertIn("Join-Path $env:RUNNER_TEMP '" + receipt + "'", probe)
        self.assertIn('\'{"stage":"preflight","status":"failed"}\'', probe)
        self.assertLess(probe.index("if ($LASTEXITCODE -ne 0)"), probe.index(receipt))
        self.assertLess(probe.index(receipt), probe.index("throw 'Windows Job preflight failed"))

    def test_failed_mechanisms_leave_a_fixed_public_marker_before_inventories(self):
        source = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        checks = source.split("- name: Check the native fixture and matched supervisor mechanisms", 1)[1].split("- name:", 1)[0]
        self.assertIn("id: mechanisms", checks)
        self.assertNotIn("continue-on-error", checks)
        condition = "if: failure() && steps.mechanisms.outcome == 'failure'"
        self.assertEqual(source.count(condition), 1)
        marker = source.split(condition, 1)[1].split("- name:", 1)[0]
        self.assertLess(source.index(checks), source.index(condition))
        self.assertLess(source.index(condition), source.index("uses: actions/upload-artifact@"))
        receipt = "cua-preflight-failure.json"
        self.assertIn("Join-Path $env:RUNNER_TEMP '" + receipt + "'", marker)
        self.assertIn("[System.IO.FileMode]::CreateNew", marker)
        self.assertIn('[Text.Encoding]::UTF8.GetBytes(\'{"stage":"mechanisms","status":"failed"}\')', marker)
        self.assertIn("$file.Write($bytes, 0, $bytes.Length)", marker)
        self.assertNotIn("PERF_OUTPUT", marker)
        self.assertNotIn("PROBE_ROOT", marker)
        self.assertNotIn("MERCURY_CUA_TEST_BASE_ARCHIVE", marker)
        upload = source.split("uses: actions/upload-artifact@", 1)[1]
        self.assertIn("${{ runner.temp }}/" + receipt, upload)
        self.assertIn("if-no-files-found: error", upload)

    def test_matched_perf_exports_the_complete_safe_results_layout(self):
        import fnmatch
        import re
        source = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        self.assertEqual(source.count("uses: actions/upload-artifact@"), 1)
        upload = source.split("uses: actions/upload-artifact@", 1)[1]
        paths = re.search(r"(?m)^          path: \|\n((?:^            [^\n]*\n)+)", upload)
        self.assertIsNotNone(paths)
        marker = "${{ env.PERF_OUTPUT }}/"
        patterns = [line.strip()[len(marker):] for line in paths.group(1).splitlines()
                    if line.strip().startswith(marker)]
        public = {"build.json", "results/run.json", "results/events.jsonl", "results/rows.jsonl",
                  "results/allocations.jsonl", "results/calibration.json", "results/cleanup.jsonl",
                  "results/summary.json", "results/console.jsonl", "results/peer-evidence.json"}
        failures = {"results/failure.json", "results/failure-event.json", "results/hard-deadline.json"}
        forbidden = {"untrusted.json", "static/inputs/native-peer.exe", "static/sources/raw.json",
                     "measure-private/worker/reply.template", "measure-private/worker/wire.jsonl",
                     "results/private/raw.json", "results/build/target/program.exe"}
        def included(path):
            parts = path.split("/")
            return any(len(parts) == len(pattern.split("/"))
                       and all(fnmatch.fnmatchcase(part, pat) for part, pat in zip(parts, pattern.split("/")))
                       for pattern in patterns)
        selected = {path for path in public | failures | forbidden if included(path)}
        self.assertEqual(selected, public | failures)
        self.assertEqual(set(patterns), {"build.json", "results/*.json", "results/*.jsonl"})
        self.assertIn("${{ runner.temp }}/cua-mcp-inventory.txt", upload)
        self.assertIn("${{ runner.temp }}/cua-wrapper-inventory.txt", upload)
        self.assertIn("if-no-files-found: error", upload)
        self.assertIn("retention-days: 14", upload)

    def test_cua_paths_are_bound_on_the_runner_before_use(self):
        import re
        for name in ("cua-check.yml", "cua-wrapper-perf.yml"):
            with self.subTest(workflow=name):
                source = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
                job, steps = source.split("\n    steps:\n", 1)
                # The runner context is available in steps, not jobs.<job_id>.env.
                self.assertNotRegex(job, r"\$\{\{\s*runner\.")
                setup, _ = steps.split("rustup update stable", 1)
                self.assertIn('"CARGO_HOME=$env:RUNNER_TEMP/c" >> $env:GITHUB_ENV', setup)
                if name == "cua-check.yml":
                    self.assertIn('"CARGO_TARGET_DIR=$env:RUNNER_TEMP/cua-probe-target" >> $env:GITHUB_ENV', setup)
                    self.assertIn('$env:CARGO_TARGET_DIR/debug/examples/cua_check.exe', steps)
                else:
                    consumers = [step for step in re.split(r"(?m)^      - ", steps)
                                 if "$env:PERF_OUTPUT" in step or "env.PERF_OUTPUT" in step]
                    self.assertEqual(len(consumers), 4)  # Build, measure, verify, always-upload.
                    for step in consumers:
                        self.assertIn("\n        env:\n          PERF_OUTPUT: ${{ runner.temp }}/cua-wrapper-perf-${{ github.run_id }}-${{ github.run_attempt }}\n", step)

    def test_matched_checkout_and_archives_preserve_overlay_bytes(self):
        source = (ROOT / ".github/workflows/cua-wrapper-perf.yml").read_text(encoding="utf-8")
        job, steps = source.split("\n    steps:\n", 1)
        # The manifest binds the original bytes. Do not adjust a hash after CRLF conversion.
        settings = [line.strip() for line in job.splitlines() if line.startswith("      GIT_CONFIG_")]
        self.assertEqual(settings, ["GIT_CONFIG_COUNT: '1'", "GIT_CONFIG_KEY_0: core.autocrlf",
                                    "GIT_CONFIG_VALUE_0: 'false'"])
        self.assertNotIn("GIT_CONFIG_", steps, "checkout and both archives need the same Git settings")
        self.assertNotIn("git config --global", steps)

    def test_release_gate_changes_select_all_path_filtered_native_proofs(self):
        # Gate edits must run the native jobs whose checkout receipts they validate.
        for name in ('discord-delivery.yml', 'native-catalog.yml', 'terminal-resolve.yml'):
            with self.subTest(workflow=name):
                text = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
                paths = text.split("\n  pull_request:\n    paths:\n", 1)[1].splitlines()
                patterns = []
                for line in paths:
                    if not line.startswith("      - "):
                        break
                    patterns.append(line.removeprefix("      - "))
                self.assertIn("scripts/release_gate.py", patterns)

    def test_windows_notices_remain_advisory(self):
        package = (ROOT / "scripts/package-windows.ps1").read_text(encoding="utf-8")
        self.assertIn('"$root/Mercury.exe" --no-verify', package)
        self.assertIn('Write-Warning "Notice staging exited', package)
        build = (ROOT / ".github/workflows/build.yml").read_text(encoding="utf-8")
        notice_step = build.split("- name: Verify release license and source notices", 1)[1].split("      - ", 1)[0]
        self.assertIn("if: runner.os == 'Linux' && github.event_name == 'pull_request'", notice_step)
        self.assertNotIn("runner.os == 'Windows'", notice_step)

    def test_installer_updater_and_publisher_keep_required_compatibility_names(self):
        updater = (ROOT / "crates/desktop/src/updates.rs").read_text(encoding="utf-8")
        self.assertIn('("windows", "x86_64") => "Mercury-windows-AMD64-setup.exe"', updater)
        installer = (ROOT / "packaging/windows/mercury.iss").read_text(encoding="utf-8")
        self.assertIn("AppId={{6C0B1F4E-5B1D-4C57-9E0C-6E6F7C1D2A90}", installer)
        self.assertIn("OutputBaseFilename=Mercury-windows-AMD64-setup", installer)
        cua = (ROOT / ".github/workflows/cua-installer.yml").read_text(encoding="utf-8")
        publisher = (ROOT / ".github/workflows/cachyos-v3.yml").read_text(encoding="utf-8")
        self.assertIn("name: Mercury-CUA-Windows-Installer", cua)
        self.assertIn('--name Mercury-CUA-Windows-Installer --dir', publisher)
        self.assertIn('tag="souffle-test-$version"', publisher)
        self.assertIn('tomllib.loads(Path("Cargo.toml").read_text())', publisher)
        self.assertIn('$RUNNER_TEMP/windows/Mercury-windows-AMD64-setup.exe', publisher)


class WindowsReleaseStaging(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="mercury-release-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.dist = self.root / "dist with spaces"
        self.dist.mkdir()
        self.manifest = self.root / "Cargo.toml"
        self.manifest.write_text('[workspace.package]\nversion = "1.2.3"\n', encoding="utf-8")
        self.installer = self.dist / "Mercury-windows-AMD64-setup.exe"
        self.installer.write_bytes(b"synthetic installer bytes, never executed\n")
        self.portable = self.dist / "Mercury-windows-AMD64.zip"
        with zipfile.ZipFile(self.portable, "w") as archive:
            archive.writestr("Mercury/Mercury.exe", b"synthetic portable bytes, never executed")
        self.tool = runpy.run_path(str(ROOT / "scripts/stage-windows-release.py"))
        self.commit = "a" * 40
        self.legacy_installer = "Hermes-windows-AMD64-setup.exe"

    def stage(self, **overrides):
        arguments = dict(manifest=self.manifest, dist=self.dist, target_cpu="znver4",
                         commit=self.commit, run_id="123")
        arguments.update(overrides)
        return self.tool["stage_release"](**arguments)

    def test_versioned_files_hashes_provenance_and_updater_alias(self):
        original = {p.name: p.read_bytes() for p in self.dist.iterdir()}
        result = self.stage()
        prefix = "Mercury-1.2.3-windows-x86_64-znver4"
        self.assertEqual(result["artifact_name"], prefix)
        output = self.dist / "release"
        names = {prefix + "-setup.exe", prefix + ".zip", prefix + "-SHA256SUMS.txt",
                 prefix + "-BUILD-INFO.txt", "Mercury-windows-AMD64-setup.exe", self.legacy_installer}
        self.assertEqual({p.name for p in output.iterdir()}, names)
        self.assertEqual((output / (prefix + "-setup.exe")).read_bytes(), original[self.installer.name])
        self.assertEqual((output / self.installer.name).read_bytes(), original[self.installer.name])
        self.assertEqual((output / self.legacy_installer).read_bytes(), original[self.installer.name])
        self.assertEqual((output / (prefix + ".zip")).read_bytes(), original[self.portable.name])
        with zipfile.ZipFile(output / (prefix + ".zip")) as archive:
            self.assertEqual(archive.namelist(), ["Mercury/Mercury.exe"])
        sums = dict(line.split("  ", 1)[::-1] for line in
                    (output / (prefix + "-SHA256SUMS.txt")).read_text(encoding="utf-8").splitlines())
        self.assertEqual(set(sums), names - {prefix + "-SHA256SUMS.txt"})
        for name, expected in sums.items():
            self.assertEqual(hashlib.sha256((output / name).read_bytes()).hexdigest(), expected)
        info = dict(line.split("=", 1) for line in
                    (output / (prefix + "-BUILD-INFO.txt")).read_text(encoding="utf-8").splitlines())
        self.assertEqual(info, dict(version="1.2.3", commit=self.commit, run_id="123",
            target="x86_64-pc-windows-msvc", target_cpu="znver4", profile="release",
            installer=prefix + "-setup.exe", portable=prefix + ".zip",
            installer_sha256=sums[prefix + "-setup.exe"], portable_sha256=sums[prefix + ".zip"],
            updater_installer="Mercury-windows-AMD64-setup.exe", legacy_updater_installer=self.legacy_installer))
        self.assertEqual({p.name: p.read_bytes() for p in self.dist.iterdir() if p.is_file()}, original)

    def test_actual_application_manifest_sets_download_names(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
        result = self.stage(manifest=ROOT / "Cargo.toml")
        self.assertEqual(result["artifact_name"], f"Mercury-{version}-windows-x86_64-znver4")

    def test_baseline_cpu_does_not_claim_zen4(self):
        result = self.stage(target_cpu="x86-64")
        self.assertEqual(result["artifact_name"], "Mercury-1.2.3-windows-x86_64")
        self.assertIn("target_cpu=x86-64\n", (self.dist / "release" /
            "Mercury-1.2.3-windows-x86_64-BUILD-INFO.txt").read_text(encoding="utf-8"))

    def test_manifest_drives_prerelease_and_future_version(self):
        self.manifest.write_text('[workspace.package]\nversion = "9.10.11-rc.2+test"\n', encoding="utf-8")
        self.assertEqual(self.stage()["artifact_name"], "Mercury-9.10.11-rc.2+test-windows-x86_64-znver4")

    def test_missing_or_empty_payload_is_rejected_before_output(self):
        for payload in (self.installer, self.portable):
            original = payload.read_bytes()
            for missing in (True, False):
                with self.subTest(payload=payload.name, missing=missing):
                    if missing:
                        payload.unlink()
                    else:
                        payload.write_bytes(b"")
                    with self.assertRaisesRegex(ValueError, "Missing or empty"):
                        self.stage()
                    self.assertFalse((self.dist / "release").exists())
                    payload.write_bytes(original)

    def test_existing_release_directory_is_not_overwritten(self):
        output = self.dist / "release"
        output.mkdir()
        marker = output / "keep.txt"
        marker.write_bytes(b"do not overwrite")
        with self.assertRaisesRegex(ValueError, "already exists"):
            self.stage()
        self.assertEqual(marker.read_bytes(), b"do not overwrite")

    def test_invalid_identity_is_rejected(self):
        for override in (dict(target_cpu="native"), dict(commit="bad"),
                         dict(commit=self.commit + "\n"), dict(run_id="123\nartifact_name=bad")):
            with self.subTest(override=override), self.assertRaises(ValueError):
                self.stage(**override)
            self.assertFalse((self.dist / "release").exists())

    def test_invalid_or_missing_manifest_version_is_rejected(self):
        for source in ('[workspace.package]\nversion = "../1.2.3"\n',
                       '[workspace.package]\n', '[workspace.package]\nversion = 123\n'):
            self.manifest.write_text(source, encoding="utf-8")
            with self.subTest(source=source), self.assertRaises(ValueError):
                self.stage()
            self.assertFalse((self.dist / "release").exists())

    def test_failed_copy_leaves_no_release_or_partial_stage(self):
        with patch("shutil.copyfile", side_effect=OSError("synthetic copy failure")):
            with self.assertRaisesRegex(OSError, "synthetic copy failure"):
                self.stage()
        self.assertEqual({p.name for p in self.dist.iterdir()}, {self.installer.name, self.portable.name})

    def test_cli_writes_real_github_outputs_without_building(self):
        github_output = self.root / "github-output.txt"
        command = [sys.executable, "-B", str(ROOT / "scripts/stage-windows-release.py"),
                   "--manifest", str(self.manifest), "--dist", str(self.dist),
                   "--target-cpu", "znver4", "--commit", self.commit, "--run-id", "123",
                   "--github-output", str(github_output)]
        result = subprocess.run(command, capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        outputs = dict(line.split("=", 1) for line in github_output.read_text(encoding="utf-8").splitlines())
        self.assertEqual(outputs, {"version": "1.2.3", "artifact_name": "Mercury-1.2.3-windows-x86_64-znver4"})
        self.assertIn("SHA256SUMS.txt", result.stdout)


class CuaPackagingContract(unittest.TestCase):
    def test_atomic_new_pin_and_preproduction_boundary(self):
        package = (ROOT / "scripts/package-windows.ps1").read_text(encoding="utf-8")
        self.assertNotIn('"0.76.3"', package, "old payload pin must not reach production")
        self.assertIn("CuaCheckOnly", package)
        self.assertLess(package.index("if ($CuaCheckOnly)"), package.index("cargo build"))
        self.assertIn("stage-cua-windows.ps1", package)

    def test_release_jobs_checkout_only_the_dispatch_sha(self):
        for name, count in (("cua-installer.yml", 2), ("zen4-windows.yml", 3)):
            source = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
            jobs = source.split("\n    steps:\n")[1:]
            with self.subTest(workflow=name):
                self.assertEqual(len(jobs), count)
                self.assertEqual(source.count("uses: actions/checkout@"), count)
                self.assertIn("github.ref == 'refs/heads/main'", source)
            for index, job in enumerate(jobs):
                with self.subTest(workflow=name, checkout=index):
                    checkout, _, following = job.partition("\n      - ")
                    self.assertTrue(checkout.startswith("      - uses: actions/checkout@"))
                    self.assertEqual([line.strip() for line in checkout.splitlines()[1:]],
                                     ["with:", "ref: ${{ github.sha }}", "persist-credentials: false"])
                    if index:
                        check = following.split("\n      - ", 1)[0]
                        self.assertIn("REVIEWED_COMMIT: ${{ needs.gate.outputs.commit }}", check)
                        self.assertIn("REVIEWED_TREE: ${{ needs.gate.outputs.tree }}", check)
                        self.assertIn('test "$(git rev-parse HEAD)" = "$GITHUB_SHA"', check)
                        self.assertIn('test "$GITHUB_SHA" = "$REVIEWED_COMMIT"', check)
                        self.assertIn('test "$(git rev-parse HEAD^{tree})" = "$REVIEWED_TREE"', check)

    def test_production_is_opt_in_and_checkonly_is_independent(self):
        for name in ("cua-installer.yml", "zen4-windows.yml"):
            source = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
            self.assertNotIn("  push:", source)
            self.assertIn("default: false", source)
            self.assertIn("needs: gate", source)
            self.assertIn("inputs.production", source)
            self.assertIn("release_gate.py", source)
        source = (ROOT / ".github/workflows/cua-check.yml").read_text(encoding="utf-8")
        self.assertIn("-CuaCheckOnly", source)
        self.assertIn("--example cua_check", source)
        self.assertNotIn("smoke-windows.ps1", source)
        self.assertNotIn("contents: write", source)
        self.assertNotIn("needs: gate", source)


if __name__ == "__main__":
    unittest.main()
