"""Synthetic GET-only authentication fixtures; no network or native commands."""
from __future__ import annotations

import copy
import hashlib
import io
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch
import warnings
import xml.etree.ElementTree as ET
import zipfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import ci_inventory
import workspace_applicability as applicability
import ci_fanout as fanout

ROOT = "/repos/lmaohhh/mercury-souffle"
REPO_ID = 1503297397
BUILD_STEPS = (
    "Check the normal workspace feature configuration",
    "Compile and archive the complete workspace test inventory once",
    "Verify no compiled binary or ordinary test is filtered out",
    "Run the full workspace doctests separately",
)
SHARD_STEPS = ("Execute one disjoint workspace test shard without retries",)


def encode(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n").encode()


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def zip_bytes(members):
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for name, raw in members.items():
            archive.writestr(name, raw)
    return output.getvalue()


def compiler(host):
    return {"channel": "stable", "rustc_vv": (
        "rustc 1.92.0 (1111111 2026-12-01)\n"
        "binary: rustc\ncommit-hash: " + "1" * 40 + "\ncommit-date: 2026-12-01\nhost: " + host +
        "\nrelease: 1.92.0\nLLVM version: 21.1.0\n"), "cargo_v": "cargo 1.92.0 (2222222 2026-12-01)\n"}


def single_junit(index):
    return (f'<testsuites tests="1" failures="0" errors="0"><testsuite name="pkg::unit" tests="1" failures="0" '
            f'errors="0"><testcase name="test{index}" time="0.1"/></testsuite></testsuites>').encode()


class SyntheticApi:
    def __init__(self, os_label="windows-2022"):
        self.os = os_label
        self.reads = []
        self.identity = dict(commit="a" * 40, tree="b" * 40, parents=["c" * 40, "d" * 40],
            event_head="d" * 40, base="c" * 40, repository_id=REPO_ID, run_id=42, run_attempt=2,
            workflow_ref="lmaohhh/mercury-souffle/.github/workflows/pr-check-tests.yml@refs/pull/7/merge",
            job="workspace" if os_label == "windows-2022" else "workspace_ubuntu")
        self.values, self.downloads, self.jobs, self.artifacts, self.files = {}, {}, [], [], {}
        self.run = dict(id=42, run_attempt=2, path=".github/workflows/pr-check-tests.yml", event="pull_request",
            head_sha="d" * 40, repository={"id": REPO_ID}, head_repository={"id": REPO_ID}, check_suite_id=77,
            status="in_progress", conclusion=None, pull_requests=[{"number": 7,
                "base": {"sha": "c" * 40, "repo": {"id": REPO_ID}},
                "head": {"sha": "d" * 40, "repo": {"id": REPO_ID}}}])
        self.values[f"{ROOT}/git/commits/" + "a" * 40] = dict(sha="a" * 40, tree={"sha": "b" * 40},
            parents=[{"sha": "c" * 40}, {"sha": "d" * 40}])
        suffix = "windows" if self.os == "windows-2022" else "ubuntu"
        self.toolchain = compiler("x86_64-pc-windows-msvc" if suffix == "windows" else "x86_64-unknown-linux-gnu")
        self.add_job(100, f"Workspace checks and tests ({self.os})", (), active=True)
        self.add_job(101, f"Workspace build ({self.os})", BUILD_STEPS)
        self.payload_name = f"workspace-payload-{self.os}-42-2"
        self.add_artifact(500, self.payload_name, zip_bytes({"opaque-payload": b"synthetic"}), 101)
        workspace = "D:/a/mercury-souffle/mercury-souffle" if suffix == "windows" else "/home/runner/work/mercury-souffle/mercury-souffle"
        binary = workspace + "/target/debug/pkg"
        inventory = {"test-count": 8, "rust-suites": {"pkg::unit": {"status": "listed", "binary-id": "pkg::unit",
            "binary-path": binary, "testcases": {f"test{i}": {"ignored": False, "filter-match": {"status": "matches"}} for i in range(1, 9)}}}}
        inventory_raw = encode(inventory)
        artifacts_raw = encode({"reason": "compiler-artifact", "profile": {"test": True}, "executable": binary})
        recipe = copy.deepcopy(applicability.NORMAL_RECIPE)
        recipe["target"] = "x86_64-pc-windows-msvc" if suffix == "windows" else "x86_64-unknown-linux-gnu"
        identity = {**self.identity, "job": "build_" + suffix}
        build = dict(schema_version=1, kind="build", identity=identity, os=self.os, shard_total=8,
            toolchain=self.toolchain, recipe=recipe, workspace=workspace, archive_sha256=sha(b"archive"),
            fixtures_sha256=sha(b"fixtures"), inventory_sha256=sha(inventory_raw), artifacts_sha256=sha(artifacts_raw))
        self.files[501] = {"build.json": encode(build), "workspace-inventory.json": inventory_raw, "workspace-artifacts.jsonl": artifacts_raw}
        self.add_artifact(501, f"workspace-build-evidence-{self.os}-42-2", zip_bytes(self.files[501]), 101)
        for index in range(1, 9):
            job_id = 200 + index
            self.add_job(job_id, f"Workspace shard ({self.os}, {index}/8)", SHARD_STEPS)
            junit = single_junit(index)
            phases = encode(dict(version=1, name="execute-workspace-shard", started_at="2027-01-02T01:02:03+00:00", elapsed_seconds=0.1, exit_code=0))
            receipt = dict(schema_version=1, kind="shard", identity={**self.identity, "job": "shards_" + suffix},
                os=self.os, shard_total=8, shard_index=index, build_manifest_sha256=sha(self.files[501]["build.json"]),
                payload_artifact_id=500, payload_artifact_digest=self.artifacts[0]["digest"], junit_sha256=sha(junit), phases_sha256=sha(phases))
            self.files[600 + index] = {"shard.json": encode(receipt), "junit.xml": junit, "phases.jsonl": phases}
            self.add_artifact(600 + index, f"workspace-shard-evidence-{self.os}-{index}-42-2", zip_bytes(self.files[600 + index]), job_id)

    def add_job(self, job_id, name, steps, active=False):
        status, conclusion = ("in_progress", None) if active else ("completed", "success")
        check_id = job_id + 1000
        job = dict(id=job_id, name=name, status=status, conclusion=conclusion, run_id=42, run_attempt=2,
            head_sha=self.identity["event_head"], check_run_url=f"https://api.github.com{ROOT}/check-runs/{check_id}",
            steps=[dict(name=value, number=i, status="completed", conclusion="success") for i, value in enumerate(steps, 1)])
        self.jobs.append(job)
        self.values[f"{ROOT}/actions/jobs/{job_id}"] = job
        self.values[f"{ROOT}/check-runs/{check_id}"] = dict(id=check_id, name=name, status=status, conclusion=conclusion,
            head_sha=self.identity["event_head"], check_suite={"id": 77}, app={"slug": "github-actions"},
            details_url=f"https://github.com/lmaohhh/mercury-souffle/actions/runs/42/job/{job_id}")
        self.downloads[f"{ROOT}/actions/jobs/{job_id}/logs"] = ("[command]git log -1 --format=%H\n" + self.identity["commit"] + "\n").encode()

    def add_artifact(self, artifact_id, name, raw, producer):
        artifact = dict(id=artifact_id, name=name, digest="sha256:" + sha(raw), expired=False, size_in_bytes=len(raw),
            workflow_run=dict(id=42, repository_id=REPO_ID, head_repository_id=REPO_ID, head_sha=self.identity["event_head"]))
        self.artifacts.append(artifact)
        self.values[f"{ROOT}/actions/artifacts/{artifact_id}"] = artifact
        self.downloads[f"{ROOT}/actions/artifacts/{artifact_id}/zip"] = raw
        self.downloads[f"{ROOT}/actions/jobs/{producer}/logs"] += self.marker(artifact)

    @staticmethod
    def marker(artifact):
        return b"MERCURY_CI_UPLOAD " + encode(dict(artifact_id=artifact["id"], artifact_digest=artifact["digest"], artifact_name=artifact["name"]))

    def repack(self, artifact_id, raw=None):
        artifact = self.values[f"{ROOT}/actions/artifacts/{artifact_id}"]
        previous = self.marker(artifact)
        raw = zip_bytes(self.files[artifact_id]) if raw is None else raw
        artifact.update(digest="sha256:" + sha(raw), size_in_bytes=len(raw))
        self.downloads[f"{ROOT}/actions/artifacts/{artifact_id}/zip"] = raw
        producer = 101 if artifact_id == 501 else artifact_id - 400
        path = f"{ROOT}/actions/jobs/{producer}/logs"
        self.downloads[path] = self.downloads[path].replace(previous, self.marker(artifact))

    def get(self, path, **kwargs):
        self.reads.append(("GET", path))
        if path in {f"{ROOT}/actions/runs/42", f"{ROOT}/actions/runs/42/attempts/2"}:
            return copy.deepcopy(self.run)
        return copy.deepcopy(self.values[path])

    def pages(self, path, key=None):
        self.reads.append(("GET", path))
        if path == f"{ROOT}/actions/runs/42/attempts/2/jobs" and key == "jobs":
            return copy.deepcopy(self.jobs)
        if path == f"{ROOT}/actions/runs/42/artifacts" and key == "artifacts":
            return copy.deepcopy(self.artifacts)
        raise AssertionError("wrong pagination endpoint: " + path)

    def download(self, path, *, maximum, expected=None):
        self.reads.append(("GET", path))
        # Deliberately ignore expected/maximum: verifier must independently defend its boundary.
        return self.downloads[path]


class AuthenticationTests(unittest.TestCase):
    def setUp(self):
        self.probe = patch.object(applicability, "record_toolchain", side_effect=AssertionError("local compiler probe forbidden")).start()
        self.emitter = patch.object(applicability, "emit_contract", side_effect=AssertionError("applicability emission belongs to parent")).start()
        self.addCleanup(patch.stopall)

    def validate(self, api):
        return fanout.validate_aggregate(api, api.identity, api.os)

    def reject(self, api, message=None):
        with self.assertRaises(ValueError) as rejected:
            self.validate(api)
        if message:
            self.assertRegex(str(rejected.exception), message)

    def test_positive_eight_shards_and_no_aggregate_compiler_probe(self):
        for os_label in ("windows-2022", "ubuntu-24.04"):
            with self.subTest(os=os_label):
                api = SyntheticApi(os_label)
                result = self.validate(api)
                self.assertIn("producer_toolchain", result)
                self.assertEqual(result["producer_toolchain"], api.toolchain)
                self.assertEqual(result["coverage"]["executed"], 8)
                self.assertEqual(len(result["inputs"]["shards"]), 8)
                self.assertTrue(all(method == "GET" for method, _ in api.reads))
                self.assertIn(("GET", f"{ROOT}/actions/runs/42/attempts/2/jobs"), api.reads)
        self.probe.assert_not_called()

    def test_aggregate_job_key_is_strictly_os_specific(self):
        for os_label, wrong_jobs in (
                ("windows-2022", ("workspace_ubuntu", "build_windows", "shards_windows", "other")),
                ("ubuntu-24.04", ("workspace", "build_ubuntu", "shards_ubuntu", "other"))):
            for wrong_job in wrong_jobs:
                with self.subTest(os=os_label, job=wrong_job):
                    api = SyntheticApi(os_label)
                    api.identity["job"] = wrong_job
                    self.reject(api, "identity job key")
                    self.assertEqual(api.reads, [], "Wrong local role must fail before API reads")

    def test_own_os_complete_aggregate_ignores_other_os_job_state(self):
        for os_label, other in (("ubuntu-24.04", "windows-2022"),
                                ("windows-2022", "ubuntu-24.04")):
            for status, conclusion in (("queued", None), ("in_progress", None),
                                       ("completed", "failure"), ("completed", "skipped")):
                with self.subTest(os=os_label, other_status=status, other_conclusion=conclusion):
                    api = SyntheticApi(os_label)
                    names = [f"Workspace checks and tests ({other})", f"Workspace build ({other})"]
                    names += [f"Workspace shard ({other}, {index}/8)" for index in range(1, 9)]
                    forbidden = set()
                    for job_id, name in enumerate(names, 900):
                        api.add_job(job_id, name, ())
                        api.jobs[-1].update(status=status, conclusion=conclusion)
                        api.values[f"{ROOT}/check-runs/{job_id + 1000}"].update(status=status, conclusion=conclusion)
                        forbidden.update({f"{ROOT}/actions/jobs/{job_id}",
                                          f"{ROOT}/actions/jobs/{job_id}/logs",
                                          f"{ROOT}/check-runs/{job_id + 1000}"})
                    self.assertEqual(len(api.jobs), 20)
                    try:
                        result = self.validate(api)
                    except ValueError as error:
                        self.fail(f"Complete own-OS evidence must aggregate independently: {error}")
                    self.assertEqual(result["coverage"]["executed"], 8)
                    self.assertEqual(result["inputs"]["identity"], api.identity)
                    self.assertFalse(forbidden.intersection(path for _, path in api.reads))

    def test_failed_own_producer_is_not_certified_by_os_independence(self):
        for os_label in ("ubuntu-24.04", "windows-2022"):
            with self.subTest(os=os_label):
                api = SyntheticApi(os_label)
                api.jobs[1]["conclusion"] = "failure"
                api.values[f"{ROOT}/check-runs/1101"]["conclusion"] = "failure"
                self.reject(api, "success|complete")

    def mutate_receipt(self, api, artifact_id, callback, *, link_build=False):
        member = "build.json" if artifact_id == 501 else "shard.json"
        value = json.loads(api.files[artifact_id][member])
        callback(value)
        api.files[artifact_id][member] = encode(value)
        api.repack(artifact_id)
        if artifact_id == 501 and link_build:
            for shard in range(601, 609):
                self.mutate_receipt(api, shard, lambda row: row.update(build_manifest_sha256=sha(api.files[501]["build.json"])))

    def rehash_member(self, api, artifact_id, member):
        key = {"junit.xml": "junit_sha256", "phases.jsonl": "phases_sha256",
               "workspace-inventory.json": "inventory_sha256", "workspace-artifacts.jsonl": "artifacts_sha256"}[member]
        self.mutate_receipt(api, artifact_id, lambda row: row.update({key: sha(api.files[artifact_id][member])}), link_build=True)

    def test_public_pure_helpers_match_independent_receipts_and_preserve_inputs(self):
        for os_label in ("windows-2022", "ubuntu-24.04"):
            with self.subTest(os=os_label):
                api = SyntheticApi(os_label)
                expected = json.loads(api.files[501]["build.json"])
                original = copy.deepcopy(expected)
                actual = fanout.create_build_receipt(expected["identity"], os_label, expected["toolchain"], expected["workspace"],
                    api.files[501]["workspace-inventory.json"], api.files[501]["workspace-artifacts.jsonl"], sha(b"archive"), sha(b"fixtures"))
                self.assertEqual(actual, expected)
                self.assertEqual(expected, original)
                shard = json.loads(api.files[601]["shard.json"])
                actual = fanout.create_shard_receipt(shard["identity"], os_label, 1, api.files[501]["build.json"],
                    500, api.artifacts[0]["digest"], api.files[601]["junit.xml"], api.files[601]["phases.jsonl"])
                self.assertEqual(actual, shard)
                line = fanout.upload_marker(500, api.artifacts[0]["digest"], api.payload_name)
                self.assertEqual(json.loads(line.removeprefix("MERCURY_CI_UPLOAD ")), {
                    "artifact_id": 500, "artifact_digest": api.artifacts[0]["digest"], "artifact_name": api.payload_name})
                self.assertNotIn("\n", line)
        self.probe.assert_not_called()

    def test_every_receipt_identity_field_is_bound_after_rehash(self):
        mutations = {"commit": "e" * 40, "tree": "f" * 40, "parents": ["d" * 40, "c" * 40],
            "event_head": "e" * 40, "base": "f" * 40, "repository_id": REPO_ID + 1, "run_id": 43,
            "run_attempt": 1, "workflow_ref": "lmaohhh/mercury-souffle/.github/workflows/pr-check-tests.yml@refs/pull/8/merge", "job": "workspace"}
        for artifact_id in (501, 601):
            for field, value in mutations.items():
                with self.subTest(artifact=artifact_id, field=field):
                    api = SyntheticApi()
                    self.mutate_receipt(api, artifact_id, lambda row: row["identity"].update({field: value}), link_build=True)
                    self.reject(api, "identity|repository|job|workflow")

    def test_every_aggregate_identity_field_is_independently_authenticated(self):
        mutations = {"commit": "e" * 40, "tree": "f" * 40, "parents": ["d" * 40, "c" * 40],
            "event_head": "e" * 40, "base": "f" * 40, "repository_id": REPO_ID + 1, "run_id": 43,
            "run_attempt": 1, "workflow_ref": "lmaohhh/mercury-souffle/.github/workflows/pr-check-tests.yml@refs/pull/8/merge", "job": "build_windows"}
        for field, value in mutations.items():
            with self.subTest(field=field):
                api = SyntheticApi()
                api.identity[field] = value
                self.reject(api)

    def test_reversed_api_parents_and_wrong_tree_base_event_head_are_rejected(self):
        for part in ("parents", "tree", "base", "head", "repository", "workflow", "attempt", "event", "pr"):
            with self.subTest(part=part):
                api = SyntheticApi()
                commit = api.values[f"{ROOT}/git/commits/" + "a" * 40]
                if part == "parents":
                    commit["parents"].reverse()
                elif part == "tree":
                    commit["tree"]["sha"] = "e" * 40
                elif part in {"base", "head"}:
                    api.run["pull_requests"][0][part]["sha"] = "e" * 40
                elif part == "repository":
                    api.run["head_repository"]["id"] += 1
                elif part == "workflow":
                    api.run["path"] = ".github/workflows/build.yml"
                elif part == "attempt":
                    api.run["run_attempt"] = 1
                elif part == "event":
                    api.run["event"] = "workflow_dispatch"
                else:
                    api.run["pull_requests"][0]["number"] = 8
                self.reject(api)

    def test_only_active_or_successful_own_aggregate_run_is_allowed(self):
        api = SyntheticApi()
        api.run.update(status="completed", conclusion="success")
        api.jobs[0].update(status="completed", conclusion="success")
        api.values[f"{ROOT}/check-runs/1100"].update(status="completed", conclusion="success")
        self.assertEqual(self.validate(api)["coverage"]["executed"], 8)
        for status, conclusion in (("completed", "failure"), ("completed", "neutral"), ("queued", None), ("in_progress", "success")):
            with self.subTest(status=status, conclusion=conclusion):
                api = SyntheticApi()
                api.run.update(status=status, conclusion=conclusion)
                self.reject(api, "run failed")

    def test_missing_duplicate_extra_or_foreign_os_shard_jobs_rejected(self):
        for action in ("missing", "duplicate", "extra", "foreign_os", "duplicate_id", "duplicate_check"):
            with self.subTest(action=action):
                api = SyntheticApi()
                if action == "missing":
                    api.jobs.pop()
                elif action == "duplicate":
                    clone = copy.deepcopy(api.jobs[-1])
                    clone.update(id=999, check_run_url=f"https://api.github.com{ROOT}/check-runs/1999")
                    api.jobs.append(clone)
                elif action == "extra":
                    api.add_job(999, f"Workspace shard ({api.os}, 9/8)", SHARD_STEPS)
                elif action == "foreign_os":
                    api.jobs[-1]["name"] = "Workspace shard (ubuntu-24.04, 8/8)"
                elif action == "duplicate_id":
                    api.jobs[-1]["id"] = api.jobs[-2]["id"]
                else:
                    api.jobs[-1]["check_run_url"] = api.jobs[-2]["check_run_url"]
                self.reject(api)

    def test_every_build_and_shard_job_must_be_completed_success(self):
        for job_id in (101, *range(201, 209)):
            for status, conclusion in (("completed", "failure"), ("completed", "skipped"), ("completed", "cancelled"),
                    ("completed", "neutral"), ("completed", "timed_out"), ("completed", None), ("in_progress", None), ("queued", None)):
                with self.subTest(job=job_id, status=status, conclusion=conclusion):
                    api = SyntheticApi()
                    api.values[f"{ROOT}/actions/jobs/{job_id}"].update(status=status, conclusion=conclusion)
                    self.reject(api, "producer job")

    def test_required_build_roles_and_shard_execution_cannot_skip_fail_duplicate_or_disappear(self):
        for job_id, roles in ((101, BUILD_STEPS), (201, SHARD_STEPS)):
            for role in roles:
                for action in ("missing", "duplicate", "failure", "cancelled", "skipped", "neutral", "in_progress"):
                    with self.subTest(job=job_id, role=role, action=action):
                        api = SyntheticApi()
                        steps = api.values[f"{ROOT}/actions/jobs/{job_id}"]["steps"]
                        step = next(s for s in steps if s["name"] == role)
                        if action == "missing":
                            steps.remove(step)
                        elif action == "duplicate":
                            steps.append(copy.deepcopy(step))
                        elif action == "in_progress":
                            step.update(status="in_progress", conclusion=None)
                        else:
                            step["conclusion"] = action
                        self.reject(api, "step")
        api = SyntheticApi()
        api.jobs[1]["steps"].append(dict(name="Optional diagnostic with ignored failure", number=99, status="completed", conclusion="failure"))
        self.reject(api, "step")

    def test_job_check_mapping_not_just_name_or_green_check(self):
        for field in ("id", "name", "head_sha", "check_suite", "app", "status", "conclusion", "details_url"):
            with self.subTest(field=field):
                api = SyntheticApi()
                check = api.values[f"{ROOT}/check-runs/1101"]
                replacement = {"id": 999, "name": "Another job", "head_sha": "f" * 40,
                    "check_suite": {"id": 78}, "app": {"slug": "other-app"}, "status": "in_progress", "conclusion": "neutral",
                    "details_url": "https://github.com/lmaohhh/mercury-souffle/actions/runs/42/job/201"}[field]
                check[field] = replacement
                self.reject(api, "check")
        for field, value in (("run_attempt", 1), ("run_id", 43), ("head_sha", "f" * 40)):
            api = SyntheticApi()
            api.jobs[1][field] = value
            self.reject(api, "Foreign job")

    def test_actual_producer_checkout_log_is_unique_and_exact(self):
        for job_id in (101, 201, 208):
            for action in ("wrong", "missing", "duplicate"):
                with self.subTest(job=job_id, action=action):
                    api = SyntheticApi()
                    path = f"{ROOT}/actions/jobs/{job_id}/logs"
                    checkout = ("[command]git log -1 --format=%H\n" + "a" * 40 + "\n").encode()
                    replacement = checkout.replace(b"a" * 40, b"e" * 40) if action == "wrong" else b"" if action == "missing" else checkout * 2
                    api.downloads[path] = api.downloads[path].replace(checkout, replacement)
                    self.reject(api, "checkout")

    def test_exact_upload_marker_cardinality_names_identity_and_digest(self):
        for job_id in (101, 201):
            for action in ("missing", "duplicate", "wrong_name", "wrong_digest", "wrong_id", "extra_field", "bad_line", "bad_timestamp"):
                with self.subTest(job=job_id, action=action):
                    api = SyntheticApi()
                    path = f"{ROOT}/actions/jobs/{job_id}/logs"
                    marker_line = next(line for line in api.downloads[path].splitlines(keepends=True) if b"MERCURY_CI_UPLOAD " in line)
                    marker = json.loads(marker_line.removeprefix(b"MERCURY_CI_UPLOAD "))
                    if action == "missing":
                        replacement = b""
                    elif action == "duplicate":
                        replacement = marker_line * 2
                    elif action == "bad_line":
                        replacement = b"echo " + marker_line
                    elif action == "bad_timestamp":
                        replacement = b"2027-99-99T00:00:00Z " + marker_line
                    else:
                        if action == "wrong_name":
                            marker["artifact_name"] += "-foreign"
                        elif action == "wrong_digest":
                            marker["artifact_digest"] = "sha256:" + "f" * 64
                        elif action == "wrong_id":
                            marker["artifact_id"] = 601 if job_id == 101 else 500
                        else:
                            marker["unknown"] = True
                        replacement = b"MERCURY_CI_UPLOAD " + encode(marker)
                    api.downloads[path] = api.downloads[path].replace(marker_line, replacement)
                    self.reject(api)

    def test_github_timestamps_and_windows_crlf_preserve_exact_compiler_stdout(self):
        api = SyntheticApi()
        self.mutate_receipt(api, 501, lambda row: row["toolchain"].update({k: v.replace("\n", "\r\n") for k, v in row["toolchain"].items() if k != "channel"}), link_build=True)
        for path, raw in api.downloads.items():
            if path.endswith("/logs"):
                api.downloads[path] = b"\r\n".join(b"2027-01-02T01:02:03.1234567Z " + line for line in raw.splitlines()) + b"\r\n"
        result = self.validate(api)
        self.assertIn("\r\n", result["producer_toolchain"]["rustc_vv"])
        self.probe.assert_not_called()

    def test_artifact_api_metadata_identity_expiry_run_and_repository_checks(self):
        changes = (("id", 999), ("name", "foreign"), ("digest", "sha256:" + "f" * 64), ("expired", True),
            ("size_in_bytes", 0), ("workflow_run", {"id": 41, "repository_id": REPO_ID, "head_repository_id": REPO_ID, "head_sha": "d" * 40}))
        for artifact_id in (500, 501, 601):
            for field, value in changes:
                with self.subTest(artifact=artifact_id, field=field):
                    api = SyntheticApi()
                    api.values[f"{ROOT}/actions/artifacts/{artifact_id}"][field] = value
                    self.reject(api)
        api = SyntheticApi()
        api.values[f"{ROOT}/actions/artifacts/501"] = copy.deepcopy(api.values[f"{ROOT}/actions/artifacts/501"])
        api.values[f"{ROOT}/actions/artifacts/501"]["digest"] = "sha256:" + "e" * 64
        self.reject(api, "API/list")

    def test_missing_duplicate_or_foreign_attempt_artifacts_rejected(self):
        for action in ("missing", "duplicate_name", "duplicate_id", "foreign_attempt"):
            with self.subTest(action=action):
                api = SyntheticApi()
                if action == "missing":
                    api.artifacts.pop()
                elif action == "duplicate_name":
                    clone = copy.deepcopy(api.artifacts[-1])
                    clone["id"] = 999
                    api.artifacts.append(clone)
                elif action == "duplicate_id":
                    api.artifacts.append(copy.deepcopy(api.artifacts[-1]))
                else:
                    api.artifacts[-1]["name"] = f"workspace-shard-evidence-{api.os}-8-42-1"
                self.reject(api)

    def test_download_digest_is_checked_even_when_api_ignores_expected_argument(self):
        for artifact_id in (501, 601, 608):
            with self.subTest(artifact=artifact_id):
                api = SyntheticApi()
                path = f"{ROOT}/actions/artifacts/{artifact_id}/zip"
                api.downloads[path] += b"tamper"
                self.reject(api, "Downloaded ZIP digest")

    def test_tampered_raw_files_rejected_after_outer_zip_marker_digest_is_rehashed(self):
        for artifact_id, member in ((501, "workspace-inventory.json"), (501, "workspace-artifacts.jsonl"),
                (601, "junit.xml"), (601, "phases.jsonl")):
            with self.subTest(artifact=artifact_id, member=member):
                api = SyntheticApi()
                api.files[artifact_id][member] += b" "
                api.repack(artifact_id)
                self.reject(api, "Tampered raw")

    def test_build_manifest_and_payload_links_are_independent_of_shard_rehash(self):
        for field, value in (("build_manifest_sha256", "f" * 64), ("payload_artifact_id", 501),
                ("payload_artifact_digest", "sha256:" + "f" * 64)):
            with self.subTest(field=field):
                api = SyntheticApi()
                self.mutate_receipt(api, 601, lambda row: row.update({field: value}))
                self.reject(api, "manifest mismatch|payload artifact mismatch")

    def test_mismatched_compiler_host_normal_recipe_and_invalid_compiler_rejected_after_rehash(self):
        for os_label in ("windows-2022", "ubuntu-24.04"):
            for action in ("host", "hash", "cargo", "recipe", "flags", "relative_workspace"):
                with self.subTest(os=os_label, action=action):
                    api = SyntheticApi(os_label)
                    def mutate(row):
                        if action == "host":
                            row["toolchain"]["rustc_vv"] = row["toolchain"]["rustc_vv"].replace("host: x86_64-", "host: aarch64-")
                        elif action == "hash":
                            row["toolchain"]["rustc_vv"] = row["toolchain"]["rustc_vv"].replace("1" * 40, "2" * 40)
                        elif action == "cargo":
                            row["toolchain"]["cargo_v"] = "cargo 1.92.0-nightly (2222222 2026-12-01)\n"
                        elif action == "recipe":
                            row["recipe"]["locked"] = 1
                        elif action == "flags":
                            row["recipe"]["flags"]["RUSTFLAGS"] = "-C target-cpu=native"
                        else:
                            row["workspace"] = "relative/root"
                    self.mutate_receipt(api, 501, mutate, link_build=True)
                    self.reject(api, "host|compiler|stable|recipe|workspace")

    def test_exact_union_is_authoritative_not_aggregate_counts(self):
        for change in ("duplicate", "unknown", "failed", "skipped", "retried"):
            with self.subTest(change=change):
                api = SyntheticApi()
                raw = api.files[608]["junit.xml"]
                if change == "duplicate":
                    raw = raw.replace(b'test8', b'test1')
                elif change == "unknown":
                    raw = raw.replace(b'test8', b'foreign')
                else:
                    tag = {"failed": "failure", "skipped": "skipped", "retried": "rerunFailure"}[change]
                    raw = raw.replace(b'/>', f'><{tag}/></testcase>'.encode())
                api.files[608]["junit.xml"] = raw
                self.rehash_member(api, 608, "junit.xml")
                self.reject(api, "duplicate|failed|skipped|retried|unknown")

    def test_execution_phase_exactly_once_exit_zero_and_strict_v1(self):
        for action in ("duplicate", "missing", "failure", "bool_exit", "wrong_name", "version", "unknown", "nonfinite", "negative", "no_timezone"):
            with self.subTest(action=action):
                api = SyntheticApi()
                row = json.loads(api.files[601]["phases.jsonl"])
                if action == "duplicate":
                    raw = encode(row) * 2
                elif action == "missing":
                    raw = b"\n"
                else:
                    if action == "failure": row["exit_code"] = 1
                    elif action == "bool_exit": row["exit_code"] = False
                    elif action == "wrong_name": row["name"] = "execute-workspace-tests"
                    elif action == "version": row["version"] = True
                    elif action == "unknown": row["error"] = "ignored"
                    elif action == "nonfinite": row["elapsed_seconds"] = "NaN"
                    elif action == "negative": row["elapsed_seconds"] = -1
                    else: row["started_at"] = "2027-01-02T01:02:03"
                    raw = encode(row)
                api.files[601]["phases.jsonl"] = raw
                self.rehash_member(api, 601, "phases.jsonl")
                self.reject(api, "phase|execution|JSONL|timezone")

    def test_strict_receipt_schema_types_index_total_duplicate_keys_and_sizes(self):
        changes = (("schema_version", 2), ("schema_version", True), ("shard_total", 7), ("shard_total", 8.0),
            ("shard_index", True), ("shard_index", 0), ("shard_index", 9), ("shard_index", "1"), ("extra", "unknown"))
        for field, value in changes:
            with self.subTest(field=field, value=value):
                api = SyntheticApi()
                self.mutate_receipt(api, 601, lambda row: row.update({field: value}))
                self.reject(api, "receipt|index|total|version")
        for action in ("duplicate_key", "oversized"):
            with self.subTest(action=action):
                api = SyntheticApi()
                if action == "duplicate_key":
                    api.files[601]["shard.json"] = api.files[601]["shard.json"].replace(b'"schema_version":1', b'"schema_version":1,"schema_version":1')
                else:
                    api.files[601]["shard.json"] += b" " * (32 * 1024)
                api.repack(601)
                self.reject(api, "Duplicate JSON|ZIP member")

    def test_exact_safe_zip_layout_and_xml_bounds(self):
        for action in ("extra", "missing", "traversal", "empty", "dtd", "deep_xml"):
            with self.subTest(action=action):
                api = SyntheticApi()
                if action == "extra": api.files[601]["unexpected"] = b"x"
                elif action == "missing": del api.files[601]["junit.xml"]
                elif action == "traversal": api.files[601]["../junit.xml"] = api.files[601].pop("junit.xml")
                elif action == "empty": api.files[601]["junit.xml"] = b""
                elif action == "dtd":
                    api.files[601]["junit.xml"] = b'<!DOCTYPE testsuites [<!ENTITY x "evil">]>' + api.files[601]["junit.xml"]
                    self.rehash_member(api, 601, "junit.xml")
                else:
                    api.files[601]["junit.xml"] = b"<testsuites>" + b"<x>" * 33 + b"</x>" * 33 + b"</testsuites>"
                    self.rehash_member(api, 601, "junit.xml")
                api.repack(601)
                self.reject(api, "ZIP|XML")

    def test_exact_stdout_remains_compatible_with_existing_windows_comparison(self):
        api = SyntheticApi()
        result = self.validate(api)
        contract = dict(schema_version=1, identity=api.identity, toolchain=result["producer_toolchain"], recipe=copy.deepcopy(applicability.NORMAL_RECIPE))
        applicability.compare_toolchain(contract, api.toolchain)
        for field, replacement in (("cargo_v", "3333333"), ("rustc_vv", "22.0.0")):
            with self.subTest(field=field):
                other = copy.deepcopy(api.toolchain)
                other[field] = other[field].replace("2222222", replacement) if field == "cargo_v" else other[field].replace("21.1.0", replacement)
                with self.assertRaises(applicability.ToolchainMismatchError):
                    applicability.compare_toolchain(contract, other)
        self.probe.assert_not_called()

    def test_duplicate_zip_member_symlink_and_decompression_bounds(self):
        for action in ("duplicate", "symlink", "oversized"):
            with self.subTest(action=action):
                api = SyntheticApi()
                output = io.BytesIO()
                with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_DEFLATED) as archive:
                    for name, raw in api.files[601].items():
                        if name == "junit.xml" and action == "symlink":
                            info = zipfile.ZipInfo(name)
                            info.create_system = 3
                            info.external_attr = 0o120777 << 16
                            archive.writestr(info, raw)
                        else:
                            archive.writestr(name, b"x" * (16 * 1024 * 1024 + 1) if name == "junit.xml" and action == "oversized" else raw)
                    if action == "duplicate":
                        with warnings.catch_warnings():
                            warnings.simplefilter("ignore", UserWarning)
                            archive.writestr("junit.xml", api.files[601]["junit.xml"])
                api.repack(601, output.getvalue())
                self.reject(api, "ZIP")

    def test_json_depth_nonfinite_and_invalid_unicode_are_bounded(self):
        for raw in (b'{"x":' * 34 + b'0' + b'}' * 34, b'{"x":NaN}', b'{"x":1e9999}', b'{"x":"\\ud800"}'):
            with self.subTest(raw=raw[:40]):
                api = SyntheticApi()
                api.files[601]["shard.json"] = raw
                api.repack(601)
                self.reject(api, "JSON")

    def test_each_artifact_repository_and_head_field_is_independently_checked(self):
        for key, value in (("id", 43), ("repository_id", REPO_ID + 1), ("head_repository_id", REPO_ID + 1), ("head_sha", "e" * 40)):
            with self.subTest(field=key):
                api = SyntheticApi()
                api.artifacts[0]["workflow_run"][key] = value
                self.reject(api, "Foreign artifact")

    def test_public_helpers_reject_untyped_ids_digests_and_malformed_inputs(self):
        for args in ((True, "sha256:" + "f" * 64, "valid"), (1, "f" * 64, "valid"), (1, "sha256:" + "f" * 64, "../escape")):
            with self.subTest(args=args):
                with self.assertRaises(ValueError):
                    fanout.upload_marker(*args)
        api = SyntheticApi()
        receipt = json.loads(api.files[601]["shard.json"])
        with self.assertRaises(ValueError):
            fanout.create_shard_receipt(receipt["identity"], api.os, True, api.files[501]["build.json"], 500,
                api.artifacts[0]["digest"], api.files[601]["junit.xml"], api.files[601]["phases.jsonl"])
        with self.assertRaises(ValueError):
            fanout.create_build_receipt(api.identity, api.os, api.toolchain, "D:/work", b"{}", b"{}\n", "f" * 64, "e" * 64)

    def test_revalidated_current_attempt_cannot_change_before_acceptance(self):
        api = SyntheticApi()
        original_get = api.get
        calls = 0
        def changing_get(path, **kwargs):
            nonlocal calls
            value = original_get(path, **kwargs)
            if path == f"{ROOT}/actions/runs/42":
                calls += 1
                if calls > 1:
                    value["run_attempt"] = 3
            return value
        api.get = changing_get
        self.reject(api, "current workflow run/attempt")

    def test_boolean_check_suite_id_does_not_alias_integer(self):
        api = SyntheticApi()
        api.run["check_suite_id"] = 1
        for value in api.values.values():
            if type(value) is dict and "check_suite" in value:
                value["check_suite"]["id"] = True
        self.reject(api, "check")

    def test_no_parent_inventory_verifier_means_fail_closed_not_count_fallback(self):
        api = SyntheticApi()
        with patch.object(ci_inventory, "verify_many", None):
            self.reject(api, "verify_many is required")

    def test_unplanned_ninth_shard_artifact_is_rejected(self):
        api = SyntheticApi()
        extra = copy.deepcopy(api.artifacts[-1])
        extra.update(id=999, name=f"workspace-shard-evidence-{api.os}-9-42-2")
        api.artifacts.append(extra)
        self.reject(api, "artifact.*slot|extra.*artifact")

    def test_foreign_receipt_attempt_rejected_after_all_receipt_hashes_updated(self):
        api = SyntheticApi()
        receipt = json.loads(api.files[601]["shard.json"])
        receipt["identity"]["run_attempt"] = 1
        api.files[601]["shard.json"] = encode(receipt)
        api.repack(601)
        self.reject(api, "identity|source|attempt")


if __name__ == "__main__":
    def forbid_external(event, args):
        if event in {"subprocess.Popen", "os.system", "os.posix_spawn", "socket.connect", "socket.getaddrinfo", "urllib.Request"}:
            raise AssertionError("external operation forbidden in synthetic tests: " + event)
    sys.addaudithook(forbid_external)
    unittest.main(verbosity=2)