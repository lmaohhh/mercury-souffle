#!/usr/bin/env python3
"""Source-only regressions for Mercury's owner-deferred macOS CI lane."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"


def workflow(name):
    return (WORKFLOWS / name).read_text(encoding="utf-8")


class SupportedCIPlatforms(unittest.TestCase):
    def test_tinyasr_retains_windows_and_linux_without_a_macos_leg(self):
        text = workflow("tinyasr-checks.yml")
        matrices = re.findall(r"^\s+os: \[([^\]]+)\]$", text, re.MULTILINE)
        self.assertEqual(matrices, ["ubuntu-24.04, windows-2022"])
        self.assertIn("fail-fast: false", text)

    def test_no_workflow_selects_or_reports_a_macos_runner(self):
        findings = []
        for path in sorted(WORKFLOWS.glob("*.yml")):
            for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                if re.search(r"\bmacos-\d+\b|\bbuild-macos\b|needs\.lint\.outputs\.macos", line):
                    findings.append(f"{path.name}:{number}: {line.strip()}")
        self.assertEqual(findings, [], "Deferred macOS must not retain a runner or success reporter")

    def test_legacy_build_keeps_real_supported_jobs_in_the_aggregate(self):
        text = workflow("build.yml")
        self.assertIn("needs: [lint, build, rust-only, bot-screen, mutants]", text)
        self.assertIn("for os in ubuntu-24.04 windows-2022; do", text)
        self.assertNotIn("scripts/needs-macos.sh", text)
        self.assertNotIn("steps.platforms.outputs", text)
        self.assertIn("'[\"ubuntu-24.04\",\"windows-2022\"]'", text)
        self.assertIn("'[\"windows-2022\"]'", text)

    def test_imported_mutation_plan_is_limited_to_supported_platforms(self):
        text = workflow("build.yml")
        self.assertIn('map(select(.os == "ubuntu-24.04" or .os == "windows-2022"))', text)
        self.assertNotIn("matrix.os == 'macos-", text)

    def test_manual_prerelease_does_not_require_missing_macos_artifacts(self):
        text = workflow("daily-prerelease.yml")
        self.assertIn("--name Mercury-Linux --name Mercury-Windows", text)
        self.assertIn("for platform in Linux Windows; do", text)
        self.assertNotIn("Mercury-macOS", text)
        self.assertNotIn("macOS.dmg", text)
        self.assertNotIn("macOS.zip", text)
        self.assertIn("test -s", text)

    def test_platform_regressions_run_in_the_standards_lane(self):
        self.assertIn("python -B scripts/test_platform_scope.py", workflow("standards.yml"))

    def test_zen4_source_and_payload_gates_are_not_replaced_by_deferral(self):
        text = workflow("zen4-windows.yml")
        self.assertIn("runs-on: windows-2022", text)
        self.assertIn("--match-workspace-toolchain", text)
        self.assertIn("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: -C target-cpu=znver4", text)
        self.assertIn("scripts/publish-windows-release.py", text)
        self.assertNotIn("macos-", text)


if __name__ == "__main__":
    unittest.main()
