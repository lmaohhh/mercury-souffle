"""Source-contract checks for the eight-shard graph, not native execution proof."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/pr-check-tests.yml"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def job_sources(source):
    # The workflow deliberately uses explicit top-level jobs, not YAML anchors or
    # generated child workflows. Syntax itself is checked by Actions/actionlint.
    body = source.split("\njobs:\n", 1)[1]
    rows = re.findall(r"(?ms)^  ([a-z_]+):\n(.*?)(?=^  [a-z_]+:\n|\Z)", body)
    require(len(rows) == len(dict(rows)), "Duplicate job key")
    return dict(rows)


def validate_workflow(source):
    jobs = job_sources(source)
    require(set(jobs) == {"build_ubuntu", "build_windows", "shards_ubuntu", "shards_windows", "workspace", "workspace_ubuntu"}, "Wrong workspace job graph")
    require("continue-on-error" not in source and "max-parallel:" not in source, "Shard execution may not hide failures or silently reduce fan-out")
    for key, value in (("RUSTUP_TOOLCHAIN", "stable"), ("RUSTFLAGS", "-C target-cpu=x86-64"),
                       ("RUSTDOCFLAGS", "-C target-cpu=x86-64"),
                       ("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS", "-C target-cpu=x86-64")):
        require(f"  {key}: {value}" in source.split("\njobs:\n", 1)[0].splitlines(), "Wrong portable compiler environment")
    for tag, label in (("ubuntu", "ubuntu-24.04"), ("windows", "windows-2022")):
        build, shard = jobs["build_" + tag], jobs["shards_" + tag]
        require(f"name: Workspace build ({label})\n" in build and "\n    needs:" not in build, "Producer must start independently")
        require(build.count(f"scripts/ci_workspace.py archive --os {label}") == 1, "Require exactly one archive-producing compilation")
        require(build.count("cargo +stable check --locked --workspace --features mercury-cliproxyapi-launcher/gateway") == 1, "Missing normal workspace check")
        require(build.count("cargo +stable test --locked --workspace --features mercury-cliproxyapi-launcher/gateway --doc --no-fail-fast") == 1, "Missing separate once-per-OS doctests")
        require(f"scripts/ci_workspace.py init --os {label}" in build and "rustup update stable" in build, "Missing resolved stable producer")
        require(build.index("scripts/ci_workspace.py init") < build.index("scripts/prepare-mcp-peer.py") < build.index("scripts/ci_workspace.py archive"), "Unsupported inputs must be rejected before compilation")
        require(build.index("id: ready") < build.index("Run the full workspace doctests separately"), "Late doctest failure may not suppress ready ordinary tests")
        require("!cancelled() && steps.compile.outcome == 'success'" in build, "Doctests must remain eligible after later producer failure")
        require("scripts/release_gate.py workspace --output" not in build and "ci_workspace.py aggregate" not in build, "Compile-only job cannot claim complete coverage")
        require(f"name: Workspace shard ({label}, ${{{{ matrix.shard }}}}/8)" in shard, "Wrong disjoint shard check name")
        require(f"    needs: build_{tag}\n" in shard and f"needs.build_{tag}.outputs.ready == 'true'" in shard,
                "Shards need their own ready payload, not an all-OS success barrier")
        require("fail-fast: false" in shard and "shard: [1, 2, 3, 4, 5, 6, 7, 8]" in shard, "Exactly eight shards required")
        require("Swatinem/rust-cache" not in shard and "rustup " not in shard and "cargo +stable " not in shard,
                "Execution shards must not rebuild Cargo targets")
        for command in (f"ci_workspace.py receive --os {label}", "--prebuilt", "--prebuilt-sha256",
                        f"ci_workspace.py run-shard --os {label} --index ${{{{ matrix.shard }}}}",
                        f"workspace-shard-evidence-{label}-${{{{ matrix.shard }}}}-${{{{ github.run_id }}}}-${{{{ github.run_attempt }}}}"):
            require(command in shard, "Missing runtime/partition/unique evidence command: " + command)
        recording = shard.split("- name: Bind raw execution report to this exact source and shard", 1)[1].split("      - ", 1)[0]
        require("!cancelled() && steps.execute.outcome != 'skipped'" in recording, "Raw failure JUnit must remain collectible")
        require("if: always()" in shard, "Failure evidence upload is required")
        for block in (build, shard):
            require("fetch-depth: 2" in block and "ref: ${{ github.sha }}" in block and "persist-credentials: false" in block,
                    "Exact checked-out source and ordered parents required")
            require("bash scripts/install-ci-nextest.sh" in block and "bun-version: 1.4.5" in block, "Missing pinned runtime tools")
    for key, tag, label in (("workspace", "windows", "windows-2022"),
                            ("workspace_ubuntu", "ubuntu", "ubuntu-24.04")):
        aggregate = jobs[key]
        require(f"    name: Workspace checks and tests ({label})" in aggregate.splitlines(),
                "Preserve real aggregate release-facing names")
        require(f"    needs: [build_{tag}, shards_{tag}]" in aggregate.splitlines(),
                "Aggregate must depend only on its own producer and eight shards")
        require("    if: ${{ !cancelled() && github.event.label.name == 'run-ci' }}" in aggregate.splitlines(),
                "Aggregate must inspect failed/incomplete upstream work")
        require(f"    runs-on: {label}" in aggregate.splitlines() and "strategy:" not in aggregate,
                "Exactly one aggregate per OS required")
        require(f"python -B scripts/ci_workspace.py aggregate --os {label}" in aggregate,
                "Only verified aggregation may emit applicability")
        require("actions: read" in aggregate and "checks: read" in aggregate and "fetch-depth: 2" in aggregate
                and "ref: ${{ github.sha }}" in aggregate and "persist-credentials: false" in aggregate,
                "Aggregate needs authenticated job/artifact/source metadata")
        require(f"name: workspace-test-evidence-{label}-${{{{ github.run_id }}}}-${{{{ github.run_attempt }}}}" in aggregate
                and "if: always()" in aggregate, "Aggregate failure diagnostics must remain OS-scoped and collectible")
    require("macos" not in source.lower() and "GITHUB_JOB" not in source,
            "No new macOS lane or spoofed job identity")
    require("scripts/release_gate.py workspace --output" not in source, "Unverified legacy emitter cannot bypass aggregation")
    return jobs


class EightShardWorkflow(unittest.TestCase):
    def setUp(self):
        self.source = WORKFLOW.read_text(encoding="utf-8")

    def test_aggregates_depend_only_on_own_os(self):
        jobs = job_sources(self.source)
        for key, tag in (("workspace_ubuntu", "ubuntu"), ("workspace", "windows")):
            with self.subTest(aggregate=key):
                self.assertIn(key, set(jobs), "Each OS requires its own aggregate job")
                needs = re.search(r"^    needs: (.+)$", jobs[key], re.MULTILINE)
                self.assertIsNotNone(needs)
                self.assertEqual(needs.group(1), f"[build_{tag}, shards_{tag}]")

    def test_real_workflow_preserves_complete_eight_shard_contract(self):
        jobs = validate_workflow(self.source)
        self.assertEqual(len(jobs), 6)
        self.assertEqual(sum(8 if key.startswith("shards_") else 1 for key in jobs), 20)

    def test_plan_reduction_or_extra_macos_or_hidden_failures_rejected(self):
        for old, new in (("shard: [1, 2, 3, 4, 5, 6, 7, 8]", "shard: [1, 2, 3, 4]"),
                         ("runs-on: windows-2022", "runs-on: macos-15"),
                         ("fail-fast: false", "fail-fast: true"),
                         ("timeout-minutes: 90", "continue-on-error: true\n    timeout-minutes: 90")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                validate_workflow(self.source.replace(old, new, 1))

    def test_compile_only_marker_or_wrong_aggregate_role_rejected(self):
        for old, new in (("name: Workspace checks and tests (windows-2022)", "name: All done"),
                         ("needs: [build_windows, shards_windows]", "needs: [build_windows]"),
                         ("scripts/ci_workspace.py record-build --os ubuntu-24.04", "scripts/release_gate.py workspace --output unsafe.json")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                validate_workflow(self.source.replace(old, new, 1))

    def test_cross_os_barriers_wrong_os_and_spoofed_job_rejected(self):
        for old, new in (
                ("needs: [build_ubuntu, shards_ubuntu]", "needs: [build_ubuntu, shards_ubuntu, shards_windows]"),
                ("needs: [build_windows, shards_windows]", "needs: [build_windows, shards_windows, build_ubuntu]"),
                ("aggregate --os ubuntu-24.04", "aggregate --os windows-2022"),
                ("name: Workspace checks and tests (ubuntu-24.04)", "name: Workspace checks and tests (windows-2022)"),
                ("  workspace_ubuntu:", "  workspace_linux:"),
                ("  workspace:", "  workspace_windows:"),
                ("      checks: read", "      checks: read\n      GITHUB_JOB: workspace")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                validate_workflow(self.source.replace(old, new, 1))

    def test_native_rebuild_in_a_consumer_is_rejected(self):
        at = self.source.index("  shards_ubuntu:")
        changed = self.source[:at] + self.source[at:].replace("run: bash scripts/install-ci-nextest.sh", "run: cargo +stable test --workspace", 1)
        with self.assertRaises(ValueError):
            validate_workflow(changed)

    def test_install_helper_retains_both_exact_nextest_release_checksums(self):
        script = (ROOT / "scripts/install-ci-nextest.sh").read_text(encoding="utf-8")
        self.assertIn("cargo-nextest-0.9.154", script)
        for digest in ("f87b8ed439cdcee1a9d623a9535babf964ab02854904c8a25380d8bded267b40",
                       "4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31"):
            self.assertIn(digest, script)
        self.assertLess(script.index("sha256sum -c -"), script.index("tar -xzf"))


if __name__ == "__main__":
    unittest.main()
