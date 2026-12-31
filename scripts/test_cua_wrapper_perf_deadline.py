"""Guard deadline regressions: actual Python threads, synthetic Jobs and disk only."""
import io
import json
import threading
import unittest
from unittest import mock

import cua_wrapper_perf as runner
import cua_wrapper_perf_common as common
import cua_wrapper_perf_win as win


WAIT = 2  # Test barriers only; no sleeps or real 115-second wait.
HARD = "hard-deadline.json"


class Gate:
    def __init__(self):
        self.entered = threading.Event()
        self.release = threading.Event()
        self.expired = False

    def block(self):
        self.entered.set()
        if not self.release.wait(4 * WAIT):
            self.expired = True
            raise TimeoutError("test gate not released")


class Stop(threading.Event):
    """Control the existing timer wait, not Guard's decisions or thread targets."""
    def __init__(self, timer):
        super().__init__()
        self.timer = timer
        self.armed = threading.Event()
        self.fire = threading.Event()
        self.monitor = threading.Event()
        self.delay = None
        self.expired = False

    def wait(self, timeout=None):
        if threading.current_thread() is self.timer:
            self.delay = timeout
            self.armed.set()
            if not self.fire.wait(4 * WAIT):
                self.expired = True
                return True
            return self.is_set()
        if threading.current_thread() is not threading.main_thread():
            if not self.monitor.wait(4 * WAIT):
                self.expired = True
                return True
        return super().wait(timeout)

    def set(self):
        super().set()
        self.fire.set()
        self.monitor.set()


class File(io.BytesIO):
    def __init__(self, store, name):
        super().__init__()
        self.store, self.name = store, name

    def write(self, data):
        self.store.hit(self.name, "write")
        return super().write(data)

    def __exit__(self, kind, exc, tb):
        if kind is None:
            self.store.files[self.name] = json.loads(self.getvalue())
            if self.name == HARD:
                self.store.saved.set()
        return super().__exit__(kind, exc, tb)


class Store:
    peak = 11

    def __init__(self):
        self.root = self
        self.files = {}
        self.lock = threading.RLock()
        self.gate = Gate()
        self.block = None
        self.timeline = []
        self.saved = threading.Event()
        self.checking = threading.Event()
        self.first = threading.Event()

    def __truediv__(self, name):
        # Cover both the original raw Path.open and the capped failure sink.
        class Path:
            def open(_, mode):
                if mode != "xb" or name in self.files:
                    raise FileExistsError(name)
                self.hit(name, "open")
                return File(self, name)
        return Path()

    def hit(self, name, step):
        if self.block == (name, step):
            self.gate.block()
        if name == HARD:
            self.timeline.append(step)
            self.first.set()
            if self.block == step:
                self.gate.block()
            if self.block == "error":
                raise OSError("private filesystem error")

    def failure(self, value, name="failure.json"):
        with self.lock:
            data = common.compact(value) + b"\n"
            if len(data) > 32768:
                raise common.Invalid("failure evidence cap")
            with (self.root / name).open("xb") as stream:
                stream.write(data)

    def check(self):
        self.checking.set()
        with self.lock:
            pass


class Job:
    def __init__(self, handle, store):
        self.api, self.job, self.store = self, handle, store
        self.lock = threading.Lock()
        self.duplicate_gate = None
        self.fault = None
        self.calls, self.closes, self.history = [], [], []
        self.killed = threading.Event()
        self.observed = threading.Event()
        self.closed = False
        self.prekill = None

    def duplicate(self, handle):
        if self.duplicate_gate:
            self.duplicate_gate.block()
        if self.fault == "duplicate":
            raise OSError("duplicate failed")
        return handle + 1000

    def terminate(self, handle):
        self.prekill = getattr(self.guard, "hard_receipt", None)
        self.calls.append(handle)
        self.store.timeline.append(("terminate", handle))
        self.store.first.set()
        self.killed.set()
        if self.fault == "terminate":
            raise OSError("private terminate error")

    def close(self, handle):
        self.closes.append(handle)
        self.store.timeline.append(("close", handle))
        if self.fault == "close":
            raise OSError("private close error")

    def observe(self):
        with self.lock:
            self.observed.set()
            return [701]

    def evidence(self):
        with self.lock:
            self.history.append("before")
            return {"members": [701]}

    def reap(self, forced):
        with self.lock:
            self.history.append(("reap", forced))
            self.closed = True
            return {"final_members": [], "forced": forced}


class Deadline(unittest.TestCase):
    def setUp(self):
        self.now = 0
        self.store = Store()
        # Start both real Thread objects only after installing the timer barrier.
        with mock.patch.object(threading.Thread, "start", lambda thread: None):
            self.g = win.Guard(self.store, clock=lambda: self.now)
        self.stop = Stop(self.g.hard_thread)
        self.g.stop = self.stop
        self.jobs = []
        self.addCleanup(self.drain)

    def job(self, handle, register=True):
        job = Job(handle, self.store)
        job.guard = self.g
        self.jobs.append(job)
        if register:
            self.g.add(job)
        return job

    def begin(self, monitor=False):
        self.g.thread.start()
        self.g.hard_thread.start()
        self.assertTrue(self.stop.armed.wait(WAIT))
        if monitor:
            self.stop.monitor.set()

    def fire(self):
        self.now = 115
        self.stop.fire.set()

    def drain(self):
        self.store.gate.release.set()
        self.stop.set()
        for thread in (self.g.thread, self.g.hard_thread):
            if thread.ident is not None:
                thread.join(WAIT)
                self.assertFalse(thread.is_alive(), thread.name)
        self.assertFalse(self.stop.expired or self.store.gate.expired)

    def blocked(self, step):
        self.store.block = step
        one, two = self.job(11), self.job(72)
        self.g.context = {"event_id": 19, "session": "timing:C"}
        self.begin()
        self.fire()
        try:
            self.assertTrue(self.store.first.wait(WAIT), "deadline did not reach API or receipt")
            self.stop.monitor.set()
            self.assertTrue(self.store.gate.entered.wait(WAIT), "receipt boundary not exercised")
            self.assertFalse(self.store.saved.is_set(), "claimed disk completion while blocked")
            self.assertEqual((one.calls, two.calls), ([1011], [1072]),
                             "exact duplicate termination withheld behind blocked " + step)
            self.assertEqual(self.store.timeline[:2], [("terminate", 1011), ("terminate", 1072)])
            self.g.hard_thread.join(WAIT)
            self.assertFalse(self.g.hard_thread.is_alive(), "receipt held timer thread")
            self.assertIsNotNone(one.prekill, "missing in-memory pre-kill evidence")
            self.assertEqual(one.prekill["owned_jobs"], 2)
            self.assertEqual(one.prekill["active_request"], {"event_id": 19, "session": "timing:C"})
            self.g.context = {"event_id": 20}
        finally:
            self.store.gate.release.set()
            self.g.abort("caller")
        self.assertEqual((one.closes, two.closes), ([1011], [1072]))
        self.assertEqual(self.store.files[HARD]["active_request"]["event_id"], 19)
        self.assertEqual(self.store.files[HARD]["status"], "incomplete")
        self.assertEqual(self.store.files[HARD]["reason"], "hard-deadline")
        self.assertEqual(one.history, ["before", ("reap", True)])
        self.assertEqual(self.store.files["failure-cleanup.json"]["reaps"][0]["final_members"], [])

    def test_blocked_open(self):
        self.blocked("open")

    def test_blocked_write(self):
        self.blocked("write")

    def test_store_and_monitor_and_process_locks(self):
        job = self.job(42)
        with self.store.lock, self.g.lock, job.lock:
            self.begin(monitor=True)
            self.assertTrue(self.store.checking.wait(WAIT))
            self.fire()
            self.assertTrue(job.killed.wait(WAIT), "timer waited for a foreign lock")
            self.g.hard_thread.join(WAIT)
            self.assertFalse(self.g.hard_thread.is_alive())
            self.assertEqual(job.calls, [1042])
            self.assertIsNotNone(job.prekill)
            self.assertFalse(self.store.saved.is_set())
        self.g.abort("caller")
        self.assertEqual(job.closes, [1042])
        self.assertTrue(job.closed)
        self.assertEqual(self.store.files[HARD]["reason"], "hard-deadline")

    def test_admission_in_flight_during_expiry(self):
        existing, late = self.job(5), self.job(7, False)
        late.duplicate_gate = Gate()
        self.begin()
        outcome = []

        def admit():
            try:
                self.g.add(late)
                outcome.append("started work")
            except common.Invalid as error:
                outcome.append(str(error))

        worker = threading.Thread(target=admit, daemon=True)
        worker.start()
        try:
            self.assertTrue(late.duplicate_gate.entered.wait(WAIT))
            self.fire()
            self.assertTrue(existing.killed.wait(WAIT), "duplicate call held timer fence")
            self.g.hard_thread.join(WAIT)
            self.assertFalse(self.g.hard_thread.is_alive())
        finally:
            late.duplicate_gate.release.set()
            worker.join(WAIT)
        self.assertFalse(worker.is_alive() or late.duplicate_gate.expired)
        self.g.abort("caller")
        self.assertEqual(outcome, ["hard-deadline"])
        self.assertEqual((existing.calls, late.calls), ([1005], [1007]))
        self.assertEqual((existing.closes, late.closes), ([1005], [1007]))
        self.assertTrue(late.closed)
        self.assertEqual(late.history[-1], ("reap", True))

    def test_no_job_and_late_add_after_drain(self):
        self.begin()
        self.fire()
        self.g.hard_thread.join(WAIT)
        self.assertFalse(self.g.hard_thread.is_alive())
        with self.assertRaisesRegex(common.Invalid, "hard-deadline"):
            self.g.check()
        self.g.abort("later")
        self.assertEqual(self.store.files[HARD]["owned_jobs"], 0)
        late = self.job(8, False)
        with self.assertRaisesRegex(common.Invalid, "hard-deadline"):
            self.g.add(late)
        self.assertEqual((late.calls, late.closes, late.closed), ([1008], [1008], True))
        self.assertEqual(self.g.deadline_handles, [])

    def test_duplicate_failure_reaps_unpublished_job(self):
        bad = self.job(66, False)
        bad.fault = "duplicate"
        self.begin()
        with self.assertRaisesRegex(OSError, "duplicate failed"):
            self.g.add(bad)
        self.g.abort("duplicate-failed")
        self.assertEqual(bad.history, [("reap", True)])
        self.assertEqual((bad.calls, bad.closes), ([], []))

    def test_termination_error_continues_and_fails_closed(self):
        one, two = self.job(11), self.job(22)
        one.fault = "terminate"
        self.begin()
        self.fire()
        self.g.hard_thread.join(WAIT)
        self.assertEqual((one.calls, two.calls), ([1011], [1022]))
        with self.assertRaisesRegex(common.Invalid, "deadline handle"):
            self.g.abort("caller")
        self.assertEqual((one.closes, two.closes), ([1011], [1022]))
        self.assertTrue(one.closed and two.closed)
        self.assertEqual(self.store.files[HARD]["terminate_errors"], ["OSError"])
        self.assertNotIn("private", str(self.store.files))

    def test_close_error_cannot_skip_later_handles(self):
        one, two = self.job(1), self.job(2)
        one.fault = "close"
        self.begin()
        with self.assertRaises((OSError, common.Invalid)):
            self.g.abort("caller")
        self.assertEqual((one.closes, two.closes), ([1001], [1002]))
        self.assertEqual(self.g.deadline_handles, [])

    def test_no_false_persistence_on_receipt_error(self):
        job = self.job(93)
        self.store.block = "error"
        self.begin()
        self.fire()
        self.g.hard_thread.join(WAIT)
        self.g.abort("caller")
        self.assertEqual(job.calls, [1093])
        self.assertNotIn(HARD, self.store.files)
        self.assertEqual(getattr(self.g, "hard_write_error", None), "OSError")
        self.assertEqual(self.g.reason, "hard-deadline")
        self.assertEqual(job.closes, [1093])

    def test_phase_termination_fault_still_attempts_all_jobs_and_reaps(self):
        one, two = self.job(11), self.job(22)
        one.fault = "terminate"
        self.begin()
        self.g.phase_start("calibration", 5)
        self.now = 5
        with self.assertRaisesRegex(common.Invalid, "phase-deadline"):
            self.g.check()
        self.g.abort("caller")
        self.assertEqual((one.calls, two.calls), ([11], [22]))
        self.assertTrue(one.closed and two.closed)
        self.assertEqual(self.store.files["failure.json"]["phase_terminate_errors"], ["OSError"])
        self.assertNotIn("private", str(self.store.files))
        self.assertNotIn(HARD, self.store.files)

    def test_normal_finish_and_startup_charged(self):
        job = self.job(2)
        self.now = 7
        self.begin(monitor=True)
        self.assertTrue(job.observed.wait(WAIT))
        job.closed = True  # caller has already completed normal reap
        result = self.g.finish()
        self.assertEqual(self.stop.delay, 108, "startup was added to the 115s allowance")
        self.assertIsNone(result["reason"])
        self.assertGreater(result["monitor_ticks"], 0)
        self.assertEqual((job.calls, job.closes), ([], [1002]))
        self.assertFalse(self.g.thread.is_alive() or self.g.hard_thread.is_alive())
        self.assertEqual(self.store.files, {})

    def prewrite_expiry(self, now, reason):
        job = self.job(3)
        self.begin()
        self.g.phase_start("calibration", 5)
        self.now = 4

        def snapshot(pid):
            self.now = now  # The final counter sample used up the remaining budget.
            return {"cycles": 7}

        job.exited, job.peer_cycles = snapshot, lambda: 0
        run = mock.Mock(guard=self.g, store=self.store, event_id=0)
        worker = mock.Mock(run=run, job=job, session="calibration:B0", streams=[mock.Mock()])
        worker.out.get.side_effect = lambda guard: guard.check()
        with self.assertRaisesRegex(common.Invalid, reason):
            runner.Worker.call(worker, "ping", "W1", role="clock")
        self.g.abort("caller")
        worker.streams[0].write.assert_not_called()
        worker.streams[0].flush.assert_not_called()
        worker.out.get.assert_not_called()
        failure = self.store.files["failure.json"]
        self.assertEqual(failure["reason"], reason)
        event = self.store.files["failure-event.json"]
        self.assertEqual(event["request"], dict(id=1, op="ping", case="W1", iterations=1))
        self.assertEqual(failure["active_request"]["request"], event["request"])
        self.assertIsNone(event["marked_response_sha256"])
        self.assertEqual(HARD in self.store.files, reason == "hard-deadline")

    def test_snapshot_expires_before_write(self):
        self.prewrite_expiry(5, "phase-deadline")

    def test_snapshot_hits_absolute_deadline_before_write(self):
        self.prewrite_expiry(115, "hard-deadline")

    def test_phase_expiry_keeps_pre_reap_evidence(self):
        job = self.job(3)
        self.begin()
        self.g.phase_start("calibration", 5)
        self.now = 5
        with self.assertRaisesRegex(common.Invalid, "phase-deadline"):
            self.g.check()
        self.g.abort("caller")
        self.assertEqual(self.store.files["failure.json"]["jobs"], [{"members": [701]}])
        self.assertEqual(job.history, ["before", ("reap", True)])
        self.assertNotIn(HARD, self.store.files)
        self.assertEqual(job.closes, [1003])

    def test_phase_kills_before_blocked_receipt_and_keeps_hard_timer(self):
        job = self.job(3)
        self.store.block = ("failure.json", "write")
        self.g.context = {"event_id": 25, "session": "calibration:B0"}
        self.begin()
        self.g.phase_start("calibration", 5)
        self.now = 5
        self.stop.monitor.set()
        try:
            self.assertTrue(self.store.gate.entered.wait(WAIT))
            self.assertEqual(job.calls, [3], "phase kill waited for failure.json")
            self.assertEqual(job.history, ["before"])
            self.assertEqual(self.g.failure["jobs"], [{"members": [701]}])
            self.assertEqual(self.store.files, {})
            self.assertEqual(self.stop.delay, 115)
            self.assertFalse(self.g.hard_fired)
            self.assertIsNone(self.g.hard_receipt)
            # Keep the sink blocked across real hard-timer dispatch as well.
            self.fire()
            self.g.hard_thread.join(WAIT)
            self.assertFalse(self.g.hard_thread.is_alive())
            self.assertEqual((job.calls, job.closes), ([3, 1003], [1003]))
            self.assertEqual(self.store.files, {})
        finally:
            self.store.gate.release.set()
            self.g.abort("caller")
        self.assertEqual(job.history, ["before", ("reap", True)])
        self.assertEqual(job.closes, [1003])
        phase = self.store.files["failure.json"]
        self.assertEqual((phase["reason"], phase["phase"], phase["elapsed_s"]),
                         ("phase-deadline", "calibration", 5))
        self.assertEqual(phase["active_request"]["event_id"], 25)
        cleanup = self.store.files["failure-cleanup.json"]
        self.assertEqual(cleanup["reason"], "phase-deadline")
        self.assertEqual(cleanup["reaps"][0]["final_members"], [])
        hard = self.store.files[HARD]
        self.assertEqual((hard["reason"], hard["elapsed_s"], hard["owned_jobs"]),
                         ("hard-deadline", 115, 1))

    def test_stalled_monitor_drain_is_not_success(self):
        job = self.job(4)
        block = self.store.gate
        self.store.check = block.block
        self.begin(monitor=True)
        self.assertTrue(block.entered.wait(WAIT))
        try:
            with self.assertRaisesRegex(common.Invalid, "watchdog did not stop"):
                self.g._stop_threads()
            self.assertTrue(self.g.thread.is_alive())
            self.assertEqual(job.closes, [1004], "stalled monitor stranded a duplicate")
        finally:
            block.release.set()
            self.g.thread.join(WAIT)
            self.g.abort("caller")
        self.assertFalse(self.g.thread.is_alive())
        self.assertEqual(job.closes, [1004])


if __name__ == "__main__":
    unittest.main()
