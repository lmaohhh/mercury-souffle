"""B7: real supervisor code, in-memory handles and bounded interleavings only."""
from collections import Counter
from pathlib import PurePosixPath
from types import SimpleNamespace as NS
import queue
import sys
import threading
import unittest
from unittest import mock

import cua_wrapper_perf_win as w


WAIT = 2  # Test barrier bounds, not scheduling delays.
ROOT = "/work/worker"
PEER = "/work/copy/peer"


class Image(PurePosixPath):
    def resolve(self):
        return self


class Pause:
    def __init__(self):
        self.inside = threading.Event()
        self.release = threading.Event()
        self.expired = False

    def __call__(self, *args):
        self.inside.set()
        if not self.release.wait(4 * WAIT):
            self.expired = True
            raise AssertionError("test barrier not released")


def event(kind, pid):
    return NS(dwDebugEventCode=kind, dwProcessId=pid, dwThreadId=1,
              u=NS(CreateProcessInfo=NS(hFile=300 + pid, hProcess=100 + pid)))


class Pipe:
    def __init__(self, fd, log):
        self.fd, self.log, self.closed = fd, log, False

    def close(self):
        self.log.append(("fd-close", self.fd))
        self.closed = True


class Boundary(w.WinAPI):
    """No DLL construction. Execute the actual pipe setup, transfer and unwind.

    PID 7 -> root handle 59; PID 8 -> owned handle 68. Debug handles 107,
    108 are borrowed. Outer/nested Jobs and duplicates have distinct values.
    """
    def __init__(self):
        self.k = self
        self.nt = self
        self.basic = (0, 0, 8, 7)
        self.log, self.stale, self.pipes = [], [], []
        self.closed, self.live, self.resumed = set(), set(), set()
        self.groups, self.aliases = {}, {}
        self.counter, self.raw = 10, 20
        self.events = queue.Queue()
        self.continued = {(k, p): threading.Event() for k in (3, 5) for p in (7, 8)}
        self.hook = {}
        self.mismatch = False
        self.code = 0

    def hit(self, action, handle):
        if handle in self.closed:
            self.stale.append((action, handle))
            raise AssertionError("handle used after close")
        self.log.append((action, handle))
        if action in self.hook:
            self.hook[action]()

    @staticmethod
    def check(ok, operation):
        if not ok:
            raise w.Invalid(operation)

    def _bind(self, *args):
        if args[0] is not self or args[1] != "TerminateProcess":
            raise AssertionError("unexpected new binding: fake API only")

    def affinity(self):
        return 3

    def job(self, affinity, process_bytes, job_bytes):
        handle = self.counter
        self.counter += 1
        self.groups[handle] = set()
        self.hit("job", handle)
        return handle

    def duplicate(self, handle):
        self.hit("duplicate", handle)
        alias = self.counter
        self.counter += 1
        self.aliases[alias] = self.aliases.get(handle, handle)
        return alias

    def close(self, handle):
        if handle:
            self.hit("close", handle)
            self.closed.add(handle)

    def members(self, job):
        self.hit("members", job)
        return sorted(self.groups[self.aliases.get(job, job)])

    def job_peak(self, job):
        self.hit("peak", job)
        return 99

    def assign(self, job, h):
        self.hit("assign", job)
        pid = {59: 7, 68: 8}[h]
        self.groups[self.aliases.get(job, job)].add(pid)
        self.log.append(("assigned", pid))

    def owned(self, job, pid):
        if pid != 8 or pid not in self.members(job):
            raise w.Invalid("not a member")
        self.hit("open", 68)
        return 68

    def identity(self, handle):
        self.hit("identity", handle)
        pid = {59: 7, 107: 7, 68: 8, 108: 8}[handle]
        return dict(image=ROOT if pid == 7 else PEER,
                    created=pid + int(handle == 108 and self.mismatch))

    def NtQueryInformationProcess(self, handle, kind, info, size, returned):
        self.hit("parent", handle)
        if (handle, kind) != (68, 0):
            raise AssertionError("expected ProcessBasicInformation on the owned peer")
        status, short, child, parent = self.basic
        info._obj.UniqueProcessId = child
        info._obj.InheritedFromUniqueProcessId = parent
        returned._obj.value = size - short
        return status

    def snapshot(self, handle):
        self.hit("sample", handle)
        live = {59: 7, 68: 8}[handle] in self.live
        return dict(cycles=4 if live else 17, rss=2, peak_rss=3, commit=4,
                    peak_commit=5, exited=not live, exit_code=259 if live else self.code)

    def debug_kill_on_exit(self):
        self.hit("setup", 0)

    def debug_event(self, timeout_ms):
        try:
            return self.events.get(timeout=timeout_ms / 1000)
        except queue.Empty:
            return None

    def debug_continue(self, e, status):
        key = e.dwDebugEventCode, e.dwProcessId
        self.log.append(("continue", key))
        self.continued[key].set()

    def peer(self):
        self.live.add(8)
        self.groups[10].add(8)
        self.resumed.add(8)
        self.events.put(event(3, 8))

    def finish(self, pid):
        if pid in self.live:
            self.live.remove(pid)
            for members in self.groups.values():
                members.discard(pid)
            if pid in self.resumed:
                self.events.put(event(5, pid))

    def terminate(self, job):
        self.hit("kill", job)
        for pid in self.members(job):
            self.finish(pid)

    def CreatePipe(self, read, write, *_):
        read._obj.value, write._obj.value = self.raw, self.raw + 1
        self.raw += 2
        return True

    def SetHandleInformation(self, *args):
        return True

    def InitializeProcThreadAttributeList(self, buf, count, flags, length):
        length._obj.value = 64
        if buf is not None:
            self.hit("init", 0)
        return buf is not None

    def UpdateProcThreadAttribute(self, *args):
        return True

    def DeleteProcThreadAttributeList(self, buf):
        self.hit("delete", 0)

    def CreateProcessW(self, *args):
        self.hit("create", 59)
        self.process_flags = args[5]
        pi = args[-1]._obj
        pi.hProcess, pi.hThread, pi.dwProcessId = 59, 60, 7
        self.live.add(7)
        return True

    def TerminateProcess(self, h, code):
        self.hit("unassigned", h)
        self.finish(7)
        return True

    def ResumeThread(self, h):
        self.resumed.add(7)
        self.events.put(event(3, 7))
        self.hit("resume", h)
        return 1

    def open_osfhandle(self, handle, flags):
        self.hit("transfer", handle)
        return handle + 1000

    def fdopen(self, fd, *args, **kw):
        self.hit("fdopen", fd)
        stream = Pipe(fd, self.log)
        self.pipes.append(stream)
        return stream

    def close_fd(self, fd):
        self.hit("fd-close", fd)


def fault():
    raise OSError("synthetic boundary fault")


def rejected(fn):
    try:
        fn()
    except (w.Invalid, OSError) as error:
        return error
    return None


class Ownership(unittest.TestCase):
    def setUp(self):
        self.api = api = Boundary()
        doubles = dict(Path=Image, file_hash=lambda path: "bound",
                       os=NS(O_BINARY=0, O_WRONLY=1, O_RDONLY=0, fdopen=api.fdopen,
                             close=api.close_fd),
                       C=NS(sizeof=w.C.sizeof, byref=w.C.byref, cast=lambda *_: None,
                            create_unicode_buffer=lambda *_: None,
                            create_string_buffer=lambda *_: object()))
        patches = [mock.patch.object(w, key, val) for key, val in doubles.items()]
        patches.append(mock.patch.dict(sys.modules, msvcrt=NS(open_osfhandle=api.open_osfhandle)))
        for item in patches:
            item.start()
            self.addCleanup(item.stop)

    def job(self, **kw):
        job = w.OwnedJob({ROOT: "bound", PEER: "bound"}, api=self.api, **kw)
        self.addCleanup(self.drain, job)
        return job

    def drain(self, job):
        if not job.closed:
            rejected(lambda: job.reap(forced=True))
        job.debugger.thread.join(WAIT)
        self.assertFalse(job.debugger.thread.is_alive(), "broker escaped test")

    def registered(self, create=lambda *_: None, exit=lambda *_: None):
        return self.job(peer_root="/work/copy", peer_sha256="bound", on_create=create, on_exit=exit)

    def guard(self, job):
        self.now = 0
        with mock.patch.object(threading.Thread, "start", lambda _: None):
            g = w.Guard(NS(failure=lambda *a, **kw: None), clock=lambda: self.now)
        g.add(job)
        return g

    def spawn(self, job):
        return job.spawn([ROOT], {}, "/work")

    def wait(self, kind, pid):
        self.assertTrue(self.api.continued[kind, pid].wait(WAIT), "debug event not drained")

    def assert_resources(self):
        api = self.api
        self.assertEqual(api.stale, [])
        self.assertEqual(api.live, set())
        self.assertTrue(all(not group for group in api.groups.values()))
        log = Counter(api.log)
        for h in (*api.groups, *api.aliases, 59, 60):
            self.assertEqual(log["close", h], 1, ("not closed exactly once", h))
        for h in range(20, 26):
            self.assertEqual(log["close", h] + log["fd-close", 1000 + h], 1, ("pipe", h))
        self.assertTrue(all(p.closed for p in api.pipes))

    def test_stopped_broker_and_closed_owner_never_submit(self):
        job = self.job()
        job.reap(forced=True)
        broker = job.debugger
        with mock.patch.object(broker.requests, "put", side_effect=w.Invalid("stranded request")) as submit:
            self.assertIsNotNone(rejected(lambda: self.spawn(job)))
            self.assertIsNotNone(rejected(lambda: broker.spawn([ROOT], {}, "/work")))
            self.assertEqual(submit.call_count, 0, "request orphaned behind stopped broker")

    def test_published_owner_after_hard_kill_before_fail(self):
        job = self.job()
        g = self.guard(job)
        self.now = 115
        g._hard_timer(0)
        self.assertTrue(g.hard_fired)
        self.assertIsNotNone(rejected(lambda: self.spawn(job)), "post-timeout worker started")
        self.assertNotIn(("create", 59), self.api.log)
        g.fail("hard-deadline")
        self.assertTrue(job.closed)

    def test_phase_fence_even_before_monitor_tick(self):
        job = self.job()
        g = self.guard(job)
        g.phase_start("calibration", 5)
        self.now = 5
        try:
            self.assertIsNotNone(rejected(lambda: self.spawn(job)), "late phase admitted")
            self.assertNotIn(("create", 59), self.api.log)
        finally:
            g.fail("phase-deadline")
            g._close_duplicates(g.deadline_handles)

    def test_expire_blocked_assignment_cancels_waiter_before_release(self):
        job = self.job()
        g = self.guard(job)
        block, done, result = Pause(), threading.Event(), []
        self.api.hook["assign"] = block

        def request():
            result.append(rejected(lambda: self.spawn(job)))
            done.set()

        t = threading.Thread(target=request, daemon=True)
        t.start()
        try:
            self.assertTrue(block.inside.wait(WAIT))
            self.now = 115
            g._hard_timer(0)
            self.assertTrue(g._kill_complete)
            self.assertEqual([h for op, h in self.api.log if op == "kill"], [max(self.api.aliases)])
            cancelled = done.wait(WAIT)
        finally:
            block.release.set()
            t.join(WAIT)
            rejected(lambda: job.reap(forced=True))
        self.assertFalse(block.expired or t.is_alive())
        self.assertTrue(cancelled, "requester still waiting behind assignment after kill")
        self.assertIsInstance(result[0], w.Invalid)
        self.assertNotIn(("resume", 60), self.api.log)
        self.assert_resources()

    def test_expire_at_setup_never_resumes(self):
        job = self.job()
        g = self.guard(job)

        def expire():
            self.now = 115
            g._hard_timer(0)

        self.api.hook["setup"] = expire
        error = rejected(lambda: self.spawn(job))
        rejected(lambda: job.reap(forced=True))
        self.assertTrue(g._kill_complete)
        self.assertNotIn(("resume", 60), self.api.log, "resumed despite expired admission")
        self.assertIsNotNone(error)
        self.assert_resources()

    def test_expire_during_resume_discards_reply(self):
        job = self.job()
        g = self.guard(job)
        self.api.hook["resume"] = lambda: g._hard_timer(0)
        error = rejected(lambda: self.spawn(job))
        rejected(lambda: job.reap(forced=True))
        self.assertTrue(g.hard_fired)
        self.assertIsNotNone(error, "published expired root")
        self.assert_resources()

    def test_failed_gate_and_kill_do_not_continue(self):
        api = self.api
        api.hook["kill"] = fault
        owner = NS(api=api, job=10, debug_failure=None, registered=set(),
                   gate_peer_before_execution=mock.Mock(side_effect=w.Invalid("gate")))
        broker = w.OwnedJob.ReceiptBroker(owner, start=False)
        rejected(lambda: broker._dispatch(event(3, 8)))
        self.assertIn(("close", 308), api.log)
        self.assertIn(("kill", 10), api.log)
        self.assertNotIn(("continue", (3, 8)), api.log, "failed admission released before kill")
        self.assertIsInstance(broker.error, w.Invalid)
        self.assertEqual(owner.debug_failure["error_class"], "Invalid")
        self.assertIn("OSError", str(owner.debug_failure))

    def delayed_callback(self, kind):
        block = Pause()

        def late(*args):
            block()
            if kind == 5:
                fault()

        job = self.registered(**({"exit": late} if kind == 5 else {"create": late}))
        self.spawn(job)
        self.api.peer()
        if kind == 5:
            self.wait(3, 8)
            self.api.finish(8)
        broker = job.debugger
        try:
            self.assertTrue(block.inside.wait(WAIT))
            # Deterministic failed join while the debug callback owns a live stack.
            with mock.patch.object(broker.thread, "join", return_value=None):
                self.assertIsNotNone(rejected(lambda: job.reap(forced=True)))
            self.assertTrue(broker.thread.is_alive())
            live_aliases = set(self.api.aliases) - self.api.closed
        finally:
            block.release.set()
            broker.thread.join(WAIT)
        self.assertFalse(block.expired or broker.thread.is_alive())
        self.assertEqual(self.api.stale, [], "late callback used closed controller handle")
        self.assertEqual(len(live_aliases), 1, "no broker lease through timeout")
        self.assertIn(("kill", live_aliases.pop()), self.api.log)
        self.assertEqual(self.api.log.count(("close", 68)), 1)
        self.assertNotIn(8, job.registered)
        self.assert_resources()
        self.assertIsNotNone(rejected(lambda: job.reap()), "repeat reap hid failed drain")

    def test_late_exit_fault_keeps_broker_lease(self):
        self.delayed_callback(5)

    def test_late_create_cannot_publish_pending_handles(self):
        self.delayed_callback(3)

    def test_creation_callback_rejection_releases_local_ownership(self):
        calls = []

        def deny(*args):
            calls.append("denied")
            fault()

        job = self.registered(create=deny)
        self.spawn(job)
        self.api.peer()
        self.wait(3, 8)
        self.assertEqual(calls, ["denied"])
        self.assertFalse(self.api.live)
        self.assertIsNotNone(rejected(lambda: job.reap(forced=True)))
        self.assertEqual(self.api.log.count(("close", 68)), 1)
        self.assertEqual(self.api.log.count(("close", 308)), 1)
        self.assertNotIn(8, job.processes)
        self.assert_resources()

    def test_preflight_rejects_debug_identity_mismatch(self):
        job = self.job()
        self.spawn(job)
        self.api.mismatch = True
        self.api.peer()
        self.wait(3, 8)
        self.assertIsNotNone(job.debugger.error, "preflight trusted PID alone")
        self.assertFalse(self.api.live)

    def test_normal_preflight_tree_and_unclaimed_stdio(self):
        job = self.job()
        pid, streams = self.spawn(job)
        self.assertEqual(pid, 7)
        self.assertEqual(len(streams), 3)
        self.api.peer()
        self.wait(3, 8)
        self.assertEqual(job.observe(), [7, 8])
        # Explicit stdio pipes; no implicit console or Job breakaway.
        self.assertEqual(self.api.process_flags, 0x4 | 0x8 | 0x80000 | 0x400 | 1)
        self.api.finish(8)
        self.api.finish(7)
        self.wait(5, 7)
        self.assertEqual(job.exited(7)["exit_code"], 0)
        receipt = job.reap()
        self.assertEqual(receipt["final_members"], [])
        self.assertEqual([p["role"] for p in receipt["final_processes"]], ["worker", "peer"])
        self.assertLess(self.api.log.index(("assigned", 7)), self.api.log.index(("resume", 60)))
        self.assertLess(self.api.log.index(("assigned", 8)), self.api.log.index(("continue", (3, 8))))
        self.assert_resources()

    def hosted(self, case):
        """Run the five probes with in-memory files, real adoption/reap and a stepped timer."""
        from io import BytesIO
        from time import monotonic
        import cua_wrapper_perf_common as common

        class ProbePath(Image):
            def mkdir(self, **kw): pass
            def rmdir(self): pass
            def is_file(self): return mode == "artifact" and self.name == "growth.bin"
            def exists(self): return marker is not None

            def lstat(self):
                if marker is None:
                    raise FileNotFoundError
                return NS(st_mode=0o100600, st_nlink=1, st_size=len(marker))

            def open(self, flags):
                return BytesIO(marker)

        def storage(path):
            nonlocal mode, marker, turn
            mode, marker, turn = path.name, None, 0
            published = set()
            return NS(root=path, published=published, failure_errors={}, peak=0,
                      failure=lambda value, name="failure.json": published.add(name),
                      check=lambda: None, _root=lambda: None, finish=lambda: None,
                      clean_probe=lambda mode: self.assert_resources())

        def boundary():
            self.api = api = Boundary()
            identity = api.identity
            api.identity = lambda h: dict(identity(h), image=ROOT)  # Both are Python.
            api.code = {"memory": 86, "normal": 0}.get(mode, 124)
            w.os.fdopen, w.os.close = api.fdopen, api.close_fd
            sys.modules["msvcrt"].open_osfhandle = api.open_osfhandle
            return api

        guard_type = w.Guard
        # Keep the real snapshot/check methods before replacing WinAPI below.
        snapshot_api = w.WinAPI

        def supervise(store, seconds):
            nonlocal guard
            self.assertEqual(seconds, 2 if mode == "tree" else 12)
            with mock.patch.object(threading.Thread, "start", lambda _: None):
                guard = guard_type(store, seconds, clock=lambda: 0)
            guard.thread = guard.hard_thread = NS(join=lambda **kw: None, is_alive=lambda: False)
            guard.tick()
            return guard

        def expire_in_members():
            # The duplicate can kill without taking the observation lock.
            del self.api.hook["members"]
            if case != "resample-live-short":
                guard.clock = lambda: guard.deadline
                guard._hard_timer(0)
            fired.append("sampling")
            if case in ("resample-short", "first-short", "resample-query-fault",
                        "resample-live-short", "resample-malformed"):
                reason = {"resample-query-fault": "Job membership query failed",
                          "resample-malformed": "invalid Job membership counts"}
                error = w.Invalid(reason.get(case, "Job member inventory cap"))
                if case == "resample-query-fault":
                    error.job_query = ((64, False, 5, None, None, 0),)
                elif case == "resample-malformed":
                    error.job_query = ((64, True, None, 0, 1, 16),)
                else:
                    error.job_query = tuple((capacity, True, None, 2, 1, 24) if i < 4 else
                                            (capacity, True, None, 1, 0, 16)
                                            for i, capacity in enumerate((64, 128, 256, 512, 1024, 2048, 4096)))
                raise error

        def step(delay):
            nonlocal marker, turn
            turn += 1
            self.assertLessEqual(turn, 4, "probe stalled")
            job, = guard.jobs
            api = self.api
            if turn == 1:
                self.wait(3, 7)
                if mode == "normal" and case == "final-snapshot":
                    # Reap must fail closed without losing the failing Win32 site.
                    snapshot = api.snapshot
                    calls = []
                    def final(handle):
                        calls.append(handle)
                        if len(calls) > 1:
                            with mock.patch.object(w.C, "get_last_error", create=True, return_value=87):
                                failing = NS(k=NS(WaitForSingleObject=lambda *_: 0,
                                                  QueryProcessCycleTime=lambda *_: False),
                                             check=snapshot_api.check)
                                snapshot_api.snapshot(failing, handle)
                        return snapshot(handle)
                    api.snapshot = final
                if mode in ("normal", "memory"):
                    api.finish(7)
                    return
                if mode == "artifact":
                    guard.fail("artifact-cap")
                    return
                marker = b"8\n"
                if mode == "tree" and case in ("unrelated", "ungated"):
                    other = 99 if case == "unrelated" else 8
                    api.groups[job.job].add(other)
                    api.live.add(other)  # Outer membership, no debug adoption.
                    return
                api.peer()
                self.wait(3, 8)
                if mode == "tree":
                    if case == "wrong-marker": marker = b"99\n"
                    if case == "missing": marker = None
                    if case in ("first-expiry", "first-short"): api.hook["members"] = expire_in_members
                    if case == "wrong-nested":
                        job.observe()
                        api.groups[job.processes[8]["peer_job"]].clear()
                elif case == "partial":
                    marker = b"8"  # Even a plausible PID prefix is not publication.
                return
            if mode == "monitor":
                if case == "partial" and turn == 2:
                    self.assertFalse(guard.store.armed, "partial marker armed monitor")
                    marker = b"8\n"
                    return
                if case != "unrelated-fault":
                    self.assertTrue(guard.store.armed)
                    with self.assertRaisesRegex(RuntimeError, "authored monitor failure"):
                        guard.store.check()
                guard.fail("monitor-fault:RuntimeError")
                return
            if turn == 2 and case in ("resample", "resample-short", "resample-query-fault",
                                     "resample-live-short", "resample-malformed"):
                api.hook["members"] = expire_in_members
                return
            if turn == 2 and case == "reaped":
                exited = job.exited

                def after_reap(pid):
                    guard.clock = lambda: guard.deadline
                    guard.tick()
                    self.assertTrue(job.closed)
                    fired.append("reaped")
                    return exited(pid)

                job.exited = after_reap
                return
            if case in ("early-root", "early-peer"):
                early = 7 if case == "early-root" else 8
                api.finish(early)  # Before expiry but between samples.
                snapshot = api.snapshot
                handle = 59 if early == 7 else 68
                api.snapshot = lambda h: dict(snapshot(h), exit_code=0) if h == handle else snapshot(h)
            guard.clock = lambda: guard.deadline
            guard.tick()

        guard = mode = marker = turn = None
        fired = []
        w.os.environ = {}
        with mock.patch.multiple(w, Path=ProbePath, WinAPI=boundary, Guard=supervise,
                                 sys=NS(executable=ROOT), time=NS(sleep=step, monotonic=monotonic)), \
                mock.patch.multiple(common, ArtifactStore=storage,
                                    read_json=lambda _: {"attempt_bytes": 70 * w.MIB}):
            result = w.hosted_preflight("/work/probes")
        self.assertEqual(result["status"], "passed")
        self.assertEqual(set(result["checks"]), {"normal", "tree", "memory", "artifact", "monitor"})
        for name, row in result["checks"].items():
            self.assertEqual(set(row), {"reason", "exit_code", "final_members", "monitor_ticks",
                                        "observed_grandchild", "nested_observed", "attempt_bytes",
                                        "evidence_sha256", "peak_bytes"})
            self.assertEqual(row["final_members"], [])
            self.assertIs(row["observed_grandchild"], name in ("tree", "monitor"))
        return fired

    def test_preflight_retains_private_safe_final_snapshot_site_and_code(self):
        import json
        from io import StringIO
        from contextlib import redirect_stdout
        output = StringIO()
        with redirect_stdout(output), self.assertRaisesRegex(w.Invalid, "Job cleanup/accounting failure"):
            self.hosted("final-snapshot")
        self.assertNotIn("process cycles", output.getvalue())
        witness = [json.loads(s) for s in output.getvalue().splitlines() if s.startswith("{")]
        self.assertEqual(len(witness), 1, "missing bounded preflight diagnostic")
        self.assertEqual(witness[0]["probe"], "normal")
        self.assertEqual(witness[0]["cleanup"]["winerror"], 87)
        self.assertRegex(witness[0]["cleanup"]["site"], "^win:[0-9]+$")

    def test_preflight_deadline_during_resample(self):
        self.assertEqual(self.hosted("resample"), ["sampling"])

    def test_preflight_short_query_during_hard_kill_keeps_only_prior_live_witness(self):
        self.assertEqual(self.hosted("resample-short"), ["sampling"])

    def test_preflight_short_query_cannot_create_a_first_live_witness(self):
        with self.assertRaisesRegex(w.Invalid, "missing live preflight tree"):
            self.hosted("first-short")

    def test_preflight_short_query_before_the_hard_deadline_still_fails(self):
        with self.assertRaisesRegex(w.Invalid, "Job member inventory cap"):
            self.hosted("resample-live-short")

    def test_preflight_malformed_membership_still_fails_after_hard_deadline(self):
        with self.assertRaisesRegex(w.Invalid, "invalid Job membership counts"):
            self.hosted("resample-malformed")

    def test_preflight_query_fault_is_not_excused_by_the_hard_deadline(self):
        with self.assertRaisesRegex(w.Invalid, "Job membership query failed"):
            self.hosted("resample-query-fault")

    def test_preflight_reaped_between_loop_and_exit_sample(self):
        self.assertEqual(self.hosted("reaped"), ["reaped"])

    def test_preflight_no_credit_for_other_or_unadopted_members(self):
        for case in ("wrong-marker", "unrelated", "ungated", "wrong-nested", "missing", "first-expiry"):
            with self.subTest(case=case), self.assertRaises(w.Invalid):
                self.hosted(case)

    def test_preflight_both_exits_must_be_forced(self):
        for case in ("early-root", "early-peer"):
            with self.subTest(case=case), self.assertRaises(w.Invalid):
                self.hosted(case)

    def test_preflight_partial_marker_cannot_arm(self):
        self.hosted("partial")

    def test_preflight_unrelated_runtime_error_not_injection(self):
        with self.assertRaises(w.Invalid):
            self.hosted("unrelated-fault")

    def test_preflight_marker_only_complete_with_terminator(self):
        from io import BytesIO

        sink = BytesIO()
        path = mock.MagicMock()
        path.__truediv__.return_value = path
        path.open.return_value.__enter__.return_value = sink
        spawn = mock.Mock(return_value=NS(pid=812))
        with mock.patch.multiple(w, Path=lambda _: path, time=NS(sleep=lambda _: None),
                                 subprocess=NS(Popen=spawn, DEVNULL=-3)):
            self.assertEqual(w.preflight_child("tree", "/work/probes/tree"), 0)
        spawn.assert_called_once()
        self.assertEqual(spawn.call_args.kwargs.get("creationflags"), 0x8)
        path.__truediv__.assert_called_once_with("grandchild.pid")
        path.open.assert_called_once_with("xb")
        self.assertEqual(sink.getvalue(), b"812\n")

    def test_parent_query_must_identify_the_exact_peer(self):
        for status, short, child, parent in ((-1, 0, 8, 7), (0, 1, 8, 7),
                                              (0, 0, 9, 7), (0, 0, 8, 0), (0, 0, 8, 8)):
            with self.subTest(status=status, short=short, child=child, parent=parent):
                self.api.basic = status, short, child, parent
                with self.assertRaises(w.Invalid):
                    self.api.parent_pid(68, 8)

    def test_exact_receipt_and_retirement(self):
        calls = []
        job = self.registered(lambda j, p, i: calls.append(("enter", p)),
                              lambda j, p: calls.append(("exit", p)))
        pid, streams = self.spawn(job)
        self.api.peer()
        self.wait(3, 8)
        self.assertEqual(job.peer_cycles(), 4)
        self.api.finish(8)
        self.wait(5, 8)
        self.assertEqual(job.peer_cycles(), 17)
        ident = job.processes[8]["identity"]
        self.assertEqual(job.retired_peer(8, ident), 17)
        self.assertEqual(ident["parent_pid"], pid)
        with self.assertRaises(w.Invalid):
            job.retired_peer(8, dict(ident, created=99))
        self.assertEqual(calls, [("enter", 8), ("exit", 8)])
        self.api.finish(pid)
        self.wait(5, pid)
        for stream in streams:
            stream.close()
        self.assertEqual(job.reap()["errors"], [])
        self.assert_resources()

    def query_failure_during_reap(self, stage):
        job = self.job()
        self.spawn(job)
        self.wait(3, 7)
        guard = object.__new__(w.Guard)
        guard.phase, guard._context = "startup", {}
        job._guard = guard
        original = self.api.members
        error = w.Invalid("Job member inventory cap")
        error.job_query = ((64, True, None, 2, 1, 24),)
        calls = []
        def query(handle):
            if handle == job.job and threading.current_thread() is threading.main_thread():
                calls.append(handle)
                if len(calls) == (1 if stage == "snapshot" else 2):
                    raise error
            return original(handle)
        with mock.patch.object(self.api, "members", query):
            with self.assertRaisesRegex(w.Invalid, "Job cleanup/accounting failure"):
                job.reap(forced=True)
        self.assertIsNotNone(job.cleanup_origin, "reap discarded the original query failure")
        self.assertEqual(job.cleanup_origin.get("job_query"), [[64, True, None, 2, 1, 24]])
        self.assertEqual(job.last_reap["errors"], ["Invalid"])
        self.assertEqual(job.last_reap["final_members"], [] if stage == "snapshot" else None)
        self.assert_resources()

    def test_reap_preserves_pre_snapshot_query_diagnostic(self):
        self.query_failure_during_reap("snapshot")

    def test_reap_preserves_drain_query_diagnostic(self):
        self.query_failure_during_reap("drain")

    def test_nested_member_blocks_credit_and_reap(self):
        job = self.registered()
        self.spawn(job)
        self.api.peer()
        self.wait(3, 8)
        job.observe()
        self.api.finish(8)
        self.wait(5, 8)
        job.peer_cycles()
        nested = job.processes[8]["peer_job"]
        self.api.groups[nested].add(88)
        ident = job.processes[8]["identity"]
        self.assertIsNotNone(rejected(lambda: job.retired_peer(8, ident)), "nonempty nested Job credited")
        self.assertIsNotNone(rejected(lambda: job.reap(forced=True)), "nonempty nested Job ignored")
        self.assertIn(nested, self.api.closed)

    def test_debug_setup_failure(self):
        self.root_failure("setup")

    def test_identity_failure(self):
        self.root_failure("identity")

    def test_image_failure(self):
        with mock.patch.object(w, "file_hash", return_value="wrong"):
            self.root_failure("hash")

    def root_failure(self, action):
        self.api.hook[action] = fault
        job = self.job()
        self.assertIsNotNone(rejected(lambda: self.spawn(job)))
        rejected(lambda: job.reap(forced=True))
        self.assertIn(("create", 59), self.api.log)
        self.assert_resources()
        self.assertNotIn(("resume", 60), self.api.log, "resumed unvalidated root")

    def test_fdopen_failure_closes_raw_fd_and_previous_stream(self):
        job = self.job()
        self.api.hook["fdopen"] = mock.Mock(side_effect=[None, OSError("fdopen")])
        self.assertIsNotNone(rejected(lambda: self.spawn(job)))
        rejected(lambda: job.reap(forced=True))
        self.assertEqual([h for op, h in self.api.log if op == "fdopen"], [1021, 1022])
        self.assert_resources()

    def test_invalid_attribute_list_not_deleted(self):
        job = self.job()
        self.api.hook["init"] = fault
        self.assertIsNotNone(rejected(lambda: self.spawn(job)))
        rejected(lambda: job.reap(forced=True))
        self.assertNotIn(("delete", 0), self.api.log)
        self.assertTrue(set(range(20, 26)) <= self.api.closed)

    def test_unassigned_cleanup_survives_termination_fault(self):
        job = self.job()
        self.api.hook.update(assign=fault, unassigned=fault)
        self.assertIsNotNone(rejected(lambda: self.spawn(job)))
        rejected(lambda: job.reap(forced=True))
        self.assertIn(("unassigned", 59), self.api.log)
        self.assertNotIn(("resume", 60), self.api.log)
        self.assertTrue({59, 60} <= self.api.closed, "failed termination stranded PI handles")
        self.assertTrue(set(range(20, 26)) <= self.api.closed)

    def test_stopped_owner_even_before_debug_join(self):
        job = self.job()
        job.stopping = True
        self.assertIsNotNone(rejected(lambda: self.spawn(job)), "stopping Job admitted worker")
        self.assertNotIn(("create", 59), self.api.log)

    def test_no_nested_assignment_no_admission(self):
        job = self.registered()
        self.spawn(job)
        self.api.hook["assign"] = fault
        self.api.peer()
        self.wait(3, 8)
        self.assertIsNotNone(job.debugger.error)
        self.assertEqual(self.api.log.count(("close", 68)), 1)
        self.assertEqual(self.api.log.count(("close", 308)), 1)
        self.assertFalse(self.api.live)
        self.assertIsNotNone(rejected(lambda: job.reap(forced=True)))
        self.assert_resources()

    def test_missing_nested_membership_rejects_before_callback(self):
        enter = mock.Mock()
        job = self.registered(create=enter)
        self.spawn(job)
        with mock.patch.object(self.api, "assign", return_value=None):
            self.api.peer()
            self.wait(3, 8)
        self.assertEqual(enter.call_count, 0, "callback ran without nested membership")
        self.assertFalse(self.api.live)
        self.assertIsNotNone(rejected(lambda: job.reap(forced=True)))
        self.assert_resources()

    def test_pending_adoption_during_forced_preflight(self):
        job = self.job()
        self.spawn(job)
        self.api.peer()
        self.wait(3, 8)
        receipt = job.reap(forced=True)
        self.assertEqual([p["pid"] for p in receipt["final_processes"]], [7, 8])
        self.assertEqual(self.api.log.count(("close", 68)), 1)
        self.assert_resources()

    def test_thread_start_failure_releases_all_jobs(self):
        with mock.patch.object(threading.Thread, "start", side_effect=OSError("start")):
            with self.assertRaises(OSError):
                self.job()
        self.assertEqual(self.api.closed, set(self.api.groups) | set(self.api.aliases))
        self.assertIn(10, self.api.closed)

    def test_forced_reap_waits_for_both_signals_within_one_deadline(self):
        job = self.job()
        self.spawn(job)
        self.api.peer()
        self.wait(3, 8)
        self.api.code = 124
        # Job membership and debugger exit can drain before the process handle
        # signals. A pre-signal snapshot is not the final exit or cycle count.
        snapshot = self.api.snapshot
        pending = {59, 68}
        samples = []
        now = [10.0]
        def late(handle):
            value = snapshot(handle)
            if value["exited"]:
                samples.append(handle)
                if handle in pending:
                    pending.remove(handle)
                    return dict(value, exited=False, exit_code=259, cycles=4)
            return value
        def delay(seconds):
            self.assertLessEqual(seconds, 1.0)
            now[0] += seconds
        with mock.patch.object(self.api, "snapshot", late), mock.patch.object(
                w, "time", NS(monotonic=lambda: now[0], sleep=delay)):
            try:
                receipt = job.reap(forced=True)
            except w.Invalid as exc:
                self.fail(f"empty Job sampled before final signal: {exc}; samples={samples}")
        self.assertEqual(samples, [59, 59, 68, 68])
        self.assertEqual(receipt["final_members"], [])
        self.assertEqual([(p["last"]["exit_code"], p["last"]["cycles"])
                          for p in receipt["final_processes"]], [(124, 17), (124, 17)])
        self.assert_resources()

    def test_stuck_signals_share_the_existing_reap_deadline(self):
        job = self.job()
        self.spawn(job)
        self.api.peer()
        self.wait(3, 8)
        now = [10.0]
        def progress(seconds):
            now[0] += seconds
            self.assertLessEqual(now[0], 11.000001, "fresh timeout per handle")
        with mock.patch.object(self.api, "snapshot", return_value=dict(exited=False, exit_code=259)), \
                mock.patch.object(w, "time", NS(monotonic=lambda: now[0], sleep=progress)):
            with self.assertRaisesRegex(w.Invalid, "Job cleanup/accounting failure"):
                job.reap(forced=True)
        self.assertAlmostEqual(now[0], 11.0, places=6)
        self.assertEqual(len(job.last_reap["errors"]), 2)
        self.assert_resources()

    def test_final_members_alone_not_exit(self):
        job = self.job()
        self.spawn(job)
        self.api.finish(7)
        self.wait(5, 7)
        with mock.patch.object(self.api, "snapshot", return_value=dict(exited=False, exit_code=259)):
            self.assertIsNotNone(rejected(job.reap), "unsignalled handle treated as retired")
        self.assert_resources()


class Membership(unittest.TestCase):
    def sample(self, replies, error=234, diagnostics=False):
        self.sizes = []
        self.return_lengths = []
        def query(job, info, buf, size, returned):
            self.assertEqual((job, info), (17, 3))
            if not diagnostics:
                self.assertIsNone(returned)
            self.return_lengths.append(returned is not None)
            width = w.C.sizeof(w.SZ)
            self.sizes.append((size - 8) // width)
            reply = replies[len(self.sizes) - 1]
            if reply is None:
                return False
            assigned, ids = reply
            if returned is not None:
                w.C.cast(returned, w.C.POINTER(w.DWORD))[0] = 8 + len(ids) * width
            w.DWORD.from_buffer(buf, 0).value = assigned
            w.DWORD.from_buffer(buf, 4).value = len(ids)
            for i, pid in enumerate(ids[:self.sizes[-1]]):
                w.SZ.from_buffer(buf, 8 + i * width).value = pid
            return True
        with mock.patch.object(w.C, "get_last_error", create=True, return_value=error):
            api = NS(k=NS(QueryInformationJobObject=query), member_diagnostics=diagnostics)
            return w.WinAPI.members(api, 17)

    def test_short_success_is_not_the_complete_job(self):
        # A live Job can change between sizing and listing. Never combine
        # entries from different observations or accept a partial empty list.
        self.assertEqual(self.sample([(2, [7]), (1, [8])]), [8])
        self.assertEqual(self.sizes, [64, 128])
        self.assertEqual(self.sample([(1, []), (1, [7])]), [7])
        self.assertEqual(self.sample([None, (2, [7]), (0, [])]), [])
        self.assertEqual(self.sizes, [64, 128, 256])

    def test_diagnostic_short_query_keeps_seven_numeric_samples_without_pids(self):
        with self.assertRaisesRegex(w.Invalid, "Job member inventory cap") as caught:
            self.sample([(2, [731])] * 7, diagnostics=True)
        expected = tuple((capacity, True, None, 2, 1, 8 + w.C.sizeof(w.SZ))
                         for capacity in (64, 128, 256, 512, 1024, 2048, 4096))
        self.assertEqual(getattr(caught.exception, "job_query", None), expected)
        self.assertEqual(self.return_lengths, [True] * 7)
        self.assertNotIn("731", str(expected))

    def test_diagnostic_query_fault_has_no_unwritten_counts_or_stale_error(self):
        with self.assertRaisesRegex(w.Invalid, "Job membership query failed") as caught:
            self.sample([None], error=5, diagnostics=True)
        self.assertEqual(getattr(caught.exception, "job_query", None),
                         ((64, False, 5, None, None, 0),))
        with self.assertRaises(w.Invalid) as short:
            self.sample([(2, [731])] * 7, error=5, diagnostics=True)
        self.assertTrue(all(row[2] is None for row in short.exception.job_query))

    def test_origin_only_publishes_bounded_typed_member_query_rows(self):
        guard = object.__new__(w.Guard)
        guard.phase = "startup"
        guard._context = {}
        error = w.Invalid("private-path-marker")
        error.job_query = ((64, True, None, 2, 1, 16),)
        self.assertEqual(guard._origin(error).get("job_query"), [[64, True, None, 2, 1, 16]])
        for invalid in (((64, True, None, "private-path-marker", 1, 16),),
                        ((64, True, None, 2, 1, 16),) * 8,
                        ((65, True, None, 2, 1, 16),),
                        ((64, True, 5, 2, 1, 16),)):
            with self.subTest(invalid=invalid):
                error.job_query = invalid
                self.assertNotIn("job_query", guard._origin(error))
                self.assertNotIn("private-path-marker", repr(guard._origin(error)))

    def test_persistent_short_job_stays_bounded_and_fails_closed(self):
        with self.assertRaises(w.Invalid):
            self.sample([(2, [7])] * 7)
        self.assertEqual(self.sizes, [64, 128, 256, 512, 1024, 2048, 4096])

    def test_malformed_job_counts_and_query_faults_are_not_partial_success(self):
        for reply in ((0, [8]), (65, list(range(65))), (4097, []), None):
            with self.subTest(reply=reply), self.assertRaises(w.Invalid):
                self.sample([reply, (0, [])], error=5)
            self.assertEqual(self.sizes, [64])


class Signal(unittest.TestCase):
    def setUp(self):
        self.api = Boundary()
        self.api.p = self.api
        self.calls = []
        self.signal = 0
        self.api.WaitForSingleObject = self.wait
        self.api.GetExitCodeProcess = self.code
        self.api.QueryProcessCycleTime = self.cycles
        self.api.GetProcessMemoryInfo = lambda *_: True

    def wait(self, handle, delay):
        self.calls.append("wait")
        return self.signal

    def code(self, handle, code):
        code._obj.value = 0 if "wait" in self.calls else 259
        self.calls.append("code")
        return True

    def cycles(self, handle, cycles):
        cycles._obj.value = 111 if "wait" in self.calls else 10
        self.calls.append("cycles")
        return True

    def test_signal_precedes_final_status_and_cycles(self):
        snap = w.WinAPI.snapshot(self.api, 68)
        self.assertEqual((snap["exited"], snap["exit_code"], snap["cycles"]), (True, 0, 111))
        self.assertEqual(self.calls[0], "wait")

    def test_wait_failed_not_a_live_process(self):
        self.signal = 0xffffffff
        with self.assertRaises(w.Invalid):
            w.WinAPI.snapshot(self.api, 68)
        self.assertEqual(self.calls, ["wait"])

    def test_running_not_final(self):
        self.signal = 258
        self.assertFalse(w.WinAPI.snapshot(self.api, 68)["exited"])


if __name__ == "__main__":
    unittest.main()
