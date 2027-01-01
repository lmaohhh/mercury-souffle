"""Pure synthetic excerpt regressions: no native/process/network/log-file I/O."""
import contextlib
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import types
import unicodedata
import unittest
from unittest import mock

sys.dont_write_bytecode = True
HERE = Path(__file__).parent
SOURCE = HERE / "cargo_error_excerpt.py"
READER = HERE / "cargo_failure_receipt.py"
STDLIB = Path(sys.base_prefix) / "Lib"

def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module

reader = load("excerpt_protected_reader_fixture", READER)
excerpt = load("excerpt_fixture", SOURCE)
SOURCE_READS = {SOURCE, READER, Path(__file__),
                Path(importlib.util.cache_from_source(str(SOURCE))),
                Path(importlib.util.cache_from_source(str(READER)))}

def _audit(event, args):
    if (event.startswith(("socket.", "subprocess.", "ctypes.", "winreg.")) or
            event in {"os.system", "os.posix_spawn", "os.spawn", "os.startfile", "os.exec",
                      "os.mkdir", "os.remove", "os.rmdir", "os.rename", "os.replace",
                      "os.link", "os.symlink", "os.truncate", "os.chmod", "os.chdir",
                      "os.putenv", "os.unsetenv"}):
        raise AssertionError("excerpt_fixture_side_effect_blocked")
    if event == "open":
        mode, flags = args[1], args[2]
        if ((isinstance(mode, str) and any(c in mode for c in "wax+")) or
                (isinstance(flags, int) and flags &
                 (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | getattr(os, "O_APPEND", 0)))):
            raise AssertionError("excerpt_fixture_disk_write_blocked")
        if not isinstance(args[0], (str, bytes)):
            raise AssertionError("excerpt_fixture_descriptor_read_blocked")
        path = Path(os.fsdecode(args[0]))
        if path not in SOURCE_READS and not path.is_relative_to(STDLIB):
            raise AssertionError("excerpt_fixture_disk_read_blocked")

sys.addaudithook(_audit)

ENV = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "lmaohhh/mercury-souffle",
       "BUILD_OUTCOME": "failure", "RUNNER_TEMP": "D:/a/_temp",
       "GITHUB_RUN_ID": "53059971321", "GITHUB_RUN_ATTEMPT": "1"}
FIELDS = {"schema", "kind", "state", "file_bytes", "sampled_bytes", "processed_bytes",
          "excerpt_bytes", "truncated", "redaction_count", "excerpt"}
ORDINARY = "ORDINARY_PRIVATE_MARKER_95a7"

def row_for(data, size=None):
    size = len(data) if size is None else size
    return reader._row("ok", data, size, max(0, size - reader.READ_CAP))

def render(data, size=None):
    return excerpt._render(reader, row_for(data, size), data)

def invoke(data=b"error: synthetic failure\n", row=None, *, argv=None, env=None,
           os_name="nt", read_error=None, load_error=None):
    output, errors = io.BytesIO(), io.StringIO()
    row = row_for(data) if row is None else row
    with contextlib.ExitStack() as stack:
        stack.enter_context(mock.patch.object(excerpt.sys, "argv", ["excerpt.py"] if argv is None else argv))
        stack.enter_context(mock.patch.object(excerpt.sys, "stdout", types.SimpleNamespace(buffer=output)))
        stack.enter_context(contextlib.redirect_stderr(errors))
        stack.enter_context(mock.patch.object(excerpt, "os", types.SimpleNamespace(environ=dict(ENV if env is None else env))))
        stack.enter_context(mock.patch.object(reader, "os", types.SimpleNamespace(name=os_name)))
        loader = stack.enter_context(mock.patch.object(excerpt, "_classifier", return_value=reader, side_effect=load_error))
        read = stack.enter_context(mock.patch.object(reader, "_read_log", return_value=(row, data), side_effect=read_error))
        code = excerpt.main()
    return code, output.getvalue(), errors.getvalue(), loader, read

class ExcerptBoundary(unittest.TestCase):
    def parse(self, payload):
        self.assertIs(type(payload), bytes)
        self.assertLessEqual(len(payload), 8192, "entire_stdout_record_cap")
        self.assertTrue(payload.endswith(b"\n"))
        self.assertEqual(payload.count(b"\n"), 1, "one_physical_json_line")
        self.assertTrue(all(b < 128 for b in payload), "ascii_wire")
        self.assertNotIn(b"::", payload, "no_actions_command_spelling")
        value = json.loads(payload)
        self.assertEqual(set(value), FIELDS)
        self.assertEqual(value["schema"], 1)
        self.assertEqual(value["kind"], "focused_cargo_error_excerpt_v1")
        for key in ("file_bytes", "sampled_bytes", "processed_bytes", "excerpt_bytes", "redaction_count"):
            self.assertIs(type(value[key]), int)
            self.assertGreaterEqual(value[key], 0)
        self.assertLessEqual(value["sampled_bytes"], 1048576)
        self.assertLessEqual(value["processed_bytes"], 65536)
        self.assertIs(type(value["truncated"]), bool)
        self.assertEqual(value["excerpt_bytes"], len(value["excerpt"].encode("utf-8")))
        return value

    def test_main_success_uses_only_protected_stderr_once(self):
        data = b"error: synthetic failure\nCaused by:\n  unrecognized synthetic diagnostic\n"
        code, payload, errors, loader, read = invoke(data)
        self.assertEqual(code, 0, "approved_excerpt_record_not_produced")
        value = self.parse(payload)
        self.assertEqual(value["state"], "ok")
        self.assertEqual(value["excerpt"], data.decode())
        self.assertEqual(value["file_bytes"], len(data))
        self.assertEqual(value["sampled_bytes"], len(data))
        self.assertEqual(value["processed_bytes"], len(data))
        self.assertFalse(value["truncated"])
        self.assertEqual(value["redaction_count"], 0)
        self.assertEqual(errors, "")
        loader.assert_called_once_with()
        read.assert_called_once_with(Path("D:/a/_temp/focused-cua-53059971321-1"), "stderr")

    def test_explicit_sibling_classifier_loader(self):
        real = importlib.util.spec_from_file_location
        with mock.patch.object(importlib.util, "spec_from_file_location", wraps=real) as factory:
            loaded = excerpt._classifier()
        self.assertEqual(factory.call_count, 1)
        self.assertEqual(factory.call_args.args[1], READER)
        self.assertEqual(Path(loaded.__file__), READER)
        self.assertEqual(loaded.READ_CAP, 1048576)

    def test_ascii_output_cap_counts_metadata_and_newline(self):
        data = b"error: " + b"synthetic message., " * 2500
        value = self.parse(render(data))
        self.assertTrue(value["truncated"])
        self.assertGreater(len(render(data)), 8000)
        self.assertTrue(value["excerpt"].endswith("synthetic message., "))

    def test_unicode_output_cap_and_utf8_counts(self):
        data = ("error: " + "\U0001f642\u96ea.," * 6000).encode()
        payload = render(data)
        value = self.parse(payload)
        self.assertTrue(value["truncated"])
        self.assertGreater(len(payload), 8000)
        self.assertIn("\u96ea", value["excerpt"])
        self.assertIn(b"\\u96ea", payload)

    def test_small_unicode_and_invalid_utf8_are_encoded_not_raw(self):
        data = "error: \u00e9\u96ea\U0001f642".encode() + b"\xff\xfe\n"
        value = self.parse(render(data))
        self.assertIn("\u00e9\u96ea\U0001f642", value["excerpt"])
        self.assertEqual(value["excerpt"], "error: \u00e9\u96ea\U0001f642\ufffd\ufffd\n")
        self.assertFalse(value["truncated"])

    def test_exact_processing_cap_and_long_line(self):
        data = b"!" * 65536
        with mock.patch.object(excerpt, "_sanitize", wraps=excerpt._sanitize) as sanitize:
            value = self.parse(render(data))
        self.assertEqual(len(sanitize.call_args.args[0]), 65536)
        self.assertEqual(value["processed_bytes"], 65536)
        self.assertTrue(value["truncated"])
        self.assertGreater(value["excerpt_bytes"], 7000)

    def test_overlong_partial_line_cannot_expose_credential_suffix(self):
        suffix = (ORDINARY + "\nerror: synthetic final\n").encode()
        data = b"Authorization: Bearer " + b"!" * 90000 + suffix
        with mock.patch.object(excerpt, "_sanitize", wraps=excerpt._sanitize) as sanitize:
            value = self.parse(render(data))
        self.assertLessEqual(len(sanitize.call_args.args[0]), 65536)
        self.assertNotIn(ORDINARY, value["excerpt"])
        self.assertEqual(value["excerpt"], "error: synthetic final\n")
        self.assertTrue(value["truncated"])

    def test_capped_tail_without_complete_line_is_empty(self):
        value = self.parse(render(b"!" * 65537))
        self.assertEqual(value["excerpt"], "")
        self.assertTrue(value["truncated"])

    def test_reader_tail_and_large_numeric_metadata_still_fit(self):
        ending = b"\nerror: synthetic final\n"
        data = b"!" * (1048576 - len(ending)) + ending
        value = self.parse(render(data, size=2**63 - 1))
        self.assertEqual(value["file_bytes"], 2**63 - 1)
        self.assertEqual(value["sampled_bytes"], 1048576)
        self.assertEqual(value["processed_bytes"], 65536)
        self.assertEqual(value["excerpt"], "error: synthetic final\n")
        self.assertTrue(value["truncated"])

    def test_credential_like_lines_removed_not_value_masked(self):
        labels = ("Authorization: Bearer", "Proxy-Authorization:", "bearer", "password=", "passwd:",
                  "pwd=", "secret:", "TOKEN=", "Set-Cookie:", "Cookie:", "privatekey=",
                  "private_key=", "PRIVATE KEY:", "api-key:", "access_key=", "credential:",
                  "client_secret=", "github_pat_", "ghp_", "ssh-ed25519", "key=",
                  "to\x00ken=", "priva\u200bte-key=", "\x1b[31mauthorization\x1b[0m:")
        for index, label in enumerate(labels):
            with self.subTest(case=index):
                data = ("error: synthetic begin\n" + label + " " + ORDINARY + "\nerror: synthetic end\n").encode()
                value = self.parse(render(data))
                self.assertNotIn(ORDINARY, value["excerpt"])
                self.assertIn("error: synthetic end", value["excerpt"])
                self.assertGreaterEqual(value["redaction_count"], 1)

    def test_private_key_blocks_and_tail_ending_block_removed(self):
        bodies = ("-----BEGIN RSA PRIVATE KEY-----\n" + ORDINARY + "\n-----END RSA PRIVATE KEY-----\n",
                  ORDINARY + "\n-----END OPENSSH PRIVATE KEY-----\n")
        for text in bodies:
            value = self.parse(render((text + "error: synthetic final\n").encode()))
            self.assertNotIn(ORDINARY, value["excerpt"])
            self.assertEqual(value["excerpt"], "error: synthetic final\n")
            self.assertGreaterEqual(value["redaction_count"], 2)

    def test_ordinary_paths_redacted_including_quoted_spaces(self):
        paths = (r'"C:\Users\ordinary person\Private Space\ORDINARY_PRIVATE_MARKER_95a7.txt"',
                 r"'D:\private workspace\ORDINARY_PRIVATE_MARKER_95a7\file.toml'",
                 r'"C:\Users\O\'Brien\Private Space\ORDINARY_PRIVATE_MARKER_95a7.txt"',
                 r'"\\server\private share\ORDINARY_PRIVATE_MARKER_95a7\file"',
                 r"\\ordinary-server\private-share\ORDINARY_PRIVATE_MARKER_95a7.txt",
                 r"C:\Users\ordinary\ORDINARY_PRIVATE_MARKER_95a7.txt",
                 r"C:/Users/ordinary/ORDINARY_PRIVATE_MARKER_95a7.txt",
                 r"D:ORDINARY_PRIVATE_MARKER_95a7",
                 "/home/ordinary/ORDINARY_PRIVATE_MARKER_95a7/file.rs",
                 '"/home/ordinary person/ORDINARY_PRIVATE_MARKER_95a7/file.rs"',
                 "../ordinary/ORDINARY_PRIVATE_MARKER_95a7", "./ORDINARY_PRIVATE_MARKER_95a7/file.rs",
                 "ordinary/ORDINARY_PRIVATE_MARKER_95a7", r".\ORDINARY_PRIVATE_MARKER_95a7\file.rs",
                 "`src/ORDINARY_PRIVATE_MARKER_95a7.rs:7:2`", "~/ORDINARY_PRIVATE_MARKER_95a7/file")
        for index, path in enumerate(paths):
            with self.subTest(case=index):
                value = self.parse(render(("error: synthetic at " + path + "\n").encode()))
                self.assertNotIn(ORDINARY, value["excerpt"])
                self.assertIn("[path]", value["excerpt"])
                self.assertIn("error: synthetic at", value["excerpt"])
                self.assertGreaterEqual(value["redaction_count"], 1)

    def test_ordinary_urls_redacted_without_secret_labels(self):
        urls = ("https://ordinary.invalid/ORDINARY_PRIVATE_MARKER_95a7?q=detail",
                "sparse+https://ordinary.invalid/ORDINARY_PRIVATE_MARKER_95a7",
                "git+ssh://ordinary.invalid/ORDINARY_PRIVATE_MARKER_95a7",
                "ssh://ordinary.invalid/ORDINARY_PRIVATE_MARKER_95a7",
                "file:///home/ordinary/ORDINARY_PRIVATE_MARKER_95a7",
                "user@ordinary.invalid:private/ORDINARY_PRIVATE_MARKER_95a7.git",
                "www.ordinary.invalid/ORDINARY_PRIVATE_MARKER_95a7")
        for index, url in enumerate(urls):
            with self.subTest(case=index):
                value = self.parse(render(("error: synthetic fetch " + url + "\n").encode()))
                self.assertNotIn(ORDINARY, value["excerpt"])
                self.assertNotIn("ordinary.invalid", value["excerpt"])
                self.assertIn("[url]", value["excerpt"])
                self.assertGreaterEqual(value["redaction_count"], 1)

    def test_ansi_controls_and_action_commands_cannot_inject_records(self):
        data = (b"\x1b[31merror: synthetic\x1b[0m\r\n::error file=fixture::synthetic\n"
                b"::warning::synthetic\x00\t\x07\x7f\n"
                b"\x1b]8;;https://ordinary.invalid/ORDINARY_PRIVATE_MARKER_95a7\x1b\\link\x1b]8;;\x1b\\\n")
        data += "error: bidi\u202e hidden\u200b\u0085\n".encode()
        value = self.parse(render(data))
        self.assertNotIn(ORDINARY, value["excerpt"])
        self.assertIn("error: synthetic", value["excerpt"])
        self.assertGreater(value["redaction_count"], 0)
        self.assertTrue(all(ch == "\n" or unicodedata.category(ch) not in {"Cc", "Cf", "Cs"}
                            for ch in value["excerpt"]))
        self.assertNotIn("::", value["excerpt"])

    def test_unicode_separators_cannot_split_credential_label(self):
        for separator in ("\u2028", "\u2029"):
            data = ("to" + separator + "ken= " + ORDINARY + "\nerror: synthetic final\n").encode()
            value = self.parse(render(data))
            self.assertTrue(ORDINARY not in value["excerpt"], "credential_separator_leak")
            self.assertEqual(value["excerpt"], "error: synthetic final\n")

    def test_counted_transformations_and_no_env_echo(self):
        text = b"error: failed at src/file.rs from https://ordinary.invalid/failure\nTOKEN=synthetic\n"
        code, payload, errors, _, _ = invoke(text, env=dict(ENV, UNUSED_PRIVATE=ORDINARY))
        self.assertEqual(code, 0)
        value = self.parse(payload)
        self.assertEqual(value["redaction_count"], 3)
        self.assertEqual(value["excerpt"], "error: failed at [path] from [url]\n")
        self.assertNotIn(ORDINARY.encode(), payload)
        self.assertEqual(errors, "")

    def test_empty_stderr_is_empty_without_fallback(self):
        code, payload, errors, _, read = invoke(b"")
        self.assertEqual(code, 0)
        value = self.parse(payload)
        self.assertEqual(value["excerpt"], "")
        self.assertEqual(value["file_bytes"], 0)
        self.assertFalse(value["truncated"])
        self.assertEqual(errors, "")
        self.assertEqual(read.call_count, 1)

    def test_missing_changed_unsafe_io_states_have_no_text_or_counts(self):
        for state in ("missing", "changed", "unsafe", "io_error"):
            with self.subTest(state=state):
                code, payload, errors, _, read = invoke(b"", reader._row(state))
                self.assertEqual(code, 0)
                value = self.parse(payload)
                self.assertEqual(value["state"], state)
                self.assertEqual(value["excerpt"], "")
                self.assertTrue(all(value[k] == 0 for k in
                    ("file_bytes", "sampled_bytes", "processed_bytes", "excerpt_bytes", "redaction_count")))
                self.assertFalse(value["truncated"])
                self.assertEqual(errors, "")
                self.assertEqual(read.call_count, 1)

    def test_nonok_bytes_unknown_state_and_malformed_rows_stay_closed(self):
        data = ("error: " + ORDINARY).encode()
        bad = []
        for state in ("missing", "changed", "unsafe", "io_error", "unknown", ORDINARY):
            bad.append((reader._row(state), data))
        bad.append((reader._row("unknown"), b""))
        valid = row_for(data)
        for field, value in (("sampled_bytes", True), ("sampled_bytes", len(data) + 1),
                             ("sample_sha256", "0" * 64), ("sample_offset", 1),
                             ("file_bytes", 2**63), ("truncated", 1), ("extra", ORDINARY)):
            row = copy.deepcopy(valid)
            row[field] = value
            bad.append((row, data))
        bad.extend(((None, data), (valid, bytearray(data)), (valid, b"!" * 1048577)))
        for index, (row, blob) in enumerate(bad):
            with self.subTest(case=index):
                # invoke(None) normally constructs a row; retain the malformed None explicitly.
                code, payload, errors, _, read = invoke(blob, row if row is not None else [])
                self.assertEqual(code, 1)
                self.assertEqual(payload, b"")
                self.assertEqual(errors, "")
                self.assertEqual(read.call_count, 1)

    def test_cli_arguments_refused_before_load_or_read(self):
        for args in (["excerpt.py", "--log", ORDINARY], ["excerpt.py", "--help"], []):
            code, payload, errors, loader, read = invoke(argv=args)
            self.assertEqual(code, 2)
            self.assertEqual(payload, b"")
            self.assertEqual(errors, "")
            self.assertEqual(loader.call_count, 0)
            self.assertEqual(read.call_count, 0)

    def test_untrusted_host_repo_outcome_and_identity_refused_before_read(self):
        cases = [("posix", ENV), ("nt", {}), ("nt", dict(ENV, GITHUB_ACTIONS="false")),
                 ("nt", dict(ENV, GITHUB_REPOSITORY="untrusted/fixture")),
                 ("nt", dict(ENV, BUILD_OUTCOME="success")),
                 ("nt", dict(ENV, RUNNER_TEMP="relative/path")),
                 ("nt", dict(ENV, RUNNER_TEMP="D:/a/../private")),
                 ("nt", dict(ENV, RUNNER_TEMP="//server/share/temp")),
                 ("nt", dict(ENV, GITHUB_RUN_ID="01")),
                 ("nt", dict(ENV, GITHUB_RUN_ATTEMPT="1/../../private"))]
        for index, (os_name, env) in enumerate(cases):
            with self.subTest(case=index):
                code, payload, errors, _, read = invoke(env=env, os_name=os_name)
                self.assertEqual(code, 1)
                self.assertEqual(payload, b"")
                self.assertEqual(errors, "")
                self.assertEqual(read.call_count, 0)

    def test_reader_or_loader_exception_is_numeric_and_silent(self):
        for kwargs in ({"read_error": RuntimeError(ORDINARY)}, {"load_error": RuntimeError(ORDINARY)}):
            code, payload, errors, _, read = invoke(**kwargs)
            self.assertEqual(code, 1)
            self.assertEqual(payload, b"")
            self.assertEqual(errors, "")
            self.assertEqual(read.call_count, 1 if "read_error" in kwargs else 0)

    def test_audit_guard_rejects_native_network_mutation_and_log_reads(self):
        for event in ("socket.connect", "subprocess.Popen", "ctypes.dlopen", "os.mkdir", "os.putenv"):
            with self.assertRaisesRegex(AssertionError, "side_effect_blocked"):
                _audit(event, ())
        with self.assertRaisesRegex(AssertionError, "disk_write_blocked"):
            _audit("open", (str(SOURCE), "w", 0))
        with self.assertRaisesRegex(AssertionError, "disk_read_blocked"):
            _audit("open", ("D:/a/_temp/static/logs/baseline-time.stderr", "r", 0))

if __name__ == "__main__":
    unittest.main(verbosity=2)
