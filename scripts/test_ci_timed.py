"""Exercise the CI phase timer with real, tiny subprocesses (not speed evidence)."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

RUNNER = Path(__file__).with_name("ci_timed.py")


class PhaseTimer(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.report = self.root / "reports" / "phases.jsonl"
        self.summary = self.root / "summary.md"

    def invoke(self, code, *, name="test-execution", executable=None):
        env = os.environ.copy()
        env["GITHUB_STEP_SUMMARY"] = str(self.summary)
        command = [executable] if executable else [sys.executable, "-c", code]
        return subprocess.run(
            [sys.executable, "-B", str(RUNNER), "--name", name,
             "--report", str(self.report), "--", *command],
            capture_output=True, text=True, env=env, timeout=15,
        )

    def records(self):
        self.assertTrue(self.report.is_file(), "a completed phase must leave a timing receipt")
        return [json.loads(line) for line in self.report.read_text().splitlines()]

    def test_success_streams_child_output_and_records_real_phase(self):
        result = self.invoke("print('real-child-output')")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("real-child-output", result.stdout)
        row, = self.records()
        self.assertEqual(row["name"], "test-execution")
        self.assertEqual(row["exit_code"], 0)
        self.assertGreaterEqual(row["elapsed_seconds"], 0)
        self.assertTrue(row["started_at"].endswith("+00:00"))
        self.assertIn("test-execution", self.summary.read_text())

    def test_failure_is_recorded_and_preserves_the_command_exit(self):
        result = self.invoke("import sys; print('failure-detail', file=sys.stderr); sys.exit(7)")
        self.assertEqual(result.returncode, 7)
        self.assertIn("failure-detail", result.stderr)
        row, = self.records()
        self.assertEqual(row["exit_code"], 7)

    def test_sequential_phases_append_instead_of_overwriting(self):
        self.assertEqual(self.invoke("pass", name="compile-tests").returncode, 0)
        self.assertEqual(self.invoke("pass", name="execute-tests").returncode, 0)
        self.assertEqual([row["name"] for row in self.records()], ["compile-tests", "execute-tests"])

    def test_missing_executable_is_a_recorded_failure_not_a_pass(self):
        result = self.invoke("", executable=str(self.root / "does-not-exist"))
        self.assertNotEqual(result.returncode, 0)
        row, = self.records()
        self.assertEqual(row["exit_code"], 127)
        self.assertIn("error", row)

    def test_invalid_phase_name_never_starts_the_command(self):
        marker = self.root / "should-not-exist"
        result = self.invoke(f"from pathlib import Path; Path({str(marker)!r}).touch()", name="bad\nphase")
        self.assertEqual(result.returncode, 2)
        self.assertFalse(marker.exists())
        self.assertFalse(self.report.exists())

    def test_stdout_file_with_spaces_preserves_stderr_and_failure(self):
        artifact = self.root / "directory with spaces" / "artifacts.jsonl"
        result = subprocess.run(
            [sys.executable, "-B", str(RUNNER), "--name", "compile-tests",
             "--report", str(self.report), "--stdout-file", str(artifact), "--",
             sys.executable, "-c", "import sys; print('artifact-row'); print('compile-detail', file=sys.stderr); sys.exit(7)"],
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(result.returncode, 7)
        self.assertEqual(artifact.read_text().strip(), "artifact-row")
        self.assertIn("compile-detail", result.stderr)
        self.assertEqual(self.records()[0]["exit_code"], 7)

    def test_no_summary_environment_is_supported(self):
        env = os.environ.copy()
        env.pop("GITHUB_STEP_SUMMARY", None)
        result = subprocess.run(
            [sys.executable, "-B", str(RUNNER), "--name", "local", "--report", str(self.report),
             "--", sys.executable, "-c", "pass"], env=env, timeout=15,
        )
        self.assertEqual(result.returncode, 0)
        self.assertEqual(self.records()[0]["name"], "local")


if __name__ == "__main__":
    unittest.main()
