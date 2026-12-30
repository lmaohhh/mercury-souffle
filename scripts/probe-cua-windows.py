#!/usr/bin/env python3
"""Hosted-only, bounded exact-owned CUA version and candidate-engine metadata probe."""
from __future__ import annotations

import argparse
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import threading
import time

from cua_payload import VERSION, verify_directory

MAX_OUTPUT = 1024 * 1024


def check_version(stdout: bytes, stderr: bytes) -> None:
    if stdout not in (f"cua-driver {VERSION}\n".encode(), f"cua-driver {VERSION}\r\n".encode()) or stderr:
        raise ValueError("CUA --version output must be exactly cua-driver 0.88.2 with no stderr")


class OwnedJob:
    """Create suspended, attach to a kill-on-close job, then resume: no unowned spawn window."""
    def __init__(self, process):
        size_t = ctypes.c_size_t

        class Basic(ctypes.Structure):
            _fields_ = [("per_process_time", ctypes.c_int64), ("per_job_time", ctypes.c_int64),
                        ("flags", wintypes.DWORD), ("minimum", size_t), ("maximum", size_t),
                        ("active", wintypes.DWORD), ("affinity", size_t),
                        ("priority", wintypes.DWORD), ("scheduling", wintypes.DWORD)]

        class IO(ctypes.Structure):
            _fields_ = [(name, ctypes.c_uint64) for name in
                        ("read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes")]

        class Extended(ctypes.Structure):
            _fields_ = [("basic", Basic), ("io", IO), ("process_memory", size_t),
                        ("job_memory", size_t), ("peak_process", size_t), ("peak_job", size_t)]

        self.kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        self.kernel.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
        self.kernel.CreateJobObjectW.restype = wintypes.HANDLE
        self.kernel.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
        self.kernel.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
        self.kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        self.handle = self.kernel.CreateJobObjectW(None, None)
        if not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())
        limits = Extended()
        limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, no breakaway.
        try:
            if not self.kernel.SetInformationJobObject(self.handle, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
                raise ctypes.WinError(ctypes.get_last_error())
            if not self.kernel.AssignProcessToJobObject(self.handle, int(process._handle)):
                raise ctypes.WinError(ctypes.get_last_error())
            native = ctypes.WinDLL("ntdll")
            native.NtResumeProcess.argtypes = [wintypes.HANDLE]
            native.NtResumeProcess.restype = ctypes.c_long
            if native.NtResumeProcess(int(process._handle)) < 0:
                raise OSError("Unable to resume exact job-owned probe")
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.handle:
            self.kernel.CloseHandle(self.handle)
            self.handle = None


def collect(process, close_job, seconds: float, maximum: int = MAX_OUTPUT) -> tuple[bytes, bytes]:
    """Only byte buffers up to the combined bound; always close the exact owned tree."""
    buffers = [bytearray(), bytearray()]
    lock = threading.Lock()
    exceeded = threading.Event()

    def drain(index, stream):
        try:
            while data := stream.read(4096):
                with lock:
                    remaining = maximum - sum(map(len, buffers))
                    buffers[index].extend(data[:max(remaining, 0)])
                    if len(data) > remaining:
                        exceeded.set()
                        return
        finally:
            stream.close()

    threads = [threading.Thread(target=drain, args=(i, stream), daemon=True)
               for i, stream in enumerate((process.stdout, process.stderr))]
    for thread in threads:
        thread.start()
    deadline = time.monotonic() + seconds
    try:
        while process.poll() is None or any(t.is_alive() for t in threads):
            if exceeded.is_set():
                raise ValueError("Probe output limit exceeded")
            if time.monotonic() >= deadline:
                raise TimeoutError("Probe deadline exceeded")
            time.sleep(0.01)
        if exceeded.is_set():
            raise ValueError("Probe output limit exceeded")
        if process.returncode != 0:
            raise ValueError(f"Probe exit status {process.returncode}; bounded stderr={bytes(buffers[1])[:2048]!r}")
        return bytes(buffers[0]), bytes(buffers[1])
    finally:
        close_job()
        if process.poll() is None:
            process.kill()
        process.wait(timeout=5)
        for thread in threads:
            thread.join(timeout=2)


def run_owned(argv: list[str], seconds: float, *, engine: bool = False) -> tuple[bytes, bytes]:
    if os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true":
        raise ValueError("Real payload probing is hosted-Windows-only")
    process = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               cwd=str(Path(argv[0]).parent), env={"GITHUB_ACTIONS": "true"} if engine else {}, creationflags=0x4 | 0x08000000)
    job = None
    try:
        job = OwnedJob(process)
        return collect(process, job.close, seconds)
    finally:
        if job:
            job.close()
        if process.poll() is None:
            process.kill()
        process.wait(timeout=5)


def probe(driver_root: Path, engine_probe: Path | None) -> dict:
    verify_directory(driver_root)
    driver = (driver_root / "cua-driver.exe").resolve(strict=True)
    stdout, stderr = run_owned([str(driver), "--version"], 15)
    check_version(stdout, stderr)
    result = {"version": VERSION, "version_exact": True, "engine_probe": "NOT RUN"}
    if engine_probe is not None:
        engine_probe = engine_probe.resolve(strict=True)
        stdout, stderr = run_owned([str(engine_probe), str(driver)], 60, engine=True)
        if stderr:
            raise ValueError(f"Unexpected candidate-engine stderr: {stderr[:2048]!r}")
        summary = json.loads(stdout)
        if (summary.get("closed") is not True or summary.get("refreshed") is not True
                or summary.get("tools_call_count") != 0 or summary.get("required_tool_count") != 8):
            raise ValueError("Candidate-engine probe did not prove its metadata-only contract")
        result["engine_probe"] = summary
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver-root", type=Path, required=True)
    parser.add_argument("--engine-probe", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    try:
        result = probe(args.driver_root, args.engine_probe)
    except (OSError, ValueError, TimeoutError) as error:
        parser.exit(1, f"CUA check-only runtime probe failed: {error}\n")
    text = json.dumps(result, indent=2) + "\n"
    if args.output:
        with args.output.open("x", encoding="utf-8", newline="\n") as output:
            output.write(text)
    print(text, end="")


if __name__ == "__main__":
    main()