#!/usr/bin/env python3
"""Exact-owned hosted Windows probe supervision; local tests inject boundary fakes."""
from __future__ import annotations

import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time

MAX_OUTPUT = 1024 * 1024
PROCESS_MEMORY = 512 * 1024 * 1024
JOB_MEMORY = 1024 * 1024 * 1024
LIMIT_FLAGS = 0x2000 | 0x100 | 0x200  # kill-on-close, process memory, job memory
BREAKAWAY_FLAGS = 0x800 | 0x1000
DETACHED_PROCESS = 0x8  # No console host; unrelated to Job breakaway.
CLEANUP_SECONDS = 5.0
DRAIN_SECONDS = 2.0
NORMAL_RETIRE_SECONDS = 1.0


class ProbeFailure(ValueError):
    def __init__(self, reason, issues=(), *, evidence=None):
        self.reason, self.issues, self.evidence = reason, tuple(issues), evidence or {}
        details = "; ".join(f"{phase}: {type(error).__name__}: {str(error)[:2048]}" for phase, error in issues)
        super().__init__(f"Probe {reason} failure" + (f": {details}" if details else ""))


class ProbeDeadline(TimeoutError):
    reason = "deadline"


def attempt(issues, phase, function):
    try:
        return function()
    except BaseException as error:
        issues.append((phase, error))
        return None


def raise_issues(issues, reason, evidence):
    if not issues:
        return
    if len(issues) == 1 and isinstance(issues[0][1], (ProbeFailure, ProbeDeadline)):
        error = issues[0][1]
        error.evidence = evidence
        raise error
    raise ProbeFailure(reason, issues, evidence=evidence)


class BasicLimits(ctypes.Structure):
    _fields_ = [("per_process_time", ctypes.c_int64), ("per_job_time", ctypes.c_int64),
                ("flags", wintypes.DWORD), ("minimum", ctypes.c_size_t), ("maximum", ctypes.c_size_t),
                ("active", wintypes.DWORD), ("affinity", ctypes.c_size_t),
                ("priority", wintypes.DWORD), ("scheduling", wintypes.DWORD)]


class IoCounters(ctypes.Structure):
    _fields_ = [(name, ctypes.c_uint64) for name in
                ("read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes")]


class ExtendedLimits(ctypes.Structure):
    _fields_ = [("basic", BasicLimits), ("io", IoCounters), ("process_memory", ctypes.c_size_t),
                ("job_memory", ctypes.c_size_t), ("peak_process", ctypes.c_size_t), ("peak_job", ctypes.c_size_t)]


class Accounting(ctypes.Structure):
    _fields_ = [(name, ctypes.c_int64) for name in ("user", "kernel", "period_user", "period_kernel")] + [
        (name, wintypes.DWORD) for name in ("page_faults", "total_processes", "active_processes", "terminated_processes")]


def validate_limits(info):
    fields = ("flags", "process_limit_bytes", "job_limit_bytes", "peak_process_bytes", "peak_job_bytes")
    if not isinstance(info, dict) or any(type(info.get(name)) is not int or info[name] < 0 for name in fields):
        raise OSError("Missing/invalid private-job memory accounting")
    if (info["flags"] & LIMIT_FLAGS != LIMIT_FLAGS or info["flags"] & BREAKAWAY_FLAGS
            or info["process_limit_bytes"] != PROCESS_MEMORY or info["job_limit_bytes"] != JOB_MEMORY):
        raise OSError("Private job memory/kill/no-breakaway limits did not read back exactly")
    if info["peak_process_bytes"] > PROCESS_MEMORY or info["peak_job_bytes"] > JOB_MEMORY:
        raise OSError("Private job exceeded its enforced memory ceiling")


class WindowsApi:
    """All WinAPI calls are here; merely importing this module calls none of them."""
    def __init__(self):
        self.kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        signatures = {
            "CreateJobObjectW": (wintypes.HANDLE, [ctypes.c_void_p, wintypes.LPCWSTR]),
            "SetInformationJobObject": (wintypes.BOOL, [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]),
            "QueryInformationJobObject": (wintypes.BOOL, [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p]),
            "AssignProcessToJobObject": (wintypes.BOOL, [wintypes.HANDLE, wintypes.HANDLE]),
            "IsProcessInJob": (wintypes.BOOL, [wintypes.HANDLE, wintypes.HANDLE, ctypes.POINTER(wintypes.BOOL)]),
            "TerminateJobObject": (wintypes.BOOL, [wintypes.HANDLE, wintypes.UINT]),
            "TerminateProcess": (wintypes.BOOL, [wintypes.HANDLE, wintypes.UINT]),
            "WaitForSingleObject": (wintypes.DWORD, [wintypes.HANDLE, wintypes.DWORD]),
            "CloseHandle": (wintypes.BOOL, [wintypes.HANDLE]),
            "GetCurrentProcess": (wintypes.HANDLE, []),
            "DuplicateHandle": (wintypes.BOOL, [wintypes.HANDLE, wintypes.HANDLE, wintypes.HANDLE,
                ctypes.POINTER(wintypes.HANDLE), wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]),
            "OpenProcess": (wintypes.HANDLE, [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]),
        }
        for name, (result, arguments) in signatures.items():
            function = getattr(self.kernel, name)
            function.restype, function.argtypes = result, arguments
        self.native = ctypes.WinDLL("ntdll")
        self.native.NtResumeProcess.argtypes = [wintypes.HANDLE]
        self.native.NtResumeProcess.restype = ctypes.c_long

    @staticmethod
    def checked(result):
        if not result:
            raise ctypes.WinError(ctypes.get_last_error())
        return result

    def create_job(self):
        return self.checked(self.kernel.CreateJobObjectW(None, None))  # unnamed, non-inheritable

    def duplicate_root(self, process):
        current, result = self.kernel.GetCurrentProcess(), wintypes.HANDLE()
        self.checked(self.kernel.DuplicateHandle(current, int(process._handle), current, ctypes.byref(result), 0, False, 2))
        return result.value

    def set_limits(self, job):
        limits = ExtendedLimits()
        limits.basic.flags, limits.process_memory, limits.job_memory = LIMIT_FLAGS, PROCESS_MEMORY, JOB_MEMORY
        self.checked(self.kernel.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)))

    def limits(self, job):
        info = ExtendedLimits()
        self.checked(self.kernel.QueryInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info), None))
        return dict(flags=info.basic.flags, process_limit_bytes=info.process_memory, job_limit_bytes=info.job_memory,
                    peak_process_bytes=info.peak_process, peak_job_bytes=info.peak_job)

    def accounting(self, job):
        info = Accounting()
        self.checked(self.kernel.QueryInformationJobObject(job, 1, ctypes.byref(info), ctypes.sizeof(info), None))
        return dict(active_processes=info.active_processes, total_processes=info.total_processes,
                    terminated_processes=info.terminated_processes)

    def assign(self, job, process):
        self.checked(self.kernel.AssignProcessToJobObject(job, process))

    def is_member(self, job, process):
        result = wintypes.BOOL()
        self.checked(self.kernel.IsProcessInJob(process, job, ctypes.byref(result)))
        return bool(result.value)

    def resume(self, process):
        if self.native.NtResumeProcess(process) < 0:
            raise OSError("Unable to resume exact job-owned probe")

    def terminate_job(self, job):
        self.checked(self.kernel.TerminateJobObject(job, 1))

    def terminate_root(self, process):
        self.checked(self.kernel.TerminateProcess(process, 1))

    def wait(self, process, seconds):
        result = self.kernel.WaitForSingleObject(process, max(0, min(5000, int(seconds * 1000))))
        if result not in (0, 258):
            raise OSError(f"Exact process-handle wait failed: {result}")
        return result == 0

    def open_process(self, pid):
        return self.checked(self.kernel.OpenProcess(0x100000 | 0x1000, False, pid))  # synchronize + query only

    def close(self, handle):
        self.checked(self.kernel.CloseHandle(handle))


class OwnedJob:
    def __init__(self, process, *, api=None):
        self.api = WindowsApi() if api is None else api
        self.root_pid = process.pid  # Popen identity for marker comparison only; never reopen the root
        self.handle, self.root, self.members = None, None, []
        self.assigned, self.closed, self.cleanup_error = False, False, None
        self.last, self.receipt, self.samples = {}, {}, 0
        try:
            self.handle = self.api.create_job()
            self.root = self.api.duplicate_root(process)
            self.api.set_limits(self.handle)
            validate_limits(self.api.limits(self.handle))  # before assignment AND resume
            self.api.assign(self.handle, self.root)
            self.assigned = True
            if not self.api.is_member(self.handle, self.root):
                raise OSError("Exact suspended root was not assigned to its private job")
            self.api.resume(self.root)
        except BaseException as error:
            issues = [("job setup", error)]
            attempt(issues, "setup cleanup", lambda: self.cleanup(force=True))
            raise_issues(issues, "setup", self.receipt)

    def sample(self):
        limits, accounting = self.api.limits(self.handle), self.api.accounting(self.handle)
        validate_limits(limits)
        self.samples += 1
        self.last = dict(limits, **accounting, monitor_samples=self.samples)
        return dict(self.last)

    def pin_member(self, pid):
        if type(pid) is not int or not 0 < pid <= 0xFFFFFFFF:
            raise ValueError("Invalid owned synthetic peer PID")
        handle = self.api.open_process(pid)
        try:
            if not self.api.is_member(self.handle, handle) or self.api.wait(handle, 0):
                raise OSError("Synthetic descendant is not a live member of the exact private job")
        except BaseException:
            self.api.close(handle)
            raise
        self.members.append(handle)

    def _close_handles(self, issues):
        remaining = []
        for handle in reversed(self.members):
            try:
                self.api.close(handle)
            except BaseException as error:
                issues.append(("descendant handle close", error))
                remaining.append(handle)
        self.members = remaining
        for name in ("root", "handle"):
            handle = getattr(self, name)
            if handle is not None:
                try:
                    self.api.close(handle)
                except BaseException as error:
                    issues.append((f"{name} handle close", error))
                else:
                    setattr(self, name, None)
        self.closed = self.root is None and self.handle is None and not self.members

    def cleanup(self, *, force):
        if self.closed:
            if self.cleanup_error is not None:
                raise self.cleanup_error
            return dict(self.receipt)
        issues = [] if self.cleanup_error is None else [("prior failed cleanup", self.cleanup_error)]
        deadline = time.monotonic() + CLEANUP_SECONDS
        receipt = dict(self.last, final_members=None, root_signaled=False, pinned_members=len(self.members),
                       member_handles_signaled=0, forced=force, terminated=False)
        try:
            if self.handle is not None:
                initial = attempt(issues, "initial job accounting", lambda: self.api.accounting(self.handle))
                # Only a normal root exit receives a bounded accounting-retirement grace.
                retirement = min(deadline, time.monotonic() + NORMAL_RETIRE_SECONDS)
                while not force and initial is not None and initial["active_processes"] and time.monotonic() < retirement:
                    time.sleep(0.01)
                    initial = attempt(issues, "normal job retirement", lambda: self.api.accounting(self.handle))
                receipt["initial_members"] = None if initial is None else initial["active_processes"]
                if not force and (initial is None or initial["active_processes"]):
                    issues.append(("normal cleanup", OSError("Private job retained descendants after normal root exit")))
                if force or initial is None or initial["active_processes"]:
                    attempt(issues, "terminate exact job", lambda: self.api.terminate_job(self.handle))
                    receipt["terminated"] = True
            if self.root is not None:
                if not self.assigned:
                    attempt(issues, "terminate unassigned suspended root", lambda: self.api.terminate_root(self.root))
                signaled = attempt(issues, "root handle wait", lambda: self.api.wait(self.root, max(0, deadline - time.monotonic())))
                receipt["root_signaled"] = signaled is True
                if signaled is not True:
                    issues.append(("root handle", OSError("Exact root handle did not signal")))
            if self.handle is not None:
                final = attempt(issues, "final job accounting", lambda: self.api.accounting(self.handle))
                while final is not None and final["active_processes"] and time.monotonic() < deadline:
                    time.sleep(0.01)
                    final = attempt(issues, "final job retirement", lambda: self.api.accounting(self.handle))
                if final is not None:
                    receipt.update(final_members=final["active_processes"], total_processes=final["total_processes"])
                if receipt["final_members"] != 0:
                    issues.append(("final job accounting", OSError("Cannot prove zero final private-job members")))
                final_limits = attempt(issues, "final memory limits", lambda: self.api.limits(self.handle))
                if final_limits is not None:
                    attempt(issues, "final memory ceiling", lambda: validate_limits(final_limits))
                    receipt.update(final_limits)
            for handle in self.members:
                signaled = attempt(issues, "descendant handle wait", lambda h=handle: self.api.wait(h, max(0, deadline - time.monotonic())))
                if signaled is True:
                    receipt["member_handles_signaled"] += 1
                else:
                    issues.append(("descendant handle", OSError("Pinned private-job descendant did not signal")))
        except BaseException as error:
            issues.append(("job cleanup", error))
        finally:
            self._close_handles(issues)  # kill-on-last-close remains the failure backstop
        receipt["handles_closed"] = self.closed
        self.receipt = receipt
        if issues:
            self.cleanup_error = ProbeFailure("cleanup", issues, evidence=receipt)
            raise self.cleanup_error
        return dict(receipt)

    def close(self):
        return self.cleanup(force=True)


def collect(process, close_job, seconds: float, maximum: int = MAX_OUTPUT, *, monitor=None, evidence=None):
    """Bound combined capture; drain faults and every cleanup fault are fatal."""
    state = {} if evidence is None else evidence
    buffers, drain_errors, threads = [bytearray(), bytearray()], [], []
    streams, started = (process.stdout, process.stderr), set()
    lock, exceeded = threading.Lock(), threading.Event()
    deadline, issues, reason = time.monotonic() + seconds, [], "normal"

    def drain(index, stream):
        label = ("stdout", "stderr")[index]
        try:
            while data := stream.read(4096):
                with lock:
                    remaining = maximum - sum(map(len, buffers))
                    buffers[index].extend(data[:max(remaining, 0)])
                    if len(data) > remaining:
                        exceeded.set()
                        break
        except BaseException as error:
            with lock:
                drain_errors.append((label + ".read", error))
        finally:
            try:
                stream.close()
            except BaseException as error:
                with lock:
                    drain_errors.append((label + ".close", error))

    try:
        for index, stream in enumerate(streams):
            thread = threading.Thread(target=drain, args=(index, stream), daemon=True)
            thread.start()
            started.add(index)
            threads.append(thread)
        while True:
            if monitor is not None:
                try:
                    monitor()
                except ProbeFailure:
                    raise
                except BaseException as error:
                    raise ProbeFailure("monitor", [("monitor", error)]) from error
            with lock:
                failed = bool(drain_errors)
            if failed:
                raise ProbeFailure("drain")
            if exceeded.is_set():
                raise ProbeFailure("output", [("combined output", ValueError("Probe output limit exceeded"))])
            if process.poll() is not None and not any(t.is_alive() for t in threads):
                break
            if time.monotonic() >= deadline:
                raise ProbeDeadline("Probe deadline exceeded")
            time.sleep(0.01)
        if process.returncode != 0:
            raise ProbeFailure("exit", [("root exit", ValueError(f"Probe exit status {process.returncode}; bounded stderr={bytes(buffers[1])[:2048]!r}"))])
    except BaseException as error:
        reason = getattr(error, "reason", "supervision")
        issues.append(("supervision", error))
    state["reason"] = reason
    cleanup_issues = []
    cleanup = attempt(cleanup_issues, "private job cleanup", close_job)
    if cleanup is not None:
        state["cleanup"] = cleanup
    def reap():
        if process.poll() is None:
            process.kill()  # exact Popen-owned handle only, never PID/name-wide
        process.wait(timeout=CLEANUP_SECONDS)
    attempt(cleanup_issues, "exact root reap", reap)
    for index, stream in enumerate(streams):
        if index not in started:
            attempt(cleanup_issues, ("stdout", "stderr")[index] + ".close before start", stream.close)
    drain_deadline = time.monotonic() + DRAIN_SECONDS
    for thread in threads:
        attempt(cleanup_issues, "drain join", lambda t=thread: t.join(timeout=max(0, drain_deadline - time.monotonic())))
    stopped = all(not thread.is_alive() for thread in threads)
    if not stopped:
        cleanup_issues.append(("drain termination", OSError("Probe drain threads did not stop")))
    with lock:
        captured_errors = list(drain_errors)
    # Include each original read/close fault, even when both operations fail.
    if captured_errors:
        issues = [(phase, error) for phase, error in issues if not (isinstance(error, ProbeFailure) and error.reason == "drain")]
        issues.extend(captured_errors)
        reason = "drain"
    if cleanup_issues:
        issues.extend(cleanup_issues)
        reason = "cleanup"
    state.update(drains_stopped=stopped, captured_bytes=sum(map(len, buffers)))
    raise_issues(issues, reason, dict(state))
    return bytes(buffers[0]), bytes(buffers[1])


def run_owned(argv: list[str], seconds: float, *, engine: bool = False, fixture: bool = False, observer=None, evidence=None):
    if os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true":
        raise ValueError("Real payload probing is hosted-Windows-only")
    # CREATE_NO_WINDOW can allocate a console host for each Python fixture.
    # Keep the real driver and engine launch policy unchanged.
    console = DETACHED_PROCESS if fixture else 0x08000000
    process = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        cwd=str(Path(argv[0]).parent), env={"GITHUB_ACTIONS": "true"} if engine else {}, creationflags=0x4 | console)
    job, cleanup_started, started_drains, result, issues = None, False, False, None, []
    state = {} if evidence is None else evidence
    try:
        job = OwnedJob(process)
        def monitor():
            sample = job.sample()
            if observer is not None:
                observer(job, sample)
        def cleanup():
            nonlocal cleanup_started
            cleanup_started = True
            return job.cleanup(force=state.get("reason") != "normal")
        started_drains = True
        result = collect(process, cleanup, seconds, monitor=monitor, evidence=state)
    except BaseException as error:
        issues.append(("owned probe", error))
    primary_count = len(issues)
    if job is not None and not cleanup_started:
        attempt(issues, "uncollected job cleanup", job.close)
    def reap():
        if process.poll() is None:
            process.kill()
        process.wait(timeout=CLEANUP_SECONDS)
    attempt(issues, "final exact root reap", reap)
    if not started_drains:
        for name in ("stdout", "stderr"):
            attempt(issues, name + ".close", getattr(process, name).close)
    # Popen's original handle is distinct from our duplicated liveness handle.
    if hasattr(process, "_handle"):
        count = len(issues)
        attempt(issues, "Popen process handle close", lambda: process._handle.Close())
        state["popen_handle_closed"] = len(issues) == count
    if len(issues) > primary_count:
        raise ProbeFailure("cleanup", issues, evidence=dict(state))
    raise_issues(issues, "supervision", dict(state))
    return result


MAX_SELFTEST_ARTIFACTS = 8 * 1024 * 1024
SELFTEST_MODES = ("normal", "timeout", "output", "memory", "monitor")


def marker(directory, name, data):
    temporary = directory / (name + ".tmp")
    with temporary.open("x", encoding="utf-8", newline="\n") as output:
        json.dump(data, output)
    temporary.rename(directory / name)


def check_artifacts(directory):
    total = 0
    allowed = {"root-ready.json", "grandchild-ready.json", "memory-result.json", "release", "finish"}
    for path in directory.iterdir():
        try:
            info = path.lstat()
        except FileNotFoundError:
            if path.name.endswith(".tmp") and path.with_suffix("").is_file():
                continue  # owned atomic marker renamed; final settled inventory is checked again
            raise
        if (path.name.removesuffix(".tmp") not in allowed or not path.is_file() or path.is_symlink()
                or getattr(info, "st_file_attributes", 0) & 0x400):
            raise OSError("Unexpected self-test artifact/reparse point")
        total += info.st_size
        if total > MAX_SELFTEST_ARTIFACTS:
            raise OSError("Self-test artifact byte limit exceeded")
    return total


def read_marker(directory, name, nonce):
    path = directory / name
    if path.stat().st_size > 65536:
        raise OSError("Oversized synthetic peer marker")
    value = json.loads(path.read_text(encoding="utf-8"))
    if value.get("nonce") != nonce:
        raise OSError("Synthetic peer marker identity mismatch")
    return value


def fixture_identity_error(root_pid, root, child):
    reported, descendant = root.get("grandchild_pid"), child.get("pid")
    pids = (root_pid, root.get("pid"), reported, descendant)
    if not all(type(pid) is int and 0 < pid <= 0xFFFFFFFF for pid in pids):
        return "invalid-pid"
    if root["pid"] != root_pid:
        return "root-pid"
    if reported != descendant:
        return "grandchild-pid"
    if descendant == root_pid:
        return "aliased-pid"
    return None


def check_fixture_inventory(stage, active, total, *, expected_active, reason=None):
    # Only fixed labels and bounded DWORD counts may reach the hosted error line.
    def count(value):
        return value if type(value) is int and 0 <= value <= 0xFFFFFFFF else "invalid"

    active, total = count(active), count(total)
    if reason is None:
        if active != expected_active:
            reason = "active"
        elif total != 2:
            reason = "total"
        else:
            return
    raise OSError("Synthetic child/grandchild private-job inventory mismatch "
                  f"stage={stage} reason={reason} active={active} total={total}")


def selftest_observer(directory, nonce, mode, observed):
    def observe(job, sample):
        observed["artifact_bytes"] = max(observed["artifact_bytes"], check_artifacts(directory))
        observed["monitor_samples"] += 1
        if not observed["ready"] and all((directory / name).is_file() for name in ("root-ready.json", "grandchild-ready.json")):
            root = read_marker(directory, "root-ready.json", nonce)
            child = read_marker(directory, "grandchild-ready.json", nonce)
            current = job.sample()  # markers can appear after the earlier monitor snapshot
            check_fixture_inventory("ready", current.get("active_processes"), current.get("total_processes"),
                                    expected_active=2, reason=fixture_identity_error(job.root_pid, root, child))
            job.pin_member(child["pid"])
            observed["ready"] = True
            marker(directory, "release", {"nonce": nonce})
        if observed["ready"] and mode == "monitor":
            raise OSError("synthetic monitor failure")
        if mode == "memory" and (directory / "memory-result.json").is_file():
            memory = read_marker(directory, "memory-result.json", nonce)
            if memory.get("denied") is not True or memory.get("request_bytes") != PROCESS_MEMORY:
                raise OSError("Synthetic memory allocation was not refused by the process ceiling")
            observed["memory_refused"] = True
            raise ProbeFailure("memory", [("synthetic memory refusal", MemoryError("512 MiB request refused with interpreter already resident"))])
    return observe


def supervisor_self_test():
    """Hosted only: real Python child + grandchild, never a product/driver/input probe."""
    if os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true":
        raise ValueError("Supervisor self-test is hosted-Windows-only")
    parent = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
    start, cases = time.monotonic(), []
    for mode in SELFTEST_MODES:
        remaining = 60 - (time.monotonic() - start) - CLEANUP_SECONDS - DRAIN_SECONDS
        seconds = min(3 if mode == "timeout" else 10, remaining)
        if seconds <= 0:
            raise ProbeDeadline("Supervisor self-test total deadline exhausted")
        with tempfile.TemporaryDirectory(prefix="mercury-cua-supervisor-", dir=parent) as temporary:
            directory, nonce = Path(temporary), os.urandom(16).hex()
            observed = dict(ready=False, artifact_bytes=0, monitor_samples=0, memory_refused=False)
            state, caught = {}, None
            argv = [str(Path(sys.executable).resolve(strict=True)), "-I", "-S", "-u", str(Path(__file__).resolve()),
                    "--supervisor-peer", mode, str(directory), nonce]
            try:
                out, err = run_owned(argv, seconds, engine=True, fixture=True, evidence=state,
                    observer=selftest_observer(directory, nonce, mode, observed))
                if out or err:
                    raise ValueError("Unexpected normal synthetic peer output")
            except (ProbeFailure, ProbeDeadline) as error:
                caught = error
            observed["artifact_bytes"] = max(observed["artifact_bytes"], check_artifacts(directory))
            expected = {"normal": None, "timeout": "deadline", "output": "output", "memory": "memory", "monitor": "monitor"}[mode]
            actual = None if caught is None else caught.reason
            cleanup = state.get("cleanup", {})
            try:
                validate_limits(cleanup)
                check_fixture_inventory("cleanup", cleanup.get("final_members"), cleanup.get("total_processes"),
                                        expected_active=0)
            except OSError as error:
                issues = [] if caught is None else [(mode, caught)]
                issues.append((mode, error))
                raise ProbeFailure("self-test", issues, evidence=state) from error
            if (actual != expected or not observed["ready"] or not observed["artifact_bytes"]
                    or not observed["monitor_samples"] or state.get("drains_stopped") is not True
                    or cleanup.get("root_signaled") is not True
                    or cleanup.get("handles_closed") is not True or state.get("popen_handle_closed") is not True
                    or cleanup.get("pinned_members") != 1 or cleanup.get("member_handles_signaled") != 1
                    or cleanup["peak_process_bytes"] <= 0
                    or cleanup["peak_job_bytes"] <= 0):
                raise ProbeFailure("self-test", [(mode, caught or ValueError("Missing exact cleanup/monitor proof"))], evidence=state)
            if mode == "normal" and cleanup.get("terminated"):
                raise ValueError("Ordinary synthetic child/grandchild did not exit naturally")
            if mode == "memory" and not observed["memory_refused"]:
                raise ValueError("Memory preflight did not exercise refusal")
            if mode == "monitor" and "synthetic monitor failure" not in str(caught):
                raise ValueError("A different failure masked the injected monitor fault")
            if mode == "output" and state.get("captured_bytes") != MAX_OUTPUT:
                raise ValueError("Output preflight did not exercise the full combined byte ceiling")
            cases.append(dict(mode=mode, intended_reason=expected or "normal", observed_reason=actual or "normal",
                              cleanup=cleanup, drains_stopped=True, captured_bytes=state["captured_bytes"], **observed))
    if time.monotonic() - start > 60:
        raise ProbeDeadline("Supervisor self-test exceeded total deadline")
    return dict(supervisor_self_test="PASS", process_memory_bytes=PROCESS_MEMORY, job_memory_bytes=JOB_MEMORY,
                combined_output_bytes=MAX_OUTPUT, artifact_limit_bytes=MAX_SELFTEST_ARTIFACTS, cases=cases,
                real_driver="NOT RUN", desktop_input=False)


def synthetic_peer(mode, directory, nonce):
    """Private hosted fixture entry; the supervisor assigns the root before resume."""
    if (os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true" or not directory.is_dir()
            or directory.is_symlink() or not directory.name.startswith("mercury-cua-supervisor-")
            or len(nonce) != 32 or any(c not in "0123456789abcdef" for c in nonce)):
        raise ValueError("Invalid private hosted self-test fixture")
    if mode == "grandchild":
        marker(directory, "grandchild-ready.json", dict(nonce=nonce, pid=os.getpid()))
        while not (directory / "finish").is_file():
            time.sleep(0.01)
        return
    child = subprocess.Popen([sys.executable, "-I", "-S", "-u", str(Path(__file__).resolve()),
        "--supervisor-grandchild", str(directory), nonce], stdin=subprocess.DEVNULL,
        creationflags=DETACHED_PROCESS)  # inherits private job; never BREAKAWAY_FROM_JOB
    marker(directory, "root-ready.json", dict(nonce=nonce, pid=os.getpid(), grandchild_pid=child.pid))
    while not (directory / "release").is_file():
        if child.poll() is not None:
            raise ValueError("Synthetic grandchild exited before ownership observation")
        time.sleep(0.01)
    if mode == "normal":
        marker(directory, "finish", dict(nonce=nonce))
        if child.wait(timeout=4) != 0:
            raise ValueError("Ordinary synthetic grandchild failed")
        return
    if mode == "memory":
        denied = False
        try:
            allocation = bytearray(PROCESS_MEMORY)
        except MemoryError:
            denied = True
        else:
            del allocation
        marker(directory, "memory-result.json", dict(nonce=nonce, denied=denied, request_bytes=PROCESS_MEMORY))
    if mode == "output":
        for _ in range(MAX_OUTPUT // 4096 + 1):
            os.write(sys.stdout.fileno(), b"x" * 4096)
    while True:
        time.sleep(1)


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--supervisor-grandchild":
        synthetic_peer("grandchild", Path(sys.argv[2]), sys.argv[3])
    elif len(sys.argv) == 5 and sys.argv[1] == "--supervisor-peer" and sys.argv[2] in SELFTEST_MODES:
        synthetic_peer(sys.argv[2], Path(sys.argv[3]), sys.argv[4])
    else:
        raise SystemExit("Internal hosted synthetic peer entry only")
