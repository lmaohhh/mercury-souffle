"""Pure-data tests only: no Cargo, native API, process, network, or disk writes."""
import contextlib
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import stat
import sys
import types
import unittest
from unittest import mock

sys.dont_write_bytecode = True
SOURCE = Path(__file__).with_name("cargo_failure_receipt.py")
STDLIB = Path(sys.base_prefix) / "Lib"
spec = importlib.util.spec_from_file_location("cargo_failure_receipt_fixture", SOURCE)
diag = importlib.util.module_from_spec(spec)
spec.loader.exec_module(diag)

# Imports/source loading are complete. Even accidental tests cannot start native work.
def _audit(event, args):
    if (event.startswith(("socket.", "subprocess.", "ctypes.", "winreg.")) or
            event in {"os.system", "os.posix_spawn", "os.spawn", "os.startfile", "os.exec",
                      "os.mkdir", "os.remove", "os.rmdir", "os.rename", "os.link", "os.symlink",
                      "os.truncate", "os.chmod", "os.chdir", "os.putenv", "os.unsetenv"}):
        raise AssertionError("fixture_side_effect_blocked")
    if event == "open":
        mode, flags = args[1], args[2]
        if ((isinstance(mode, str) and any(c in mode for c in "wax+")) or
                (isinstance(flags, int) and flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC))):
            raise AssertionError("fixture_disk_write_blocked")
        # Only authored source may be opened by traceback/linecache after loading.
        if (isinstance(args[0], (str, bytes)) and Path(os.fsdecode(args[0])) not in {SOURCE, Path(__file__)}
                and not Path(os.fsdecode(args[0])).is_relative_to(STDLIB)):
            raise AssertionError("fixture_disk_read_blocked")

sys.addaudithook(_audit)

MARKER = b"SYNTHETIC_ONLY_DO_NOT_COPY_95a725b7"
PRIVATE = rb"C:\Users\fixture-person\Private Workspace\token-file.txt"
URL = b"https://fixture-user:fixture-password@invalid.example/private?token=fixture-token-value"
RAW = b"arbitrary diagnostic prose not in any output enum"


def receipt(stdout=b"", stderr=b""):
    return diag._receipt({slot: (diag._row("ok", data, len(data)), data)
                          for slot, data in (("stdout", stdout), ("stderr", stderr))})


class ToyPath:
    def __init__(self, text="owned", lookup=None):
        self.text, self.lookup = text, lookup
    def __truediv__(self, part):
        return ToyPath(self.text + "/" + part, self.lookup)
    def lstat(self):
        return self.lookup(self.text)


class TrackedStream(io.BytesIO):
    def __init__(self, data):
        super().__init__(data)
        self.requests = []
    def fileno(self):
        return 17
    def read(self, count=-1):
        self.requests.append(count)
        return super().read(count)


def st_for(size, **changes):
    fields = dict(st_dev=1, st_ino=2, st_mode=stat.S_IFREG | 0o600, st_nlink=1,
                  st_size=size, st_mtime_ns=10, st_ctime_ns=11, st_file_attributes=0)
    fields.update(changes)
    return types.SimpleNamespace(**fields)


def read_fixture(data, *, metadata=None, changed=False, open_error=False, parent_changed=False):
    opened, looked, streams = [], [], []
    st = metadata or st_for(len(data))
    def lookup(name):
        looked.append(name)
        return st
    def opener(path, flags):
        opened.append((path.text, flags))
        if open_error:
            raise PermissionError(MARKER.decode())
        return 17
    def fdopen(fd, mode):
        stream = TrackedStream(data)
        streams.append(stream)
        return stream
    count = [0]
    def fstat(fd):
        count[0] += 1
        return st_for(len(data), st_mtime_ns=99) if changed and count[0] > 1 else st
    fake_os = types.SimpleNamespace(O_RDONLY=os.O_RDONLY, O_BINARY=getattr(os, "O_BINARY", 0),
        O_NOFOLLOW=8, O_NONBLOCK=16, open=opener, fdopen=fdopen, fstat=fstat,
        close=lambda fd: None)
    with mock.patch.object(diag, "os", fake_os), mock.patch.object(diag, "_directory_ids",
            side_effect=[((1, 1),), ((1, 9),) if parent_changed else ((1, 1),)]):
        row, sampled = diag._read_log(ToyPath(lookup=lookup), "stderr")
    return row, sampled, opened, looked, streams


class PrivacyAndSignals(unittest.TestCase):
    def test_closed_schema_and_no_private_bytes(self):
        payload = b"error: failed to get crate as a dependency\nCaused by:\nfailed to download from " + URL + b"\n" + PRIVATE + b"\n" + MARKER + b"\n" + RAW
        record = receipt(stderr=payload)
        output = diag._encode(record)
        parsed = json.loads(output)
        self.assertEqual(parsed["signal_categories"], ["registry_or_git_fetch"])
        self.assertEqual(parsed["match_status"], "signals_present")
        self.assertEqual(parsed["logs"]["stderr"]["sampled_bytes"], len(payload))
        self.assertEqual(parsed["logs"]["stderr"]["sample_sha256"], diag.hashlib.sha256(payload).hexdigest())
        for forbidden in (MARKER, PRIVATE, URL, RAW, b"fixture-person", b"fixture-token", b"failed to get"):
            self.assertNotIn(forbidden, output)
        self.assertLessEqual(len(output), 16 * 1024)
        self.assertEqual(set(parsed), {"schema", "kind", "phase", "diagnostic_status", "match_status",
            "log_read_cap_bytes", "receipt_cap_bytes", "logs", "signal_categories", "rust_error_codes", "rust_codes_clipped"})
        self.assertEqual(set(parsed["logs"]), {"stdout", "stderr"})
        self.assertEqual(set(parsed["logs"]["stdout"]), {"state", "file_bytes", "sample_offset", "sampled_bytes", "sample_sha256", "truncated"})

    def test_unknown_is_unknown_not_root_cause(self):
        output = diag._encode(receipt(stderr=MARKER + PRIVATE + URL + RAW))
        value = json.loads(output)
        self.assertEqual(value["match_status"], "unknown")
        self.assertEqual(value["signal_categories"], [])
        self.assertEqual(value["rust_error_codes"], [])
        for token in (MARKER, PRIVATE, URL, RAW):
            self.assertNotIn(token, output)

    def test_broad_early_cargo_signals(self):
        # Independent expected enum per common diagnostic, never interpolated into output.
        cases = [
            (b"could not load Cargo configuration", "cargo_configuration"),
            (b"unexpected argument '--fixture' found", "cargo_cli"),
            (b"the option is only accepted on the nightly compiler", "cargo_unstable_option"),
            (b"the lock file needs to be updated but --locked was passed", "lockfile"),
            (b"failed to parse manifest at", "manifest_workspace"),
            (b"failed to load workspace member", "manifest_workspace"),
            (b"failed to read Cargo.toml", "path_dependency"),
            (b"failed to load manifest for dependency", "path_dependency"),
            (b"no matching package named fixture found", "dependency_resolution"),
            (b"failed to select a version for crate", "dependency_resolution"),
            (b"failed to fetch into", "registry_or_git_fetch"),
            (b"authenticated registries require a credential-provider", "registry_auth"),
            (b"HTTP response status 403", "registry_auth"),
            (b"Could not resolve host: invalid.example", "network_dns"),
            (b"SSL certificate problem", "network_tls"),
            (b"spurious network error: operation timed out", "network_transport"),
            (b"HTTP status 503", "network_transport"),
            (b"The system cannot find the path specified. (os error 3)", "filesystem_path"),
            (b"The filename or extension is too long. (os error 206)", "filesystem_path"),
            (b"Access is denied. (os error 5)", "filesystem_permission"),
            (b"There is not enough space on the disk (os error 112)", "resource_limit"),
            (b"could not execute process", "process_spawn"),
            (b"linker `link.exe` not found", "missing_tool_or_target"),
            (b"can't find crate for `std`", "missing_tool_or_target"),
            (b"crate requires rustc 9.99", "rust_version"),
            (b"failed to run custom build command for crate", "build_script"),
            (b"linking with `link.exe` failed", "linker"),
            (b"environment variable MERCURY_MCP_NATIVE_PEER not defined at compile time", "missing_peer"),
            (b"missing hosted native peer", "missing_peer"),
            (b"hosted setup must compile mcp/native_peer.rs; missing fixture is a failure", "missing_peer"),
            (b"fixture must be an absolute built executable", "missing_peer"),
            (b"native peer must be an absolute existing executable", "missing_peer"),
        ]
        for text, expected in cases:
            with self.subTest(category=expected):
                output = diag._encode(receipt(stderr=text + b" " + MARKER + PRIVATE + URL))
                self.assertIn(expected, json.loads(output)["signal_categories"])
                for secret in (MARKER, PRIVATE, URL):
                    self.assertNotIn(secret, output)

    def test_rust_codes_only_from_constrained_shapes(self):
        message = {"reason": "compiler-message", "package_id": URL.decode(), "message": {
            "level": "error", "code": {"code": "E0432", "explanation": MARKER.decode()},
            "message": RAW.decode(), "spans": [{"file_name": PRIVATE.decode()}], "rendered": MARKER.decode()}}
        hostile = copy.deepcopy(message)
        hostile["message"]["code"]["code"] = "E1234/" + PRIVATE.decode()
        warning = copy.deepcopy(message)
        warning["message"]["level"] = "warning"
        warning["message"]["code"]["code"] = "E9999"
        stdout = b"\n".join(json.dumps(v).encode() for v in (message, hostile, warning)) + b"\n{malformed\n" + b"[" * 4000
        output = diag._encode(receipt(stdout=stdout, stderr=b"error[E0308]: " + PRIVATE + b" E5555\nerror[E0308]: duplicate"))
        value = json.loads(output)
        self.assertEqual(value["rust_error_codes"], ["E0308", "E0432"])
        self.assertIn("rust_diagnostic", value["signal_categories"])
        for token in (MARKER, PRIVATE, URL, RAW, b"E9999", b"E5555"):
            self.assertNotIn(token, output)

    def test_error_code_set_is_bounded(self):
        data = b"\n".join(("error[E%04d]: fixture" % n).encode() for n in range(100))
        value = json.loads(diag._encode(receipt(stderr=data)))
        self.assertEqual(value["rust_error_codes"], ["E%04d" % n for n in range(64)])
        self.assertIs(value["rust_codes_clipped"], True)

    def test_no_join_across_logs(self):
        value = receipt(stdout=b"failed to ", stderr=b"download unrelated text")
        self.assertEqual(value["signal_categories"], [])

    def test_reject_extra_output_fields(self):
        value = receipt()
        value["raw_error"] = MARKER.decode()
        with self.assertRaises(diag.Unsafe):
            diag._encode(value)

    def test_reject_output_injection_at_each_string_boundary(self):
        mutations = [
            lambda v: v.update(kind=URL.decode()),
            lambda v: v.update(phase=PRIVATE.decode()),
            lambda v: v.update(match_status=MARKER.decode()),
            lambda v: v.update(diagnostic_status=RAW.decode()),
            lambda v: v.update(signal_categories=[MARKER.decode()]),
            lambda v: v.update(rust_error_codes=["E1234" + PRIVATE.decode()]),
            lambda v: v["logs"]["stderr"].update(state=MARKER.decode()),
            lambda v: v["logs"]["stderr"].update(sample_sha256=URL.decode()),
            lambda v: v["logs"]["stderr"].update(path=PRIVATE.decode()),
            lambda v: v["logs"].update({PRIVATE.decode(): v["logs"].pop("stderr")}),
            lambda v: v["logs"]["stderr"].update(sampled_bytes=True),
            lambda v: v["logs"]["stderr"].update(file_bytes=-1),
        ]
        for mutate in mutations:
            value = receipt()
            mutate(value)
            with self.assertRaises((diag.Unsafe, TypeError)):
                diag._encode(value)


class BoundedFixedReader(unittest.TestCase):
    def test_read_budget_exact_boundaries_and_tail(self):
        for size in (0, diag.READ_CAP - 1, diag.READ_CAP, diag.READ_CAP + 1, 4 * diag.READ_CAP):
            data = (b"x" * max(0, size - 1)) + (b"\n" if size else b"")
            row, sampled, opened, looked, streams = read_fixture(data)
            self.assertEqual(row["state"], "ok")
            self.assertEqual(row["file_bytes"], size)
            self.assertEqual(row["sample_offset"], max(0, size - diag.READ_CAP))
            self.assertEqual(row["sampled_bytes"], min(size, diag.READ_CAP))
            self.assertEqual(row["truncated"], size > diag.READ_CAP)
            self.assertEqual(len(sampled), min(size, diag.READ_CAP))
            self.assertEqual(streams[0].requests, [min(size, diag.READ_CAP)])
            self.assertEqual(sum(streams[0].requests), min(size, diag.READ_CAP))
            self.assertEqual(opened[0][0], "owned/static/logs/baseline-time.stderr")
            self.assertEqual(looked, [opened[0][0], opened[0][0]])
            self.assertEqual(row["sample_sha256"], diag.hashlib.sha256(sampled).hexdigest())

    def test_truncated_sample_discards_partial_line(self):
        data = b"z" * 90 + b"failed to download" + b"x" * (diag.READ_CAP - 50) + b"\nunknown\nerror[E0433]: private text\n"
        row, sampled, _, _, _ = read_fixture(data)
        self.assertTrue(row["truncated"])
        value = diag._receipt({"stderr": (row, sampled), "stdout": (diag._row("missing"), b"")})
        self.assertEqual(value["diagnostic_status"], "partial")
        self.assertEqual(value["signal_categories"], ["rust_diagnostic"])
        self.assertEqual(value["rust_error_codes"], ["E0433"])
        diag._encode(value)

    def test_non_files_links_and_reparse_refused_before_open(self):
        for changes in ({"st_mode": stat.S_IFLNK | 0o600}, {"st_mode": stat.S_IFIFO},
                        {"st_file_attributes": 0x400}, {"st_nlink": 2}, {"st_ino": 0}, {"st_dev": 0}):
            row, data, opened, _, _ = read_fixture(MARKER, metadata=st_for(len(MARKER), **changes))
            self.assertEqual(row, diag._row("unsafe"))
            self.assertEqual(data, b"")
            self.assertEqual(opened, [])

    def test_change_and_io_errors_discard_all_bytes(self):
        for kwargs, expected in (({"changed": True}, "changed"), ({"parent_changed": True}, "changed"),
                                  ({"open_error": True}, "io_error")):
            row, data, _, _, _ = read_fixture(MARKER, **kwargs)
            self.assertEqual(row, diag._row(expected))
            self.assertEqual(data, b"")
        with mock.patch.object(diag, "_directory_ids", side_effect=FileNotFoundError(PRIVATE.decode())):
            row, data = diag._read_log(ToyPath(), "stdout")
        self.assertEqual(row, diag._row("missing"))
        self.assertEqual(data, b"")

    def test_arbitrary_filename_or_record_slot_is_not_accepted(self):
        for slot in ("../baseline-time.stderr", "candidate-time.stderr", PRIVATE.decode(), "peer", "stderr.txt"):
            with self.assertRaises(diag.Unsafe):
                diag._read_log(ToyPath(), slot)
        with self.assertRaises(diag.Unsafe):
            diag._receipt({"stderr": (diag._row("missing"), b"")})

    def test_both_missing_remains_unknown(self):
        value = diag._receipt({slot: (diag._row("missing"), b"") for slot in ("stdout", "stderr")})
        self.assertEqual(value["diagnostic_status"], "unavailable")
        self.assertEqual(value["match_status"], "unknown")
        diag._encode(value)


class HostedBoundary(unittest.TestCase):
    def test_fixed_root_and_invalid_identifiers(self):
        self.assertEqual(diag._run_name("53059971321", "1"), "focused-cua-53059971321-1")
        for bad in (None, "", "01", "0", "1/../../x", "1\\x", "1 ", "1\n", "9" * 21, "fixture"):
            with self.assertRaises(diag.Unsafe):
                diag._run_name(bad, "1")
            with self.assertRaises(diag.Unsafe):
                diag._run_name("1", bad)
        with mock.patch.object(diag, "os", types.SimpleNamespace(name="posix")):
            with self.assertRaises(diag.Unsafe):
                diag._hosted_root({})
        with mock.patch.object(diag, "os", types.SimpleNamespace(name="nt")):
            for env in ({}, {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "untrusted/fixture", "BUILD_OUTCOME": "failure"},
                        {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "lmaohhh/mercury-souffle", "BUILD_OUTCOME": "success"}):
                with self.assertRaises(diag.Unsafe):
                    diag._hosted_root(env)

    def test_main_no_arguments_or_exception_details_echo(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            with mock.patch.object(diag.sys, "argv", ["fixture.py", "--log", PRIVATE.decode()]):
                self.assertEqual(diag.main(), 2)
            with mock.patch.object(diag.sys, "argv", ["fixture.py"]), mock.patch.object(diag, "_hosted_root", side_effect=RuntimeError(URL.decode())):
                self.assertEqual(diag.main(), 1)
        self.assertEqual(out.getvalue(), "")
        self.assertEqual(err.getvalue(), "")

    def test_publish_is_new_fixed_file_only(self):
        events, written = [], []
        class Writer:
            def __enter__(self): return self
            def __exit__(self, *args): pass
            def write(self, data):
                written.append(data)
                return len(data)
        class Destination:
            def __init__(self, text="owned"): self.text = text
            def __truediv__(self, part): return Destination(self.text + "/" + part)
            def mkdir(self, **kwargs): events.append((self.text, "mkdir", kwargs))
            def open(self, mode):
                events.append((self.text, "open", mode))
                return Writer()
        data = diag._encode(receipt())
        with mock.patch.object(diag, "_directory_ids", return_value=((1, 1),)):
            diag._publish(Destination(), data)
        self.assertEqual(events, [("owned/results", "mkdir", {"mode": 0o700, "exist_ok": False}),
                                  ("owned/results/cargo-failure.json", "open", "xb")])
        self.assertEqual(written, [data])
        events.clear()
        with mock.patch.object(diag, "_directory_ids", return_value=((1, 1),)), mock.patch.object(Destination, "mkdir", side_effect=FileExistsError()):
            with self.assertRaises(FileExistsError):
                diag._publish(Destination(), data)
        self.assertEqual(events, [])


    def test_scanner_input_cap_and_publish_cap_before_io(self):
        with self.assertRaises(diag.Unsafe):
            diag._signals([b"x" * (diag.READ_CAP + 1)])
        with mock.patch.object(diag, "_directory_ids", side_effect=AssertionError("unexpected_io")):
            with self.assertRaises(diag.Unsafe):
                diag._publish(ToyPath(), b"x" * (diag.RECEIPT_CAP + 1))

    def test_valid_context_parsing_and_nonlocal_temp_refused(self):
        # This is a dictionary-only parse, not a fake process environment/hosted run.
        env = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "lmaohhh/mercury-souffle",
               "BUILD_OUTCOME": "failure", "RUNNER_TEMP": "D:/a/_temp",
               "GITHUB_RUN_ID": "53059971321", "GITHUB_RUN_ATTEMPT": "1"}
        with mock.patch.object(diag, "os", types.SimpleNamespace(name="nt")):
            self.assertEqual(diag._hosted_root(env), Path("D:/a/_temp/focused-cua-53059971321-1"))
            for temp in ("relative/path", "D:/a/../private", "//server/share/temp", "//?/D:/a/temp"):
                with self.assertRaises(diag.Unsafe):
                    diag._hosted_root(dict(env, RUNNER_TEMP=temp))

    def test_gha_commands_control_chars_and_ordinary_marker_never_exported(self):
        for number in range(64):
            marker = ("PLAIN_PRIVATE_TEXT_%03d_not_a_secret_pattern" % number).encode()
            blob = (b"error: failed to parse manifest at " + PRIVATE + b"\n::error file=" + marker +
                    b"::" + marker + b"\nAuthorization: Bearer " + URL + b"\x00\x1b[31m" + marker)
            output = diag._encode(receipt(stderr=blob))
            self.assertNotIn(marker, output)
            self.assertNotIn(PRIVATE, output)
            self.assertNotIn(URL, output)
            self.assertNotIn(b"::error", output)
            self.assertNotIn(b"Authorization", output)


class MetadataApiParity(unittest.TestCase):
    def read_pair(self, path_rows, handle_rows):
        paths, handles = iter(path_rows), iter(handle_rows)
        stream = TrackedStream(b"synthetic")
        fake_os = types.SimpleNamespace(O_RDONLY=os.O_RDONLY, O_BINARY=getattr(os,"O_BINARY",0),
            O_NOFOLLOW=8, O_NONBLOCK=16, open=lambda path,flags:17,
            fdopen=lambda fd,mode:stream, fstat=lambda fd:next(handles), close=lambda fd:None)
        with mock.patch.object(diag,"os",fake_os), mock.patch.object(diag,"_directory_ids",return_value=((1,1),)):
            row,data = diag._read_log(ToyPath(lookup=lambda name:next(paths)),"stderr")
        return row,data,stream.requests

    def test_stable_path_and_handle_ctime_may_differ(self):
        path = st_for(9,st_ctime_ns=11,st_birthtime_ns=11)
        handle = st_for(9,st_ctime_ns=21,st_birthtime_ns=11)
        row,data,requests = self.read_pair([path,path],[handle,handle])
        self.assertEqual(row["state"],"ok")
        self.assertEqual(data,b"synthetic")
        self.assertEqual(requests,[9])

    def test_each_api_stays_fully_stable_including_its_own_ctime(self):
        for side in ("path","handle"):
            for key,value in (("st_dev",5),("st_ino",7),("st_mode",stat.S_IFREG|0o400),
                    ("st_nlink",2),("st_size",10),("st_mtime_ns",30),("st_ctime_ns",40),
                    ("st_file_attributes",32)):
                path=st_for(9,st_ctime_ns=11,st_birthtime_ns=11)
                handle=st_for(9,st_ctime_ns=21,st_birthtime_ns=11)
                changed=copy.copy(path if side=="path" else handle)
                setattr(changed,key,value)
                with self.subTest(side=side,field=key):
                    row,data,_=self.read_pair([path,changed if side=="path" else path],
                                             [handle,changed if side=="handle" else handle])
                    self.assertIn(row["state"],{"changed","unsafe"})
                    self.assertEqual(data,b"")

    def test_initial_cross_api_identity_mismatch_is_still_rejected_before_read(self):
        for key,value in (("st_dev",5),("st_ino",7),("st_mode",stat.S_IFREG|0o400),
                ("st_nlink",2),("st_size",10),("st_mtime_ns",30),
                ("st_file_attributes",32),("st_birthtime_ns",60)):
            path=st_for(9,st_ctime_ns=11,st_birthtime_ns=11)
            handle=st_for(9,st_ctime_ns=21,st_birthtime_ns=11)
            setattr(handle,key,value)
            with self.subTest(field=key):
                row,data,requests=self.read_pair([path,path],[handle,handle])
                self.assertIn(row["state"],{"changed","unsafe"})
                self.assertEqual(data,b"")
                self.assertEqual(requests,[])


# Synthetic standard signatures, not a reconstruction of any hosted private log.
# Expected enums are literal data, independent of the production RULES table.
FETCH_SIGNAL_CASES = (
    (b"revision 0123456789abcdef not found", ("git_revision_not_found",)),
    (b"revspec 'fixture-revision' not found", ("git_revision_not_found",)),
    (b"could not find revision 'fixture-revision'", ("git_revision_not_found",)),
    (b"reference 'refs/heads/fixture' not found", ("git_reference_not_found",)),
    (b"fatal: couldn't find remote ref refs/heads/fixture", ("git_reference_not_found",)),
    (b"fatal: Remote branch fixture not found in upstream origin", ("git_reference_not_found",)),
    (b"failed to find branch `fixture`", ("git_reference_not_found",)),
    (b"failed to clone into: fixture", ("git_clone_or_checkout",)),
    (b"unable to clone repository", ("git_clone_or_checkout",)),
    (b"failed to checkout `fixture`", ("git_clone_or_checkout",)),
    (b"unable to check out repository", ("git_clone_or_checkout",)),
    (b"unsupported URL protocol; class=Net (12)", ("git_protocol",)),
    (b"fatal: transport 'file' not allowed", ("git_protocol",)),
    (b"fatal: protocol 'fixture' is not supported", ("git_protocol",)),
    (b"fatal: protocol error: bad line length character", ("git_protocol",)),
    (b"fatal: expected flush after ref listing", ("git_protocol",)),
    (b"fatal: could not read Username for 'fixture': terminal prompts disabled", ("registry_auth",)),
    (b"fatal: could not read Password for 'fixture': No such device or address", ("registry_auth",)),
    (b"fatal: terminal prompts disabled", ("registry_auth",)),
    (b"terminal prompts disabled", ("registry_auth",)),
    (b"credential prompt disabled", ("registry_auth",)),
    (b"failed to read username", ("registry_auth",)),
    (b"HTTP response status 404", ("registry_http_not_found",)),
    (b"HTTP/2 404", ("registry_http_not_found",)),
    (b"failed to receive HTTP 200 response: got 404; class=Net (12)", ("registry_http_not_found",)),
    (b"failed to get successful HTTP response from fixture, got 404", ("registry_http_not_found",)),
    (b"HTTP response code said error (The requested URL returned error: 404)", ("registry_http_not_found",)),
    (b"HTTP status 429", ("network_transport", "registry_rate_limit")),
    (b"failed to receive HTTP 200 response: got 429", ("network_transport", "registry_rate_limit")),
    (b"API rate limit exceeded for fixture", ("registry_rate_limit",)),
    (b"HTTP status 503", ("network_transport", "registry_http_server_error")),
    (b"HTTP status 599", ("network_transport", "registry_http_server_error")),
    (b"failed to receive HTTP 200 response: got 502", ("network_transport", "registry_http_server_error")),
    (b"checksum for `fixture` changed between lock files", ("registry_checksum",)),
    (b"failed to verify the checksum of `fixture`", ("registry_checksum",)),
    (b"checksum mismatch", ("registry_checksum",)),
    (b"packfile fixture does not match index", ("git_pack",)),
    (b"fatal: packfile fixture is truncated", ("git_pack",)),
    (b"error: index-pack died", ("git_pack",)),
    (b"fatal: fetch-pack: invalid index-pack output", ("git_pack",)),
    (b"error: object file fixture is empty", ("git_pack",)),
    (b"fatal: loose object fixture is corrupt", ("git_pack",)),
    (b"failed to acquire package cache lock", ("cargo_cache",)),
    (b"failed to open cache lock file", ("cargo_cache",)),
    (b"failed to parse registry index cache", ("cargo_cache",)),
    (b"failed to read package cache", ("cargo_cache",)),
    (b"error: failed to receive data: connection closed prematurely", ("network_transport",)),
    (b"error: failed to send request", ("network_transport",)),
    (b"error sending request for fixture", ("network_transport",)),
    (b"fetch-pack: unexpected disconnect while reading sideband packet", ("network_transport",)),
    (b"HTTP/2 stream 1 was not closed cleanly: INTERNAL_ERROR", ("network_transport",)),
    (b"Stream error in the HTTP/2 framing layer", ("network_transport",)),
    (b"Failure when receiving data from the peer", ("network_transport",)),
    (b"Server returned nothing (no headers, no data)", ("network_transport",)),
    (b"failed to load source for dependency\nCaused by:\n  revision fixture not found",
     ("registry_or_git_fetch", "git_revision_not_found")),
    (b"failed to fetch into: fixture\nCaused by:\n  unknown cause", ("registry_or_git_fetch",)),
    (b"failed to get fixture as a dependency\nCaused by:\n  network failure seems to have happened",
     ("registry_or_git_fetch",)),
    (b"Caused by:", ()),
    (b"network failure seems to have happened", ()),
    (b"repository not found", ()),  # Does not prove absence versus authorization.
    (b"HTTP status 418", ()),
    (b"status code: 404", ()),  # No explicit HTTP context.
    (b"HTTP status 4040", ()),
    (b"HTTP status 5999", ()),
    (b"revision fixture located", ()),
    (b"reference fixture updated", ()),
    (b"branch fixture already checked out", ()),
    (b"clone completed; checkout completed; protocol selected", ()),
    (b"Username configured; credential prompt enabled", ()),
    (b"API rate limit remaining: 12", ()),
    (b"checksum recorded; packfile index verified", ()),
    (b"package cache lock acquired", ()),
    (b"Blocking waiting for file lock on package cache", ()),
    (b"Caused by:\n  unrecognized registry diagnostic", ()),
    (MARKER + b"\n" + PRIVATE + b"\n" + URL + b"\n" + RAW, ()),
    (b"::error::ordinary control text\x00\x1b[31m" + MARKER, ()),
    (b"revision " + b"x" * 512 + b" not found", ("git_revision_not_found",)),
    (b"revision " + b"x" * 513 + b" not found", ()),
    (b"revision fixture\nnot found", ()),
    (b"reference " + b"x" * 512 + b" not found", ("git_reference_not_found",)),
    (b"reference " + b"x" * 513 + b" not found", ()),
    (b"reference fixture\nnot found", ()),
    (b"revision" + b" " * 1024 + b"fixture not found", ()),
    (b"reference" + b" " * 1024 + b"fixture not found", ()),
    (b"failed to receive HTTP" + b"." * 512 + b"got 404", ("registry_http_not_found",)),
    (b"failed to receive HTTP" + b"." * 513 + b"got 404", ()),
    (b"failed to receive HTTP response\ngot 404", ()),
    (b"revision " + MARKER + b" not found", ("git_revision_not_found",)),
    (b"reference '" + PRIVATE + b"' not found", ("git_reference_not_found",)),
    (b"failed to get successful HTTP response from " + URL + b", got 404", ("registry_http_not_found",)),
    (b"revision \x00\x1b[31m" + MARKER + b" not found", ("git_revision_not_found",)),
    (b"failed to receive HTTP \x00\x1b[31m" + URL + b" got 503", ("network_transport", "registry_http_server_error")),
)


class ClosedFetchSignals(unittest.TestCase):
    def test_exact_fetch_signatures_and_unknown_controls_stay_private(self):
        suffixes = (b"", b"\n" + MARKER + b"\n" + PRIVATE + b"\n" + URL + b"\n" + RAW,
                    b"\n::error file=" + MARKER + b"::" + MARKER +
                    b"\nAuthorization: Bearer " + URL + b"\x00\x1b[31m" + PRIVATE)
        for case, (text, expected) in enumerate(FETCH_SIGNAL_CASES):
            for variant, suffix in enumerate(suffixes):
                for slot in ("stdout", "stderr"):
                    with self.subTest(case=case, variant=variant, slot=slot):
                        output = diag._encode(receipt(**{slot: text + suffix}))
                        value = json.loads(output)
                        self.assertTrue(value["signal_categories"] == sorted(expected), "fetch_signal_categories")
                        self.assertEqual(value["match_status"], "signals_present" if expected else "unknown")
                        self.assertEqual(value["rust_error_codes"], [])
                        self.assertTrue(all(token not in output for token in
                            (MARKER, PRIVATE, URL, RAW, b"::error", b"Authorization", b"\x00", b"\x1b")),
                            "fetch_private_output")
                        self.assertLessEqual(len(output), diag.RECEIPT_CAP)


if __name__ == "__main__":
    if sys.argv[1:] == ["--mutation-check"]:
        # Retrospective red-capable check: a leaky serializer MUST be rejected.
        suite = unittest.TestSuite([PrivacyAndSignals("test_reject_extra_output_fields")])
        with mock.patch.object(diag, "_encode", side_effect=lambda value: json.dumps(value).encode()):
            result = unittest.TextTestRunner(stream=io.StringIO()).run(suite)
        if len(result.failures) == 1 and not result.errors:
            print("PASS: deliberately open serializer detected by privacy fixture")
        else:
            raise SystemExit(1)
    else:
        suite = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        raise SystemExit(0 if result.wasSuccessful() else 1)
