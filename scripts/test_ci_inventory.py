"""Synthetic inventory/report guards; not workload or speed measurements."""
import copy
import importlib.util
import tomllib
from pathlib import Path
import unittest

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
        declared = set()
        for manifest in Path(__file__).resolve().parents[1].joinpath("crates").rglob("Cargo.toml"):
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


if __name__ == "__main__":
    unittest.main()
