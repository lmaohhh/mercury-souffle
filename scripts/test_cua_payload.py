#!/usr/bin/env python3
"""Offline synthetic CUA consumer/staging tests. No driver, network or native execution."""
from __future__ import annotations

import base64
import contextlib
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch
import warnings
import zipfile

import cua_payload as cua

PROBE = runpy.run_path(str(Path(__file__).with_name("probe-cua-windows.py")))


def blob(data):
    return hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()


class PinAndPaths(unittest.TestCase):
    def test_literal_reviewed_pin_and_layout(self):
        self.assertEqual((cua.VERSION, cua.RELEASE_COMMIT, cua.ARCHIVE_BYTES, cua.ARCHIVE_SHA256),
            ("0.88.2", "f5c4e1bfbe292157595242c554881ab4505c30e0", 26_227_837,
             "e272d0aa91465354887c0b9c6091b972224910341482427486fff2c07d53895b"))
        self.assertEqual(cua.MEMBERS, {"cua-driver.exe":28376912, "cua-driver-uia.exe":16990544,
            "cua_driver_sdk.dll":21663056, "cua_driver_node_runtime.node":637776, "cua_driver_abi.h":7962})
        self.assertEqual(set(cua.PE_FILES), {"cua-driver.exe", "cua-driver-uia.exe", "cua_driver_sdk.dll", "cua_driver_node_runtime.node"})

    def test_unsafe_paths_duplicate_json_and_archive_aliases(self):
        for name in ("../x", "/x", "C:/x", "x\\y", "a/./b", "a//b", "x.", "x/../z", "x\n", "CON", "a/LPT1.exe"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                cua.safe_name(name)
        with self.assertRaisesRegex(ValueError, "Duplicate JSON"):
            cua.strict_json(b'{"files":{},"files":{}}')
        for names in (("x", "X"), ("x", "x"), ("../escape",)):
            with self.subTest(names=names), io.BytesIO() as data:
                with warnings.catch_warnings(), zipfile.ZipFile(data, "w") as archive:
                    warnings.simplefilter("ignore", UserWarning)
                    for name in names:
                        archive.writestr(name, b"synthetic")
                data.seek(0)
                with zipfile.ZipFile(data) as archive, self.assertRaises(ValueError):
                    cua.zip_members(archive)

    def test_notice_metadata_is_pinned_and_content_addressed(self):
        data = b"SYNTHETIC NOTICE FIXTURE, NEVER SHIPPED\n"
        metadata = dict(type="file", path="LICENSE.md", encoding="base64", size=len(data),
                        sha=blob(data), content=base64.b64encode(data).decode())
        with patch.object(cua, "fetch", return_value=json.dumps(metadata).encode()) as fetch:
            got, proof = cua.fetch_notice("LICENSE")
        self.assertEqual(got, data)
        self.assertIn("?ref=f5c4e1bfbe292157595242c554881ab4505c30e0", fetch.call_args.args[0])
        self.assertEqual(proof["sha256"], hashlib.sha256(data).hexdigest())
        for key, value in (("sha", "a" * 40), ("path", "other"), ("size", 0), ("type", "dir")):
            bad = dict(metadata, **{key: value})
            with self.subTest(key=key), patch.object(cua, "fetch", return_value=json.dumps(bad).encode()), self.assertRaises(ValueError):
                cua.fetch_notice("LICENSE")

    def test_fetch_is_bounded(self):
        response = io.BytesIO(b"12345")
        response.url = "https://example.invalid/synthetic"
        with patch.object(cua, "urlopen", return_value=response), self.assertRaisesRegex(ValueError, "oversized"):
            cua.fetch("https://example.invalid/synthetic", 4)


    def test_fetch_job_token_is_limited_to_the_two_exact_metadata_urls(self):
        prefix = "https://api.github.com/repos/trycua/cua/contents/"
        suffix = "?ref=f5c4e1bfbe292157595242c554881ab4505c30e0"
        allowed = [prefix + p + suffix for p in
                   ("LICENSE.md", "libs/cua-driver/rust/THIRD_PARTY_NOTICES.md")]
        forbidden = [cua.ARCHIVE_URL, "https://example.invalid/metadata",
                     prefix + "LICENSE.md?ref=main", allowed[0] + "&extra=true",
                     allowed[0].replace("api.github.com", "api.github.com.evil.invalid"),
                     allowed[0].replace("api.github.com", "api.github.com:443"),
                     allowed[0].replace("https://", "http://"),
                     allowed[0].replace("api.github.com", "api.github.com@evil.invalid")]
        for token in ("synthetic-job-credential", ""):
            for url in allowed + forbidden:
                response = io.BytesIO(b"abc")
                response.url = "https://example.invalid/synthetic-response"
                with self.subTest(url=url, authenticated=bool(token)), patch.dict(
                        os.environ, {"MERCURY_CUA_GITHUB_TOKEN": token}), patch.object(
                        cua, "urlopen", return_value=response) as transport:
                    self.assertEqual(cua.fetch(url, 3), b"abc")
                    request = transport.call_args.args[0]
                    self.assertEqual(request.get_header("Authorization"),
                                     "Bearer " + token if token and url in allowed else None)
                    self.assertEqual(transport.call_args.kwargs, {"timeout": 30})
                    transport.assert_called_once()

    def test_fetch_redirect_does_not_forward_the_supplier_job_token(self):
        from urllib.request import HTTPRedirectHandler
        url = ("https://api.github.com/repos/trycua/cua/contents/LICENSE.md"
               "?ref=f5c4e1bfbe292157595242c554881ab4505c30e0")
        response = io.BytesIO(b"abc")
        response.url = url
        with patch.dict(os.environ, {"MERCURY_CUA_GITHUB_TOKEN": "synthetic-job-credential"}), \
                patch.object(cua, "urlopen", return_value=response) as transport:
            cua.fetch(url, 3)
        request = transport.call_args.args[0]
        self.assertEqual(request.get_header("Authorization"), "Bearer synthetic-job-credential")
        for location in ("https://example.invalid/redirect", "https://api.github.com/other"):
            with self.subTest(location=location):
                redirected = HTTPRedirectHandler().redirect_request(request, None, 302, "Found", {}, location)
                self.assertIsNone(redirected.get_header("Authorization"))
                self.assertNotIn("synthetic-job-credential", repr(redirected.header_items()))

    def test_fetch_rate_limit_stays_a_single_failing_request(self):
        from urllib.error import HTTPError
        url = ("https://api.github.com/repos/trycua/cua/contents/LICENSE.md"
               "?ref=f5c4e1bfbe292157595242c554881ab4505c30e0")
        error = HTTPError(url, 403, "rate limit exceeded", {}, io.BytesIO(b"synthetic error"))
        with patch.object(cua, "urlopen", side_effect=error) as transport:
            with self.assertRaises(HTTPError) as raised:
                cua.fetch(url, 3)
        self.assertIs(raised.exception, error)
        transport.assert_called_once()
        error.close()


class SyntheticPayload(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="mercury-cua-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.pe = b"MZ" + b"\0" * 58 + (64).to_bytes(4, "little") + b"PE\0\0" + b"\0" * 60
        self.members = {name: 128 for name in ("cua-driver.exe", "cua-driver-uia.exe", "cua_driver_sdk.dll", "cua_driver_node_runtime.node")}
        self.members["cua_driver_abi.h"] = 20
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(patch.object(cua, "MEMBERS", self.members))
        self.notices = {"LICENSE": b"SYNTHETIC LICENSE FIXTURE, NEVER SHIPPED\n",
                        "THIRD_PARTY_NOTICES.md": (b"SYNTHETIC NOTICE FIXTURE, NEVER SHIPPED\n" * 600)[:18277]}
        self.stack.enter_context(patch.object(cua, "NOTICES_BLOB", blob(self.notices["THIRD_PARTY_NOTICES.md"])))
        self.stack.enter_context(patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}))
        self.archive = self.root / "synthetic.zip"
        with zipfile.ZipFile(self.archive, "w") as archive:
            for name in self.members:
                archive.writestr(name, b"header fixture bytes" if name.endswith(".h") else self.pe)
        self.stack.enter_context(patch.object(cua, "ARCHIVE_BYTES", self.archive.stat().st_size))
        self.stack.enter_context(patch.object(cua, "ARCHIVE_SHA256", cua.file_hash(self.archive)))
        self.stack.enter_context(patch.object(cua, "fetch", side_effect=self.fetch))

    def fetch(self, url, maximum):
        if url == cua.ARCHIVE_URL:
            return self.archive.read_bytes()
        for name, path in cua.NOTICE_PATHS.items():
            if f"/contents/{path}?ref={cua.RELEASE_COMMIT}" in url:
                data = self.notices[name]
                return json.dumps(dict(type="file", path=path, encoding="base64", size=len(data),
                    sha=blob(data), content=base64.b64encode(data).decode())).encode()
        raise AssertionError(f"Unexpected synthetic transport URL {url}")

    def stage(self):
        # The tests exercise the production parser/stager with synthetic pins; no authentic payload claim.
        if os.name != "nt":
            self.skipTest("Atomic hosted stage test requires Windows filesystem semantics")
        destination = self.root / "payload"
        cua.stage(destination)
        return destination

    def test_complete_atomic_stage_receipt_covers_notices_and_header(self):
        destination = self.stage()
        receipt = cua.verify_directory(destination)
        self.assertEqual(set(receipt["files"]), set(self.members) | {"LICENSE", "THIRD_PARTY_NOTICES.md", "mercury-cua-supplier.json"})
        self.assertEqual((destination / "LICENSE").read_bytes(), self.notices["LICENSE"])
        self.assertEqual({p.name for p in self.root.iterdir()}, {"payload", "synthetic.zip"})

    def test_receipt_schema_matches_gateway_deny_unknown_fields(self):
        receipt = cua.verify_directory(self.stage())
        self.assertEqual(set(receipt), {"package", "version", "binary", "archive_sha256", "release_commit", "files"})
        self.assertIn("mercury-cua-supplier.json",receipt["files"])

    def test_existing_destination_is_preserved(self):
        destination = self.root / "payload"
        destination.mkdir()
        marker = destination / "owner.txt"
        marker.write_bytes(b"keep")
        with self.assertRaisesRegex(ValueError, "already exists"):
            cua.stage(destination)
        self.assertEqual(marker.read_bytes(), b"keep")

    def test_failed_supplier_fetch_never_exposes_partial_payload(self):
        if os.name != "nt":
            self.skipTest("Windows filesystem contract")
        with patch.object(cua, "fetch_notice", side_effect=ValueError("synthetic supplier metadata missing")):
            with self.assertRaisesRegex(ValueError, "supplier metadata missing"):
                cua.stage(self.root / "payload")
        self.assertEqual({p.name for p in self.root.iterdir()}, {"synthetic.zip"})

    def test_size_hash_layout_controls_before_extraction(self):
        cua.verify_archive(self.archive)
        with patch.object(cua, "ARCHIVE_BYTES", self.archive.stat().st_size + 1), self.assertRaisesRegex(ValueError, "byte size"):
            cua.verify_archive(self.archive)
        with patch.object(cua, "ARCHIVE_SHA256", "a" * 64), self.assertRaisesRegex(ValueError, "SHA256"):
            cua.verify_archive(self.archive)
        with patch.object(cua, "MEMBERS", dict(self.members, **{"cua-cursor-theme.exe": 1})), self.assertRaisesRegex(ValueError, "layout"):
            cua.verify_archive(self.archive)

    def test_exact_pin_file_map_and_notice_tampering_refused(self):
        destination = self.stage()
        original = (destination / cua.RECEIPT).read_bytes()
        cases = [("release_commit", "a" * 40), ("archive_sha256", "b" * 64), ("archive_bytes", True),
                 ("version", "0.76.3"), ("required_files", []), ("files", {}), ("notices", {})]
        for key, value in cases:
            bad = cua.strict_json(original)
            bad[key] = value
            (destination / cua.RECEIPT).write_text(json.dumps(bad), encoding="utf-8")
            with self.subTest(key=key), self.assertRaises(ValueError):
                cua.verify_directory(destination)
        (destination / cua.RECEIPT).write_bytes(original)
        (destination / "LICENSE").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            cua.verify_directory(destination)

    def test_hashed_supplier_metadata_missing_required_notice_size_or_provenance_refuses(self):
        destination = self.stage()
        supplier_path = destination/cua.SUPPLIER
        original = supplier_path.read_bytes()
        receipt_path = destination/cua.RECEIPT
        for key,value in (("archive_bytes",1),("required_files",[]),("notices",{})):
            bad = cua.strict_json(original)
            bad[key] = value
            supplier_path.write_text(json.dumps(bad),encoding="utf-8")
            receipt_path.write_text(json.dumps(cua.receipt_for(destination)),encoding="utf-8")
            with self.subTest(key=key),self.assertRaises(ValueError):
                cua.verify_directory(destination)
        supplier_path.write_bytes(original)
        receipt_path.write_text(json.dumps(cua.receipt_for(destination)),encoding="utf-8")
        self.assertEqual(cua.verify_directory(destination)["version"],"0.88.2")

    def test_supplier_git_blob_checked_against_actual_notice_not_only_receipt_hash(self):
        destination = self.stage()
        notice = destination/"LICENSE"
        notice.write_bytes(b"SYNTHETIC ALTERED NOTICE FIXTURE")
        supplier_path = destination/cua.SUPPLIER
        supplier = cua.strict_json(supplier_path.read_bytes())
        supplier["notices"]["LICENSE"].update(bytes=notice.stat().st_size,sha256=cua.file_hash(notice))
        supplier_path.write_text(json.dumps(supplier),encoding="utf-8")
        (destination/cua.RECEIPT).write_text(json.dumps(cua.receipt_for(destination)),encoding="utf-8")
        with self.assertRaisesRegex(ValueError,"Git blob"):
            cua.verify_directory(destination)

    def test_missing_extra_member_and_pe_corruption_refused(self):
        destination = self.stage()
        path = destination / "cua-driver-uia.exe"
        data = path.read_bytes()
        path.unlink()
        with self.assertRaisesRegex(ValueError, "exactly"):
            cua.verify_directory(destination)
        path.write_bytes(data)
        extra = destination / "extra.exe"
        extra.write_bytes(b"not allowed")
        with self.assertRaisesRegex(ValueError, "exactly"):
            cua.verify_directory(destination)
        extra.unlink()
        path.write_bytes(b"NO" + data[2:])
        receipt = cua.strict_json((destination / cua.RECEIPT).read_bytes())
        receipt["files"][path.name] = cua.file_hash(path)
        (destination / cua.RECEIPT).write_text(json.dumps(receipt), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "PE payload"):
            cua.verify_directory(destination)

    def portable(self, destination, omit=None, extra=None, *, empty=(), extra_bytes=b"unexpected"):
        portable = self.root / "portable.zip"
        with zipfile.ZipFile(portable, "w") as archive:
            for name in ("Mercury/Mercury.exe", "Mercury/mercury-python-host.exe", "Mercury/python/Lib/os.py"):
                archive.writestr(name, b"" if name in empty else b"SYNTHETIC NONEXECUTABLE APP FIXTURE")
            for path in destination.iterdir():
                if path.name != omit:
                    archive.write(path, "Mercury/cua-driver/" + path.name)
            if extra:
                archive.writestr(extra, extra_bytes)
        return portable

    def test_empty_python_package_marker_is_a_valid_portable_member(self):
        destination = self.stage()
        marker = "Mercury/python/Lib/pydoc_data/__init__.py"
        portable = self.portable(destination, extra=marker, extra_bytes=b"")
        self.assertEqual(cua.verify_portable(portable)["version"], "0.88.2")
        with zipfile.ZipFile(portable) as archive:
            self.assertEqual(archive.read(marker), b"")

    def test_portable_required_launch_members_stay_nonempty(self):
        destination = self.stage()
        for name in ("Mercury/Mercury.exe", "Mercury/mercury-python-host.exe", "Mercury/python/Lib/os.py"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "launch layout is incomplete"):
                cua.verify_portable(self.portable(destination, empty={name}))

    def test_required_cua_members_stay_nonempty_even_with_matching_receipt_hashes(self):
        destination = self.stage()
        receipt_path = destination / cua.RECEIPT
        for name in set(self.members) | set(cua.NOTICE_PATHS):
            path = destination / name
            original = path.read_bytes()
            path.write_bytes(b"")
            receipt_path.write_text(json.dumps(cua.receipt_for(destination)), encoding="utf-8")
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "CUA file byte size mismatch"):
                cua.verify_portable(self.portable(destination))
            path.write_bytes(original)
        receipt_path.write_text(json.dumps(cua.receipt_for(destination)), encoding="utf-8")
        self.assertEqual(cua.verify_portable(self.portable(destination))["version"], "0.88.2")

    def test_portable_consumer_binds_all_pins_bytes_layout_and_paths(self):
        destination = self.stage()
        self.assertEqual(cua.verify_portable(self.portable(destination))["version"], "0.88.2")
        for omit, extra in (("cua_driver_abi.h", None), (None, "Mercury/cua-driver/extra.dll"),
                            (None, "../outside"), (None, "Mercury/CUA-DRIVER/evil.exe")):
            with self.subTest(omit=omit, extra=extra), self.assertRaises(ValueError):
                cua.verify_portable(self.portable(destination, omit, extra))


class BoundedProbe(unittest.TestCase):
    def test_exact_version_not_a_substring_or_wrong_stderr(self):
        PROBE["check_version"](b"cua-driver 0.88.2\r\n", b"")
        for out, err in ((b"cua-driver 0.88.20\n", b""), (b"0.88.2\n", b""),
                         (b"cua-driver 0.88.2\nextra\n", b""), (b"cua-driver 0.88.2\n", b"warning")):
            with self.subTest(out=out, err=err), self.assertRaises(ValueError):
                PROBE["check_version"](out, err)

    def test_supervisor_limit_and_timeout_close_exact_job(self):
        class Process:
            def __init__(self, data, pending=False):
                self.stdout, self.stderr = io.BytesIO(data), io.BytesIO()
                self.returncode = None if pending else 0
                self.killed = False
            def poll(self): return self.returncode
            def kill(self): self.killed, self.returncode = True, -1
            def wait(self, timeout): return self.returncode
        for data, seconds, expected in ((b"x" * 30, 1, ValueError), (b"", 0, TimeoutError)):
            process = Process(data, pending=(seconds == 0))
            closed = []
            with self.assertRaises(expected):
                PROBE["collect"](process, lambda: closed.append(True), seconds, maximum=10)
            self.assertEqual(closed, [True])
            if seconds == 0:
                self.assertTrue(process.killed)


class SupervisorCorrections(unittest.TestCase):
    """Boundary fakes only; this class never creates a process or calls Windows."""
    def test_drain_read_and_close_errors_never_report_success(self):
        import threading
        class Broken(io.BytesIO):
            def __init__(self, operation):
                super().__init__(b"cua-driver 0.88.2\n")
                self.operation = operation
            def read(self, count):
                if self.operation == "read":
                    raise OSError("synthetic read fault")
                return super().read(count)
            def close(self):
                super().close()
                if self.operation == "close":
                    raise OSError("synthetic close fault")
        class Process:
            returncode = 0
            def poll(self): return self.returncode
            def wait(self, timeout): return self.returncode
        for index in (0, 1):
            for operation in ("read", "close"):
                process = Process()
                streams = [io.BytesIO(), io.BytesIO()]
                streams[index] = Broken(operation)
                process.stdout, process.stderr = streams
                closed = []
                with self.subTest(index=index, operation=operation), patch.object(threading, "excepthook", lambda args: None):
                    with self.assertRaisesRegex((OSError, ValueError), "synthetic .* fault"):
                        PROBE["collect"](process, lambda: closed.append(True), 1)
                self.assertEqual(closed, [True])

    def test_job_memory_limits_are_applied_and_read_back_before_resume(self):
        import ctypes
        events, configured = [], []
        class Call:
            def __init__(self, function): self.function = function
            def __call__(self, *args): return self.function(*args)
        class Kernel:
            def __init__(self):
                def set_limits(handle, kind, ptr, size):
                    configured.append(bytes(ptr._obj))
                    events.append(("limits", ptr._obj.basic.flags, ptr._obj.process_memory, ptr._obj.job_memory))
                    return 1
                def query(handle, kind, ptr, size, returned):
                    if kind == 9:
                        ctypes.memmove(ptr, configured[-1], len(configured[-1]))
                    elif kind == 1:
                        ptr._obj.total_processes = 1
                        ptr._obj.active_processes = 0
                    events.append(("query", kind))
                    return 1
                def duplicate(*args):
                    args[3]._obj.value = 55
                    return 1
                def membership(process, job, result):
                    result._obj.value = 1
                    return 1
                functions = dict(CreateJobObjectW=lambda *a: 44, SetInformationJobObject=set_limits,
                    QueryInformationJobObject=query, AssignProcessToJobObject=lambda *a: events.append(("assign",)) or 1,
                    CloseHandle=lambda *a: 1, OpenProcess=lambda *a: 66, GetCurrentProcess=lambda: 99, DuplicateHandle=duplicate,
                    IsProcessInJob=membership, WaitForSingleObject=lambda *a: 0,
                    TerminateJobObject=lambda *a: 1, TerminateProcess=lambda *a: 1,
                    NtResumeProcess=lambda *a: events.append(("resume",)) or 0)
                for name, function in functions.items(): setattr(self, name, Call(function))
        class Process:
            _handle = 88
            pid = 101
        kernel = Kernel()
        with patch.object(ctypes, "WinDLL", lambda *a, **k: kernel, create=True):
            job = PROBE["OwnedJob"](Process())
            try:
                self.assertEqual(job.root_pid, Process.pid)
                limits = next(row for row in events if row[0] == "limits")
                self.assertEqual(limits[1] & (0x2000 | 0x100 | 0x200), 0x2000 | 0x100 | 0x200)
                self.assertEqual(limits[1] & (0x800 | 0x1000), 0, "no breakaway flags")
                self.assertEqual(limits[2:], (512 * 1024 * 1024, 1024 * 1024 * 1024))
                self.assertLess(events.index(limits), events.index(("assign",)))
                self.assertLess(events.index(("query", 9)), events.index(("resume",)))
            finally:
                job.close()

    def test_cleanup_fault_does_not_skip_exact_root_reap(self):
        class Process:
            def __init__(self):
                self.stdout, self.stderr = io.BytesIO(), io.BytesIO()
                self.returncode, self.waited, self.killed = None, False, False
            def poll(self): return self.returncode
            def kill(self): self.killed, self.returncode = True, -1
            def wait(self, timeout): self.waited = True; return self.returncode
        def close_fault(): raise OSError("synthetic cleanup fault")
        process = Process()
        with self.assertRaisesRegex((OSError, ValueError), "synthetic cleanup fault"):
            PROBE["collect"](process, close_fault, 0)
        self.assertTrue(process.killed)
        self.assertTrue(process.waited)


if __name__ == "__main__":
    unittest.main()