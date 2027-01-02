"""Synthetic inventory/report guards; not workload or speed measurements."""
import contextlib
import copy
import importlib.util
import io
import json
import os
import posixpath
import sys
import tempfile
import tomllib
from pathlib import Path
import unittest
from unittest import mock
import xml.etree.ElementTree as ET
from xml.sax.saxutils import quoteattr

SPEC = importlib.util.spec_from_file_location("ci_inventory", Path(__file__).with_name("ci_inventory.py"))
ci = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ci)


def inventory():
    return {"test-count": 3, "rust-suites": {
        "crate": {"binary-id": "crate", "binary-path": "/tmp/crate-test", "status": "listed", "testcases": {
            "ordinary": {"ignored": False, "filter-match": {"status": "matches"}},
            "profile_child": {"ignored": False, "filter-match": {"status": "matches"}},
            "live_account": {"ignored": True, "filter-match": {"status": "matches"}},
        }}
    }}


def report(cases=None):
    cases = cases or '<testcase name="ordinary" time="0.1"/><testcase name="profile_child" time="0.2"/>'
    return f'<testsuites tests="2" failures="0" errors="0"><testsuite name="crate" tests="2" failures="0" errors="0">{cases}</testsuite></testsuites>'


def artifacts():
    return [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/crate-test"},
            {"reason": "compiler-artifact", "profile": {"test": False}, "executable": "/tmp/host"}]


def fragment(names=(), *, binary="crate", seconds="0.1"):
    """Author one report independently of the inventory/verifier."""
    cases = "".join(f'<testcase name={quoteattr(name)} time={quoteattr(seconds)}/>' for name in names)
    return (f'<testsuites tests="{len(names)}" failures="0" errors="0" time="0.3">'
            f'<testsuite name={quoteattr(binary)} tests="{len(names)}" failures="0" errors="0" time="0.3">'
            f'{cases}</testsuite></testsuites>')


def altered(xml, target, attribute, value):
    root = ET.fromstring(xml)
    node = root if target == "." else root.find(target)
    if value is None:
        node.attrib.pop(attribute, None)
    else:
        node.set(attribute, value)
    return ET.tostring(root, encoding="unicode")


def second_binary(data, rows):
    second = copy.deepcopy(data["rust-suites"]["crate"])
    second.update({"binary-id": "second", "binary-path": "/tmp/second-test"})
    data["rust-suites"]["second"] = second
    data["test-count"] = 6
    rows.append({"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/second-test"})


class InventoryGuard(unittest.TestCase):
    def test_missing_case_fails_even_when_junit_is_green(self):
        xml = report('<testcase name="ordinary" time="0.1"/>')
        with self.assertRaises(ValueError):
            ci.verify(inventory(), xml, artifacts())

    def test_complete_run_preserves_ignored_and_reports_real_durations(self):
        result = ci.verify(inventory(), report(), artifacts())
        self.assertEqual(result["executed"], 2)
        self.assertEqual(result["ignored"], 1)
        self.assertEqual(result["slowest"][0]["test"], "profile_child")
        self.assertEqual(result["slowest"][0]["seconds"], 0.2)

    def test_filtering_an_ordinary_test_is_rejected(self):
        data = inventory()
        data["rust-suites"]["crate"]["testcases"]["ordinary"]["filter-match"]["status"] = "mismatch"
        with self.assertRaises(ValueError):
            ci.verify(data, report(), artifacts())

    def test_omitting_a_compiled_test_binary_is_rejected(self):
        more = artifacts() + [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/forgotten-test"}]
        with self.assertRaises(ValueError):
            ci.verify(inventory(), report(), more)

    def test_failed_skipped_retried_or_duplicate_case_is_never_a_pass(self):
        for extra in ('<failure/>', '<error/>', '<skipped/>', '<flakyFailure/>', '<rerunFailure/>'):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                ci.verify(inventory(), report(f'<testcase name="ordinary">{extra}</testcase><testcase name="profile_child"/>'), artifacts())
        with self.assertRaises(ValueError):
            ci.verify(inventory(), report('<testcase name="ordinary"/><testcase name="ordinary"/>'), artifacts())

    def test_running_an_ignored_or_unknown_case_is_rejected(self):
        for name in ('live_account', 'unknown'):
            with self.subTest(name=name), self.assertRaises(ValueError):
                ci.verify(inventory(), report(f'<testcase name="ordinary"/><testcase name="{name}"/>'), artifacts())

    def test_known_custom_harness_must_list_its_single_case(self):
        data = inventory()
        binary = "mercury-gateway::status_report_environment"
        data["rust-suites"][binary] = {"binary-id": binary, "binary-path": "/tmp/status-test", "status": "listed", "testcases": {}}
        rows = artifacts() + [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/status-test"}]
        with self.assertRaises(ValueError):
            ci.verify(data, report(), rows)

    def test_acp_stdio_custom_harness_must_list_its_assertion_case(self):
        data = inventory()
        binary = "mercury-acp-plugin::editor"
        data["rust-suites"][binary] = {"binary-id": binary, "binary-path": "/tmp/editor-test", "status": "listed", "testcases": {}}
        rows = artifacts() + [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/editor-test"}]
        with self.assertRaises(ValueError):
            ci.verify(data, report(), rows)

    def test_legitimate_empty_libtest_binary_is_not_a_missing_assertion(self):
        data = inventory()
        data["rust-suites"]["empty-bin"] = {"binary-id": "empty-bin", "binary-path": "/tmp/empty-test", "status": "listed", "testcases": {}}
        rows = artifacts() + [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/empty-test"}]
        self.assertEqual(ci.verify(data, report(), rows)["executed"], 2)

    def test_empty_or_inconsistent_inventory_is_rejected(self):
        for data in ({"test-count": 0, "rust-suites": {}}, {**inventory(), "test-count": 99}):
            with self.assertRaises(ValueError):
                ci.verify(data, report(), artifacts())

    def test_report_counters_and_nonfinite_times_cannot_lie(self):
        for xml in (report().replace('tests="2"', 'tests="9"'),
                    report().replace('failures="0"', 'failures="1"'),
                    report().replace('time="0.2"', 'time="NaN"')):
            with self.assertRaises(ValueError):
                ci.verify(inventory(), xml, artifacts())

    def test_all_declared_custom_harnesses_have_explicit_protocol_accounting(self):
        source = Path(__file__).resolve().parents[1]
        self.assertTrue(source.joinpath("crates").is_dir(), "source manifest tree is required")
        declared = set()
        for manifest in source.joinpath("crates").rglob("Cargo.toml"):
            data = tomllib.loads(manifest.read_text(encoding="utf-8"))
            for target in data.get("test", []):
                if target.get("harness") is False:
                    declared.add(data["package"]["name"] + "::" + target["name"])
        self.assertEqual(declared, set(ci.CUSTOM_CASES))

    def test_duplicate_json_members_are_rejected(self):
        with self.assertRaises(ValueError):
            ci.load_json('{"test-count": 1, "test-count": 0}')

    def test_binary_identity_keeps_same_named_tests_separate(self):
        data = inventory()
        second = copy.deepcopy(data["rust-suites"]["crate"])
        second.update({"binary-id": "second", "binary-path": "/tmp/second-test"})
        data["rust-suites"]["second"] = second
        data["test-count"] = 6
        xml = report().replace('</testsuites>', report().split('>', 1)[1].rsplit('</testsuites>', 1)[0].replace('name="crate"', 'name="second"') + '</testsuites>', 1).replace('<testsuites tests="2"', '<testsuites tests="4"', 1)
        rows = artifacts() + [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/second-test"}]
        self.assertEqual(ci.verify(data, xml, rows)["executed"], 4)


class MultiReportGuard(unittest.TestCase):
    def test_disjoint_reports_can_repeat_binary_suite_name(self):
        self.assertTrue(callable(getattr(ci, "verify_many", None)),
                        "verify_many must accept disjoint raw JUnit reports as one exact-once run")
        result = ci.verify_many(inventory(), [fragment(("ordinary",)), fragment(("profile_child",), seconds="0.2")], artifacts())
        self.assertEqual(result, {"executed": 2, "ignored": 1, "slowest": [
            {"binary": "crate", "test": "profile_child", "seconds": 0.2},
            {"binary": "crate", "test": "ordinary", "seconds": 0.1}]})

    def test_single_report_api_preserves_legacy_result(self):
        self.assertEqual(ci.verify_many(inventory(), [report()], artifacts()),
                         ci.verify(inventory(), report(), artifacts()))

    def test_split_duplicate_plus_omission_with_equal_count_is_rejected(self):
        xmls = [fragment(("ordinary",)), fragment(("ordinary",))]
        with self.assertRaisesRegex(ValueError, "duplicate execution"):
            ci.verify_many(inventory(), xmls, artifacts())

    def test_honest_partial_report_cannot_certify_full_inventory(self):
        with self.assertRaisesRegex(ValueError, "not executed.*profile_child"):
            ci.verify_many(inventory(), [fragment(("ordinary",))], artifacts())

    def test_no_reports_or_only_empty_reports_cannot_certify_nonempty_run(self):
        for xmls in ([], [fragment()], ['<testsuites tests="0" failures="0" errors="0"/>']):
            with self.subTest(xmls=xmls), self.assertRaisesRegex(ValueError, "not executed"):
                ci.verify_many(inventory(), xmls, artifacts())

    def test_each_root_count_is_checked_not_just_the_sum(self):
        xmls = [altered(fragment(("ordinary",)), ".", "tests", "0"),
                altered(fragment(("profile_child",)), ".", "tests", "2")]
        with self.assertRaisesRegex(ValueError, "declared test count"):
            ci.verify_many(inventory(), xmls, artifacts())

    def test_each_suite_count_is_checked_not_just_the_sum(self):
        xmls = [altered(fragment(("ordinary",)), "testsuite", "tests", "0"),
                altered(fragment(("profile_child",)), "testsuite", "tests", "2")]
        with self.assertRaisesRegex(ValueError, "declared test count"):
            ci.verify_many(inventory(), xmls, artifacts())

    def test_report_failure_error_and_skipped_counters_are_checked_individually(self):
        for target in (".", "testsuite"):
            for counter in ("failures", "errors", "skipped"):
                for value in ("1", "-1"):
                    bad = altered(fragment(("profile_child",)), target, counter, value)
                    with self.subTest(target=target, counter=counter, value=value):
                        with self.assertRaisesRegex(ValueError, "JUnit reports"):
                            ci.verify_many(inventory(), [fragment(("ordinary",)), bad], artifacts())

    def test_required_root_and_suite_counters_cannot_be_missing(self):
        for target in (".", "testsuite"):
            for counter in ("tests", "failures", "errors"):
                bad = altered(fragment(("profile_child",)), target, counter, None)
                with self.subTest(target=target, counter=counter), self.assertRaises(ValueError):
                    ci.verify_many(inventory(), [fragment(("ordinary",)), bad], artifacts())

    def test_dtd_and_entity_declarations_in_any_report_are_rejected(self):
        for prefix in ('<!DOCTYPE testsuites>', '<!doctype testsuites>', '<!ENTITY x "x">',
                       '<!DOCTYPE testsuites [<!ENTITY x "ordinary">]>'):
            with self.subTest(prefix=prefix), self.assertRaisesRegex(ValueError, "DTD or entity"):
                ci.verify_many(inventory(), [fragment(("ordinary",)), prefix + fragment(("profile_child",))], artifacts())

    def test_malformed_or_wrong_root_reports_are_rejected_even_after_complete_report(self):
        with self.assertRaises(ET.ParseError):
            ci.verify_many(inventory(), [report(), '<testsuites'], artifacts())
        with self.assertRaisesRegex(ValueError, "expected a nextest testsuites"):
            ci.verify_many(inventory(), [report(), '<testsuite tests="0" failures="0" errors="0"/>'], artifacts())

    def test_all_failure_skip_flaky_and_retry_elements_are_rejected_in_later_report(self):
        for tag in ("failure", "error", "skipped", "flakyFailure", "flakyError", "rerunFailure", "rerunError"):
            root = ET.fromstring(fragment(("profile_child",)))
            ET.SubElement(root.find("testsuite/testcase"), tag)
            bad = ET.tostring(root, encoding="unicode")
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "failed, skipped or retried"):
                ci.verify_many(inventory(), [fragment(("ordinary",)), bad], artifacts())

    def test_invalid_durations_at_every_report_level_are_rejected(self):
        for target in (".", "testsuite", "testsuite/testcase"):
            for value in ("NaN", "inf", "-inf", "-0.1", "not-seconds"):
                bad = altered(fragment(("profile_child",)), target, "time", value)
                with self.subTest(target=target, value=value), self.assertRaises(ValueError):
                    ci.verify_many(inventory(), [fragment(("ordinary",)), bad], artifacts())

    def test_missing_or_zero_durations_remain_valid(self):
        for value in (None, "0"):
            xml = report()
            for target in (".", "testsuite", "testsuite/testcase"):
                xml = altered(xml, target, "time", value)
            with self.subTest(value=value):
                self.assertEqual(ci.verify_many(inventory(), [xml], artifacts())["executed"], 2)

    def test_unknown_and_ignored_identities_in_later_report_are_rejected(self):
        for name in ("live_account", "unknown"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "unknown, ignored or duplicate execution"):
                ci.verify_many(inventory(), [fragment(("ordinary",)), fragment((name,))], artifacts())

    def test_disjoint_repeated_suite_names_in_one_report_remain_valid(self):
        root = ET.fromstring(fragment(("ordinary",)))
        root.append(ET.fromstring(fragment(("profile_child",))).find("testsuite"))
        root.set("tests", "2")
        xml = ET.tostring(root, encoding="unicode")
        self.assertEqual(ci.verify_many(inventory(), [xml], artifacts())["executed"], 2)

    def test_same_test_name_in_different_binaries_stays_distinct_across_reports(self):
        data, rows = inventory(), artifacts()
        second_binary(data, rows)
        xmls = [fragment(("ordinary",)), fragment(("ordinary",), binary="second"),
                fragment(("profile_child",)), fragment(("profile_child",), binary="second")]
        result = ci.verify_many(data, xmls, rows)
        self.assertEqual((result["executed"], result["ignored"]), (4, 2))
        self.assertEqual({(row["binary"], row["test"]) for row in result["slowest"]},
                         {("crate", "ordinary"), ("second", "ordinary"),
                          ("crate", "profile_child"), ("second", "profile_child")})

    def test_legitimate_empty_binaries_and_reports_are_valid_with_nonempty_union(self):
        data = inventory()
        data["rust-suites"]["empty-bin"] = {"binary-id": "empty-bin", "binary-path": "/tmp/empty-test", "status": "listed", "testcases": {}}
        rows = artifacts() + [{"reason": "compiler-artifact", "profile": {"test": True}, "executable": "/tmp/empty-test"}]
        xmls = ['<testsuites tests="0" failures="0" errors="0"/>', fragment(binary="empty-bin"),
                fragment(("ordinary",)), fragment(("profile_child",))]
        self.assertEqual(ci.verify_many(data, iter(xmls), rows)["executed"], 2)

    def test_all_empty_or_all_ignored_inventory_remains_invalid(self):
        data = inventory()
        for case in data["rust-suites"]["crate"]["testcases"].values():
            case["ignored"] = True
        empty = {"test-count": 0, "rust-suites": {
            "crate": {"binary-id": "crate", "binary-path": "/tmp/crate-test", "status": "listed", "testcases": {}}}}
        for value in (data, empty):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "empty or inconsistent"):
                ci.verify_many(value, [fragment()], artifacts())

    def test_slowest_is_global_and_limited_to_twenty_cases(self):
        names = [f"case-{index}" for index in range(25)]
        data = inventory()
        data["rust-suites"]["crate"]["testcases"] = {
            name: {"ignored": False, "filter-match": {"status": "matches"}} for name in names}
        data["test-count"] = 25
        xmls = [fragment((name,), seconds=str(index)) for index, name in enumerate(names)]
        result = ci.verify_many(data, xmls, artifacts())
        self.assertEqual(result["executed"], 25)
        self.assertEqual([row["seconds"] for row in result["slowest"]], list(range(24, 4, -1)))

    def test_canonical_inventory_guards_are_not_weakened_for_shards(self):
        for field, value in (("status", "skipped"), ("binary-id", "other")):
            data = inventory()
            data["rust-suites"]["crate"][field] = value
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "unlisted or mismatched"):
                ci.verify_many(data, [report()], artifacts())
        data = inventory()
        data["rust-suites"]["crate"]["testcases"]["ordinary"]["ignored"] = 0
        with self.assertRaisesRegex(ValueError, "invalid ignored state"):
            ci.verify_many(data, [report()], artifacts())


class PlatformGuard(unittest.TestCase):
    def test_windows_case_and_slashes_use_windows_rules_on_a_posix_parser(self):
        data, rows = inventory(), artifacts()
        data["rust-suites"]["crate"]["binary-path"] = r"D:\a\Mercury\target\debug\CRATE-TEST.EXE"
        rows[0]["executable"] = "d:/A/mercury/target/debug/crate-test.exe"
        # Force the host-local path choice to POSIX even on a Windows test host.
        with mock.patch.object(ci.os, "path", posixpath):
            result = ci.verify_many(data, [fragment(("ordinary",)), fragment(("profile_child",))], rows,
                                    platform="windows-2022")
            self.assertEqual(ci.binary_path(rows[0]["executable"], platform="windows-2022"),
                             r"d:\a\mercury\target\debug\crate-test.exe")
        self.assertEqual(result["executed"], 2)

    def test_windows_normalization_does_not_merge_test_or_binary_identities(self):
        data, rows = inventory(), artifacts()
        data["rust-suites"]["crate"]["binary-path"] = r"D:\tests\crate.exe"
        rows[0]["executable"] = "d:/tests/crate.exe"
        for bad in (fragment(("Ordinary", "profile_child")), fragment(("ordinary", "profile_child"), binary="Crate")):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "unknown, ignored or duplicate execution"):
                ci.verify_many(data, [bad], rows, platform="windows-2022")

    def test_windows_alias_cannot_disguise_duplicate_test_executables(self):
        data, rows = inventory(), artifacts()
        second_binary(data, rows)
        data["rust-suites"]["crate"]["binary-path"] = r"D:\Tests\crate.EXE"
        data["rust-suites"]["second"]["binary-path"] = "d:/tests/CRATE.exe"
        rows[0]["executable"] = "d:/tests/crate.exe"
        rows[-1]["executable"] = r"D:\TESTS\CRATE.EXE"
        with self.assertRaisesRegex(ValueError, "duplicate test executable"):
            ci.verify_many(data, [report()], rows, platform="windows-2022")

    def test_ubuntu_paths_are_case_sensitive_even_on_windows_host(self):
        data, rows = inventory(), artifacts()
        data["rust-suites"]["crate"]["binary-path"] = "/home/runner/work/Mercury/target/crate-test"
        rows[0]["executable"] = "/home/runner/work/mercury/target/crate-test"
        with self.assertRaisesRegex(ValueError, "Cargo/nextest binary mismatch"):
            ci.verify_many(data, [report()], rows, platform="ubuntu-24.04")
        rows[0]["executable"] = "/home/runner/work/Mercury/target/./crate-test"
        self.assertEqual(ci.verify_many(data, [report()], rows, platform="ubuntu-24.04")["executed"], 2)

    def test_ubuntu_backslashes_are_not_path_separators(self):
        data, rows = inventory(), artifacts()
        data["rust-suites"]["crate"]["binary-path"] = r"/home/runner/work/target\crate-test"
        rows[0]["executable"] = "/home/runner/work/target/crate-test"
        with self.assertRaisesRegex(ValueError, "Cargo/nextest binary mismatch"):
            ci.verify_many(data, [report()], rows, platform="ubuntu-24.04")

    def test_omitted_platform_keeps_local_legacy_path_rules(self):
        value = "synthetic/../crate-test"
        self.assertEqual(ci.binary_path(value), os.path.normcase(os.path.abspath(value)))
        with mock.patch.object(ci.os, "path", posixpath):
            data, rows = inventory(), artifacts()
            data["rust-suites"]["crate"]["binary-path"] = r"D:\Tests\crate.EXE"
            rows[0]["executable"] = "d:/tests/crate.exe"
            with self.assertRaisesRegex(ValueError, "Cargo/nextest binary mismatch"):
                ci.verify(data, report(), rows)

    def test_explicit_platform_requires_absolute_paths_not_parser_working_directory(self):
        for platform, path in (("windows-2022", "crate.exe"), ("windows-2022", r"D:crate.exe"),
                               ("windows-2022", r"\crate.exe"), ("ubuntu-24.04", "target/crate-test")):
            data, rows = inventory(), artifacts()
            data["rust-suites"]["crate"]["binary-path"] = path
            rows[0]["executable"] = path
            with self.subTest(platform=platform, path=path), self.assertRaisesRegex(ValueError, "absolute"):
                ci.verify_many(data, [report()], rows, platform=platform)

    def test_unknown_platform_cannot_silently_fall_back_to_host_rules(self):
        with self.assertRaisesRegex(ValueError, "unsupported platform"):
            ci.verify_many(inventory(), [report()], artifacts(), platform="macos-14")


class InventoryCli(unittest.TestCase):
    def run_cli(self, root, xmls, *, platform=None):
        source = root / "inventory.json"
        compiled = root / "artifacts.jsonl"
        output = root / "summary.json"
        data, rows = inventory(), artifacts()
        if platform == "windows-2022":
            data["rust-suites"]["crate"]["binary-path"] = r"D:\Tests\crate.EXE"
            rows[0]["executable"] = "d:/tests/crate.exe"
        source.write_text(json.dumps(data), encoding="utf-8")
        compiled.write_text("\n".join(json.dumps(row) for row in rows) + "\n", encoding="utf-8")
        argv = ["ci_inventory.py", "--inventory", str(source), "--artifacts", str(compiled), "--output", str(output)]
        if platform:
            argv += ["--platform", platform]
        for index, xml in enumerate(xmls):
            path = root / f"junit-{index}.xml"
            path.write_text(xml, encoding="utf-8")
            argv += ["--junit", str(path)]
        stdout, stderr = io.StringIO(), io.StringIO()
        with mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            status = ci.main()
        return status, stdout.getvalue(), stderr.getvalue(), output

    def test_repeatable_junit_cli_reads_all_inputs_with_platform_and_writes_summary(self):
        with tempfile.TemporaryDirectory() as directory:
            status, stdout, stderr, output = self.run_cli(Path(directory),
                [fragment(("ordinary",)), fragment(("profile_child",))], platform="windows-2022")
            self.assertEqual((status, stderr), (0, ""))
            result = json.loads(output.read_text(encoding="utf-8"))
            self.assertEqual(result, json.loads(stdout))
            self.assertEqual((result["selected"], result["executed"], result["ignored"]), (2, 2, 1))

    def test_inventory_only_cli_and_legacy_single_junit_remain_valid(self):
        for xmls in ([], [report()]):
            with self.subTest(xmls=xmls), tempfile.TemporaryDirectory() as directory:
                status, stdout, stderr, output = self.run_cli(Path(directory), xmls)
                self.assertEqual((status, stderr), (0, ""))
                result = json.loads(stdout)
                self.assertEqual((result["selected"], result["ignored"]), (2, 1))
                self.assertEqual("executed" in result, bool(xmls))
                self.assertTrue(output.is_file())

    def test_cli_duplicate_or_partial_reports_return_failure_without_success_output(self):
        for xmls in ([fragment(("ordinary",)), fragment(("ordinary",))], [fragment(("ordinary",))]):
            with self.subTest(xmls=xmls), tempfile.TemporaryDirectory() as directory:
                status, stdout, stderr, output = self.run_cli(Path(directory), xmls)
                self.assertEqual(status, 1)
                self.assertEqual(stdout, "")
                self.assertIn("CI inventory verification failed", stderr)
                self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()