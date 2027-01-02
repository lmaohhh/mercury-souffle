"""Require every compiled, non-ignored workspace test to execute exactly once."""
import argparse
import json
import math
import ntpath
import os
from pathlib import Path
import posixpath
import sys
import xml.etree.ElementTree as ET


CUSTOM_CASES = {
    "mercury-gateway::status_report_environment": "status_report_environment",
    "mercury-acp-plugin::editor": "editor_stdio",
}


def unique_members(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON member: {key}")
        result[key] = value
    return result


def load_json(text):
    return json.loads(text, object_pairs_hook=unique_members)


def binary_path(value, *, platform=None):
    """Normalize producer paths, or preserve the legacy host-local behavior."""
    if platform is None:
        return os.path.normcase(os.path.abspath(value))
    rules = {"windows-2022": ntpath, "ubuntu-24.04": posixpath}.get(platform)
    if rules is None:
        raise ValueError(f"unsupported platform: {platform}")
    value = os.fspath(value)
    # There is no portable producer CWD for relative or drive-relative evidence.
    if not rules.isabs(value) or (rules is ntpath and not rules.splitdrive(value)[0]):
        raise ValueError(f"test executable must be absolute for {platform}: {value}")
    return rules.normcase(rules.normpath(value))


def selected_tests(inventory, artifacts, *, platform=None):
    expected, ignored, paths = set(), set(), set()
    total = 0
    for binary, suite in inventory["rust-suites"].items():
        if suite["status"] != "listed" or suite["binary-id"] != binary:
            raise ValueError(f"unlisted or mismatched test binary: {binary}")
        custom_case = CUSTOM_CASES.get(binary)
        if custom_case is not None:
            if set(suite["testcases"]) != {custom_case} or suite["testcases"][custom_case]["ignored"]:
                raise ValueError(f"custom harness must expose its ordinary assertion-bearing case: {binary}")
        path = binary_path(suite["binary-path"], platform=platform)
        if path in paths:
            raise ValueError(f"duplicate test executable: {path}")
        paths.add(path)
        for name, case in suite["testcases"].items():
            total += 1
            if type(case["ignored"]) is not bool:
                raise ValueError(f"invalid ignored state: {binary}::{name}")
            if case["ignored"]:
                ignored.add((binary, name))
            elif case["filter-match"]["status"] == "matches":
                expected.add((binary, name))
            else:
                raise ValueError(f"ordinary test filtered out: {binary}::{name}")
    if not expected or type(inventory["test-count"]) is not int or total != inventory["test-count"]:
        raise ValueError("empty or inconsistent declared test inventory")
    compiled = {binary_path(row["executable"], platform=platform) for row in artifacts
                if row.get("reason") == "compiler-artifact"
                and row.get("profile", {}).get("test") is True and row.get("executable")}
    if compiled != paths:
        raise ValueError(f"Cargo/nextest binary mismatch: missing={sorted(compiled - paths)}, extra={sorted(paths - compiled)}")
    return expected, ignored


def check_counters(node, count):
    if int(node.get("tests", "-1")) != count:
        raise ValueError("JUnit declared test count disagrees with actual cases")
    if int(node.get("failures", "-1")) or int(node.get("errors", "-1")):
        raise ValueError("JUnit reports failures or errors")
    if int(node.get("skipped", "0")):
        raise ValueError("JUnit reports skipped tests")


def duration(node):
    seconds = float(node.get("time", "0"))
    if not math.isfinite(seconds) or seconds < 0:
        raise ValueError(f"invalid JUnit duration: {node.tag}")
    return seconds


def verify_many(inventory, junits, artifacts, *, platform=None):
    """Check raw reports independently, then require full exact-once coverage.

    Report count, provenance and shard/run authentication belong to the caller.
    Empty reports and repeated suite names are valid; testcase identities must
    occur exactly once across the entire nonempty ordinary inventory.
    """
    expected, ignored = selected_tests(inventory, artifacts, platform=platform)
    observed, timings = set(), []
    for junit in junits:
        if "<!DOCTYPE" in junit.upper() or "<!ENTITY" in junit.upper():
            raise ValueError("JUnit must not contain a DTD or entity declarations")
        root = ET.fromstring(junit)
        if root.tag != "testsuites":
            raise ValueError("expected a nextest testsuites report")
        duration(root)
        count = 0
        for suite in root.findall("testsuite"):
            cases = suite.findall("testcase")
            check_counters(suite, len(cases))
            duration(suite)
            count += len(cases)
            for case in cases:
                identity = (suite.get("name"), case.get("name"))
                if identity not in expected or identity in observed:
                    raise ValueError(f"unknown, ignored or duplicate execution: {identity}")
                if any(child.tag in {"failure", "error", "skipped", "flakyFailure", "flakyError", "rerunFailure", "rerunError"} for child in case):
                    raise ValueError(f"failed, skipped or retried test: {identity}")
                seconds = duration(case)
                observed.add(identity)
                timings.append({"binary": identity[0], "test": identity[1], "seconds": seconds})
        # Each input's own root count is authoritative, not a merged total.
        check_counters(root, count)
    if observed != expected:
        raise ValueError(f"tests were not executed: {sorted(expected - observed)[:20]}")
    return {"executed": len(observed), "ignored": len(ignored),
            "slowest": sorted(timings, key=lambda row: row["seconds"], reverse=True)[:20]}


def verify(inventory, junit, artifacts):
    """Legacy one-report entry point with host-local path semantics."""
    return verify_many(inventory, [junit], artifacts)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inventory", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--junit", type=Path, action="append", help="raw JUnit report; may be repeated")
    parser.add_argument("--platform", choices=("windows-2022", "ubuntu-24.04"))
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    try:
        data = load_json(args.inventory.read_text(encoding="utf-8"))
        artifacts = [load_json(line) for line in args.artifacts.read_text(encoding="utf-8").splitlines() if line.strip()]
        expected, ignored = selected_tests(data, artifacts, platform=args.platform)
        result = {"selected": len(expected), "ignored": len(ignored)}
        if args.junit:
            junits = (path.read_text(encoding="utf-8") for path in args.junit)
            result.update(verify_many(data, junits, artifacts, platform=args.platform))
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8", newline="\n")
        print(json.dumps(result, indent=2))
        return 0
    except (OSError, ValueError, KeyError, TypeError, ET.ParseError) as error:
        print(f"CI inventory verification failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())