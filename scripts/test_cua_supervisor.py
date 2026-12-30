#!/usr/bin/env python3
"""Stdlib boundary fakes for supervision. Never call WinAPI or spawn real children."""
from __future__ import annotations
import contextlib
import io
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

import cua_supervisor as supervisor


class FakeApi:
    def __init__(self):
        self.events, self.active, self.total = [], 0, 0
        self.bad_limits, self.bad_accounting, self.stuck, self.bad_close = False, False, False, None
        self.not_signaled = set()
    def create_job(self): self.events.append("create"); return 10
    def duplicate_root(self, process): self.events.append("duplicate"); return 20
    def set_limits(self, job): self.events.append("limits")
    def limits(self, job):
        self.events.append("query limits")
        return dict(flags=supervisor.LIMIT_FLAGS, process_limit_bytes=1 if self.bad_limits else supervisor.PROCESS_MEMORY,
                    job_limit_bytes=supervisor.JOB_MEMORY, peak_process_bytes=1024, peak_job_bytes=2048)
    def accounting(self, job):
        self.events.append("accounting")
        if self.bad_accounting: raise OSError("synthetic accounting fault")
        return dict(active_processes=self.active, total_processes=self.total, terminated_processes=0)
    def assign(self, job, root): self.events.append("assign"); self.active = self.total = 1
    def is_member(self, job, process): return process in (20, 30)
    def resume(self, root): self.events.append("resume")
    def terminate_job(self, job):
        self.events.append("terminate exact job")
        if not self.stuck: self.active = 0
    def terminate_root(self, root): self.events.append("terminate exact root")
    def wait(self, handle, seconds):
        self.events.append(("wait", handle))
        return self.active == 0 and handle not in self.not_signaled
    def open_process(self, pid): self.events.append(("open", pid)); return 30
    def close(self, handle):
        self.events.append(("close", handle))
        if handle == self.bad_close: raise OSError("synthetic handle close fault")


class FakeProcess:
    pid = 101
    def __init__(self, data=b"", *, pending=False):
        self.stdout, self.stderr = io.BytesIO(data), io.BytesIO()
        self.returncode, self.killed, self.waited = (None if pending else 0), False, False
    def poll(self): return self.returncode
    def kill(self): self.killed, self.returncode = True, -1
    def wait(self, timeout): self.waited = True; return self.returncode


class JobAccounting(unittest.TestCase):
    def owned(self):
        api = FakeApi()
        job = supervisor.OwnedJob(FakeProcess(), api=api)
        return api, job

    def test_normal_and_forced_cleanup_require_zero_and_both_owned_handles(self):
        for force in (False, True):
            api, job = self.owned()
            api.active = api.total = 2
            job.pin_member(123)
            job.sample()
            if not force: api.active = 0
            receipt = job.cleanup(force=force)
            self.assertEqual(receipt["final_members"], 0)
            self.assertEqual(receipt["total_processes"], 2)
            self.assertTrue(receipt["root_signaled"])
            self.assertEqual(receipt["member_handles_signaled"], 1)
            self.assertTrue(receipt["handles_closed"])
            self.assertEqual("terminate exact job" in api.events, force)
            self.assertEqual([e for e in api.events if isinstance(e, tuple) and e[0] == "close"],
                             [("close", 30), ("close", 20), ("close", 10)])
            self.assertEqual(job.cleanup(force=force), receipt)

    def test_wrong_memory_readback_never_resumes_or_assigns(self):
        api = FakeApi()
        api.bad_limits = True
        with self.assertRaisesRegex(supervisor.ProbeFailure, "read back exactly"):
            supervisor.OwnedJob(FakeProcess(), api=api)
        self.assertNotIn("resume", api.events)
        self.assertNotIn("assign", api.events)
        self.assertIn("terminate exact root", api.events)
        self.assertIn(("close", 10), api.events)

    def test_missing_job_accounting_cannot_be_success(self):
        api, job = self.owned()
        api.bad_accounting = True
        with self.assertRaisesRegex(supervisor.ProbeFailure, "Cannot prove zero") as raised:
            job.cleanup(force=True)
        self.assertIsNone(raised.exception.evidence["final_members"])
        self.assertIn("terminate exact job", api.events)
        self.assertIn(("close", 10), api.events)
        with self.assertRaises(supervisor.ProbeFailure): job.cleanup(force=True)

    def test_surviving_members_cannot_be_success(self):
        api, job = self.owned()
        api.stuck = True
        tick = iter(range(0, 1000, 10))
        with patch.object(supervisor.time, "monotonic", lambda: next(tick)):
            with self.assertRaisesRegex(supervisor.ProbeFailure, "zero final"):
                job.cleanup(force=True)
        self.assertIn(("close", 10), api.events)

    def test_zero_accounting_does_not_replace_owned_handle_liveness(self):
        for handle in (20, 30):
            api, job = self.owned()
            api.active = api.total = 2
            job.pin_member(123)
            api.not_signaled.add(handle)
            with self.subTest(handle=handle), self.assertRaisesRegex(supervisor.ProbeFailure, "did not signal"):
                job.cleanup(force=True)
            self.assertIn(("close", 10), api.events)

    def test_close_fault_still_attempts_other_owned_handle_closes(self):
        api, job = self.owned()
        api.bad_close = 20
        with self.assertRaisesRegex(supervisor.ProbeFailure, "synthetic handle close fault"):
            job.cleanup(force=True)
        self.assertIn(("close", 10), api.events)
        self.assertFalse(job.receipt["handles_closed"])
        api.bad_close = None
        with self.assertRaisesRegex(supervisor.ProbeFailure, "prior failed cleanup"):
            job.cleanup(force=True)

    def test_normal_orphan_is_reaped_but_not_reported_as_natural_success(self):
        api, job = self.owned()
        tick = iter(range(0, 1000, 10))
        with patch.object(supervisor.time, "monotonic", lambda: next(tick)):
            with self.assertRaisesRegex(supervisor.ProbeFailure, "retained descendants"):
                job.cleanup(force=False)
        self.assertEqual(job.receipt["final_members"], 0)
        self.assertIn("terminate exact job", api.events)

    def test_force_cleanup_does_not_take_normal_retirement_grace(self):
        api, job = self.owned()
        with patch.object(supervisor.time, "sleep", side_effect=AssertionError("No normal grace on forced path")):
            receipt = job.cleanup(force=True)
        self.assertEqual(receipt["final_members"], 0)


class DrainAndInvocation(unittest.TestCase):
    def test_all_four_read_and_close_faults_survive_aggregation(self):
        class Broken(io.BytesIO):
            def read(self, count): raise OSError("synthetic read")
            def close(self): super().close(); raise OSError("synthetic close")
        process = FakeProcess()
        process.stdout, process.stderr = Broken(), Broken()
        with self.assertRaises(supervisor.ProbeFailure) as raised:
            supervisor.collect(process, lambda: None, 1)
        self.assertEqual({p for p, _ in raised.exception.issues}, {"stdout.read", "stdout.close", "stderr.read", "stderr.close"})
        self.assertTrue(raised.exception.evidence["drains_stopped"])
        self.assertTrue(process.waited)

    def test_monitor_error_is_not_mistaken_for_timeout(self):
        process = FakeProcess(pending=True)
        closed = []
        def monitor(): raise OSError("synthetic monitor fault")
        with self.assertRaises(supervisor.ProbeFailure) as raised:
            supervisor.collect(process, lambda: closed.append(True), 1, monitor=monitor)
        self.assertEqual(raised.exception.reason, "monitor")
        self.assertEqual(closed, [True])
        self.assertTrue(process.waited)
        self.assertTrue(process.killed)

    def test_combined_output_bound_covers_both_streams(self):
        process, state = FakeProcess(b"a" * 20), {}
        process.stderr = io.BytesIO(b"b" * 20)
        with self.assertRaises(supervisor.ProbeFailure) as raised:
            supervisor.collect(process, lambda: None, 1, maximum=30, evidence=state)
        self.assertEqual(raised.exception.reason, "output")
        self.assertEqual(state["captured_bytes"], 30)
        self.assertTrue(state["drains_stopped"])

    def test_unstopped_drain_is_a_cleanup_failure_not_timeout_proof(self):
        class StuckThread:
            def __init__(self, **kwargs): pass
            def start(self): pass
            def is_alive(self): return True
            def join(self, timeout): pass
        with patch.object(supervisor.threading, "Thread", StuckThread):
            with self.assertRaisesRegex(supervisor.ProbeFailure, "drain threads did not stop") as raised:
                supervisor.collect(FakeProcess(), lambda: None, 0)
        self.assertEqual(raised.exception.reason, "cleanup")

    def test_thread_start_failure_closes_unstarted_stream(self):
        class Thread:
            count = 0
            def __init__(self, target, args, **kwargs): self.target, self.args = target, args
            def start(self):
                Thread.count += 1
                if Thread.count == 2: raise OSError("synthetic thread start fault")
                self.target(*self.args)
            def is_alive(self): return False
            def join(self, timeout): pass
        process = FakeProcess()
        with patch.object(supervisor.threading, "Thread", Thread):
            with self.assertRaisesRegex(supervisor.ProbeFailure, "thread start fault"):
                supervisor.collect(process, lambda: None, 1)
        self.assertTrue(process.stderr.closed)
        self.assertTrue(process.waited)

    def test_public_probe_body_retains_receipts_deadlines_and_no_tool_calls(self):
        probe = runpy.run_path(str(Path(__file__).with_name("probe-cua-windows.py")))
        with tempfile.TemporaryDirectory(prefix="metadata-fake-") as temporary:
            directory = Path(temporary)
            (directory / "cua-driver.exe").write_bytes(b"SYNTHETIC NEVER EXECUTED")
            engine = directory / "engine.exe"
            engine.write_bytes(b"SYNTHETIC NEVER EXECUTED")
            summary = dict(closed=True, refreshed=True, tools_call_count=0, required_tool_count=8)
            calls = []
            def run(argv, seconds, **kwargs):
                calls.append((argv, seconds, kwargs))
                return (b"cua-driver 0.88.2\n" if len(calls) == 1 else __import__("json").dumps(summary).encode(), b"")
            with patch.dict(probe["probe"].__globals__, verify_directory=lambda p: {"verified": True}, run_owned=run):
                result = probe["probe"](directory, engine)
        self.assertTrue(result["version_exact"])
        self.assertEqual([c[1] for c in calls], [15, 60])
        self.assertEqual(calls[0][2], {})
        self.assertEqual(calls[1][2], {"engine": True})
        self.assertEqual(calls[0][0][1:], ["--version"])

    def test_run_owned_preserves_suspended_creation_environment_cwd_and_reaps_handle(self):
        class Handle:
            closed = False
            def Close(self): self.closed = True
        for engine in (False, True):
            process, api = FakeProcess(), FakeApi()
            process._handle = Handle()
            job = supervisor.OwnedJob(process, api=api)
            api.active = 0
            with patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}), patch.object(supervisor, "OwnedJob", return_value=job), patch.object(supervisor.subprocess, "Popen", return_value=process) as popen:
                self.assertEqual(supervisor.run_owned(["C:/synthetic/probe.exe", "arg"], 1, engine=engine), (b"", b""))
            kwargs = popen.call_args.kwargs
            self.assertEqual(kwargs["env"], {"GITHUB_ACTIONS": "true"} if engine else {})
            self.assertEqual(kwargs["cwd"], str(Path("C:/synthetic")))
            self.assertEqual(kwargs["creationflags"], 0x4 | 0x08000000)
            self.assertEqual(kwargs["stdin"], supervisor.subprocess.DEVNULL)
            self.assertTrue(process._handle.closed)

    def test_selftest_root_is_suspended_without_an_extra_console_host(self):
        with tempfile.TemporaryDirectory(prefix="selftest-launch-") as temporary, \
                patch.dict(os.environ, {"GITHUB_ACTIONS": "true", "RUNNER_TEMP": temporary}), \
                patch.object(supervisor.subprocess, "Popen", side_effect=OSError("launch boundary")) as popen:
            with self.assertRaisesRegex(OSError, "launch boundary"):
                supervisor.supervisor_self_test()
        popen.assert_called_once()
        args, options = popen.call_args
        self.assertIn("--supervisor-peer", args[0])
        self.assertEqual(options["creationflags"], 0x4 | 0x8)  # suspended + detached from the console
        self.assertEqual(options["stdout"], supervisor.subprocess.PIPE)
        self.assertEqual(options["stderr"], supervisor.subprocess.PIPE)

    def test_selftest_grandchild_inherits_job_without_an_extra_console_host(self):
        with tempfile.TemporaryDirectory(prefix="mercury-cua-supervisor-") as temporary, \
                patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}), \
                patch.object(supervisor.subprocess, "Popen", side_effect=OSError("launch boundary")) as popen:
            with self.assertRaisesRegex(OSError, "launch boundary"):
                supervisor.synthetic_peer("normal", Path(temporary), "1" * 32)
        popen.assert_called_once()
        args, options = popen.call_args
        self.assertIn("--supervisor-grandchild", args[0])
        self.assertEqual(options["creationflags"], 0x8)  # no console host and no job breakaway
        self.assertEqual(options["stdin"], supervisor.subprocess.DEVNULL)

    def test_selftest_cli_does_not_require_or_touch_driver_root(self):
        probe = runpy.run_path(str(Path(__file__).with_name("probe-cua-windows.py")))
        def forbidden(*args): raise AssertionError("Must not enter driver probe")
        with patch.dict(probe["main"].__globals__, supervisor_self_test=lambda: {"synthetic_cli": True}, probe=forbidden), patch.object(sys, "argv", ["probe-cua-windows.py", "--supervisor-self-test"]), contextlib.redirect_stdout(io.StringIO()) as output:
            probe["main"]()
        self.assertIn('"synthetic_cli": true', output.getvalue())


class InventoryHandshake(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="inventory-fake-")))
        self.api = FakeApi()
        self.job = supervisor.OwnedJob(FakeProcess(), api=self.api)
        self.addCleanup(self.job.cleanup, force=True)
        self.api.active = self.api.total = 2
        self.observed = dict(artifact_bytes=0, monitor_samples=0, ready=False)
        self.observe = supervisor.selftest_observer(self.directory, "fixture", "normal", self.observed)

    def publish(self, root=101, reported=102, child=102):
        supervisor.marker(self.directory, "root-ready.json", dict(nonce="fixture", pid=root, grandchild_pid=reported))
        supervisor.marker(self.directory, "grandchild-ready.json", dict(nonce="fixture", pid=child))

    def rejected(self, detail):
        with self.assertRaises(OSError) as caught:
            self.observe(self.job, dict(active_processes=2, total_processes=2))
        self.assertFalse(self.observed["ready"])
        self.assertFalse((self.directory / "release").is_file())
        self.assertFalse(self.job.members)
        self.assertFalse(any(event[0] == "open" for event in self.api.events))
        self.assertEqual(str(caught.exception),
                         "Synthetic child/grandchild private-job inventory mismatch stage=ready " + detail)

    def test_fresh_snapshot_not_pre_marker_sample_controls_single_release(self):
        self.publish()
        for _ in range(2):
            self.observe(self.job, dict(active_processes=1, total_processes=1))
        self.assertTrue(self.observed["ready"])
        self.assertEqual(supervisor.read_marker(self.directory, "release", "fixture"), {"nonce": "fixture"})
        self.assertEqual(self.api.events.count("accounting"), 1)
        self.assertEqual(self.api.events.count(("open", 102)), 1)
        self.assertEqual(self.job.members, [30])

    def test_root_must_be_owned_suspended_process(self):
        self.publish(root=103)
        self.rejected("reason=root-pid active=2 total=2")

    def test_child_cannot_alias_owned_root(self):
        self.publish(reported=101, child=101)
        self.rejected("reason=aliased-pid active=2 total=2")

    def test_no_coercion_of_reported_pid(self):
        self.publish(reported=102.0)
        self.rejected("reason=invalid-pid active=2 total=2")

    def test_declared_and_self_reported_child_must_match(self):
        self.publish(reported=103)
        self.rejected("reason=grandchild-pid active=2 total=2")

    def test_short_or_extra_active_snapshot_is_fatal(self):
        self.publish()
        for active, total in ((1, 2), (3, 3)):
            self.api.active, self.api.total = active, total
            self.rejected(f"reason=active active={active} total={total}")

    def test_retired_extra_is_still_fatal(self):
        self.publish()
        self.api.total = 3
        self.rejected("reason=total active=2 total=3")

    def test_non_dword_diagnostics_are_fixed_not_interpolated(self):
        self.publish()
        self.api.active, self.api.total = "untrusted" * 100, 1 << 32
        self.rejected("reason=active active=invalid total=invalid")

    def test_count_match_does_not_admit_nonmember_or_dead_child(self):
        self.publish()
        for method, result in (("is_member", False), ("wait", True)):
            with patch.object(self.api, method, return_value=result), self.assertRaisesRegex(OSError, "live member"):
                self.observe(self.job, dict(active_processes=2, total_processes=2))
            self.assertFalse(self.job.members)
            self.assertFalse((self.directory / "release").is_file())
        self.assertEqual(self.api.events.count(("close", 30)), 2)


class SelftestDecisionOracles(unittest.TestCase):
    def fake_run(self, mutation=None):
        def run(argv, seconds, *, evidence, observer, **kwargs):
            mode, directory, nonce = argv[-3], Path(argv[-2]), argv[-1]
            supervisor.marker(directory, "root-ready.json", dict(nonce=nonce, pid=101, grandchild_pid=102))
            supervisor.marker(directory, "grandchild-ready.json", dict(nonce=nonce, pid=102))
            class Job:
                root_pid = 101
                def sample(self): return dict(active_processes=2, total_processes=2)
                def pin_member(self, pid):
                    if pid != 102: raise AssertionError("Wrong synthetic member")
            caught = None
            try:
                observer(Job(), dict(active_processes=2, total_processes=2))
                if mode == "memory":
                    supervisor.marker(directory, "memory-result.json", dict(nonce=nonce, denied=True, request_bytes=supervisor.PROCESS_MEMORY))
                    observer(Job(), dict(active_processes=2, total_processes=2))
            except supervisor.ProbeFailure as error: caught = error
            except OSError as error: caught = supervisor.ProbeFailure("monitor", [("monitor", error)])
            evidence.update(drains_stopped=True, popen_handle_closed=True, captured_bytes=supervisor.MAX_OUTPUT if mode == "output" else 0,
                cleanup=dict(final_members=0, root_signaled=True, handles_closed=True, pinned_members=1,
                    member_handles_signaled=1, total_processes=2, terminated=mode != "normal",
                    flags=supervisor.LIMIT_FLAGS, process_limit_bytes=512 * 1024 * 1024,
                    job_limit_bytes=1024 * 1024 * 1024, peak_process_bytes=1024, peak_job_bytes=2048))
            if mutation: mutation(mode, evidence)
            if caught: raise caught
            if mode == "timeout": raise supervisor.ProbeDeadline("synthetic intended deadline")
            if mode == "output": raise supervisor.ProbeFailure("output")
            return b"", b""
        return run

    def exercise(self, fake):
        with tempfile.TemporaryDirectory(prefix="selftest-fake-") as temporary:
            with patch.dict(os.environ, {"GITHUB_ACTIONS": "true", "RUNNER_TEMP": temporary}), patch.object(supervisor, "run_owned", fake):
                return supervisor.supervisor_self_test()

    def test_all_hosted_selftest_decisions_with_fakes_only(self):
        result = self.exercise(self.fake_run())
        self.assertEqual(result["supervisor_self_test"], "PASS")
        self.assertEqual([row["mode"] for row in result["cases"]], ["normal", "timeout", "output", "memory", "monitor"])
        self.assertTrue(all(row["cleanup"]["final_members"] == 0 and row["artifact_bytes"] > 0 for row in result["cases"]))

    def test_missing_zero_handle_or_drain_proof_refuses(self):
        for target in ("final_members", "root_signaled", "handles_closed", "member_handles_signaled", "drains_stopped", "popen_handle_closed"):
            def mutate(mode, state):
                if target in state: state[target] = False
                else: state["cleanup"][target] = 1 if target == "final_members" else False
            with self.subTest(target=target), self.assertRaises(supervisor.ProbeFailure):
                self.exercise(self.fake_run(mutate))

    def test_memory_proof_and_output_saturation_cannot_be_omitted(self):
        for field in ("process_limit_bytes", "job_limit_bytes", "peak_job_bytes", "captured_bytes"):
            def mutate(mode, state):
                if field == "captured_bytes":
                    if mode == "output": state[field] = 0
                else:
                    state["cleanup"][field] = 0 if field != "peak_job_bytes" else 1024 * 1024 * 1024 + 1
            with self.subTest(field=field), self.assertRaises((OSError, ValueError)):
                self.exercise(self.fake_run(mutate))

    def test_retired_extra_at_cleanup_cannot_pass_as_normal(self):
        def late(mode, evidence):
            evidence["cleanup"]["total_processes"] = 3
        with self.assertRaisesRegex(supervisor.ProbeFailure, "stage=cleanup reason=total active=0 total=3"):
            self.exercise(self.fake_run(late))

    def test_missing_receipt_cannot_erase_original_failure(self):
        def fail(argv, seconds, **kwargs):
            raise supervisor.ProbeFailure("cleanup", [("private job cleanup", OSError("synthetic fault"))])
        with self.assertRaises(supervisor.ProbeFailure) as caught:
            self.exercise(fail)
        self.assertIn("synthetic fault", str(caught.exception))
        self.assertIn("Missing/invalid private-job memory accounting", str(caught.exception))

    def test_artifact_monitor_checks_real_nonempty_fixture_and_limit(self):
        with tempfile.TemporaryDirectory(prefix="artifact-fake-") as temporary:
            directory = Path(temporary)
            supervisor.marker(directory, "root-ready.json", {"nonce": "a" * 32})
            self.assertGreater(supervisor.check_artifacts(directory), 0)
            with patch.object(supervisor, "MAX_SELFTEST_ARTIFACTS", 1), self.assertRaisesRegex(OSError, "byte limit"):
                supervisor.check_artifacts(directory)
            (directory / "unexpected").write_bytes(b"x")
            with self.assertRaisesRegex(OSError, "Unexpected"):
                supervisor.check_artifacts(directory)


if __name__ == "__main__":
    unittest.main()
