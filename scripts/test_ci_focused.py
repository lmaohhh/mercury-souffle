"""Stdlib planner tests and narrow frozen-source/workflow migration checks."""
import contextlib
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import ci_focused as planner

ROOT = Path(__file__).resolve().parents[1]
CONTRACT_PATH = Path(__file__).with_name("ci_focused_source_contract.json")
WORKFLOW_PATH = ROOT / ".github/workflows/desktop-regressions.yml"
CONTRACT = json.loads(CONTRACT_PATH.read_text(encoding="utf-8"))
EXPECTED_SOURCE_HASHES = {'slash': 'f738fef4ba471892591da9099fe5ae16d99a0cc646f83218ddc4e79191550172', 'local_search': '13bcdf0e444ea52b59fe4b89867d31e692e5ca70dd8ec07e3cc6fb9a9b134549', 'code_execution': '5a3084e1ae244112deaab3aba82314ed34ef406c2207fb150ad40e281787c9f7'}
ALL = {"slash": True, "local_search": True, "code_execution": True}
LOCAL = {"slash": False, "local_search": True, "code_execution": False}
SLASH = {"slash": True, "local_search": False, "code_execution": False}
CODE = {"slash": False, "local_search": False, "code_execution": True}
HEAD, BEFORE, OTHER = "a" * 40, "b" * 40, "c" * 40


def event_paths(text, event):
    # Intentionally narrow test-only reader for these fixed workflow files.
    match = re.search(r"^  " + event + r":\n(.*?)(?=^  [a-z_]+:|^permissions:)", text, re.M | re.S)
    if not match:
        raise AssertionError("missing event paths")
    return re.findall(r"^      - (.+)$", match.group(1), re.M)


def steps(text):
    chunks = re.split(r"(?=^      - (?:name|uses): )", text, flags=re.M)[1:]
    result = []
    for chunk in chunks:
        lines = chunk.splitlines()
        first_key, first_value = lines[0][8:].split(": ", 1)
        row = {first_key: first_value}
        index = 1
        while index < len(lines):
            match = re.match(r"^        ([a-z-]+):(?: (.*))?$", lines[index])
            index += 1
            if not match:
                continue
            key, value = match.group(1), match.group(2) or ""
            if key in ("env", "with"):
                row[key] = {}
                while index < len(lines) and lines[index].startswith("          "):
                    field = lines[index].strip()
                    index += 1
                    if field:
                        name, item = field.split(": ", 1)
                        row[key][name] = item
            elif key == "run" and value in ("|", "|-", ">", ">-"):
                body = []
                while index < len(lines) and (lines[index].startswith("          ") or not lines[index].strip()):
                    body.append(lines[index][10:] if lines[index].startswith("          ") else "")
                    index += 1
                while body and not body[-1]:
                    body.pop()
                row[key] = " ".join(line.strip() for line in body) if value.startswith(">") else "\n".join(body)
            else:
                row[key] = value[1:-1] if len(value) > 1 and value[0] == value[-1] and value[0] in "\"'" else value
        result.append(row)
    return result


def lane_rows(text):
    pattern = r"^          - os: ([^\n]+)\n            lane: ([^\n]+)\n            name: ([^\n]+)"
    return [dict(zip(("os", "lane", "name"), values)) for values in re.findall(pattern, text, re.M)]


def without_timers(body):
    return re.sub(
        r'^python -B scripts/ci_timed\.py --name [a-z0-9-]+ --report "\$RUNNER_TEMP/ci-focused\.jsonl" -- ',
        "", body, flags=re.M,
    )


class SelectivePlanningTests(unittest.TestCase):
    def test_local_search_only_does_not_schedule_other_suites(self):
        for event in ("pull_request", "push"):
            for path in ("crates/desktop/src/session_catalog.rs", "crates/desktop/src/chat_view/listing.rs"):
                with self.subTest(event=event, path=path):
                    self.assertEqual(planner.select_paths([path], CONTRACT, event), LOCAL)

    def test_unique_slash_and_code_paths(self):
        self.assertEqual(planner.select_paths(["crates/desktop/assets/reading-greetings.tsv"], CONTRACT), SLASH)
        self.assertEqual(planner.select_paths(["crates/engine/src/processes.rs"], CONTRACT), CODE)
        self.assertEqual(planner.select_paths(["crates/desktop/src/lib.rs"], CONTRACT), {"slash": True, "local_search": True, "code_execution": False})

    def test_shared_source_paths_select_all(self):
        for path in ("Cargo.toml", "Cargo.lock"):
            with self.subTest(path=path):
                self.assertEqual(planner.select_paths([path], CONTRACT), ALL)

    def test_nested_wildcards_whitespace_and_prefix_boundary(self):
        self.assertEqual(planner.select_paths(["crates/desktop/src/session_catalog/a nested/white space\t\n.rs"], CONTRACT), LOCAL)
        self.assertEqual(planner.select_paths(["crates/engine/tests/white space\t\n.rs"], CONTRACT), CODE)
        self.assertEqual(planner.select_paths(["crates/desktop/src/session_catalogue/not-a-match.rs"], CONTRACT), ALL)

    def test_deletion_and_both_sides_of_rename_select_union(self):
        paths = planner.diff_paths(b"crates/desktop/src/session_catalog.rs\0crates/engine/src/processes.rs\0")
        self.assertEqual(planner.select_paths(paths, CONTRACT), {"slash": False, "local_search": True, "code_execution": True})

    def test_plumbing_changes_force_all_even_beside_local_search(self):
        for path in planner.SHARED_PATHS:
            with self.subTest(path=path):
                self.assertEqual(planner.select_paths([path], CONTRACT), ALL)
                self.assertEqual(planner.select_paths([path, "crates/desktop/src/session_catalog.rs"], CONTRACT), ALL)

    def test_empty_unknown_and_unmatched_inputs_never_select_zero(self):
        for paths in ([], ["docs/unrelated file.md"], None, "Cargo.lock", [""], ["../bad"]):
            with self.subTest(paths=paths):
                self.assertEqual(planner.select_paths(paths, CONTRACT), ALL)
        self.assertEqual(planner.select_paths(["docs/readme.md", "crates/desktop/src/session_catalog.rs"], CONTRACT), LOCAL)
        self.assertEqual(planner.select_paths(["Cargo.lock"], CONTRACT, "pull_request_target"), ALL)

    def test_unsupported_pattern_anywhere_falls_back_all(self):
        for pattern in ("crates/*/x.rs", "crates/**/x.rs", "x/**/**", "!x", "x?.rs", "[ab].rs", "", "../bad", None):
            changed = copy.deepcopy(CONTRACT)
            changed["suites"]["slash"]["paths"]["push"].append(pattern)
            with self.subTest(pattern=pattern):
                self.assertEqual(planner.select_paths(["crates/desktop/src/session_catalog.rs"], changed), ALL)

    def test_broken_contract_shapes_fall_back_all(self):
        for contract in ({}, None, {"version": 1, "suites": {}}, {"version": 2, "suites": CONTRACT["suites"]}):
            self.assertEqual(planner.select_paths(["crates/desktop/src/session_catalog.rs"], contract), ALL)

    def test_every_frozen_pattern_still_selects_its_original_suite(self):
        for suite, entry in CONTRACT["suites"].items():
            for event, patterns in entry["paths"].items():
                for pattern in patterns:
                    path = pattern[:-2] + "nested/a file\t\n.rs" if pattern.endswith("/**") else pattern
                    with self.subTest(suite=suite, event=event, path=path):
                        self.assertTrue(planner.select_paths([path], CONTRACT, event)[suite])


class FakeGit:
    def __init__(self, repo, diff=b"crates/desktop/src/session_catalog.rs\0"):
        self.repo, self.diff = str(repo), diff
        self.calls = []
        self.head = HEAD
        self.parents = BEFORE + " " + OTHER
        self.present = {HEAD, BEFORE, OTHER}
        self.failure = None

    def run(self, argv, **kwargs):
        if not isinstance(argv, list) or argv[:3] != ["git", "-C", self.repo]:
            raise AssertionError("Git must receive explicit argv and the fixture repo")
        if kwargs.get("shell") or kwargs.get("check") is not True or kwargs.get("stdin") != subprocess.DEVNULL:
            raise AssertionError("unsafe subprocess options")
        self.calls.append(argv)
        args = argv[3:]
        if self.failure is not None:
            raise self.failure
        if args == ["rev-parse", "--verify", "HEAD^{commit}"]:
            output = (self.head + "\n").encode()
        elif args == ["show", "-s", "--format=%P", self.head]:
            output = (self.parents + "\n").encode()
        elif args[:2] == ["cat-file", "-e"]:
            if len(args) != 3 or args[2] not in {commit + "^{commit}" for commit in self.present}:
                raise subprocess.CalledProcessError(1, argv)
            output = b""
        elif args == ["diff", "--name-only", "--no-renames", "-z", BEFORE, HEAD, "--"]:
            output = self.diff
        else:
            raise AssertionError("unexpected or unvalidated Git command: " + repr(args))
        return subprocess.CompletedProcess(argv, 0, stdout=output, stderr=b"")


class GitEventTests(unittest.TestCase):
    def setUp(self):
        # Deliberately leave owned fixtures for inspection; never touch the checkout.
        self.root = Path(tempfile.mkdtemp(prefix="mercury-focused-test-", dir=os.environ.get("RUNNER_TEMP") or os.environ.get("TMPDIR")))
        self.repo = self.root / "fake repo with spaces"
        self.repo.mkdir()
        self.event = self.root / "event.json"
        self.contract_path = self.root / "contract.json"
        self.contract_path.write_text(json.dumps(CONTRACT), encoding="utf-8")
        self.fake = FakeGit(self.repo)

    def plan(self, name="pull_request", payload=None):
        if payload is None:
            payload = {"action": "synchronize", "pull_request": {"head": {"ref": "untrusted; never a shell ref"}}}
        self.event.write_text(json.dumps(payload), encoding="utf-8")
        with patch.object(planner.subprocess, "run", side_effect=self.fake.run):
            return planner.plan_suites(self.repo, name, self.event, self.contract_path)

    def test_pr_diffs_actual_checkout_merge_first_parent(self):
        self.assertEqual(self.plan(), LOCAL)
        self.assertIn(["git", "-C", str(self.repo), "diff", "--name-only", "--no-renames", "-z", BEFORE, HEAD, "--"], self.fake.calls)
        self.assertFalse(any("untrusted" in argument for call in self.fake.calls for argument in call))

    def test_each_automatic_pr_action_is_selective(self):
        for action in ("opened", "reopened", "synchronize"):
            self.assertEqual(self.plan(payload={"action": action, "pull_request": {}}), LOCAL)

    def test_nonmerge_shallow_or_malformed_pr_parents_select_all(self):
        for parents in (BEFORE, "", BEFORE + " bad", BEFORE + " " + OTHER + " " + HEAD):
            self.fake.parents = parents
            self.assertEqual(self.plan(), ALL)
        self.fake.parents = BEFORE + " " + OTHER
        self.fake.present.remove(BEFORE)
        self.assertEqual(self.plan(), ALL)

    def test_push_uses_only_locally_available_validated_endpoints(self):
        self.assertEqual(self.plan("push", {"before": BEFORE, "after": HEAD}), LOCAL)
        self.fake.present.remove(BEFORE)
        self.assertEqual(self.plan("push", {"before": BEFORE, "after": HEAD}), ALL)
        self.assertFalse(any("fetch" in call or "remote" in call for call in self.fake.calls))

    def test_bad_push_tokens_missing_payload_and_checkout_mismatch_select_all(self):
        for payload in ({}, {"before": "0" * 40, "after": HEAD}, {"before": "--upload-pack=bad", "after": HEAD}, {"before": BEFORE + "; bad", "after": HEAD}, {"before": BEFORE, "after": OTHER}, {"before": 12, "after": HEAD}):
            with self.subTest(payload=payload):
                self.assertEqual(self.plan("push", payload), ALL)
        self.assertFalse(any(argument.startswith("--upload-pack") for call in self.fake.calls for argument in call))

    def test_manual_unknown_and_unrelated_pr_events_select_all(self):
        self.assertEqual(self.plan("workflow_dispatch", {}), ALL)
        self.assertEqual(self.plan("pull_request_target", {}), ALL)
        self.assertEqual(self.plan(payload={"action": "labeled", "pull_request": {}}), ALL)
        self.assertEqual(self.plan(payload={"action": "opened"}), ALL)

    def test_unreadable_or_malformed_event_and_contract_select_all(self):
        for path in (self.event, self.contract_path):
            for body in ("not-json", "[]", "null"):
                self.event.write_text('{"action":"opened","pull_request":{}}', encoding="utf-8")
                self.contract_path.write_text(json.dumps(CONTRACT), encoding="utf-8")
                path.write_text(body, encoding="utf-8")
                with patch.object(planner.subprocess, "run", side_effect=self.fake.run):
                    self.assertEqual(planner.plan_suites(self.repo, "pull_request", self.event, self.contract_path), ALL)
        self.event.write_text('{"action":"opened","pull_request":{}}', encoding="utf-8")
        self.contract_path.write_text(json.dumps(CONTRACT), encoding="utf-8")
        with patch.object(planner.subprocess, "run", side_effect=self.fake.run):
            self.assertEqual(planner.plan_suites(self.repo, "pull_request", self.root / "missing.json", self.contract_path), ALL)
            self.assertEqual(planner.plan_suites(self.repo, "pull_request", self.event, self.root / "missing.json"), ALL)

    def test_git_failure_timeout_unavailable_and_bad_diff_select_all(self):
        for error in (OSError("missing git"), subprocess.TimeoutExpired("git", 30), subprocess.CalledProcessError(1, "git")):
            self.fake.failure = error
            self.assertEqual(self.plan(), ALL)
        self.fake.failure = None
        for body in (b"", b"unterminated", b"a\0\0", b"\xff\0", b"../bad\0"):
            self.fake.diff = body
            self.assertEqual(self.plan(), ALL)

    def test_commit_token_validation_never_repairs_input(self):
        for value in (HEAD, "D" * 64):
            self.assertEqual(planner.commit_token(value), value)
        for value in (" " + HEAD, HEAD + "\n", "main", "0" * 40, "-" * 40, None):
            with self.assertRaises(ValueError):
                planner.commit_token(value)

    def test_main_appends_literal_boolean_github_outputs(self):
        self.event.write_text('{"action":"opened","pull_request":{}}', encoding="utf-8")
        output = self.root / "github output.txt"
        output.write_text("existing=value\n", encoding="utf-8")
        environment = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_EVENT_PATH": str(self.event), "GITHUB_OUTPUT": str(output)}
        with patch.dict(os.environ, environment), patch.object(planner.subprocess, "run", side_effect=self.fake.run), contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(planner.main(["--repo", str(self.repo), "--contract", str(self.contract_path)]), 0)
        self.assertEqual(output.read_text(encoding="utf-8"), "existing=value\nslash=false\nlocal_search=true\ncode_execution=false\nany_selected=true\n")

    def test_real_cli_manual_uses_no_git_and_emits_all(self):
        output = self.root / "real-cli-output.txt"
        environment = dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_EVENT_PATH=str(self.root / "missing event.json"), GITHUB_OUTPUT=str(output))
        result = subprocess.run([sys.executable, "-B", str(Path(planner.__file__)), "--repo", str(self.repo), "--contract", str(self.root / "missing contract.json")], env=environment, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), ALL)
        self.assertEqual(output.read_text(encoding="utf-8"), "slash=true\nlocal_search=true\ncode_execution=true\nany_selected=true\n")


def condition_runs(expression, outcomes, *, failed=False, cancelled=False, os_name="Linux", selected=None):
    """Evaluate only this workflow's literal Actions AND gates, failing on new syntax."""
    selected = ALL if selected is None else selected
    for clause in expression.split(" && "):
        if clause == "success()":
            value = not failed and not cancelled
        elif clause == "!cancelled()":
            value = not cancelled
        elif match := re.fullmatch(r"steps\.plan\.outputs\.(slash|local_search|code_execution|any_selected) == 'true'", clause):
            name = match[1]
            value = any(selected.values()) if name == "any_selected" else selected[name]
        elif match := re.fullmatch(r"steps\.([a-z_0-9]+)\.outcome == 'success'", clause):
            value = outcomes.get(match[1]) == "success"
        elif match := re.fullmatch(r"runner\.os (==|!=) '(Linux|Windows)'", clause):
            value = (os_name == match[2]) == (match[1] == "==")
        else:
            raise AssertionError("unmodeled condition: " + clause)
        if not value:
            return False
    return True


class LanePartitionTests(unittest.TestCase):
    def test_fixed_lanes_preserve_each_selected_suite_once_per_os(self):
        rows = lane_rows(WORKFLOW_PATH.read_text(encoding="utf-8"))
        self.assertEqual(len(rows), 3)
        allowed = {"all": set(ALL), "desktop": {"slash", "local_search"}, "code_execution": {"code_execution"}}
        for bits in range(8):
            selected = {suite: bool(bits & (1 << index)) for index, suite in enumerate(ALL)}
            counts = {os_name: dict.fromkeys(ALL, 0) for os_name in ("ubuntu-24.04", "windows-2022")}
            for row in rows:
                output = io.StringIO()
                with patch.object(planner, "plan_suites", return_value=selected), patch.dict(os.environ, {"GITHUB_OUTPUT": ""}), contextlib.redirect_stdout(output):
                    self.assertEqual(planner.main(["--lane", row["lane"]]), 0)
                actual = json.loads(output.getvalue())
                expected = {suite: chosen and suite in allowed[row["lane"]] for suite, chosen in selected.items()}
                self.assertEqual(actual, expected)
                for suite, chosen in actual.items():
                    counts[row["os"]][suite] += chosen
            for count in counts.values():
                self.assertEqual(count, {suite: int(chosen) for suite, chosen in selected.items()})

    def test_local_search_only_code_lane_emits_no_setup_or_cargo_admission(self):
        with tempfile.TemporaryDirectory() as root:
            output = Path(root) / "outputs.txt"
            stdout = io.StringIO()
            with patch.object(planner, "plan_suites", return_value=LOCAL), patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}), contextlib.redirect_stdout(stdout):
                self.assertEqual(planner.main(["--lane", "code_execution"]), 0)
            self.assertEqual(json.loads(stdout.getvalue()), dict.fromkeys(ALL, False))
            self.assertEqual(output.read_text(encoding="utf-8"), "slash=false\nlocal_search=false\ncode_execution=false\nany_selected=false\n")


class MigrationParityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = WORKFLOW_PATH.read_text(encoding="utf-8")
        cls.draft_steps = steps(cls.workflow)
        cls.by_id = {step["id"]: step for step in cls.draft_steps if "id" in step}

    def test_matrix_keeps_linux_shared_and_windows_parallel(self):
        rows = lane_rows(self.workflow)
        self.assertEqual([(row["os"], row["lane"]) for row in rows], [
            ("ubuntu-24.04", "all"), ("windows-2022", "code_execution"), ("windows-2022", "desktop"),
        ])
        self.assertEqual(len({row["name"] for row in rows}), 3)
        self.assertIn('python -B scripts/ci_focused.py --lane "${{ matrix.lane }}"', self.workflow)
        self.assertIn("name: Desktop focused regressions (${{ matrix.name }})", self.workflow)
        self.assertIn("fail-fast: false", self.workflow)
        self.assertNotIn("    needs:", self.workflow)

    def test_empty_lane_does_not_install_restore_or_compile(self):
        expensive = {"Update stable Rust", "Keep Windows Cargo checkout paths short", "Install Linux desktop libraries",
                     "Install pinned CPython on Unix", "Install pinned CPython on Windows", "Mark shared setup ready"}
        checked = 0
        for row in self.draft_steps:
            if row.get("name") not in expensive and not row.get("uses", "").startswith("Swatinem/rust-cache@"):
                continue
            checked += 1
            for os_name in ("Linux", "Windows"):
                self.assertFalse(condition_runs(row.get("if", "success()"), {}, os_name=os_name, selected=dict.fromkeys(ALL, False)), row)
        self.assertEqual(checked, 7)

    def test_timing_upload_names_are_unique_for_concurrent_windows_lanes(self):
        upload = next(row for row in self.draft_steps if row.get("name") == "Upload focused phase timings")
        self.assertIn("${{ matrix.lane }}", upload["with"]["name"])
        self.assertIn("steps.plan.outputs.any_selected == 'true'", upload["if"])
        names = [upload["with"]["name"].replace("${{ matrix.os }}", row["os"]).replace("${{ matrix.lane }}", row["lane"]) for row in lane_rows(self.workflow)]
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(len(names), 3)

    def test_frozen_originals_and_path_lists_are_exact(self):
        self.assertEqual(CONTRACT["source_commit"], "fcf4b84d3d03466477b91e34a7c87ed1ab5e25b2")
        for suite, entry in CONTRACT["suites"].items():
            digest = hashlib.sha256(entry["source_yaml"].encode()).hexdigest()
            self.assertEqual(digest, EXPECTED_SOURCE_HASHES[suite])
            self.assertEqual(digest, entry["source_sha256_lf_utf8"])
            for event in ("pull_request", "push"):
                self.assertEqual(event_paths(entry["source_yaml"], event), entry["paths"][event])

    def test_automatic_trigger_union_and_manual_are_preserved(self):
        for event in ("pull_request", "push"):
            original = {path for entry in CONTRACT["suites"].values() for path in entry["paths"][event]}
            self.assertEqual(set(event_paths(self.workflow, event)), original | set(planner.SHARED_PATHS))
        self.assertIn("  workflow_dispatch:", self.workflow)
        self.assertNotIn("run-ci", self.workflow)
        self.assertNotIn("pull_request_target", self.workflow)

    def test_all_original_command_blocks_selectors_and_shells_migrate_exactly(self):
        expected_ids = []
        for suite, entry in CONTRACT["suites"].items():
            original = [row for row in steps(entry["source_yaml"]) if any(line.startswith("cargo ") for line in row.get("run", "").splitlines())]
            self.assertEqual(len(original), len(entry["commands"]))
            for index, command in enumerate(original):
                identity = suite + "_" + str(index).zfill(2)
                expected_ids.append(identity)
                frozen = dict(entry["commands"][index])
                self.assertEqual(frozen.pop("id"), identity)
                self.assertEqual(frozen, command)
                actual = self.by_id[identity]
                self.assertEqual(without_timers(actual["run"]), command["run"], identity)
                self.assertEqual(actual.get("shell"), command.get("shell"), identity)
                expected_gate = "!cancelled() && steps.shared_setup.outcome == 'success' && steps.plan.outputs." + suite + " == 'true'"
                if index:
                    expected_gate += " && steps." + suite + "_" + str(index - 1).zfill(2) + ".outcome == 'success'"
                elif suite == "code_execution":
                    expected_gate += " && steps.code_tools.outcome == 'success'"
                if command.get("if"):
                    expected_gate += " && " + command["if"]
                self.assertEqual(actual["if"], expected_gate)
                environment = {"MERCURY_CODE_PYTHON": "${{ env.PYO3_PYTHON }}"} if suite == "code_execution" else command.get("env", {})
                self.assertEqual(actual.get("env", {}), environment)
        actual_ids = [row["id"] for row in self.draft_steps if "id" in row and re.fullmatch(r"(?:slash|local_search|code_execution)_\d+", row["id"])]
        self.assertEqual(set(actual_ids), set(expected_ids))
        self.assertEqual(len(actual_ids), len(expected_ids))

    def test_each_failed_suite_only_halts_its_own_chain(self):
        commands = [row for row in self.draft_steps if re.fullmatch(r"(?:slash|local_search|code_execution)_\d+", row.get("id", ""))]
        for os_name in ("Linux", "Windows"):
            for failed_step in commands:
                if "runner.os == 'Linux'" in failed_step["if"] and os_name != "Linux":
                    continue
                with self.subTest(os=os_name, failed=failed_step["id"]):
                    outcomes = {"shared_setup": "success", "code_tools": "success"}
                    failed = False
                    for row in commands:
                        runs = condition_runs(row["if"], outcomes, failed=failed, os_name=os_name)
                        state = "failure" if runs and row["id"] == failed_step["id"] else "success" if runs else "skipped"
                        outcomes[row["id"]] = state
                        failed |= state == "failure"
                    self.assertTrue(failed, "the failed suite must still make the job red")
                    failed_suite = failed_step["id"].rsplit("_", 1)[0]
                    for row in commands:
                        if row["id"].rsplit("_", 1)[0] == failed_suite:
                            continue
                        expected = "skipped" if "runner.os == 'Linux'" in row["if"] and os_name != "Linux" else "success"
                        self.assertEqual(outcomes[row["id"]], expected, "failure suppressed unrelated " + row["id"])

    def test_failure_independence_in_each_actual_lane(self):
        allowed = {"all": set(ALL), "desktop": {"slash", "local_search"}, "code_execution": {"code_execution"}}
        commands = [row for row in self.draft_steps if re.fullmatch(r"(?:slash|local_search|code_execution)_\d+", row.get("id", ""))]
        for lane in lane_rows(self.workflow):
            os_name = "Linux" if lane["os"] == "ubuntu-24.04" else "Windows"
            selected = {suite: suite in allowed[lane["lane"]] for suite in ALL}
            eligible = [row for row in commands if selected[row["id"].rsplit("_", 1)[0]] and (os_name == "Linux" or "runner.os == 'Linux'" not in row["if"])]
            for failed_step in eligible:
                outcomes = {"shared_setup": "success", "code_tools": "success"}
                failed = False
                for row in commands:
                    runs = condition_runs(row["if"], outcomes, failed=failed, os_name=os_name, selected=selected)
                    state = "failure" if runs and row["id"] == failed_step["id"] else "success" if runs else "skipped"
                    outcomes[row["id"]] = state
                    failed |= state == "failure"
                self.assertTrue(failed)
                failed_suite = failed_step["id"].rsplit("_", 1)[0]
                for row in eligible:
                    if row["id"].rsplit("_", 1)[0] != failed_suite:
                        self.assertEqual(outcomes[row["id"]], "success", (lane, failed_step["id"], row["id"]))

    def test_code_tool_setup_failure_does_not_block_other_suites(self):
        outcomes = {"shared_setup": "success", "code_tools": "failure"}
        for suite in ("code_execution", "slash", "local_search"):
            row = self.by_id[suite + "_00"]
            self.assertEqual(condition_runs(row["if"], outcomes, failed=True), suite != "code_execution")
        self.assertNotIn("continue-on-error", self.workflow)

    def test_setup_failure_and_cancellation_stop_all_suite_commands(self):
        commands = [row for row in self.draft_steps if re.fullmatch(r"(?:slash|local_search|code_execution)_\d+", row.get("id", ""))]
        for row in commands:
            self.assertFalse(condition_runs(row["if"], {"shared_setup": "failure", "code_tools": "success"}, failed=True))
            self.assertFalse(condition_runs(row["if"], {"shared_setup": "success", "code_tools": "success"}, cancelled=True))

    def test_every_cargo_invocation_has_exactly_one_timer(self):
        timed = re.findall(r"^          python -B scripts/ci_timed\.py --name ([a-z0-9-]+) --report .* -- cargo ", self.workflow, re.M)
        expected = sum(sum(line.startswith("cargo ") for line in row["run"].splitlines()) for entry in CONTRACT["suites"].values() for row in entry["commands"])
        self.assertEqual(len(timed), expected)
        self.assertEqual(len(timed), len(set(timed)))
        untimed = re.findall(r"(?m)^          (cargo [^\n]+)$", self.workflow)
        self.assertEqual(untimed, ["cargo -V"], "only the metadata-only version query is untimed")

    def test_normal_engine_check_and_unrestricted_targets_are_not_weakened(self):
        commands = [without_timers(row.get("run", "")) for row in self.draft_steps]
        self.assertIn("cargo check --locked -p mercury-engine", commands)
        self.assertIn("cargo test --locked -p mercury-engine refresh_pinned_code_execution -- --nocapture", commands)
        self.assertIn("cargo test --locked -p mercury-gateway-core methods::tests::profile::tools_show_lists_registered_tools_with_their_settings_state -- --exact", commands)
        self.assertNotIn("--no-default-features", self.workflow)

    def test_pinned_setup_is_shared_and_runtime_overrides_do_not_leak(self):
        self.assertEqual(sum(row.get("name") == "Update stable Rust" for row in self.draft_steps), 1)
        for name in ("Install Linux desktop libraries", "Install pinned CPython on Unix", "Install pinned CPython on Windows"):
            self.assertEqual(sum(row.get("name") == name for row in self.draft_steps), 1)
        self.assertEqual({row["os"] for row in lane_rows(self.workflow)}, {"ubuntu-24.04", "windows-2022"})
        self.assertIn("fail-fast: false", self.workflow)
        self.assertNotIn("continue-on-error", self.workflow)
        for row in self.draft_steps:
            self.assertNotIn("MERCURY_CODE_PYTHON", row.get("run", ""))
            if "MERCURY_PYTHON_HOST" in row.get("env", {}):
                self.assertIn("gateway_inventory::", without_timers(row["run"]))
                self.assertIn('test -f "$MERCURY_PYTHON_HOST"', row["run"])

    def test_checkout_and_every_action_pin_are_preserved_read_only(self):
        original_pins = set()
        for entry in CONTRACT["suites"].values():
            original_pins.update(row["uses"].split()[0] for row in steps(entry["source_yaml"]) if "uses" in row)
        actual_pins = {row["uses"].split()[0] for row in self.draft_steps if "uses" in row}
        self.assertEqual(actual_pins, original_pins)
        self.assertTrue(all(re.fullmatch(r"[^@]+@[a-f0-9]{40}", pin) for pin in actual_pins))
        checkout = [row for row in self.draft_steps if row.get("uses", "").startswith("actions/checkout@")]
        self.assertEqual(len(checkout), 1)
        self.assertEqual(checkout[0]["with"], {"persist-credentials": "false", "fetch-depth": "2"})
        self.assertIn("permissions:\n  contents: read\n", self.workflow)
        self.assertNotIn(": write", self.workflow)
        self.assertNotIn("secrets.", self.workflow)
        all_ids = [row["id"] for row in self.draft_steps if "id" in row]
        self.assertEqual(len(all_ids), len(set(all_ids)))

    def test_ignored_reading_capture_and_artifact_contract_remain(self):
        capture = next(row for row in self.draft_steps if "screens::capture_reading" in row.get("run", ""))
        self.assertIn("-- --ignored --exact", capture["run"])
        self.assertIn("steps.plan.outputs.slash == 'true'", capture["if"])
        self.assertIn("runner.os == 'Linux'", capture["if"])
        self.assertIn('export MERCURY_DATA_DIR="$(mktemp -d)"', capture["run"])
        self.assertIn("for frame in start project chat narrow controls; do test -s", capture["run"])
        source_upload = next(row for row in steps(CONTRACT["suites"]["slash"]["source_yaml"]) if row.get("uses", "").startswith("actions/upload-artifact@"))
        actual = self.by_id["reading_upload"]
        self.assertEqual(actual["with"], source_upload["with"])
        self.assertEqual(actual["uses"], source_upload["uses"])
        self.assertEqual(actual["if"], "!cancelled() && steps.shared_setup.outcome == 'success' && steps.plan.outputs.slash == 'true' && steps.slash_11.outcome == 'success' && runner.os == 'Linux'")

    def test_runtime_cleanup_is_always_after_all_consumers_and_code_scoped(self):
        source_steps = steps(CONTRACT["suites"]["code_execution"]["source_yaml"])
        last_consumer = max(index for index, row in enumerate(self.draft_steps) if row.get("id") in self.by_id and (row.get("id", "").startswith(("slash_", "local_search_", "code_execution_")) or row.get("id") == "reading_upload"))
        for source in [row for row in source_steps if row.get("name", "").startswith("Remove standalone CPython")]:
            index, actual = next((index, row) for index, row in enumerate(self.draft_steps) if row.get("name") == source["name"])
            self.assertGreater(index, last_consumer)
            self.assertEqual(actual["run"], source["run"])
            self.assertTrue(actual["if"].startswith("always() && steps.plan.outputs.code_execution == 'true' && "))


if __name__ == "__main__":
    unittest.main()
