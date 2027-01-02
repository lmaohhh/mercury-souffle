#!/usr/bin/env python3
"""Stateful offline publication/gate regressions. Synthetic bytes never leave this test."""
from __future__ import annotations

import copy
import hashlib
import io
import json
import os
import sys
from unittest import mock
from pathlib import Path
import runpy
import tempfile
import unittest
import zipfile

import release_gate as gate
import workspace_applicability as applicability

PUBLISH = runpy.run_path(str(Path(__file__).with_name("publish-windows-release.py")))
STAGE = runpy.run_path(str(Path(__file__).with_name("stage-windows-release.py")))
R, T, H54, H55, M54, T54, B54, B55, TEST54, TEST55 = (c * 40 for c in "abcdef0123")
# Entirely synthetic role identities, never claims about actual GitHub PR numbers.
FIRST_MERGE, FIRST_TREE, COMPACT_HEAD, COMPACT_BASE, COMPACT_TEST = (c * 40 for c in "45678")
LAST_ROLE_MERGE, LAST_ROLE_TREE, INTEGRATION_HEAD, INTEGRATION_TEST = (c * 20 for c in ("c1", "d1", "e1", "f1"))


class FakeGithub:
    """State survives failures after accepted writes, like the real external boundary."""
    def __init__(self):
        self.objects = {}
        self.bytes = {}
        self.writes = []
        self.tags = None
        self.release = None
        self.assets = []
        self.next_id = 10
        self.fail_after = None
        self.unexpected_feed = False
        self.records = {}

    def get(self, path, missing=False):
        if path == gate.API_ROOT + "/git/ref/tags/v0.5.6":
            return None if self.tags is None else {"object": {"type": "commit", "sha": self.tags}}
        if path == gate.API_ROOT + "/releases/latest":
            return copy.deepcopy(self.release)
        if path == "/repositories/1503297397/releases?per_page=30":
            row = copy.deepcopy(self.release)
            if row is not None:
                row["assets"] = copy.deepcopy(self.assets)
            rows = [] if row is None else [row]
            if self.unexpected_feed:
                rows.append(dict(id=999, tag_name="v0.5.6-main.99", draft=False,
                    html_url="https://github.com/lmaohhh/mercury-souffle/releases/tag/v0.5.6-main.99"))
            return rows
        if self.release and path == f"{gate.API_ROOT}/releases/{self.release['id']}":
            return copy.deepcopy(self.release)
        if path in self.objects:
            return copy.deepcopy(self.objects[path])
        if missing:
            return None
        raise AssertionError("Unexpected fake GET " + path)

    def pages(self, path, key=None):
        if path == gate.API_ROOT + "/releases":
            return [] if self.release is None else [copy.deepcopy(self.release)]
        if self.release and path == f"{gate.API_ROOT}/releases/{self.release['id']}/assets":
            return copy.deepcopy(self.assets)
        return self.get(path)

    def download(self, path, maximum, expected=None):
        data = self.bytes[path]
        if expected:
            gate.require("sha256:" + hashlib.sha256(data).hexdigest() == expected, "Synthetic download digest mismatch")
        gate.require(0 < len(data) <= maximum, "Synthetic download bound")
        return data

    def request(self, method, path, data):
        self.writes.append((method, path, copy.deepcopy(data)))
        if method == "POST" and path.endswith("/git/refs"):
            self.tags = data["sha"]
            result = {"object": {"sha": self.tags, "type": "commit"}}
        elif method == "POST" and path.endswith("/releases"):
            self.release = dict(data, id=1, published_at=None,
                html_url=f"https://github.com/{gate.REPOSITORY}/releases/tag/v0.5.6")
            result = self.release
        elif method == "PATCH" and self.release and path.endswith(f"/releases/{self.release['id']}"):
            self.release.update(data)
            self.release["published_at"] = "synthetic published timestamp"
            result = self.release
        else:
            raise AssertionError("Unexpected fake mutation")
        if self.fail_after == path:
            raise OSError("Synthetic response lost AFTER durable acceptance")
        return copy.deepcopy(result)

    def upload(self, release_id, name, data):
        self.writes.append(("UPLOAD", name, hashlib.sha256(data).hexdigest()))
        assert not any(a["name"] == name for a in self.assets)
        self.next_id += 1
        asset = dict(id=self.next_id, name=name, state="uploaded", size=len(data), digest="sha256:" + hashlib.sha256(data).hexdigest(),
            browser_download_url=f"https://github.com/{gate.REPOSITORY}/releases/download/v0.5.6/{name}")
        self.assets.append(asset)
        self.bytes[f"{gate.API_ROOT}/releases/assets/{asset['id']}"] = data
        if self.fail_after == name:
            raise OSError("Synthetic upload response lost AFTER durable acceptance")
        return copy.deepcopy(asset)


# Literal owner-required identities, deliberately independent of release_gate constants.
GATE_JOBS = {
    "Workspace checks and tests (ubuntu-24.04)": ".github/workflows/pr-check-tests.yml",
    "Workspace checks and tests (windows-2022)": ".github/workflows/pr-check-tests.yml",
    "Documentation and crate direction": ".github/workflows/standards.yml",
    "Rust source boundaries": ".github/workflows/standards.yml",
    "dependencies": ".github/workflows/security.yml",
    "supply-chain": ".github/workflows/security.yml",
    "secrets": ".github/workflows/security.yml",
    "commit-identity": ".github/workflows/security.yml",
    "workflows": ".github/workflows/security.yml",
    "codeql (actions)": ".github/workflows/security.yml",
    "codeql (javascript-typescript)": ".github/workflows/security.yml",
    "codeql (python)": ".github/workflows/security.yml",
    "codeql (rust)": ".github/workflows/security.yml",
    "Desktop focused regressions (ubuntu-24.04)": ".github/workflows/desktop-regressions.yml",
    "Desktop focused regressions (windows-2022 desktop)": ".github/workflows/desktop-regressions.yml",
    "Desktop focused regressions (windows-2022 code execution)": ".github/workflows/desktop-regressions.yml",
    "Discord delivery regressions (ubuntu-24.04)": ".github/workflows/discord-delivery.yml",
    "Discord delivery regressions (windows-2022)": ".github/workflows/discord-delivery.yml",
    "Native catalog (ubuntu-24.04)": ".github/workflows/native-catalog.yml",
    "Native catalog (windows-2022)": ".github/workflows/native-catalog.yml",
    "Responses deadline (ubuntu-24.04)": ".github/workflows/responses-deadline.yml",
    "Responses deadline (windows-2022)": ".github/workflows/responses-deadline.yml",
    "Terminal resolve regressions (ubuntu-24.04)": ".github/workflows/terminal-resolve.yml",
    "Terminal resolve regressions (windows-2022)": ".github/workflows/terminal-resolve.yml",
    "turn-publication": ".github/workflows/turn-publication.yml",
}
MIGRATION_JOBS = {
    "Windows CUA 0.88.2 metadata only": ".github/workflows/cua-check.yml",
}
OPTIONAL_PERFORMANCE_JOBS = {
    "Matched CUA wrapper performance (windows-2022)": ".github/workflows/cua-wrapper-perf.yml",
}
NATIVE_GATE_JOBS = {name for name, path in (GATE_JOBS | MIGRATION_JOBS | OPTIONAL_PERFORMANCE_JOBS).items()
                    if path not in {".github/workflows/standards.yml", ".github/workflows/security.yml"}}
RECORDED54_HEAD = "d66ac9f66b11067d4431d9acf73a61d99ffe5599"
RECORDED54_BASE = "5ecab718a83f4d8daafe37e7ac93b5d2ed2d19b6"
RECORDED54_MERGE = "aefd73e97b35ac14609ce793649243578d1956ba"
RECORDED54_TEST = "4a1c643b05fbdbfa8a3d50a4b7739393a0935456"
RECORDED54_TREE = "ed8216664a0224ed8920b4cdd9e9e3525b9eaa81"
RECORDED54_REF = "feat/loop-guards-endpoint-protocol"
# Original parent-d66ac9f6-final-ci.json run/job IDs, NOT invented check-run IDs.
RECORDED54_RUNS = {
    ".github/workflows/desktop-regressions.yml": (52733230754, "pull_request"),
    ".github/workflows/discord-delivery.yml": (52733233198, "workflow_dispatch"),
    ".github/workflows/native-catalog.yml": (52733230712, "pull_request"),
    ".github/workflows/pr-check-tests.yml": (52733231813, "pull_request"),
    ".github/workflows/responses-deadline.yml": (52733231072, "pull_request"),
    ".github/workflows/security.yml": (52733231992, "pull_request"),
    ".github/workflows/standards.yml": (52733231822, "pull_request"),
    ".github/workflows/terminal-resolve.yml": (52733230654, "pull_request"),
    ".github/workflows/turn-publication.yml": (52733230727, "pull_request"),
}
RECORDED54_JOBS = {
    "Desktop focused regressions (windows-2022 desktop)": 163207767222,
    "Desktop focused regressions (windows-2022 code execution)": 163207767573,
    "Desktop focused regressions (ubuntu-24.04)": 163207768001,
    "Discord delivery regressions (windows-2022)": 163207785330,
    "Discord delivery regressions (ubuntu-24.04)": 163207785825,
    "Native catalog (ubuntu-24.04)": 163207767416,
    "Native catalog (windows-2022)": 163207767946,
    "Workspace checks and tests (windows-2022)": 163207771201,
    "Workspace checks and tests (ubuntu-24.04)": 163207771887,
    "Responses deadline (ubuntu-24.04)": 163207767637,
    "Responses deadline (windows-2022)": 163207767955,
    "dependencies": 163207772447,
    "workflows": 163207772939,
    "secrets": 163207772984,
    "supply-chain": 163207772988,
    "codeql (python)": 163207773060,
    "codeql (rust)": 163207773079,
    "commit-identity": 163207773113,
    "codeql (actions)": 163207773137,
    "codeql (javascript-typescript)": 163207773390,
    "Documentation and crate direction": 163207771369,
    "Rust source boundaries": 163207771877,
    "Terminal resolve regressions (windows-2022)": 163207767088,
    "Terminal resolve regressions (ubuntu-24.04)": 163207767500,
    "turn-publication": 163207766620,
}


SYNTHETIC_WORKSPACE_TOOLCHAIN = {
    "channel": "stable",
    "rustc_vv": "rustc 1.101.0 (aaaaaaaaa 2026-12-22)\nbinary: rustc\ncommit-hash: " + "a" * 40
                + "\ncommit-date: 2026-12-22\nhost: x86_64-pc-windows-msvc\nrelease: 1.101.0\nLLVM version: 23.1.8\n",
    "cargo_v": "cargo 1.101.0 (bbbbbbbbb 2026-12-16)\n",
}


def workspace_log_record(identity):
    contract = dict(schema_version=1, identity=identity,
                    toolchain=copy.deepcopy(SYNTHETIC_WORKSPACE_TOOLCHAIN),
                    recipe=copy.deepcopy(applicability.NORMAL_RECIPE))
    return (applicability.MARKER + json.dumps(contract, separators=(",", ":")) + "\n").encode()


def update_workspace_log(api, path, **identity_changes):
    prefix, separator, raw = api.bytes[path].partition(applicability.MARKER.encode())
    if separator:
        contract = json.loads(raw)
        contract["identity"].update(identity_changes)
        api.bytes[path] = prefix + separator + json.dumps(contract).encode() + b"\n"


def renumber_workspace_logs(api, old, new):
    for path, raw in list(api.bytes.items()):
        if applicability.MARKER.encode() in raw:
            contract = json.loads(raw.split(applicability.MARKER.encode(), 1)[1])
            ref = contract["identity"]["workflow_ref"]
            if f"/pull/{old}/merge" in ref:
                update_workspace_log(api, path, workflow_ref=ref.replace(f"/pull/{old}/merge", f"/pull/{new}/merge"))


def gate_fixture(*, recorded54=False, exclusions=False, compaction_last=False,
                 selected_performance=False, final_integration=False):
    api = FakeGithub()
    def obj(sha, tree, parents):
        api.objects[f"{gate.API_ROOT}/git/commits/{sha}"] = dict(sha=sha, tree={"sha": tree}, parents=[{"sha": p} for p in parents])
    head54, base54, merge54, test54, tree54 = ((RECORDED54_HEAD, RECORDED54_BASE, RECORDED54_MERGE,
                                             RECORDED54_TEST, RECORDED54_TREE) if recorded54 else
                                            (H54, B54, M54, TEST54, T54))
    last_merge, last_tree = (LAST_ROLE_MERGE, LAST_ROLE_TREE) if final_integration else (R, T)
    migration_merge, migration_tree = (FIRST_MERGE, FIRST_TREE) if compaction_last else (last_merge, last_tree)
    compaction_merge, compaction_tree = (last_merge, last_tree) if compaction_last else (FIRST_MERGE, FIRST_TREE)
    obj(migration_merge, migration_tree, [B55, H55])
    obj(compaction_merge, compaction_tree, [COMPACT_BASE, COMPACT_HEAD])
    obj(merge54, tree54, [base54, head54])
    # Unrelated main commits may lie between integrations; their ancestors still matter.
    obj(B55, "a1"*20, [merge54 if compaction_last else FIRST_MERGE])
    obj(COMPACT_BASE, "b1"*20, [FIRST_MERGE if compaction_last else merge54])
    obj(test54, tree54, [base54, head54]); obj(TEST55, migration_tree, [B55, H55])
    obj(COMPACT_TEST, compaction_tree, [COMPACT_BASE, COMPACT_HEAD])
    obj(head54, tree54, ['a06a43b57559604755c080bfcb29fb57e907f1dd'] if recorded54 else [base54])
    obj(H55, migration_tree, [B55]); obj(COMPACT_HEAD, compaction_tree, [COMPACT_BASE])
    api.objects[gate.API_ROOT] = dict(id=gate.REPOSITORY_ID, full_name=gate.REPOSITORY, default_branch="main")
    api.objects[f"{gate.API_ROOT}/git/ref/heads/main"] = {"object": {"type":"commit", "sha":R, "url":"synthetic"}}
    api.objects[f"{gate.API_ROOT}/rules/branches/main"] = []
    api.objects[f"{gate.API_ROOT}/branches/main"] = {"protected":False,"commit":{"sha":R}}
    api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = None
    api.objects[f"{gate.API_ROOT}/compare/{merge54}...{R}"] = {"status":"ahead", "merge_base_commit":{"sha":merge54}}
    for merged in (migration_merge, compaction_merge):
        api.objects[f"{gate.API_ROOT}/compare/{merged}...{R}"] = {
            "status": "identical" if merged == R else "ahead", "merge_base_commit": {"sha": merged}}
    proof = dict(source=R, tree=T, migration_pr=55, pr54_head=head54, migration_head=H55,
                 compaction_pr=703, compaction_head=COMPACT_HEAD, checks=[])
    role_sources = [(54,head54,merge54,test54,base54),
                    (55,H55,migration_merge,TEST55,B55),
                    (703,COMPACT_HEAD,compaction_merge,COMPACT_TEST,COMPACT_BASE)]
    if final_integration:
        # A distinct later reviewed PR, not a replacement for either original role.
        obj(R, T, [last_merge, INTEGRATION_HEAD])
        obj(INTEGRATION_HEAD, T, [last_merge])
        obj(INTEGRATION_TEST, T, [last_merge, INTEGRATION_HEAD])
        api.objects[f"{gate.API_ROOT}/compare/{R}...{R}"] = {
            "status": "identical", "merge_base_commit": {"sha": R}}
        proof.update(integration_pr=842, integration_head=INTEGRATION_HEAD)
        role_sources.append((842,INTEGRATION_HEAD,R,INTEGRATION_TEST,last_merge))
    for number, head, merge, tested, base in role_sources:
        head_ref = RECORDED54_REF if recorded54 and number == 54 else f"reviewed-{number}"
        api.objects[f"{gate.API_ROOT}/pulls/{number}"] = dict(number=number, state="closed", merged=True, merged_at="synthetic",
            merge_commit_sha=merge, base={"ref":"main","sha":base,"repo":{"id":gate.REPOSITORY_ID}},
            head={"sha":head,"ref":head_ref,"repo":{"id":gate.REPOSITORY_ID}})
        api.objects[f"{gate.API_ROOT}/commits/{head}/check-runs?filter=latest"] = []
        api.objects[f"{gate.API_ROOT}/commits/{head}/statuses"] = []
        jobs = GATE_JOBS | (MIGRATION_JOBS if number == 55 else {})
        if selected_performance and number == 55:
            jobs |= OPTIONAL_PERFORMANCE_JOBS
        for i, (name, workflow) in enumerate(sorted(jobs.items())):
            # Deliberately synthetic check/suite IDs: those fields are absent from old local receipts.
            check_id, run_id, job_id = number * 100 + i, number * 1000 + i, number * 10000 + i
            event = "pull_request"
            if recorded54 and number == 54:
                run_id, event = RECORDED54_RUNS[workflow]
                job_id = RECORDED54_JOBS[name]
            actual_checkout = head if event == "workflow_dispatch" or name == "commit-identity" else tested
            row = add_gate_check(api, number=number, head=head, head_ref=head_ref, name=name,
                workflow=workflow, check_id=check_id, run_id=run_id, job_id=job_id, event=event)
            if number != 54 and name in NATIVE_GATE_JOBS:
                # Model the run response independently of the proof row and mutable PR readback.
                run = api.objects[f"{gate.API_ROOT}/actions/runs/{run_id}"]
                run["pull_requests"] = [dict(number=number,
                    head=dict(sha=head, ref=head_ref, repo={"id": gate.REPOSITORY_ID}),
                    base=dict(sha=base, ref="main", repo={"id": gate.REPOSITORY_ID}))]
            row.update(test_commit=actual_checkout, test_base=base)
            api.bytes[f"{gate.API_ROOT}/actions/jobs/{job_id}/logs"] = (
                f'2026-12-30T01:00:00Z [command]"C:/Program Files/Git/bin/git.exe" log -1 --format=%H\n'
                f'2026-12-30T01:00:00Z {actual_checkout}\n').encode()
            if merge == R and name == applicability.WINDOWS_JOB_NAME:
                identity = dict(commit=actual_checkout, tree=T,
                    parents=[p["sha"] for p in api.objects[f"{gate.API_ROOT}/git/commits/{actual_checkout}"]["parents"]],
                    event_head=head, base=base, repository_id=1503297397, run_id=run_id, run_attempt=1,
                    workflow_ref=f"lmaohhh/mercury-souffle/{workflow}@refs/pull/{number}/merge", job="workspace")
                api.bytes[f"{gate.API_ROOT}/actions/jobs/{job_id}/logs"] += workspace_log_record(identity)
            proof["checks"].append(row)
    if exclusions:
        assert recorded54
        proof["excluded_checks"] = []
        for run_id, workflow, event, names in (
            (52733230782, ".github/workflows/cachyos-v3.yml", "pull_request",
             ("Build and smoke CachyOS x86-64-v3 standalone", "Publish the matched Windows and CachyOS test assets")),
            (52733222704, ".github/workflows/desktop-regressions.yml", "push",
             ("Desktop focused regressions (ubuntu-24.04)", "Desktop focused regressions (windows-2022 desktop)",
              "Desktop focused regressions (windows-2022 code execution)")),
        ):
            for name in names:
                i = len(proof["excluded_checks"])
                # These canceled check/job/suite IDs are synthetic; only exact run identities were retained.
                row = add_gate_check(api, number=54, head=head54, head_ref=RECORDED54_REF, name=name,
                    workflow=workflow, check_id=90000+i, run_id=run_id, job_id=91000+i, event=event, conclusion="cancelled")
                row["head_sha"] = head54
                proof["excluded_checks"].append(row)
    context = dict(repository=gate.REPOSITORY, repository_id=gate.REPOSITORY_ID, event="workflow_dispatch", ref="refs/heads/main", sha=R)
    return api, proof, context


def add_gate_check(api, *, number, head, head_ref, name, workflow, check_id, run_id, job_id,
                   event, conclusion="success"):
    api.objects[f"{gate.API_ROOT}/commits/{head}/check-runs?filter=latest"].append(
        dict(id=check_id, name=name, head_sha=head, status="completed", conclusion=conclusion,
             app={"slug":"github-actions"}, check_suite={"id":run_id+1}))
    api.objects[f"{gate.API_ROOT}/actions/runs/{run_id}"] = dict(id=run_id, run_attempt=1, path=workflow,
        event=event, head_sha=head, head_branch=head_ref, repository={"id":gate.REPOSITORY_ID},
        head_repository={"id":gate.REPOSITORY_ID}, status="completed", conclusion=conclusion, check_suite_id=run_id+1)
    api.objects.setdefault(f"{gate.API_ROOT}/actions/runs/{run_id}/attempts/1/jobs", []).append(
        dict(id=job_id, name=name, status="completed", conclusion=conclusion, run_id=run_id, head_sha=head,
             check_run_url=f"https://api.github.com{gate.API_ROOT}/check-runs/{check_id}"))
    return dict(pr=number, name=name, check_id=check_id, run_id=run_id, attempt=1, workflow=workflow, event=event)


def gate_row(proof, name, number=55):
    return next(r for r in proof["checks"] if r["pr"] == number and r["name"] == name)


def gate_actual(api, row, head):
    return next(c for c in api.objects[f"{gate.API_ROOT}/commits/{head}/check-runs?filter=latest"] if c["id"] == row["check_id"])


def gate_job(api, row):
    return next(j for j in api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}/attempts/1/jobs"]
                if j["check_run_url"].endswith(f"/check-runs/{row['check_id']}"))


class WorkspaceReuseGate(unittest.TestCase):
    def final_workspace(self, api, proof):
        number = proof.get("integration_pr") or next(
            number for number in (proof["migration_pr"], proof["compaction_pr"])
            if api.objects[f"{gate.API_ROOT}/pulls/{number}"]["merge_commit_sha"] == proof["source"])
        row = gate_row(proof, "Workspace checks and tests (windows-2022)", number)
        job = gate_job(api, row)
        return f"{gate.API_ROOT}/actions/jobs/{job['id']}/logs"

    def test_only_final_windows_row_requires_new_evidence_in_both_orders(self):
        for order in (False, True):
            for integrated in (False, True):
                with self.subTest(order=order, integrated=integrated):
                    api, proof, context = gate_fixture(compaction_last=order, final_integration=integrated)
                    self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
                    path = self.final_workspace(api, proof)
                    api.bytes[path] = api.bytes[path].split(applicability.MARKER.encode())[0]
                    with self.assertRaisesRegex(ValueError, "Missing/ambiguous applicability"):
                        gate.validate_gate(api, proof, context)
                    self.assertEqual(api.writes, [])

    def test_release_updated_compiler_must_match_exact_final_windows_evidence(self):
        api, proof, context = gate_fixture(final_integration=True)
        with mock.patch.object(applicability, "record_toolchain", return_value=SYNTHETIC_WORKSPACE_TOOLCHAIN):
            self.assertEqual(gate.validate_gate(api, proof, context, match_workspace_toolchain=True),
                             {"commit": R, "tree": T})
        changed = dict(SYNTHETIC_WORKSPACE_TOOLCHAIN,
                       cargo_v="cargo 1.101.0 (ccccccccc 2026-12-16)\n")
        with mock.patch.object(applicability, "record_toolchain", return_value=changed), \
             self.assertRaisesRegex(ValueError, "differs from updated local stable"):
            gate.validate_gate(api, proof, context, match_workspace_toolchain=True)
        self.assertEqual(api.writes, [])

    def test_final_marker_cannot_change_recipe_run_attempt_or_tree(self):
        for replacement in (lambda c: c["recipe"].update(features=[]),
                            lambda c: c["recipe"].update(target="x86_64-unknown-linux-gnu"),
                            lambda c: c["identity"].update(run_attempt=2),
                            lambda c: c["identity"].update(tree="9" * 40)):
            with self.subTest(mutation=replacement):
                api, proof, context = gate_fixture(final_integration=True)
                path = self.final_workspace(api, proof)
                prefix, raw = api.bytes[path].split(applicability.MARKER.encode())
                contract = json.loads(raw)
                replacement(contract)
                api.bytes[path] = prefix + applicability.MARKER.encode() + json.dumps(contract).encode() + b"\n"
                with self.assertRaises(ValueError):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])


class ExplicitHeadGate(unittest.TestCase):
    PERF = "Matched CUA wrapper performance (windows-2022)"

    def head_log(self, api, row, head):
        row["test_commit"] = head
        job = gate_job(api, row)
        api.bytes[f"{gate.API_ROOT}/actions/jobs/{job['id']}/logs"] = (
            f"[command]git log -1 --format=%H\n{head}\n").encode()
        return api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]

    def perf_fixture(self, compaction_last=False):
        api, proof, context = gate_fixture(recorded54=True, exclusions=True, compaction_last=compaction_last,
                                           selected_performance=True)
        row = gate_row(proof, self.PERF)
        # cua-wrapper-perf.yml checks out the candidate head, not refs/pull/.../merge.
        run = self.head_log(api, row, H55)
        return api, proof, context, row, run

    def test_selected_manual_performance_still_requires_exact_head_base_and_tree(self):
        api, proof, context, row, run = self.perf_fixture()
        row["event"] = run["event"] = "workflow_dispatch"
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
        row["test_base"] = B54
        with self.assertRaisesRegex(ValueError, "Integration changed the tested base"):
            gate.validate_gate(api, proof, context)
        row["test_base"] = B55
        self.head_log(api, row, TEST55)
        with self.assertRaisesRegex(ValueError, "Manual check did not test"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_perf_row_cannot_relabel_an_earlier_run_base_in_either_order(self):
        for compaction_last in (False, True):
            with self.subTest(compaction_last=compaction_last):
                api, proof, context, row, run = self.perf_fixture(compaction_last)
                # B55 advances main without changing its tree. H55 descends from the earlier base.
                commits = f"{gate.API_ROOT}/git/commits/"
                earlier = "9" * 40
                base = api.objects[commits + B55]
                api.objects[commits + earlier] = dict(copy.deepcopy(base), sha=earlier)
                base["parents"] = [{"sha": earlier}]
                api.objects[commits + H55]["parents"] = [{"sha": earlier}]
                # A matching PR run is valid even though the head's parent is not B55.
                self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
                run["pull_requests"][0]["base"]["sha"] = earlier
                row["test_base"] = earlier
                with self.assertRaisesRegex(ValueError, "Integration changed the tested base"):
                    gate.validate_gate(api, proof, context)
                row["test_base"] = B55  # Change ONLY the assertion, not the log, run or tree.
                with self.assertRaisesRegex(ValueError, "PR-head run association"):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_perf_requires_a_unique_complete_trusted_association_on_the_selected_run(self):
        api, proof, context, row, run = self.perf_fixture()
        good = run["pull_requests"][0]
        other = dict(good, number=703)
        # Neither caller input nor a check's association can repair this run's missing evidence.
        row["pull_requests"] = copy.deepcopy(run["pull_requests"])
        gate_actual(api, row, H55)["pull_requests"] = copy.deepcopy(run["pull_requests"])
        cases = {"missing": None, "null": None, "empty": [], "object": good, "malformed": [None],
                 "duplicate": [good, good], "extra": [good, other], "first": [other, good],
                 "other PR": [other], "float PR": [dict(good, number=55.0)],
                 "string PR": [dict(good, number="55")]}
        for side in ("head", "base"):
            for field, value in (("sha", H54), ("ref", "other"), ("repo", None), ("repo", {}),
                                 ("repo", {"id": 1}), ("repo", {"id": float(gate.REPOSITORY_ID)})):
                bad = copy.deepcopy(good)
                bad[side][field] = value
                cases[f"{side}.{field}={value}"] = [bad]
            cases[side] = [dict(good, **{side: None})]
        for case, associations in cases.items():
            if case == "missing":
                del run["pull_requests"]
            else:
                run["pull_requests"] = associations
            with self.subTest(case=case), self.assertRaisesRegex(ValueError, "PR-head run association"):
                gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_head_artifact_cannot_override_the_run_base(self):
        api, proof, context, row, run = self.perf_fixture()
        # Synthetic artifact branch, not a claim that perf emits a source identity.
        identity = dict(repository_id=gate.REPOSITORY_ID, run_id=run["id"], run_attempt=1, event_head=H55,
                        workflow_ref=f"{gate.REPOSITORY}/{row['workflow']}@refs/pull/55/merge", job="matched",
                        commit=H55, tree=T, parents=[B55], base=B55)
        with io.BytesIO() as buffer:
            with zipfile.ZipFile(buffer, "w") as archive:
                archive.writestr("source-identity.json", json.dumps(identity))
            raw = buffer.getvalue()
        digest = "sha256:" + hashlib.sha256(raw).hexdigest()
        del row["test_commit"], row["test_base"]  # Log-only fields do not select this branch.
        row.update(artifact_id=78, artifact_name="synthetic-head", artifact_digest=digest, job="matched")
        api.objects[f"{gate.API_ROOT}/actions/artifacts/78"] = dict(id=78, expired=False,
            workflow_run={"id": run["id"]}, digest=digest, name=row["artifact_name"])
        api.bytes[f"{gate.API_ROOT}/actions/artifacts/78/zip"] = raw
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
        run["pull_requests"][0]["base"]["sha"] = B54
        with self.assertRaisesRegex(ValueError, "PR-head run association"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_discord_head_requires_association_only_for_pr_not_trusted_dispatch(self):
        api, proof, context, _, _ = self.perf_fixture(compaction_last=True)
        row = gate_row(proof, "Discord delivery regressions (windows-2022)", 703)
        run = self.head_log(api, row, COMPACT_HEAD)
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
        run["pull_requests"] = []
        with self.assertRaisesRegex(ValueError, "PR-head run association"):
            gate.validate_gate(api, proof, context)
        row["event"] = run["event"] = "workflow_dispatch"
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
        row["test_base"] = B55
        with self.assertRaisesRegex(ValueError, "Integration changed the tested base"):
            gate.validate_gate(api, proof, context)
        row["test_base"] = COMPACT_BASE
        self.head_log(api, row, COMPACT_TEST)
        with self.assertRaisesRegex(ValueError, "Manual check did not test"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_merge_log_uses_the_exact_parent_pair_even_without_run_associations(self):
        api, proof, context, _, _ = self.perf_fixture()
        row = gate_row(proof, "turn-publication")
        api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]["pull_requests"] = []
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
        tested = api.objects[f"{gate.API_ROOT}/git/commits/{TEST55}"]
        for parents in ([B54, H55], [H55, B55], [B55], [B55, H55, H54]):
            tested["parents"] = [{"sha": p} for p in parents]
            with self.subTest(parents=parents), self.assertRaisesRegex(ValueError, "Wrong tested merge parents"):
                gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])


def deferred_performance_fixture(*, compaction_last=False, final_integration=False,
                                 status="completed", conclusion="failure"):
    api, proof, context = gate_fixture(compaction_last=compaction_last, final_integration=final_integration,
                                       selected_performance=True)
    row = gate_row(proof, "Matched CUA wrapper performance (windows-2022)")
    proof["checks"].remove(row)  # No caller-supplied performance waiver or success proof.
    check = gate_actual(api, row, H55)
    run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
    job = gate_job(api, row)
    check.update(status=status, conclusion=conclusion)
    check["app"]["id"] = 15368
    run.update(status=status, conclusion=conclusion)
    run["repository"]["full_name"] = "lmaohhh/mercury-souffle"
    run["head_repository"]["full_name"] = "lmaohhh/mercury-souffle"
    job.update(status=status, conclusion=conclusion, run_attempt=1,
        html_url=f"https://github.com/lmaohhh/mercury-souffle/actions/runs/{run['id']}/job/{job['id']}")
    check["details_url"] = job["html_url"]
    suite_id = check["check_suite"]["id"]
    api.objects[f"{gate.API_ROOT}/check-runs/{check['id']}"] = copy.deepcopy(check)
    api.objects[f"{gate.API_ROOT}/check-suites/{suite_id}"] = dict(
        id=suite_id, head_sha=H55, app={"slug": "github-actions", "id": 15368})
    api.objects[f"{gate.API_ROOT}/actions/runs?check_suite_id={suite_id}"] = [copy.deepcopy(run)]
    # A failed/pending benchmark need never have checked out or produced an artifact.
    del api.bytes[f"{gate.API_ROOT}/actions/jobs/{job['id']}/logs"]
    return api, proof, context, row, check, run, job


def progressing_performance_fixture(*, conclusion, status="in_progress", compaction_last=False,
                                    final_integration=False, readback_changes=None):
    api, proof, context, row, check, run, job = deferred_performance_fixture(
        status=status, conclusion=None, compaction_last=compaction_last, final_integration=final_integration)
    collection_path = f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"
    check_path = f"{gate.API_ROOT}/check-runs/{row['check_id']}"
    reads = []
    original = api.get
    def get(path, **kwargs):
        if path == collection_path:
            reads.append(("collection", copy.deepcopy(api.objects[path])))
        elif path == check_path:
            # Only the later direct check GET progresses; every other object stays pending.
            api.objects[path].update(status="completed", conclusion=conclusion)
            if readback_changes:
                api.objects[path].update(copy.deepcopy(readback_changes))
            reads.append(("direct", copy.deepcopy(api.objects[path])))
        return original(path, **kwargs)
    api.get = get
    return api, proof, context, row, check, run, job, reads


class OptionalPerformanceDeferral(unittest.TestCase):
    def test_absent_performance_is_not_mandatory_or_successful_evidence(self):
        for compaction_last in (False, True):
            for final_integration in (False, True):
                api, proof, context = gate_fixture(compaction_last=compaction_last, final_integration=final_integration)
                with self.subTest(compaction_last=compaction_last, final_integration=final_integration):
                    self.assertEqual([r["name"] for r in proof["checks"] if r["name"] in OPTIONAL_PERFORMANCE_JOBS], [])
                    self.assertEqual(len([r for r in proof["checks"] if r["pr"] == 55]), 26)
                    self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
                    self.assertNotIn("deferred_performance_checks",
                                     gate.validate_gate(api, proof, context, include_dependencies=True))
                    self.assertEqual(api.writes, [])

    def test_unselected_failed_cancelled_timed_out_and_pending_runs_are_deferred_not_green(self):
        for compaction_last in (False, True):
            for final_integration in (False, True):
                for status, conclusion in (("completed", "failure"), ("completed", "cancelled"),
                        ("completed", "timed_out"), ("completed", "action_required"),
                        ("queued", None), ("in_progress", None)):
                    api, proof, context, row, check, run, job = deferred_performance_fixture(
                        compaction_last=compaction_last, final_integration=final_integration,
                        status=status, conclusion=conclusion)
                    before = copy.deepcopy((api.objects, api.bytes, proof))
                    with self.subTest(compaction_last=compaction_last, final_integration=final_integration,
                                      status=status, conclusion=conclusion):
                        result = gate.validate_gate(api, proof, context, include_dependencies=True)
                        self.assertEqual((result["commit"], result["tree"]), (R, T))
                        report = gate.deferred_performance_checks(api,
                            api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"],
                            api.objects[f"{gate.API_ROOT}/pulls/55"],
                            [r for r in proof["checks"] if r["pr"] == 55], set())
                        self.assertEqual(report, [dict(
                            pr=55, name="Matched CUA wrapper performance (windows-2022)",
                            workflow=".github/workflows/cua-wrapper-perf.yml", check_id=row["check_id"],
                            run_id=row["run_id"], attempt=1, job_id=job["id"], status=status, conclusion=conclusion)])
                        self.assertEqual((api.objects, api.bytes, proof), before, "Deferral must not rewrite failed history")
                        self.assertEqual(api.writes, [])

    def test_unselected_manual_performance_is_still_exact_head_and_branch_bound(self):
        for compaction_last in (False, True):
            api, proof, context, _, check, run, _ = deferred_performance_fixture(compaction_last=compaction_last)
            run["event"] = "workflow_dispatch"
            api.objects[f"{gate.API_ROOT}/actions/runs?check_suite_id={check['check_suite']['id']}"][0]["event"] = "workflow_dispatch"
            self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
            run["head_branch"] = "main"
            with self.assertRaisesRegex(ValueError, "workflow run identity"):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_optional_progress_is_not_part_of_validated_publication_provenance(self):
        api, proof, context, row, check, run, job = deferred_performance_fixture(status="in_progress", conclusion=None)
        validated = gate.validate_gate(api, proof, context, include_dependencies=True)
        for conclusion in ("failure", "cancelled", "success"):
            for obj in (check, run, job, api.objects[f"{gate.API_ROOT}/check-runs/{row['check_id']}"]):
                obj.update(status="completed", conclusion=conclusion)
            self.assertEqual(gate.validate_gate(api, proof, context, include_dependencies=True), validated)
        self.assertEqual(api.writes, [])

    def test_optional_progress_during_direct_get_preserves_validated_provenance(self):
        for compaction_last in (False, True):
            for final_integration in (False, True):
                for status in ("queued", "in_progress"):
                    for conclusion in ("success", "failure", "cancelled"):
                        with self.subTest(compaction_last=compaction_last, final_integration=final_integration,
                                          status=status, conclusion=conclusion):
                            api, proof, context, row, check, run, job, reads = progressing_performance_fixture(
                                conclusion=conclusion, status=status, compaction_last=compaction_last,
                                final_integration=final_integration)
                            collection_path = f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"
                            check_path = f"{gate.API_ROOT}/check-runs/{row['check_id']}"
                            collection = copy.deepcopy(api.objects[collection_path])
                            expected_objects = copy.deepcopy(api.objects)
                            self.assertEqual((api.objects[check_path]["status"], api.objects[check_path]["conclusion"]),
                                             (status, None))
                            self.assertEqual(reads, [])
                            expected_objects[check_path].update(status="completed", conclusion=conclusion)
                            before_bytes, before_proof = copy.deepcopy((api.bytes, proof))
                            last_merge = LAST_ROLE_MERGE if final_integration else R
                            dependencies = {
                                "pr54": dict(pr=54, reviewed_head=H54, merge=M54),
                                "migration": dict(pr=55, reviewed_head=H55,
                                                  merge=FIRST_MERGE if compaction_last else last_merge),
                                "compaction": dict(pr=703, reviewed_head=COMPACT_HEAD,
                                                   merge=last_merge if compaction_last else FIRST_MERGE),
                            }
                            if final_integration:
                                dependencies["integration"] = dict(pr=842, reviewed_head=INTEGRATION_HEAD, merge=R)
                            self.assertEqual(gate.validate_gate(api, proof, context, include_dependencies=True),
                                             dict(commit=R, tree=T, dependencies=dependencies))
                            self.assertEqual(reads, [("collection", collection), ("direct", expected_objects[check_path])])
                            self.assertEqual(api.objects, expected_objects, "Only direct status/conclusion may progress")
                            self.assertEqual((api.bytes, proof), (before_bytes, before_proof))
                            self.assertEqual((check["status"], check["conclusion"]), (status, None))
                            self.assertEqual(api.writes, [])

    def test_optional_progress_during_get_still_rejects_stable_readback_identity_changes(self):
        mutations = (
            ("id", {"id": 999999}, "Untrusted optional performance check readback"),
            ("name", {"name": "unrelated check"}, "Untrusted optional performance check readback"),
            ("head", {"head_sha": H54}, "Untrusted optional performance check readback"),
            ("url", {"details_url": "https://github.com/lmaohhh/mercury-souffle/actions/runs/999999/job/999999"},
             "Untrusted optional performance check readback"),
            ("app", {"app": {"slug": "foreign-app", "id": 15368}}, "Untrusted optional performance check readback"),
            ("app_id", {"app": {"slug": "github-actions", "id": 1}}, "Untrusted optional performance check readback"),
            ("suite", {"check_suite": {"id": 999999}}, "Optional performance suite mismatch"),
        )
        for compaction_last in (False, True):
            for conclusion in ("success", "failure", "cancelled"):
                for mutation, changes, message in mutations:
                    with self.subTest(compaction_last=compaction_last, conclusion=conclusion, mutation=mutation):
                        api, proof, context, row, check, run, job, reads = progressing_performance_fixture(
                            conclusion=conclusion, compaction_last=compaction_last, final_integration=True,
                            readback_changes=changes)
                        collection_path = f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"
                        check_path = f"{gate.API_ROOT}/check-runs/{row['check_id']}"
                        collection = copy.deepcopy(api.objects[collection_path])
                        expected_objects = copy.deepcopy(api.objects)
                        expected_objects[check_path].update(status="completed", conclusion=conclusion, **changes)
                        before_bytes, before_proof = copy.deepcopy((api.bytes, proof))
                        with self.assertRaisesRegex(ValueError, message):
                            gate.validate_gate(api, proof, context)
                        self.assertEqual(reads, [("collection", collection), ("direct", expected_objects[check_path])])
                        self.assertEqual(api.objects, expected_objects)
                        self.assertEqual((api.bytes, proof), (before_bytes, before_proof))
                        self.assertEqual(api.writes, [])

    def test_direct_progress_cannot_satisfy_selected_or_policy_required_pending_performance(self):
        name = "Matched CUA wrapper performance (windows-2022)"
        for mode in ("selected", "contexts", "checks", "rules"):
            for status in ("queued", "in_progress"):
                for conclusion in ("success", "failure", "cancelled"):
                    with self.subTest(mode=mode, status=status, conclusion=conclusion):
                        api, proof, context, row, check, run, job, reads = progressing_performance_fixture(
                            conclusion=conclusion, status=status, final_integration=True)
                        if mode == "selected":
                            proof["checks"].append(row)
                        elif mode == "rules":
                            api.objects[f"{gate.API_ROOT}/rules/branches/main"] = [dict(type="required_status_checks",
                                parameters={"required_status_checks": [{"context": name}]})]
                            api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {"contexts": []}
                        else:
                            api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
                            api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {
                                mode: [name] if mode == "contexts" else [{"context": name}]}
                        before = copy.deepcopy((api.objects, api.bytes, proof))
                        message = "Selected check is not substantive success" if mode == "selected" else "Missing substantive"
                        with self.assertRaisesRegex(ValueError, message):
                            gate.validate_gate(api, proof, context)
                        collection = api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"]
                        self.assertEqual(reads, [("collection", collection)] if mode == "selected" else [])
                        # Even a supplied policy-required row uses the unchanged selected-success fence.
                        pr = api.objects[f"{gate.API_ROOT}/pulls/55"]
                        merge = api.objects[f"{gate.API_ROOT}/git/commits/{pr['merge_commit_sha']}"]
                        with self.assertRaisesRegex(ValueError, "Selected check is not substantive success"):
                            gate.validate_selected_check(api, row, collection, pr, merge)
                        self.assertEqual((api.objects, api.bytes, proof), before)
                        self.assertEqual(api.writes, [])

    def test_deferral_requires_exact_unambiguous_actions_readback_identity(self):
        mutations = ("name", "path", "app", "app_id", "app_id_type", "null_app", "readback_name", "readback_head", "readback_id",
            "repository", "head_repository", "repository_name", "head_repository_name", "head", "branch",
            "suite", "suite_app", "suite_head", "suite_id", "suite_collision", "missing_run", "run_id", "event",
            "attempt", "attempt_type", "stale_attempt", "job_attempt", "job_run", "job_head", "job_name", "job_url", "details_url", "job_id",
            "duplicate_job", "duplicate_check", "name_collision", "unreadable")
        for compaction_last in (False, True):
            for mutation in mutations:
                api, proof, context, row, check, run, job = deferred_performance_fixture(compaction_last=compaction_last)
                readback = api.objects[f"{gate.API_ROOT}/check-runs/{check['id']}"]
                suite = api.objects[f"{gate.API_ROOT}/check-suites/{check['check_suite']['id']}"]
                runs = api.objects[f"{gate.API_ROOT}/actions/runs?check_suite_id={suite['id']}"]
                if mutation == "name": check["name"] = "unrelated red"
                elif mutation == "path": run["path"] = ".github/workflows/other.yml"
                elif mutation == "app": check["app"]["slug"] = readback["app"]["slug"] = "foreign-app"
                elif mutation == "app_id": check["app"]["id"] = readback["app"]["id"] = 1
                elif mutation == "app_id_type": check["app"]["id"] = 15368.0
                elif mutation == "null_app": readback["app"] = None
                elif mutation == "readback_name": readback["name"] = "other"
                elif mutation == "readback_head": readback["head_sha"] = H54
                elif mutation == "readback_id": readback["id"] += 1
                elif mutation in ("repository", "head_repository"): run[mutation]["id"] = 1
                elif mutation == "repository_name": run["repository"]["full_name"] = "foreign/repo"
                elif mutation == "head_repository_name": run["head_repository"]["full_name"] = "foreign/repo"
                elif mutation == "head": run["head_sha"] = H54
                elif mutation == "branch": run["head_branch"] = "other"
                elif mutation == "suite": run["check_suite_id"] += 1
                elif mutation == "suite_app": suite["app"]["id"] = 1
                elif mutation == "suite_head": suite["head_sha"] = H54
                elif mutation == "suite_id": suite["id"] += 1
                elif mutation == "suite_collision": runs.append(copy.deepcopy(runs[0]))
                elif mutation == "missing_run": runs.clear()
                elif mutation == "run_id": run["id"] += 1
                elif mutation == "event": run["event"] = "pull_request_target"
                elif mutation == "attempt": run["run_attempt"] = 0
                elif mutation == "attempt_type": run["run_attempt"] = True
                elif mutation == "stale_attempt":
                    run["run_attempt"] = runs[0]["run_attempt"] = 2
                    api.objects[f"{gate.API_ROOT}/actions/runs/{run['id']}/attempts/2/jobs"] = [copy.deepcopy(job)]
                elif mutation == "job_attempt": job["run_attempt"] = 2
                elif mutation == "job_run": job["run_id"] += 1
                elif mutation == "job_head": job["head_sha"] = H54
                elif mutation == "job_name": job["name"] = "unrelated job"
                elif mutation == "job_url": job["check_run_url"] = "https://untrusted.invalid/check-runs/1"
                elif mutation == "details_url": readback["details_url"] = "https://untrusted.invalid/job/1"
                elif mutation == "job_id": job["id"] = True
                elif mutation == "duplicate_job":
                    api.objects[f"{gate.API_ROOT}/actions/runs/{run['id']}/attempts/1/jobs"].append(copy.deepcopy(job))
                elif mutation == "duplicate_check":
                    api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"].append(copy.deepcopy(check))
                elif mutation == "name_collision":
                    api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"].append(dict(check, id=999999))
                else:
                    original = api.get
                    def unreadable(path, **kwargs):
                        if "/check-runs/" in path: raise OSError("Synthetic unreadable exact check")
                        return original(path, **kwargs)
                    api.get = unreadable
                with self.subTest(compaction_last=compaction_last, mutation=mutation), self.assertRaises((ValueError, OSError)):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_selected_or_policy_required_performance_is_never_deferred(self):
        for status, conclusion in (("completed", "failure"), ("completed", "cancelled"),
                ("completed", "timed_out"), ("completed", "skipped"), ("completed", "neutral"), ("queued", None)):
            api, proof, context = gate_fixture(selected_performance=True)
            row = gate_row(proof, "Matched CUA wrapper performance (windows-2022)")
            gate_actual(api, row, H55).update(status=status, conclusion=conclusion)
            with self.subTest(status=status, conclusion=conclusion), self.assertRaisesRegex(ValueError, "Selected check"):
                gate.validate_gate(api, proof, context)
        for policy in ("contexts", "checks", "rules"):
            api, proof, context, row, _, _, _ = deferred_performance_fixture()
            name = "Matched CUA wrapper performance (windows-2022)"
            if policy == "rules":
                api.objects[f"{gate.API_ROOT}/rules/branches/main"] = [dict(type="required_status_checks",
                    parameters={"required_status_checks": [{"context": name}]})]
                api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {"contexts": []}
            else:
                api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
                api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {
                    policy: [name] if policy == "contexts" else [{"context": name}]}
            with self.subTest(policy=policy), self.assertRaisesRegex(ValueError, "Missing substantive"):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_deferral_does_not_waive_metadata_core_or_any_commit_status(self):
        for mutation in ("metadata", "core", "unknown", "failed_status", "pending_status"):
            api, proof, context, _, _, _, _ = deferred_performance_fixture()
            if mutation in ("metadata", "core"):
                name = "Windows CUA 0.88.2 metadata only" if mutation == "metadata" else "turn-publication"
                gate_actual(api, gate_row(proof, name), H55)["conclusion"] = "failure"
            elif mutation == "unknown":
                api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"].append(
                    dict(id=999999, name="unrelated red", status="completed", conclusion="failure"))
            else:
                api.objects[f"{gate.API_ROOT}/commits/{H55}/statuses"] = [dict(
                    context="Matched CUA wrapper performance (windows-2022)",
                    state="failure" if mutation == "failed_status" else "pending")]
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])


class MandatoryGateInventory(unittest.TestCase):
    def test_literal_25_core_and_one_metadata_are_required_performance_is_optional(self):
        self.assertEqual(len(GATE_JOBS), 25)
        self.assertEqual(len(MIGRATION_JOBS), 1)
        self.assertEqual(len(OPTIONAL_PERFORMANCE_JOBS), 1)
        self.assertEqual(gate.SUBSTANTIVE, set(GATE_JOBS))
        self.assertEqual(gate.MIGRATION_CHECKS, set(MIGRATION_JOBS))
        self.assertEqual(gate.OPTIONAL_PERFORMANCE_CHECKS, set(OPTIONAL_PERFORMANCE_JOBS))
        for name, workflow in (GATE_JOBS | MIGRATION_JOBS | OPTIONAL_PERFORMANCE_JOBS).items():
            with self.subTest(name=name):
                self.assertEqual(gate.expected_workflow(name), workflow)

    def test_each_literal_missing_proof_even_with_successful_current_check_refuses(self):
        for number, names in ((54,GATE_JOBS), (55,GATE_JOBS | MIGRATION_JOBS)):
            for name in names:
                api, proof, context = gate_fixture()
                proof["checks"].remove(gate_row(proof, name, number))
                with self.subTest(pr=number,name=name), self.assertRaisesRegex(ValueError, "Missing substantive"):
                    gate.validate_gate(api, proof, context)

    def test_each_literal_omitted_entirely_from_proof_and_api_refuses(self):
        for name in GATE_JOBS | MIGRATION_JOBS:
            api, proof, context = gate_fixture()
            row = gate_row(proof,name)
            proof["checks"].remove(row)
            api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"].remove(gate_actual(api,row,H55))
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "Missing substantive"):
                gate.validate_gate(api,proof,context)

    def test_each_literal_skipped_and_neutral_refuses(self):
        for name in GATE_JOBS | MIGRATION_JOBS | OPTIONAL_PERFORMANCE_JOBS:
            for conclusion in ("skipped", "neutral"):
                api, proof, context = gate_fixture(selected_performance=True)
                gate_actual(api,gate_row(proof,name),H55)["conclusion"] = conclusion
                with self.subTest(name=name,conclusion=conclusion), self.assertRaisesRegex(ValueError, "Selected check"):
                    gate.validate_gate(api,proof,context)

    def test_each_literal_wrong_workflow_run_attempt_and_head_refuses(self):
        for name in GATE_JOBS | MIGRATION_JOBS | OPTIONAL_PERFORMANCE_JOBS:
            for field in ("workflow", "run", "attempt", "check_head", "run_head", "job_status", "check_url"):
                api, proof, context = gate_fixture(selected_performance=True)
                row = gate_row(proof,name)
                run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
                if field == "workflow":
                    row["workflow"] = run["path"] = ".github/workflows/unrelated.yml"
                elif field == "run": run["id"] += 1
                elif field == "attempt": row["attempt"] = 2
                elif field == "check_head": gate_actual(api,row,H55)["head_sha"] = H54
                elif field == "run_head": run["head_sha"] = H54
                elif field == "job_status": gate_job(api,row)["status"] = "queued"
                else: gate_job(api,row)["check_run_url"] = "https://untrusted.invalid/check-runs/"+str(row["check_id"])
                with self.subTest(name=name,field=field), self.assertRaises(ValueError):
                    gate.validate_gate(api,proof,context)

    def test_each_native_focused_payload_and_perf_job_needs_actual_checkout(self):
        for name in NATIVE_GATE_JOBS:
            api, proof, context = gate_fixture(selected_performance=True)
            row = gate_row(proof,name)
            api.bytes[f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"] = (
                f"[command]git log -1 --format=%H\n{H54}\n").encode()
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "checkout log"):
                gate.validate_gate(api,proof,context)

    def test_non_substantive_idle_skip_remains_allowed_but_unknown_failures_never_are(self):
        for conclusion in ("skipped", "neutral", "failure", "cancelled", "timed_out", "action_required"):
            api, proof, context = gate_fixture()
            api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"].append(
                dict(id=99000,name="Idle - workflows",status="completed",conclusion=conclusion))
            if conclusion in ("skipped", "neutral"):
                self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
            else:
                with self.subTest(conclusion=conclusion), self.assertRaisesRegex(ValueError,"incomplete/failing"):
                    gate.validate_gate(api,proof,context)


class HistoricalGateIdentity(unittest.TestCase):
    def test_recorded_25_run_job_checkout_identities_and_only_five_bounded_cancellations_are_usable(self):
        api, proof, context = gate_fixture(recorded54=True,exclusions=True)
        self.assertEqual(len([r for r in proof["checks"] if r["pr"] == 54]),25)
        self.assertEqual(len(proof["excluded_checks"]),5)
        self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
        self.assertEqual(api.writes,[])

    def test_explicit_trusted_exact_head_discord_dispatch_is_usable(self):
        api, proof, context = gate_fixture(recorded54=True)
        self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
        for field in ("event", "head_branch", "head_sha", "head_repository", "repository", "path"):
            api, proof, context = gate_fixture(recorded54=True)
            run = api.objects[f"{gate.API_ROOT}/actions/runs/52733233198"]
            run[field] = {"id":1} if field in ("repository","head_repository") else "wrong"
            with self.subTest(field=field), self.assertRaises(ValueError): gate.validate_gate(api,proof,context)
        api, proof, context = gate_fixture(recorded54=True)
        for row in proof["checks"]:
            if row["workflow"] == ".github/workflows/discord-delivery.yml" and row["pr"] == 54:
                del row["event"]
        with self.assertRaises(ValueError): gate.validate_gate(api,proof,context)

    def test_dispatch_does_not_generalize_to_other_workflows(self):
        api, proof, context = gate_fixture()
        row = gate_row(proof,"Native catalog (windows-2022)")
        row["event"] = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]["event"] = "workflow_dispatch"
        with self.assertRaises(ValueError): gate.validate_gate(api,proof,context)

    def test_exact_head_native_checkout_requires_same_tree_and_unchanged_base(self):
        for name in NATIVE_GATE_JOBS:
            api, proof, context = gate_fixture(selected_performance=True)
            row = gate_row(proof,name)
            row["test_commit"] = H55
            log_path = f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"
            original = api.bytes[log_path]
            marker = original.partition(applicability.MARKER.encode())[1:]
            api.bytes[log_path] = f"[command]git log -1 --format=%H\n{H55}\n".encode() + b"".join(marker)
            update_workspace_log(api, log_path, commit=H55, parents=[B55])
            self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
            for mutation in ("tree", "base", "pr_base", "unrelated_commit"):
                bad_api, bad_proof = copy.deepcopy(api), copy.deepcopy(proof)
                bad_row = gate_row(bad_proof,name)
                if mutation == "tree": bad_api.objects[f"{gate.API_ROOT}/git/commits/{H55}"]["tree"]["sha"] = "9"*40
                elif mutation == "base": bad_row["test_base"] = "9"*40
                elif mutation == "pr_base": bad_api.objects[f"{gate.API_ROOT}/pulls/55"]["base"]["sha"] = "9"*40
                else:
                    bad_row["test_commit"] = B55
                    bad_api.objects[f"{gate.API_ROOT}/git/commits/{B55}"] = dict(sha=B55,tree={"sha":T},parents=[])
                    bad_api.bytes[f"{gate.API_ROOT}/actions/jobs/{gate_job(bad_api,bad_row)['id']}/logs"] = (
                        f"[command]git log -1 --format=%H\n{B55}\n").encode()
                with self.subTest(name=name,mutation=mutation), self.assertRaises(ValueError):
                    gate.validate_gate(bad_api,bad_proof,context)

    def test_historical_exception_is_exact_head_run_path_event_attempt_job_and_check_bound(self):
        for index in range(5):
            for field in ("head", "run", "path", "event", "attempt", "suite", "check", "name", "job", "app", "conclusion", "required_policy"):
                api, proof, context = gate_fixture(recorded54=True,exclusions=True)
                row = proof["excluded_checks"][index]
                run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
                check = gate_actual(api,row,RECORDED54_HEAD)
                if field == "head": row["head_sha"] = "9"*40
                elif field == "run": row["run_id"] += 1
                elif field == "path": row["workflow"] = run["path"] = ".github/workflows/unrelated.yml"
                elif field == "event": row["event"] = run["event"] = "pull_request_target"
                elif field == "attempt": row["attempt"] = run["run_attempt"] = 2
                elif field == "suite": check["check_suite"]["id"] += 1
                elif field == "check": row["check_id"] += 999
                elif field == "name": row["name"] = check["name"] = "unknown cancelled check"
                elif field == "job": gate_job(api,row)["status"] = "queued"
                elif field == "app": check["app"]["slug"] = "foreign-app"
                elif field == "conclusion": check["conclusion"] = "failure"
                else:
                    # Even the known packager may not bypass newly applicable policy.
                    if index >= 2: continue
                    api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
                    api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {"contexts":[row["name"]]}
                with self.subTest(index=index,field=field), self.assertRaises(ValueError):
                    gate.validate_gate(api,proof,context)

    def test_no_unproved_or_extra_exclusions_and_required_pr_desktop_cannot_be_cancelled(self):
        for mutation in ("no_proof", "missing", "extra", "duplicate", "required_desktop", "unknown_cancelled", "failed_status"):
            api, proof, context = gate_fixture(recorded54=True,exclusions=True)
            if mutation == "no_proof": del proof["excluded_checks"]
            elif mutation == "missing": proof["excluded_checks"].pop()
            elif mutation == "extra": proof["excluded_checks"].append(dict(proof["excluded_checks"][0],check_id=99999))
            elif mutation == "duplicate": proof["excluded_checks"].append(copy.deepcopy(proof["excluded_checks"][0]))
            elif mutation == "required_desktop":
                gate_actual(api,gate_row(proof,"Desktop focused regressions (ubuntu-24.04)",54),RECORDED54_HEAD)["conclusion"] = "cancelled"
            elif mutation == "unknown_cancelled":
                api.objects[f"{gate.API_ROOT}/commits/{RECORDED54_HEAD}/check-runs?filter=latest"].append(
                    dict(id=99999,name="unknown cancelled",status="completed",conclusion="cancelled"))
            else: api.objects[f"{gate.API_ROOT}/commits/{RECORDED54_HEAD}/statuses"] = [dict(context="unrelated status",state="failure")]
            with self.subTest(mutation=mutation), self.assertRaises(ValueError): gate.validate_gate(api,proof,context)

    def test_selected_current_check_cannot_be_missing_even_when_proof_claims_success(self):
        for name in GATE_JOBS | MIGRATION_JOBS | OPTIONAL_PERFORMANCE_JOBS:
            api, proof, context = gate_fixture(selected_performance=True)
            row = gate_row(proof,name)
            api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"].remove(gate_actual(api,row,H55))
            with self.subTest(name=name), self.assertRaisesRegex(ValueError,"current head"):
                gate.validate_gate(api,proof,context)

    def test_exact_head_identity_artifact_preserves_repository_attempt_ref_base_and_tree_fences(self):
        for mutation in (None,"repository_id","run_id","run_attempt","event_head","workflow_ref","job","tree","base","parents"):
            api, proof, context = gate_fixture(selected_performance=True)
            row = gate_row(proof,"Matched CUA wrapper performance (windows-2022)")
            run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
            identity = dict(repository_id=gate.REPOSITORY_ID,run_id=run["id"],run_attempt=1,event_head=H55,
                workflow_ref=f"{gate.REPOSITORY}/{row['workflow']}@refs/pull/55/merge",job="perf",
                commit=H55,tree=T,parents=[B55],base=B55)
            if mutation in ("repository_id","run_id","run_attempt"): identity[mutation] += 1
            elif mutation == "parents": identity[mutation] = ["9"*40]
            elif mutation is not None: identity[mutation] = "9"*40
            with io.BytesIO() as buffer:
                with zipfile.ZipFile(buffer,"w") as archive: archive.writestr("source-identity.json",json.dumps(identity))
                raw = buffer.getvalue()
            digest = "sha256:"+hashlib.sha256(raw).hexdigest()
            row.update(artifact_id=78,artifact_name="synthetic-perf-identity",artifact_digest=digest,job="perf")
            api.objects[f"{gate.API_ROOT}/actions/artifacts/78"] = dict(id=78,expired=False,
                workflow_run={"id":run["id"]},digest=digest,name=row["artifact_name"])
            api.bytes[f"{gate.API_ROOT}/actions/artifacts/78/zip"] = raw
            if mutation is None:
                self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
            else:
                with self.subTest(mutation=mutation), self.assertRaises(ValueError): gate.validate_gate(api,proof,context)

    def test_historical_run_fork_ref_head_and_completion_are_not_inferred(self):
        for field in ("head_sha","head_branch","repository","head_repository","status","conclusion"):
            api, proof, context = gate_fixture(recorded54=True,exclusions=True)
            run = api.objects[f"{gate.API_ROOT}/actions/runs/52733222704"]
            run[field] = {"id":1} if field in ("repository","head_repository") else "wrong"
            with self.subTest(field=field), self.assertRaisesRegex(ValueError,"run identity"):
                gate.validate_gate(api,proof,context)

    def test_main_is_reread_and_unknown_protected_policy_still_blocks(self):
        api, proof, context = gate_fixture()
        original = api.get
        reads = []
        def moving_main(path, **kwargs):
            result = original(path,**kwargs)
            if path == f"{gate.API_ROOT}/git/ref/heads/main":
                reads.append(path)
                if len(reads) > 1: result["object"]["sha"] = "9"*40
            return result
        api.get = moving_main
        with self.assertRaisesRegex(ValueError,"Main changed during gate"): gate.validate_gate(api,proof,context)
        self.assertEqual(len(reads),2)
        for protected, rules in ((True,[]),(True,[{"type":"other"}]),(False,[{"type":"other"}])):
            api, proof, context = gate_fixture()
            api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = protected
            api.objects[f"{gate.API_ROOT}/rules/branches/main"] = rules
            with self.subTest(protected=protected,rules=rules), self.assertRaisesRegex(ValueError,"unreadable/ambiguous"):
                gate.validate_gate(api,proof,context)


class ExactGate(unittest.TestCase):
    def test_exact_current_merged_heads_checks_checkout_trees(self):
        api, proof, context = gate_fixture()
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
        self.assertEqual(api.writes, [])

    def test_wrong_context_missing_check_stale_head_unmerged_wrong_tree_and_skipped_refuse(self):
        cases = []
        def context_wrong(api, proof, context): context["event"] = "pull_request"
        def no_check(api, proof, context): proof["checks"].pop()
        def stale(api, proof, context): api.objects[f"{gate.API_ROOT}/pulls/55"]["head"]["sha"] = "9"*40
        def unmerged(api, proof, context): api.objects[f"{gate.API_ROOT}/pulls/54"]["merged"] = False
        def tree(api, proof, context): api.objects[f"{gate.API_ROOT}/git/commits/{TEST55}"]["tree"]["sha"] = "9"*40
        def skipped(api, proof, context): api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"][0]["conclusion"] = "skipped"
        def pending(api, proof, context): api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"][0]["status"] = "queued"
        def parents(api, proof, context): api.objects[f"{gate.API_ROOT}/git/commits/{TEST55}"]["parents"][0]["sha"] = "9"*40
        def workflow(api, proof, context): proof["checks"][0]["workflow"] = ".github/workflows/unrelated.yml"
        def main_moved(api, proof, context): api.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = "9"*40
        def missing_policy(api, proof, context): api.objects[f"{gate.API_ROOT}/rules/branches/main"] = [
            dict(type="required_status_checks",parameters={"required_status_checks":[{"context":"additional mandatory check"}]})]
        def ancestry(api, proof, context): api.objects[f"{gate.API_ROOT}/compare/{M54}...{R}"]["status"] = "diverged"
        def unreadable_policy(api, proof, context): api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
        for mutate in (context_wrong,no_check,stale,unmerged,tree,skipped,pending,parents,workflow,main_moved,missing_policy,ancestry,unreadable_policy):
            api, proof, context = gate_fixture()
            mutate(api, proof, context)
            with self.subTest(mutation=mutate.__name__), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_unique_checkout_log_not_an_arbitrary_sha(self):
        with self.assertRaisesRegex(ValueError, "checkout"):
            gate.checkout_from_log((TEST55 + "\n").encode())
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            gate.checkout_from_log((f"[command]git log -1 --format=%H\n{TEST55}\n"*2).encode())

    def test_uploaded_identity_artifact_is_bound_to_same_run_attempt_and_tree(self):
        api, proof, context = gate_fixture()
        row = next(r for r in proof["checks"] if r["pr"] == 55 and r["name"] in gate.WORKSPACE)
        run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
        identity = dict(repository_id=gate.REPOSITORY_ID,run_id=run["id"],run_attempt=1,event_head=H55,
            workflow_ref=f"{gate.REPOSITORY}/{row['workflow']}@refs/pull/55/merge",job="workspace",
            commit=TEST55,tree=T,parents=[B55,H55],base=B55)
        def payload():
            with io.BytesIO() as buffer:
                with zipfile.ZipFile(buffer,"w") as archive:
                    archive.writestr("source-identity.json",json.dumps(identity))
                return buffer.getvalue()
        raw = payload()
        digest = "sha256:"+hashlib.sha256(raw).hexdigest()
        row.update(artifact_id=77,artifact_name="synthetic-source-identity",artifact_digest=digest,job="workspace")
        api.objects[f"{gate.API_ROOT}/actions/artifacts/77"] = dict(id=77,expired=False,workflow_run={"id":run["id"]},
            digest=digest,name=row["artifact_name"])
        api.bytes[f"{gate.API_ROOT}/actions/artifacts/77/zip"] = raw
        self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
        identity["run_attempt"] = 2
        raw = payload()
        row["artifact_digest"] = "sha256:"+hashlib.sha256(raw).hexdigest()
        api.objects[f"{gate.API_ROOT}/actions/artifacts/77"]["digest"] = row["artifact_digest"]
        api.bytes[f"{gate.API_ROOT}/actions/artifacts/77/zip"] = raw
        with self.assertRaisesRegex(ValueError,"proof mismatch"):
            gate.validate_gate(api,proof,context)


class DownloadNegotiation(unittest.TestCase):
    def test_actions_redirects_and_release_assets_request_their_own_media_types(self):
        observed = []

        class Receiver:
            def open(self, request, timeout):
                observed.append((request.full_url, request.get_header("Accept")))
                return io.BytesIO(b"payload")

        api = object.__new__(gate.Api)
        api.token = ""
        api.opener = Receiver()
        for route, expected in (
            ("/actions/jobs/13/logs", "application/vnd.github+json"),
            ("/actions/artifacts/17/zip", "application/vnd.github+json"),
            ("/releases/assets/19", "application/octet-stream"),
        ):
            with self.subTest(route=route):
                path = gate.API_ROOT + route
                self.assertEqual(api.download(path, maximum=7), b"payload")
                self.assertEqual(observed.pop(), ("https://api.github.com" + path, expected))
        self.assertFalse(observed)


class TrustedArtifact(unittest.TestCase):
    def fixture(self):
        api = FakeGithub()
        api.objects[f"{gate.API_ROOT}/actions/runs/123"] = dict(id=123,path=PUBLISH["WORKFLOW"],event="workflow_dispatch",
            head_branch="main",head_sha=R,repository={"id":gate.REPOSITORY_ID},status="in_progress",conclusion=None)
        api.objects[f"{gate.API_ROOT}/actions/runs/123/jobs?filter=latest"] = [
            dict(name=name,status="completed",conclusion="success") for name in
            ("Exact merged-source release gate","Windows x64 Zen 4 release")]
        api.objects[f"{gate.API_ROOT}/actions/artifacts/321"] = dict(id=321,name=PUBLISH["PREFIX"],expired=False,
            workflow_run={"id":123,"head_sha":R},digest="sha256:"+"e"*64,size_in_bytes=100)
        return api

    def test_same_run_main_dispatch_successful_build_and_pinned_artifact_only(self):
        arguments = dict(run_id=123,artifact_id=321,artifact_digest="sha256:"+"e"*64,source=R)
        self.assertEqual(PUBLISH["artifact_identity"](self.fixture(),**arguments)["id"],321)
        changes = [("run","event","pull_request"),("run","head_sha",H55),("run","path",".github/workflows/unrelated.yml"),
                   ("asset","expired",True),("asset","name","unexpected"),("asset","digest","sha256:"+"f"*64)]
        for which,key,value in changes:
            api = self.fixture()
            path = f"{gate.API_ROOT}/actions/runs/123" if which == "run" else f"{gate.API_ROOT}/actions/artifacts/321"
            api.objects[path][key] = value
            with self.subTest(key=key,value=value),self.assertRaises(ValueError):
                PUBLISH["artifact_identity"](api,**arguments)
        api = self.fixture()
        api.objects[f"{gate.API_ROOT}/actions/runs/123/jobs?filter=latest"][1]["conclusion"] = "skipped"
        with self.assertRaisesRegex(ValueError,"did not succeed"):
            PUBLISH["artifact_identity"](api,**arguments)


    def test_action_digest_output_has_a_distinct_validated_api_boundary(self):
        # The pinned upload action emits bare hex; the API/download gate stays prefixed.
        boundary = PUBLISH.get("action_artifact_digest")
        self.assertTrue(callable(boundary), "Pinned action output requires an explicit validated API-form boundary")
        raw = "e" * 64
        api_digest = boundary(raw)
        self.assertEqual(api_digest, "sha256:" + raw)
        arguments = dict(run_id=123, artifact_id=321, source=R)
        self.assertEqual(PUBLISH["artifact_identity"](self.fixture(), artifact_digest=api_digest, **arguments)["id"], 321)
        with self.assertRaisesRegex(ValueError, "Artifact source/id/digest"):
            PUBLISH["artifact_identity"](self.fixture(), artifact_digest=raw, **arguments)
        for malformed in ("", raw[:-1], raw+"0", "E"*64, "g"*64, "sha256:"+raw, raw+"\n", None):
            with self.subTest(malformed=malformed), self.assertRaises(ValueError):
                boundary(malformed)


class SixFilePublication(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="mercury-publish-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion="0.5.6"\n', encoding="utf-8")
        (self.root / "Mercury-windows-AMD64-setup.exe").write_bytes(b"SYNTHETIC NOT EXECUTABLE INSTALLER FIXTURE\n")
        (self.root / "Mercury-windows-AMD64.zip").write_bytes(b"SYNTHETIC NOT REAL ZIP, verifier CUA isolated in payload tests\n")
        STAGE["stage_release"](manifest=self.root/"Cargo.toml", dist=self.root,target_cpu="znver4",commit=R,run_id="123")
        self.directory = self.root/"release"
        self.records = STAGE["verify_release"](self.directory, version="0.5.6",commit=R,run_id="123",verify_cua=False)
        self.api = FakeGithub()
        self.api.objects[f"{gate.API_ROOT}/git/commits/{R}"] = dict(sha=R, tree={"sha":T}, parents=[])
        self.body = "Synthetic reviewed Zen 4 only notes and fixed exact provenance"

    def publish(self):
        return PUBLISH["publish"](self.api,self.directory,self.records,source=R,tree=T,body=self.body,release_guard=lambda: None)

    def test_real_stager_six_files_byte_aliases_and_hashes(self):
        self.assertEqual(len(self.records), 6)
        installer = self.records["Mercury-windows-AMD64-setup.exe"]["sha256"]
        self.assertEqual(installer, self.records[STAGE["LEGACY_INSTALLER"]]["sha256"])
        for name in ("Mercury-windows-AMD64-setup.exe", PUBLISH["PREFIX"]+"-BUILD-INFO.txt"):
            path = self.directory/name
            original = path.read_bytes()
            path.write_bytes(original+b"tamper")
            with self.assertRaisesRegex(ValueError,"checksum"):
                STAGE["verify_release"](self.directory,version="0.5.6",commit=R,run_id="123",verify_cua=False)
            path.write_bytes(original)
        with self.assertRaisesRegex(ValueError,"provenance"):
            STAGE["verify_release"](self.directory,version="0.5.6",commit=H55,run_id="123",verify_cua=False)

    def test_duplicate_checksums_and_alias_changes_are_not_hidden_by_rehashing(self):
        sums = self.directory/(PUBLISH["PREFIX"]+"-SHA256SUMS.txt")
        original = sums.read_bytes()
        sums.write_bytes(original+original.splitlines(keepends=True)[0])
        with self.assertRaisesRegex(ValueError,"duplicate"):
            STAGE["verify_release"](self.directory,version="0.5.6",commit=R,run_id="123",verify_cua=False)
        sums.write_bytes(original)
        alias = self.directory/STAGE["LEGACY_INSTALLER"]
        alias.write_bytes(b"synthetic different alias")
        lines = []
        for path in sorted(self.directory.iterdir()):
            if path != sums:
                lines.append(hashlib.sha256(path.read_bytes()).hexdigest()+"  "+path.name+"\n")
        sums.write_text("".join(lines),encoding="utf-8",newline="\n")
        with self.assertRaisesRegex(ValueError,"byte-identical"):
            STAGE["verify_release"](self.directory,version="0.5.6",commit=R,run_id="123",verify_cua=False)

    def test_draft_first_exact_asset_readback_publish_then_idempotent_noop(self):
        result = self.publish()
        self.assertEqual(result["release_id"], 1)
        self.assertFalse(self.api.release["draft"])
        self.assertEqual(len(self.api.assets),6)
        post = next(w for w in self.api.writes if w[0] == "POST" and w[1].endswith("/releases"))
        self.assertTrue(post[2]["draft"])
        self.assertEqual(self.api.writes[-1][2], dict(draft=False,prerelease=False,make_latest="true"))
        writes = copy.deepcopy(self.api.writes)
        self.publish()
        self.assertEqual(self.api.writes,writes)

    def test_lost_upload_response_resumes_without_replacement(self):
        name = sorted(self.records)[1]
        self.api.fail_after = name
        with self.assertRaisesRegex(OSError,"AFTER durable"):
            self.publish()
        self.assertTrue(self.api.release["draft"])
        self.api.fail_after = None
        self.publish()
        self.assertEqual(sum(w[0] == "UPLOAD" and w[1] == name for w in self.api.writes),1)
        self.assertEqual(len(self.api.assets),6)

    def test_lost_tag_and_publication_responses_reconcile_on_new_invocation(self):
        for path in (gate.API_ROOT+"/git/refs", gate.API_ROOT+"/releases/1"):
            self.api = FakeGithub()
            self.api.objects[f"{gate.API_ROOT}/git/commits/{R}"] = dict(sha=R,tree={"sha":T},parents=[])
            self.api.fail_after = path
            with self.subTest(path=path), self.assertRaises(OSError): self.publish()
            self.api.fail_after = None
            self.publish()
            self.assertEqual(sum(w[0] == "POST" and w[1].endswith("/git/refs") for w in self.api.writes),1)

    def test_wrong_tag_unrelated_draft_extra_partial_mismatched_bytes_stop(self):
        self.api.tags = H55
        with self.assertRaisesRegex(ValueError,"different source"):
            self.publish()
        self.assertEqual(self.api.writes,[])
        self.api.tags = None
        self.api.fail_after = sorted(self.records)[0]
        with self.assertRaises(OSError): self.publish()
        self.api.fail_after = None
        original = copy.deepcopy(self.api.assets[0])
        for change in (dict(name="unexpected.exe"),dict(state="starter"),dict(digest="sha256:"+"0"*64)):
            self.api.assets[0] = dict(original,**change)
            before = copy.deepcopy(self.api.writes)
            with self.subTest(change=change), self.assertRaises(ValueError): self.publish()
            self.assertEqual(self.api.writes,before)
        self.api.assets[0] = original
        self.api.release["body"] = "unrelated"
        with self.assertRaisesRegex(ValueError,"release identity"): self.publish()

    def test_published_release_without_tag_is_not_automatically_repaired(self):
        self.publish()
        self.api.tags = None
        before = copy.deepcopy(self.api.writes)
        with self.assertRaisesRegex(ValueError,"without pinned tag"):
            self.publish()
        self.assertEqual(self.api.writes,before)

    def test_actual_updater_numeric_ordering_is_not_latest_flag(self):
        self.api.unexpected_feed = True
        with self.assertRaisesRegex(ValueError,"updater feed"):
            self.publish()
        self.assertIsNone(self.api.release, "Updater ordering conflict is caught BEFORE any publication write")
        self.assertEqual(self.api.writes, [])
        self.assertGreater(PUBLISH["updater_version"]("v0.5.6-main.99"), PUBLISH["updater_version"]("v0.5.6"))

    def test_competing_equal_updater_version_refuses_before_any_write(self):
        # Independent updater examples: same numeric key, different visible tags.
        for tag in ("souffle-test-0.5.6", "v0.5.6+build.7", "0.5.6"):
            with self.subTest(tag=tag):
                self.api = FakeGithub()
                self.api.objects[f"{gate.API_ROOT}/git/commits/{R}"] = dict(sha=R, tree={"sha":T}, parents=[])
                original_get = self.api.get
                def competing_feed(path, *args, **kwargs):
                    rows = original_get(path, *args, **kwargs)
                    if path == "/repositories/1503297397/releases?per_page=30":
                        rows.append(dict(id=999, tag_name=tag, draft=False, assets=[],
                            html_url=f"https://github.com/lmaohhh/mercury-souffle/releases/tag/{tag}"))
                    return rows
                self.api.get = competing_feed
                with self.assertRaisesRegex(ValueError, "competing equal"):
                    self.publish()
                self.assertIsNone(self.api.release)
                self.assertIsNone(self.api.tags)
                self.assertEqual(self.api.writes, [])

    def test_updater_version_matches_native_prefix_ascii_and_u64_rules(self):
        examples = {
            "v0.5.6": (0, 5, 6, 0),
            "souffle-test-0.5.6-main.9+build.7": (0, 5, 6, 9),
            "000.05.006": (0, 5, 6, 0),
            "souffle-test-v0.5.6": None,
            "v0.5.6+private/metadata": None,
            "v0.5.6+日本語": None,
            "v18446744073709551616.5.6": None,
            "v0.5.6-main.18446744073709551616": None,
            "v18446744073709551615.5.6": (18446744073709551615, 5, 6, 0),
        }
        for tag, expected in examples.items():
            with self.subTest(tag=tag):
                self.assertEqual(PUBLISH["updater_version"](tag), expected)

    def test_updater_last_equal_and_exact_trusted_page_match_native_selector(self):
        def release(identity, tag, *, draft=False, page=None):
            return dict(id=identity, tag_name=tag, draft=draft,
                html_url=page or f"https://github.com/lmaohhh/mercury-souffle/releases/tag/{tag}")
        first = release(1, "v0.5.6")
        last = release(2, "souffle-test-0.5.6+build.7")
        ignored = [release(3, "v9.0.0", draft=True),
                   release(4, "v9.0.0", page="https://unrelated.example/releases/tag/v9.0.0"),
                   release(5, "v0.5.6+日本語")]
        self.assertEqual(PUBLISH["updater_newest"]([first, last] + ignored)["id"], 2)
        self.assertEqual(PUBLISH["updater_newest"]([last, first] + ignored)["id"], 1)
        self.assertIsNone(PUBLISH["updater_newest"](ignored))




class BothDependencyGate(unittest.TestCase):
    def test_missing_compaction_proof_is_not_a_migration_substitute(self):
        api, proof, context = gate_fixture()
        proof.pop("compaction_pr", None)
        proof.pop("compaction_head", None)
        proof["checks"] = [r for r in proof["checks"] if r["pr"] in (54, proof["migration_pr"])]
        with self.assertRaisesRegex(ValueError, "compaction"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])


    def test_both_merge_orders_require_all_roles_and_exact_final_source_checks(self):
        for compaction_last in (False, True):
            api, proof, context = gate_fixture(compaction_last=compaction_last)
            reads = []
            original = api.get
            def recording_get(path, **kwargs):
                reads.append(path)
                return original(path, **kwargs)
            original_download = api.download
            def recording_download(path, **kwargs):
                reads.append(path)
                return original_download(path, **kwargs)
            api.get, api.download = recording_get, recording_download
            with self.subTest(compaction_last=compaction_last):
                self.assertEqual(gate.validate_gate(api, proof, context), {"commit": R, "tree": T})
                result = gate.validate_gate(api, proof, context, include_dependencies=True)
                self.assertEqual(result["dependencies"], {
                    "pr54": {"pr": 54, "reviewed_head": H54, "merge": M54},
                    "migration": {"pr": 55, "reviewed_head": H55, "merge": FIRST_MERGE if compaction_last else R},
                    "compaction": {"pr": 703, "reviewed_head": COMPACT_HEAD, "merge": R if compaction_last else FIRST_MERGE}})
                for merged in (M54, FIRST_MERGE, R):
                    self.assertIn(f"{gate.API_ROOT}/compare/{merged}...{R}", reads)
                self.assertEqual(len([r for r in proof["checks"] if r["pr"] == 703]), 25)
                self.assertEqual(len([r for r in proof["checks"] if r["pr"] == 55]), 26)
                final_head = COMPACT_HEAD if compaction_last else H55
                final_native = [r for r in proof["checks"] if r["pr"] == (703 if compaction_last else 55)
                                and r["name"] in NATIVE_GATE_JOBS]
                self.assertGreater(len(final_native), 0)
                for row in final_native:
                    job = gate_job(api, row)
                    self.assertIn(f"{gate.API_ROOT}/actions/jobs/{job['id']}/logs", reads)
                    self.assertEqual(gate_actual(api, row, final_head)["conclusion"], "success")
                self.assertEqual(api.writes, [])

    def test_older_pr_cannot_replace_either_post_pr54_dependency(self):
        for role in ("migration", "compaction"):
            api, proof, context = gate_fixture()
            number = proof[role + "_pr"]
            pr = api.objects.pop(f"{gate.API_ROOT}/pulls/{number}")
            pr["number"] = proof[role + "_pr"] = 53
            api.objects[f"{gate.API_ROOT}/pulls/53"] = pr
            for row in proof["checks"]:
                if row["pr"] == number: row["pr"] = 53
            with self.subTest(role=role), self.assertRaisesRegex(ValueError, role):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_role_check_numbers_are_exact_integers_not_equal_floats(self):
        for number in (54, 55, 703):
            api, proof, context = gate_fixture()
            gate_row(proof, "turn-publication", number)["pr"] = float(number)
            with self.subTest(number=number), self.assertRaisesRegex(ValueError, "check PR"):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_actual_merge_with_contradictory_second_parent_cannot_certify_reviewed_head(self):
        for number in (55, 703):
            api, proof, context = gate_fixture()
            merge = api.objects[f"{gate.API_ROOT}/pulls/{number}"]["merge_commit_sha"]
            api.objects[f"{gate.API_ROOT}/git/commits/{merge}"]["parents"][1]["sha"] = "9"*40
            with self.subTest(number=number), self.assertRaisesRegex(ValueError, "merge parents"):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_swapping_complete_role_pairs_cannot_substitute_for_migration_checks(self):
        api, proof, context = gate_fixture()
        proof.update(migration_pr=703, migration_head=COMPACT_HEAD, compaction_pr=55, compaction_head=H55)
        with self.assertRaisesRegex(ValueError, "Missing substantive"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_missing_or_malformed_role_fields_refuse_at_gate_boundary(self):
        fields = ("migration_pr", "migration_head", "compaction_pr", "compaction_head", "pr54_head")
        for field in fields:
            values = (None, True, 55.0, "55", 0, -1) if field.endswith("_pr") else (None, True, 55, "", "F"*40, "f"*39, "f"*40+"\n")
            for value in ("MISSING",) + values:
                api, proof, context = gate_fixture()
                if value == "MISSING":
                    del proof[field]
                else:
                    proof[field] = value
                with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_distinct_actual_roles_cannot_duplicate_or_masquerade_as_each_other(self):
        for mutation in ("same_pr", "migration_is_54", "compaction_is_54", "same_head", "swapped_prs", "missing_migration_rows"):
            api, proof, context = gate_fixture()
            if mutation == "same_pr": proof["compaction_pr"] = proof["migration_pr"]
            elif mutation == "migration_is_54": proof["migration_pr"] = 54
            elif mutation == "compaction_is_54": proof["compaction_pr"] = 54
            elif mutation == "same_head": proof["compaction_head"] = proof["migration_head"]
            elif mutation == "swapped_prs": proof["migration_pr"], proof["compaction_pr"] = 703, 55
            else: proof["checks"] = [r for r in proof["checks"] if r["pr"] != 55]
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_pr_number_order_is_not_merge_order_or_a_hardcoded_remote_identity(self):
        for migration, compaction in ((801, 77), (77, 801)):
            for compaction_last in (False, True):
                api, proof, context = gate_fixture(compaction_last=compaction_last)
                for old, new in ((55, migration), (703, compaction)):
                    pr = api.objects.pop(f"{gate.API_ROOT}/pulls/{old}")
                    pr["number"] = new
                    api.objects[f"{gate.API_ROOT}/pulls/{new}"] = pr
                    renumber_workspace_logs(api, old, new)
                    for row in proof["checks"]:
                        if row["pr"] == old: row["pr"] = new
                proof.update(migration_pr=migration, compaction_pr=compaction)
                with self.subTest(migration=migration, compaction=compaction, compaction_last=compaction_last):
                    result = gate.validate_gate(api, proof, context, include_dependencies=True)
                    self.assertEqual(result["dependencies"]["migration"]["pr"], migration)
                    self.assertEqual(result["dependencies"]["compaction"]["pr"], compaction)
                    self.assertEqual(api.writes, [])

    def test_each_role_requires_reviewed_merged_trusted_actual_pr(self):
        for number in (55, 703):
            for field in ("number", "state", "merged", "merged_at", "head", "base_ref", "head_repo", "base_repo"):
                api, proof, context = gate_fixture()
                pr = api.objects[f"{gate.API_ROOT}/pulls/{number}"]
                if field == "number": pr["number"] += 1
                elif field == "state": pr["state"] = "open"
                elif field == "merged": pr["merged"] = False
                elif field == "merged_at": pr["merged_at"] = None
                elif field == "head": pr["head"]["sha"] = "9"*40
                elif field == "base_ref": pr["base"]["ref"] = "other"
                elif field == "head_repo": pr["head"]["repo"]["id"] = 1
                else: pr["base"]["repo"]["id"] = 1
                with self.subTest(number=number, field=field), self.assertRaisesRegex(ValueError, "reviewed trusted merged"):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_both_role_merges_must_be_ancestors_of_the_final_source(self):
        for compaction_last in (False, True):
            for number in (54, 55, 703):
                for mutation in ("status", "merge_base"):
                    api, proof, context = gate_fixture(compaction_last=compaction_last)
                    merged = api.objects[f"{gate.API_ROOT}/pulls/{number}"]["merge_commit_sha"]
                    compare = api.objects[f"{gate.API_ROOT}/compare/{merged}...{R}"]
                    if mutation == "status": compare["status"] = "diverged"
                    else: compare["merge_base_commit"]["sha"] = "9"*40
                    with self.subTest(compaction_last=compaction_last, number=number, mutation=mutation), self.assertRaisesRegex(ValueError, "not integrated"):
                        gate.validate_gate(api, proof, context)
                    self.assertEqual(api.writes, [])

    def test_same_merge_identity_cannot_cover_two_required_roles(self):
        api, proof, context = gate_fixture()
        api.objects[f"{gate.API_ROOT}/pulls/703"]["merge_commit_sha"] = R
        with self.assertRaisesRegex(ValueError, "Distinct merged PR identities"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_unchecked_descendant_cannot_replace_the_checked_final_integration(self):
        for compaction_last in (False, True):
            api, proof, context = gate_fixture(compaction_last=compaction_last)
            descendant = "9"*40
            proof["source"] = context["sha"] = descendant
            api.objects[f"{gate.API_ROOT}/git/commits/{descendant}"] = dict(sha=descendant, tree={"sha": T}, parents=[{"sha": R}])
            api.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = descendant
            api.objects[f"{gate.API_ROOT}/branches/main"]["commit"]["sha"] = descendant
            for merged in (M54, FIRST_MERGE, R):
                api.objects[f"{gate.API_ROOT}/compare/{merged}...{descendant}"] = {"status": "ahead", "merge_base_commit": {"sha": merged}}
            with self.subTest(compaction_last=compaction_last), self.assertRaisesRegex(ValueError, "exact checked final integration"):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_final_combined_tree_is_not_certified_by_the_earlier_role_tree(self):
        for compaction_last in (False, True):
            api, proof, context = gate_fixture(compaction_last=compaction_last)
            proof["tree"] = "9"*40
            api.objects[f"{gate.API_ROOT}/git/commits/{R}"]["tree"]["sha"] = "9"*40
            with self.subTest(compaction_last=compaction_last), self.assertRaisesRegex(ValueError, "exact integrated tree"):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_compaction_final_checkout_tree_base_parents_and_main_remain_exact(self):
        for field in ("checkout", "tree", "base", "pr_base", "parents", "main"):
            api, proof, context = gate_fixture(compaction_last=True)
            row = gate_row(proof, "turn-publication", 703)
            if field == "checkout":
                api.bytes[f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"] = f"[command]git log -1 --format=%H\n{TEST55}\n".encode()
            elif field == "tree": api.objects[f"{gate.API_ROOT}/git/commits/{COMPACT_TEST}"]["tree"]["sha"] = FIRST_TREE
            elif field == "base": row["test_base"] = B55
            elif field == "pr_base": api.objects[f"{gate.API_ROOT}/pulls/703"]["base"]["sha"] = B55
            elif field == "parents": api.objects[f"{gate.API_ROOT}/git/commits/{COMPACT_TEST}"]["parents"][1]["sha"] = H55
            else: api.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = "9"*40
            with self.subTest(field=field), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_each_literal_compaction_check_stays_mandatory_without_migration_only_jobs(self):
        for name in GATE_JOBS:
            for mutation in ("missing_proof", "missing_both", "skipped", "neutral"):
                api, proof, context = gate_fixture()
                row = gate_row(proof, name, 703)
                if mutation in ("missing_proof", "missing_both"):
                    proof["checks"].remove(row)
                    if mutation == "missing_both":
                        api.objects[f"{gate.API_ROOT}/commits/{COMPACT_HEAD}/check-runs?filter=latest"].remove(gate_actual(api, row, COMPACT_HEAD))
                else: gate_actual(api, row, COMPACT_HEAD)["conclusion"] = mutation
                with self.subTest(name=name, mutation=mutation), self.assertRaises(ValueError):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_compaction_check_suite_run_job_event_attempt_workflow_and_checkout_are_real_consumers(self):
        for field in ("workflow", "check_id", "suite", "run_id", "run_head", "attempt", "event", "job", "checkout"):
            api, proof, context = gate_fixture(compaction_last=True)
            row = gate_row(proof, "turn-publication", 703)
            run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
            if field == "workflow": row["workflow"] = run["path"] = ".github/workflows/unrelated.yml"
            elif field == "check_id": row["check_id"] += 999
            elif field == "suite": gate_actual(api,row,COMPACT_HEAD)["check_suite"]["id"] += 1
            elif field == "run_id": run["id"] += 1
            elif field == "run_head": run["head_sha"] = H55
            elif field == "attempt": row["attempt"] = 2
            elif field == "event": row["event"] = run["event"] = "workflow_dispatch"
            elif field == "job": gate_job(api,row)["check_run_url"] = "https://untrusted.invalid/check-runs/1"
            else: api.bytes[f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"] = f"{COMPACT_TEST}\n".encode()
            with self.subTest(field=field), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_compaction_statuses_and_unknown_failing_checks_cannot_be_waived(self):
        for mutation in ("status", "unknown_failure", "historical_exclusion"):
            api, proof, context = gate_fixture(recorded54=True, exclusions=True)
            if mutation == "status":
                api.objects[f"{gate.API_ROOT}/commits/{COMPACT_HEAD}/statuses"] = [dict(context="compaction status", state="pending")]
            elif mutation == "unknown_failure":
                api.objects[f"{gate.API_ROOT}/commits/{COMPACT_HEAD}/check-runs?filter=latest"].append(dict(id=99999, name="unknown", status="completed", conclusion="cancelled"))
            else: proof["excluded_checks"][0]["pr"] = 703
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_compaction_last_main_movement_during_gate_still_blocks(self):
        api, proof, context = gate_fixture(compaction_last=True)
        original, reads = api.get, []
        def moving_main(path, **kwargs):
            result = original(path, **kwargs)
            if path == f"{gate.API_ROOT}/git/ref/heads/main":
                reads.append(path)
                if len(reads) == 2: result["object"]["sha"] = "9"*40
            return result
        api.get = moving_main
        with self.assertRaisesRegex(ValueError, "Main changed during gate"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(len(reads), 2)
        self.assertEqual(api.writes, [])


class CheckedFinalIntegrationGate(unittest.TestCase):
    def test_distinct_final_integration_preserves_both_original_roles_in_either_order(self):
        for compaction_last in (False, True):
            api, proof, context = gate_fixture(compaction_last=compaction_last, final_integration=True)
            reads, original, download = [], api.get, api.download
            def recording_get(path, **kwargs):
                reads.append(path)
                return original(path, **kwargs)
            def recording_download(path, **kwargs):
                reads.append(path)
                return download(path, **kwargs)
            api.get, api.download = recording_get, recording_download
            with self.subTest(compaction_last=compaction_last):
                result = gate.validate_gate(api, proof, context, include_dependencies=True)
                self.assertEqual(result["commit"], R)
                self.assertEqual(result["tree"], T)
                self.assertEqual(result["dependencies"], {
                    "pr54": {"pr": 54, "reviewed_head": H54, "merge": M54},
                    "migration": {"pr": 55, "reviewed_head": H55,
                                  "merge": FIRST_MERGE if compaction_last else LAST_ROLE_MERGE},
                    "compaction": {"pr": 703, "reviewed_head": COMPACT_HEAD,
                                   "merge": LAST_ROLE_MERGE if compaction_last else FIRST_MERGE},
                    "integration": {"pr": 842, "reviewed_head": INTEGRATION_HEAD, "merge": R}})
                for merge in (M54, FIRST_MERGE, LAST_ROLE_MERGE, R):
                    self.assertIn(f"{gate.API_ROOT}/compare/{merge}...{R}", reads)
                self.assertEqual(len([r for r in proof["checks"] if r["pr"] == 842]), 25)
                for row in proof["checks"]:
                    if row["pr"] == 842 and row["name"] in NATIVE_GATE_JOBS:
                        self.assertIn(f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs", reads)
                self.assertEqual(api.writes, [])

    def test_final_integration_identity_cannot_be_partial_malformed_or_replace_original_roles(self):
        for field, values in (("integration_pr", (None, True, 842.0, "842", 54, 55, 703)),
                              ("integration_head", (None, True, "", "F"*40, "f"*39, "f"*40+"\n", H54, H55, COMPACT_HEAD))):
            for value in ("MISSING",) + values:
                api, proof, context = gate_fixture(final_integration=True)
                if value == "MISSING": del proof[field]
                else: proof[field] = value
                with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                    gate.validate_gate(api, proof, context)
        for role in ("pr54", "migration", "compaction"):
            for mutation in ("missing_head", "missing_checks", "stale_head", "not_ancestor"):
                api, proof, context = gate_fixture(final_integration=True)
                number = 54 if role == "pr54" else proof[role + "_pr"]
                pr = api.objects[f"{gate.API_ROOT}/pulls/{number}"]
                if mutation == "missing_head": del proof[role + "_head"]
                elif mutation == "missing_checks": proof["checks"] = [r for r in proof["checks"] if r["pr"] != number]
                elif mutation == "stale_head": pr["head"]["sha"] = "9"*40
                else: api.objects[f"{gate.API_ROOT}/compare/{pr['merge_commit_sha']}...{R}"]["status"] = "diverged"
                with self.subTest(role=role, mutation=mutation), self.assertRaises(ValueError):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_every_literal_final_integration_check_is_required_and_current_success(self):
        for compaction_last in (False, True):
            for name in GATE_JOBS:
                for mutation in ("missing_proof", "missing_both", "missing_current", "skipped", "neutral", "failure"):
                    api, proof, context = gate_fixture(compaction_last=compaction_last, final_integration=True)
                    row = gate_row(proof, name, 842)
                    check = gate_actual(api, row, INTEGRATION_HEAD)
                    if mutation in ("missing_proof", "missing_both"): proof["checks"].remove(row)
                    if mutation in ("missing_both", "missing_current"):
                        api.objects[f"{gate.API_ROOT}/commits/{INTEGRATION_HEAD}/check-runs?filter=latest"].remove(check)
                    elif mutation in ("skipped", "neutral", "failure"): check["conclusion"] = mutation
                    with self.subTest(compaction_last=compaction_last, name=name, mutation=mutation), self.assertRaises(ValueError):
                        gate.validate_gate(api, proof, context)
                    self.assertEqual(api.writes, [])

    def test_final_pr_source_checkout_tree_base_parents_and_all_check_identities_remain_exact(self):
        fields = ("reviewed_head", "unmerged", "head_repo", "base_repo", "merge_parents", "same_merge",
                  "source", "tree", "base", "pr_base", "parents", "checkout", "head_checkout_stale_base",
                  "main", "branch_main", "check_head", "suite", "run", "attempt", "workflow", "job", "status")
        for compaction_last in (False, True):
            for field in fields:
                api, proof, context = gate_fixture(compaction_last=compaction_last, final_integration=True)
                pr = api.objects[f"{gate.API_ROOT}/pulls/842"]
                row = gate_row(proof, "turn-publication", 842)
                run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
                tested = api.objects[f"{gate.API_ROOT}/git/commits/{INTEGRATION_TEST}"]
                if field == "reviewed_head": pr["head"]["sha"] = "9"*40
                elif field == "unmerged": pr["merged"] = False
                elif field == "head_repo": pr["head"]["repo"]["id"] = 1
                elif field == "base_repo": pr["base"]["repo"]["id"] = 1
                elif field == "merge_parents": api.objects[f"{gate.API_ROOT}/git/commits/{R}"]["parents"][1]["sha"] = H55
                elif field == "same_merge": pr["merge_commit_sha"] = LAST_ROLE_MERGE
                elif field == "source":
                    # All role merges are ancestors, but this new main commit has no reviewed integration identity.
                    descendant = "9"*40
                    proof["source"] = context["sha"] = descendant
                    api.objects[f"{gate.API_ROOT}/git/commits/{descendant}"] = dict(sha=descendant, tree={"sha": T}, parents=[{"sha": R}])
                    api.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = descendant
                    api.objects[f"{gate.API_ROOT}/branches/main"]["commit"]["sha"] = descendant
                    for merge in (M54, FIRST_MERGE, LAST_ROLE_MERGE, R):
                        api.objects[f"{gate.API_ROOT}/compare/{merge}...{descendant}"] = {"status": "ahead", "merge_base_commit": {"sha": merge}}
                elif field == "tree": tested["tree"]["sha"] = LAST_ROLE_TREE
                elif field == "base": row["test_base"] = B55
                elif field == "pr_base": pr["base"]["sha"] = B55
                elif field == "parents": tested["parents"] = [{"sha": LAST_ROLE_MERGE}, {"sha": H55}]
                elif field == "checkout":
                    api.bytes[f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"] = f"[command]git log -1 --format=%H\n{TEST55}\n".encode()
                elif field == "head_checkout_stale_base":
                    row["test_commit"] = INTEGRATION_HEAD
                    api.bytes[f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"] = f"[command]git log -1 --format=%H\n{INTEGRATION_HEAD}\n".encode()
                    run["pull_requests"][0]["base"]["sha"] = B55
                elif field == "main": api.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = "9"*40
                elif field == "branch_main": api.objects[f"{gate.API_ROOT}/branches/main"]["commit"]["sha"] = LAST_ROLE_MERGE
                elif field == "check_head": gate_actual(api,row,INTEGRATION_HEAD)["head_sha"] = H55
                elif field == "suite": gate_actual(api,row,INTEGRATION_HEAD)["check_suite"]["id"] += 1
                elif field == "run": run["head_sha"] = H55
                elif field == "attempt": row["attempt"] = 2
                elif field == "workflow": row["workflow"] = run["path"] = ".github/workflows/other.yml"
                elif field == "job": gate_job(api,row)["check_run_url"] = "https://untrusted.invalid/check-runs/1"
                else: api.objects[f"{gate.API_ROOT}/commits/{INTEGRATION_HEAD}/statuses"] = [dict(context="final", state="pending")]
                with self.subTest(compaction_last=compaction_last, field=field), self.assertRaises(ValueError):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_final_integration_number_is_supplied_not_a_ui_or_followup_number_assumption(self):
        for number in (77, 951):
            api, proof, context = gate_fixture(final_integration=True)
            pr = api.objects.pop(f"{gate.API_ROOT}/pulls/842")
            pr["number"] = proof["integration_pr"] = number
            api.objects[f"{gate.API_ROOT}/pulls/{number}"] = pr
            renumber_workspace_logs(api, 842, number)
            for row in proof["checks"]:
                if row["pr"] == 842: row["pr"] = number
            result = gate.validate_gate(api, proof, context, include_dependencies=True)
            self.assertEqual(result["dependencies"]["integration"]["pr"], number)
            self.assertEqual(result["dependencies"]["migration"]["pr"], 55)
            self.assertEqual(result["dependencies"]["compaction"]["pr"], 703)


class VisiblePublicationProvenance(unittest.TestCase):
    def setUp(self):
        # Reuse only existing synthetic six-file fixture setup, not inherited tests.
        SixFilePublication.setUp(self)

    def publisher_fixture(self, compaction_last, *, final_integration=False):
        api, proof, context = gate_fixture(compaction_last=compaction_last, final_integration=final_integration)
        migration = api.objects.pop(f"{gate.API_ROOT}/pulls/55")
        migration["number"] = proof["migration_pr"] = 811
        api.objects[f"{gate.API_ROOT}/pulls/811"] = migration
        renumber_workspace_logs(api, 55, 811)
        for row in proof["checks"]:
            if row["pr"] == 55: row["pr"] = 811
        api.objects.update(TrustedArtifact().fixture().objects)
        with io.BytesIO() as buffer:
            with zipfile.ZipFile(buffer, "w") as archive:
                for path in sorted(self.directory.iterdir()): archive.writestr(path.name, path.read_bytes())
            raw = buffer.getvalue()
        artifact = api.objects[f"{gate.API_ROOT}/actions/artifacts/321"]
        artifact.update(digest="sha256:"+hashlib.sha256(raw).hexdigest(), size_in_bytes=len(raw))
        api.bytes[f"{gate.API_ROOT}/actions/artifacts/321/zip"] = raw
        return api, proof, artifact

    def invoke_confined_main(self, api, proof, artifact, output, *, event_transport=False):
        raw_proof = json.dumps(proof, indent=2) + "\n"
        notes = "Reviewed synthetic Zen 4 only release notes."
        environment = dict(RELEASE_GATE_JSON=raw_proof, RELEASE_NOTES=notes,
            RELEASE_NOTES_SHA256=hashlib.sha256(notes.encode()).hexdigest(),
            GITHUB_REPOSITORY=gate.REPOSITORY, GITHUB_REPOSITORY_ID=str(gate.REPOSITORY_ID),
            GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REF="refs/heads/main", GITHUB_SHA=R,
            GITHUB_RUN_ID="123", RUNNER_TEMP=str(self.root))
        if event_transport:
            event_file = self.root / (output.stem + "-event.json")
            event_file.write_text(json.dumps({"inputs": {"release_gate_json": raw_proof}}), encoding="utf-8")
            environment.pop("RELEASE_GATE_JSON")
            environment["GITHUB_EVENT_PATH"] = str(event_file)
        main = PUBLISH["main"]
        real_verify = STAGE["verify_release"]
        globals_patch = dict(Api=lambda: api, STAGE=dict(PUBLISH["STAGE"], verify_release=lambda directory, **kw:
            real_verify(directory, verify_cua=False, **kw)))
        argv = ["publish-windows-release.py", "--artifact-id", "321", "--action-artifact-digest",
                artifact["digest"].removeprefix("sha256:"), "--output", str(output)]
        stdout, stderr = io.StringIO(), io.StringIO()
        with (
            mock.patch.dict(main.__globals__, globals_patch),
            mock.patch.dict(os.environ, environment),
            mock.patch.object(sys, "argv", argv),
            mock.patch.object(sys, "stdout", stdout),
            mock.patch.object(sys, "stderr", stderr),
        ):
            if event_transport:
                os.environ.pop("RELEASE_GATE_JSON", None)
            try:
                main()
            except SystemExit as error:
                self.assertEqual(error.code, 1)
                self.assertEqual(stdout.getvalue(), "")
                self.assertIn("Publication stopped;", stderr.getvalue())
                self.assertFalse(output.exists())
                raise
        self.assertEqual(stderr.getvalue(), "")
        receipt = json.loads(output.read_bytes())
        self.assertEqual(json.loads(stdout.getvalue()), {k: v for k, v in receipt.items() if k != "assets"})
        return raw_proof

    def test_both_validated_roles_are_visible_in_actual_fake_release_body_and_receipt(self):
        for compaction_last in (False, True):
            api, proof, artifact = self.publisher_fixture(compaction_last)
            output = self.root / ("receipt-compaction.json" if compaction_last else "receipt-migration.json")
            raw_proof = self.invoke_confined_main(api, proof, artifact, output)
            receipt = json.loads(output.read_bytes())
            expected = {
                "pr54": {"pr": 54, "reviewed_head": H54, "merge": M54},
                "migration": {"pr": 811, "reviewed_head": H55, "merge": FIRST_MERGE if compaction_last else R},
                "compaction": {"pr": 703, "reviewed_head": COMPACT_HEAD, "merge": R if compaction_last else FIRST_MERGE}}
            with self.subTest(compaction_last=compaction_last):
                self.assertEqual(receipt.get("dependencies"), expected)
                self.assertEqual(receipt.get("release_gate_sha256"), hashlib.sha256(raw_proof.encode()).hexdigest())
                for role in ("migration", "compaction"):
                    row = expected[role]
                    self.assertIn(f"{role.title()} PR: #{row['pr']}; reviewed head `{row['reviewed_head']}`; merge `{row['merge']}`", api.release["body"])
                self.assertIn(hashlib.sha256(raw_proof.encode()).hexdigest(), api.release["body"])
                self.assertEqual(len(api.assets), 6)
                self.assertEqual(set(a["name"] for a in api.assets), set(self.records))
                self.assertIn("PENDING external parent readback", receipt["overall_workflow_conclusion"])
                self.assertFalse(api.release["draft"])

    def test_checked_later_integration_keeps_original_roles_visible_in_body_and_receipt(self):
        for compaction_last in (False, True):
            api, proof, artifact = self.publisher_fixture(compaction_last, final_integration=True)
            output = self.root / f"final-integration-{compaction_last}.json"
            self.invoke_confined_main(api, proof, artifact, output, event_transport=True)
            receipt = json.loads(output.read_bytes())
            self.assertEqual(receipt["dependencies"]["integration"],
                             {"pr": 842, "reviewed_head": INTEGRATION_HEAD, "merge": R})
            for role, number, head, merge in (
                    ("migration", 811, H55, FIRST_MERGE if compaction_last else LAST_ROLE_MERGE),
                    ("compaction", 703, COMPACT_HEAD, LAST_ROLE_MERGE if compaction_last else FIRST_MERGE)):
                self.assertEqual(receipt["dependencies"][role], {"pr": number, "reviewed_head": head, "merge": merge})
                self.assertIn(f"{role.title()} PR: #{number}; reviewed head `{head}`; merge `{merge}`", api.release["body"])
            self.assertFalse(api.release["draft"])

    def test_prewrite_and_prepublic_guards_also_revalidate_explicit_final_integration(self):
        for fail_on in (2, 3):
            api, proof, artifact = self.publisher_fixture(True, final_integration=True)
            original, reads = api.get, []
            def stale_integration(path, **kwargs):
                result = original(path, **kwargs)
                if path == f"{gate.API_ROOT}/pulls/842":
                    reads.append(path)
                    if len(reads) >= fail_on: result["head"]["sha"] = "9"*40
                return result
            api.get = stale_integration
            with self.subTest(fail_on=fail_on), self.assertRaises(SystemExit):
                self.invoke_confined_main(api, proof, artifact, self.root/f"blocked-integration-{fail_on}.json", event_transport=True)
            self.assertEqual(len(reads), fail_on)
            self.assertFalse(any(w[0] == "PATCH" for w in api.writes))
            if fail_on == 2:
                self.assertEqual(api.writes, [])
                self.assertIsNone(api.release)
            else:
                self.assertTrue(api.release["draft"])
                self.assertEqual(len(api.assets), 6)

    def test_missing_compaction_is_rejected_before_any_fake_publication_write(self):
        api, proof, artifact = self.publisher_fixture(False)
        del proof["compaction_head"]
        with self.assertRaises(SystemExit):
            self.invoke_confined_main(api, proof, artifact, self.root/"must-not-exist.json")
        self.assertEqual(api.writes, [])
        self.assertIsNone(api.release)
        self.assertFalse((self.root/"must-not-exist.json").exists())

    def test_prewrite_and_prepublic_guards_revalidate_both_roles(self):
        for fail_on in (2, 3):
            api, proof, artifact = self.publisher_fixture(True)
            original, reads = api.get, []
            def stale_compaction(path, **kwargs):
                result = original(path, **kwargs)
                if path == f"{gate.API_ROOT}/pulls/703":
                    reads.append(path)
                    if len(reads) >= fail_on: result["head"]["sha"] = "9"*40
                return result
            api.get = stale_compaction
            with self.subTest(fail_on=fail_on), self.assertRaises(SystemExit):
                self.invoke_confined_main(api, proof, artifact, self.root/f"blocked-{fail_on}.json")
            self.assertEqual(len(reads), fail_on)
            self.assertFalse(any(w[0] == "PATCH" for w in api.writes))
            if fail_on == 2:
                self.assertEqual(api.writes, [])
                self.assertIsNone(api.release)
            else:
                self.assertTrue(api.release["draft"])
                self.assertEqual(len(api.assets), 6)


class DispatchProofTransport(unittest.TestCase):
    def test_large_unicode_proof_preserves_exact_bytes_outside_the_environment(self):
        raw = json.dumps({"text": "Tiếng Việt — " + "x" * 40000}, ensure_ascii=False, indent=2) + "\n"
        self.assertGreater(len(raw), 32767)
        with tempfile.TemporaryDirectory() as temporary:
            event = Path(temporary) / "event.json"
            event.write_text(json.dumps({"inputs": {"release_gate_json": raw}}), encoding="utf-8")
            with mock.patch.dict(os.environ, {"GITHUB_EVENT_PATH": str(event)}):
                os.environ.pop("RELEASE_GATE_JSON", None)
                actual = gate.release_proof_bytes()
            self.assertEqual(actual, raw.encode("utf-8"))
            self.assertEqual(hashlib.sha256(actual).hexdigest(), hashlib.sha256(raw.encode("utf-8")).hexdigest())

    def test_legacy_explicit_environment_remains_supported(self):
        with mock.patch.dict(os.environ, {"RELEASE_GATE_JSON": "{}", "GITHUB_EVENT_PATH": "must-not-be-read"}):
            self.assertEqual(gate.release_proof_bytes(), b"{}")

    def test_missing_malformed_or_duplicate_event_input_refuses(self):
        cases = (b"{}", b'{"inputs":[]}', b'{"inputs":{"release_gate_json":{}}}',
                 b'{"inputs":{"release_gate_json":false}}',
                 b'{"inputs":{"release_gate_json":"{}","release_gate_json":"[]"}}', b"not-json")
        with tempfile.TemporaryDirectory() as temporary:
            event = Path(temporary) / "event.json"
            for raw in cases:
                event.write_bytes(raw)
                with self.subTest(raw=raw), mock.patch.dict(os.environ, {"GITHUB_EVENT_PATH": str(event)}):
                    os.environ.pop("RELEASE_GATE_JSON", None)
                    with self.assertRaises((ValueError, KeyError)):
                        gate.release_proof_bytes()




# Manual supplements are exact reviewed-source evidence, never an event-only waiver.
MANUAL_NATIVE_PATHS = {
    ".github/workflows/desktop-regressions.yml", ".github/workflows/native-catalog.yml",
    ".github/workflows/responses-deadline.yml", ".github/workflows/terminal-resolve.yml",
    ".github/workflows/turn-publication.yml", ".github/workflows/discord-delivery.yml",
    ".github/workflows/cua-wrapper-perf.yml",
}
MANUAL_NATIVE_NAMES = sorted(name for name, path in
    (GATE_JOBS | OPTIONAL_PERFORMANCE_JOBS).items() if path in MANUAL_NATIVE_PATHS)


def manual_supplement_fixture(name, *, number=55, artifact=False, compaction_last=False):
    api, proof, context = gate_fixture(recorded54=True, exclusions=True, final_integration=True,
        selected_performance=name in OPTIONAL_PERFORMANCE_JOBS, compaction_last=compaction_last)
    row = gate_row(proof, name, number)
    pr = api.objects[f"{gate.API_ROOT}/pulls/{number}"]
    head = pr["head"]["sha"]
    row["event"] = "workflow_dispatch"
    run = ExplicitHeadGate().head_log(api, row, head)
    run["event"], run["pull_requests"] = "workflow_dispatch", []
    if artifact:
        tested = api.objects[f"{gate.API_ROOT}/git/commits/{head}"]
        identity = dict(repository_id=1503297397, run_id=row["run_id"], run_attempt=1,
            event_head=head, workflow_ref=f"lmaohhh/mercury-souffle/{row['workflow']}@refs/heads/{pr['head']['ref']}",
            job="focused", commit=head, tree=tested["tree"]["sha"],
            parents=[p["sha"] for p in tested["parents"]], base=pr["base"]["sha"])
        store_manual_artifact(api, row, identity)
    return api, proof, context, row, run, pr


def store_manual_artifact(api, row, identity):
    with io.BytesIO() as buffer:
        with zipfile.ZipFile(buffer, "w") as archive:
            archive.writestr("source-identity.json", json.dumps(identity))
        raw = buffer.getvalue()
    digest = "sha256:" + hashlib.sha256(raw).hexdigest()
    row.update(artifact_id=79, artifact_name="synthetic-manual-source", artifact_digest=digest, job="focused")
    api.objects[f"{gate.API_ROOT}/actions/artifacts/79"] = dict(id=79, expired=False,
        workflow_run={"id":row["run_id"]}, digest=digest, name=row["artifact_name"])
    api.bytes[f"{gate.API_ROOT}/actions/artifacts/79/zip"] = raw


class ManualSupplementGate(unittest.TestCase):
    def test_known_exact_head_log_supplements_are_accepted_for_original_and_final_roles(self):
        for name in MANUAL_NATIVE_NAMES:
            for number in ((55,) if name in OPTIONAL_PERFORMANCE_JOBS else (55, 703, 842)):
                for compaction_last in (False, True):
                    with self.subTest(name=name, number=number, compaction_last=compaction_last):
                        api, proof, context, _, _, _ = manual_supplement_fixture(
                            name, number=number, compaction_last=compaction_last)
                        self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
                        self.assertEqual(api.writes, [])

    def test_manual_log_source_fences_still_reject_wrong_checkout_tree_base_and_parents(self):
        for name in MANUAL_NATIVE_NAMES:
            for mutation, reason in (("checkout", "Actual checkout log"), ("tree", "exact integrated tree"),
                    ("base", "Integration changed the tested base"), ("pr_base", "Unexpected integration merge parents"),
                    ("merge_parents", "Unexpected integration merge parents"), ("non_head", "Manual check did not test"),
                    ("bad_non_head_parents", "Wrong tested merge parents"), ("ambiguous_log", "ambiguous")):
                api, proof, context, row, _, pr = manual_supplement_fixture(name)
                self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
                head = pr["head"]["sha"]
                log = f"{gate.API_ROOT}/actions/jobs/{gate_job(api,row)['id']}/logs"
                if mutation == "checkout": api.bytes[log] = f"[command]git log -1 --format=%H\n{TEST55}\n".encode()
                elif mutation == "tree": api.objects[f"{gate.API_ROOT}/git/commits/{head}"]["tree"]["sha"] = "9"*40
                elif mutation == "base": row["test_base"] = "9"*40
                elif mutation == "pr_base": pr["base"]["sha"] = "9"*40
                elif mutation == "merge_parents":
                    api.objects[f"{gate.API_ROOT}/git/commits/{pr['merge_commit_sha']}"]["parents"].reverse()
                elif mutation in ("non_head", "bad_non_head_parents"):
                    ExplicitHeadGate().head_log(api, row, TEST55)
                    if mutation == "bad_non_head_parents":
                        api.objects[f"{gate.API_ROOT}/git/commits/{TEST55}"]["parents"].reverse()
                else: api.bytes[log] *= 2
                with self.subTest(name=name, mutation=mutation), self.assertRaisesRegex(ValueError, reason):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_manual_run_check_suite_attempt_repository_ref_and_job_fences_remain_exact(self):
        for name in MANUAL_NATIVE_NAMES:
            for mutation, reason in (("head_sha", "run identity"), ("head_branch", "run identity"),
                    ("repository", "run identity"), ("head_repository", "run identity"),
                    ("path", "run identity"), ("event", "run identity"), ("run_attempt", "run identity"),
                    ("check_suite_id", "run identity"), ("check_id", "latest check"),
                    ("job", "job/check identity"), ("job_head", "job/check identity"),
                    ("conclusion", "substantive success")):
                api, proof, context, row, run, pr = manual_supplement_fixture(name)
                self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
                if mutation in ("repository", "head_repository"): run[mutation] = {"id":1}
                elif mutation in ("run_attempt", "check_suite_id"): run[mutation] += 1
                elif mutation == "check_id": row["check_id"] += 1
                elif mutation == "job": gate_job(api,row)["check_run_url"] = "https://untrusted.invalid/check-runs/1"
                elif mutation == "job_head": gate_job(api,row)["head_sha"] = "9"*40
                elif mutation == "conclusion": gate_actual(api,row,pr["head"]["sha"])["conclusion"] = "failure"
                else: run[mutation] = "wrong"
                with self.subTest(name=name, mutation=mutation), self.assertRaisesRegex(ValueError, reason):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])

    def test_manual_artifact_proof_fences_remain_exact_after_digest_rebinding(self):
        for name in MANUAL_NATIVE_NAMES:
            for mutation, reason in ((None, None), ("repository_id", "proof mismatch"), ("run_id", "proof mismatch"),
                    ("run_attempt", "proof mismatch"), ("event_head", "proof mismatch"),
                    ("workflow_ref", "proof mismatch"), ("job", "proof mismatch"),
                    ("tree", "exact integrated tree"), ("base", "Integration changed the tested base"),
                    ("parents", "parent proof mismatch"), ("commit", "Manual check did not test")):
                api, proof, context, row, _, pr = manual_supplement_fixture(name, artifact=True)
                raw = api.bytes[f"{gate.API_ROOT}/actions/artifacts/79/zip"]
                with zipfile.ZipFile(io.BytesIO(raw)) as archive:
                    identity = json.loads(archive.read("source-identity.json"))
                if mutation == "commit":
                    identity.update(commit=TEST55, parents=[B55,H55])
                elif mutation == "parents": identity[mutation] = ["9"*40]
                elif mutation in ("repository_id", "run_id", "run_attempt"): identity[mutation] += 1
                elif mutation: identity[mutation] = "9"*40
                store_manual_artifact(api, row, identity)
                with self.subTest(name=name, mutation=mutation):
                    if mutation is None:
                        self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
                    else:
                        with self.assertRaisesRegex(ValueError, reason): gate.validate_gate(api, proof, context)
                    self.assertEqual(api.writes, [])

    def test_unknown_unlisted_and_alternate_events_are_not_admitted(self):
        for name in MANUAL_NATIVE_NAMES:
            for event in ("push", "pull_request_target", "schedule", "repository_dispatch"):
                api, proof, context, row, run, _ = manual_supplement_fixture(name)
                row["event"] = run["event"] = event
                with self.subTest(name=name, event=event), self.assertRaisesRegex(ValueError, "Untrusted selected check event"):
                    gate.validate_gate(api, proof, context)
        for name in ("Workspace checks and tests (windows-2022)", "dependencies",
                     "Documentation and crate direction", "Windows CUA 0.88.2 metadata only"):
            api, proof, context, _, _, _ = manual_supplement_fixture(name)
            with self.subTest(unlisted=name), self.assertRaisesRegex(ValueError, "Untrusted selected check event"):
                gate.validate_gate(api, proof, context)
        api, proof, context, row, run, _ = manual_supplement_fixture("turn-publication")
        row["name"] = gate_job(api,row)["name"] = gate_actual(api,row,H55)["name"] = "unknown policy check"
        proof["checks"].append(dict(row, name="turn-publication"))
        run["path"] = row["workflow"] = ".github/workflows/turn-publication.yml"
        with self.assertRaisesRegex(ValueError, "Untrusted selected check event"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(api.writes, [])

    def test_selected_manual_or_policy_performance_never_becomes_a_success_waiver(self):
        for selected in (False, True):
            for status, conclusion in (("completed", "failure"), ("completed", "cancelled"), ("in_progress", None)):
                api, proof, context, row, run, _ = manual_supplement_fixture(
                    "Matched CUA wrapper performance (windows-2022)")
                self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
                check = gate_actual(api,row,H55)
                check.update(status=status, conclusion=conclusion)
                run.update(status=status, conclusion=conclusion)
                if not selected:
                    proof["checks"].remove(row)
                    api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
                    api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {"contexts":[row["name"]]}
                with self.subTest(selected=selected, status=status), self.assertRaisesRegex(
                        ValueError, "substantive success" if selected else "Missing substantive"):
                    gate.validate_gate(api, proof, context)
                self.assertEqual(api.writes, [])


class CountingGateApi:
    """One real Api.pages pagination consumer over synthetic repository JSON."""
    pages = gate.Api.pages

    def __init__(self, fake):
        self.fake, self.reads, self.downloads = fake, [], []

    def get(self, path, **kwargs):
        self.reads.append((path, tuple(sorted(kwargs.items()))))
        if "per_page=100&page=" not in path: return self.fake.get(path, **kwargs)
        prefix, page = path.rsplit("per_page=100&page=", 1)
        original = prefix[:-1]
        rows = self.fake.pages(original)
        batch = rows[(int(page)-1)*100:int(page)*100]
        if "/check-runs?" in original: key = "check_runs"
        elif original.endswith("/jobs"): key = "jobs"
        elif "/actions/runs?" in original: key = "workflow_runs"
        else: return batch
        return {key:batch, "total_count":len(rows)}

    def download(self, path, **kwargs):
        self.downloads.append((path, tuple(sorted(kwargs.items()))))
        return self.fake.download(path, **kwargs)


def coalesce_fixture_runs(api, proof):
    """Model real matrix jobs sharing their workflow run, not 101 distinct runs."""
    groups = {}
    for row in proof["checks"]:
        groups.setdefault((row["pr"],row["workflow"]), []).append(row)
    for rows in groups.values():
        first = rows[0]
        run_id = first["run_id"]
        jobs = [copy.deepcopy(gate_job(api,row)) for row in rows]
        for row in rows:
            if row["run_id"] != run_id:
                api.objects.pop(f"{gate.API_ROOT}/actions/runs/{row['run_id']}")
                api.objects.pop(f"{gate.API_ROOT}/actions/runs/{row['run_id']}/attempts/1/jobs")
            row["run_id"] = run_id
            head = api.objects[f"{gate.API_ROOT}/pulls/{row['pr']}"]["head"]["sha"]
            gate_actual(api,row,head)["check_suite"]["id"] = run_id+1
        for job in jobs:
            job["run_id"] = run_id
            path = f"{gate.API_ROOT}/actions/jobs/{job['id']}/logs"
            if path in api.bytes:
                update_workspace_log(api, path, run_id=run_id)
        api.objects[f"{gate.API_ROOT}/actions/runs/{run_id}/attempts/1/jobs"] = jobs
    return api


def add_optional_failure_fixture(api, number):
    """Independent synthetic Actions readbacks, with no success or checkout claim."""
    pr = api.objects[f"{gate.API_ROOT}/pulls/{number}"]
    head, ref = pr["head"]["sha"], pr["head"]["ref"]
    row = add_gate_check(api, number=number, head=head, head_ref=ref,
        name="Matched CUA wrapper performance (windows-2022)", workflow=".github/workflows/cua-wrapper-perf.yml",
        check_id=950000+number, run_id=960000+number, job_id=970000+number,
        event="workflow_dispatch", conclusion="failure")
    check = gate_actual(api,row,head)
    check["app"]["id"] = 15368
    run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
    for key in ("repository", "head_repository"): run[key]["full_name"] = "lmaohhh/mercury-souffle"
    job = gate_job(api,row)
    job.update(run_attempt=1, html_url=f"https://github.com/lmaohhh/mercury-souffle/actions/runs/{run['id']}/job/{job['id']}")
    check["details_url"] = job["html_url"]
    suite = check["check_suite"]["id"]
    api.objects[f"{gate.API_ROOT}/check-runs/{check['id']}"] = copy.deepcopy(check)
    api.objects[f"{gate.API_ROOT}/check-suites/{suite}"] = dict(id=suite, head_sha=head,
        app={"slug":"github-actions", "id":15368})
    api.objects[f"{gate.API_ROOT}/actions/runs?check_suite_id={suite}"] = [copy.deepcopy(run)]


class ValidationReadCache(unittest.TestCase):
    def test_synthetic_101_row_accounting_includes_two_optional_identities_and_three_fresh_gates(self):
        fake, proof, context = gate_fixture(recorded54=True, exclusions=True, final_integration=True)
        coalesce_fixture_runs(fake, proof)
        for number in (55,703): add_optional_failure_fixture(fake,number)
        api, phases = CountingGateApi(fake), []
        for _ in range(3):
            before_gets, before_downloads = len(api.reads), len(api.downloads)
            self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
            phases.append(dict(json_gets=len(api.reads)-before_gets, downloads=len(api.downloads)-before_downloads))
        self.assertEqual(phases[1:], [phases[0]]*2, "Every publisher phase must refetch, not reuse prior cache")
        self.assertEqual(phases[0]["downloads"], 57)
        self.assertEqual(len(proof["checks"]), 101)
        self.assertEqual(len(proof["excluded_checks"]), 5)
        total = sum(phases[0].values())
        print("SYNTHETIC_RESOURCE_COUNTS="+json.dumps(dict(
            scope="Synthetic one-page HTTP seam; not live quota or performance evidence",
            selected_rows=101, native_rows=57, exclusions=5, deferred_optional_identities=2,
            phase_counts=phases, per_gate=total, publisher_three_gates=total*3,
            workflow_five_gates=total*5, reads=api.reads[:len(api.reads)//3])), flush=True)
        self.assertEqual(fake.writes, [])

    def test_synthetic_conservative_distinct_run_and_artifact_request_counts(self):
        scenarios = []
        for artifact_path in (False,True):
            fake, proof, context = gate_fixture(recorded54=True, exclusions=True, final_integration=True)
            for number in (55,703): add_optional_failure_fixture(fake,number)
            # Leave the fixture's distinct per-job runs uncoalesced: do not assume
            # that every real supplemental matrix job came from a shared run.
            if artifact_path:
                for i,row in enumerate(proof["checks"]):
                    if row["name"] not in NATIVE_GATE_JOBS: continue
                    pr = fake.objects[f"{gate.API_ROOT}/pulls/{row['pr']}"]
                    tested = fake.objects[f"{gate.API_ROOT}/git/commits/{row['test_commit']}"]
                    ref = f"refs/pull/{row['pr']}/merge" if row["event"] == "pull_request" else f"refs/heads/{pr['head']['ref']}"
                    identity = dict(repository_id=1503297397,run_id=row["run_id"],run_attempt=1,
                        event_head=pr["head"]["sha"],workflow_ref=f"lmaohhh/mercury-souffle/{row['workflow']}@{ref}",
                        job="focused",commit=row["test_commit"],tree=tested["tree"]["sha"],
                        parents=[p["sha"] for p in tested["parents"]],base=row["test_base"])
                    store_manual_artifact(fake,row,identity)
                    new_id = 800000+i
                    fake.objects[f"{gate.API_ROOT}/actions/artifacts/{new_id}"] = dict(
                        fake.objects[f"{gate.API_ROOT}/actions/artifacts/79"],id=new_id)
                    fake.bytes[f"{gate.API_ROOT}/actions/artifacts/{new_id}/zip"] = fake.bytes[
                        f"{gate.API_ROOT}/actions/artifacts/79/zip"]
                    row["artifact_id"] = new_id
            api = CountingGateApi(fake)
            self.assertEqual(gate.validate_gate(api,proof,context), {"commit":R,"tree":T})
            count = len(api.reads)+len(api.downloads)
            scenarios.append(dict(artifact_path=artifact_path,json_gets=len(api.reads),downloads=len(api.downloads),
                per_gate=count,publisher_three_gates=count*3,workflow_five_gates=count*5))
            self.assertEqual(len(api.downloads), 58 if artifact_path else 57)  # Final workspace still needs its exact log.
            self.assertEqual(fake.writes,[])
        print("SYNTHETIC_CONSERVATIVE_COUNTS="+json.dumps(scenarios),flush=True)

    def test_real_api_pagination_errors_and_missing_size_flags_remain_fail_closed(self):
        calls = []
        class Pages:
            pages = gate.Api.pages
            def get(self, path):
                calls.append(path)
                return {"rows":[{}]*100, "total_count":10001} if "/unbounded?" in path else {"rows":[{}], "total_count":2}
        cache = gate.ValidationReads(Pages())
        for _ in range(2):
            with self.assertRaisesRegex(ValueError,"Incomplete paginated collection"): cache.pages("/incomplete", "rows")
            with self.assertRaisesRegex(ValueError,"bounded complete pagination"): cache.pages("/unbounded", "rows")
        self.assertEqual(len(calls), 202, "Neither incomplete nor exhausted pagination exceptions may be cached")
        api = gate.Api.__new__(gate.Api)
        api.token = "SYNTHETIC NOT A CREDENTIAL"
        opens = []
        class Opener:
            def open(self, request, timeout):
                opens.append(request.full_url)
                if request.full_url.endswith("/missing"):
                    raise gate.HTTPError(request.full_url,404,"synthetic missing",{},None)
                return io.BytesIO(b"{} ")
        api.opener = Opener()
        cache = gate.ValidationReads(api)
        path = gate.API_ROOT+"/sized"
        self.assertEqual(cache.get(path,maximum=3), {})
        self.assertEqual(cache.get(path,maximum=3), {})
        for _ in range(2):
            with self.assertRaisesRegex(ValueError,"Oversized API response"): cache.get(path,maximum=2)
        for _ in range(2): self.assertIsNone(cache.get(gate.API_ROOT+"/missing",missing=True))
        for _ in range(2):
            with self.assertRaisesRegex(RuntimeError,"GitHub GET failed"): cache.get(gate.API_ROOT+"/missing")
        self.assertEqual(len(opens), 6)

    def test_identical_gate_gets_and_complete_pages_are_deduplicated_but_not_downloads_or_main(self):
        fake, proof, context = gate_fixture(recorded54=True, exclusions=True, final_integration=True)
        api = CountingGateApi(coalesce_fixture_runs(fake, proof))
        self.assertEqual(len(proof["checks"]), 101)
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
        counts = {}
        for key in api.reads: counts[key] = counts.get(key,0)+1
        main = f"{gate.API_ROOT}/git/ref/heads/main"
        self.assertEqual(counts.pop((main,())), 2, "Main begin/end must stay independent fresh reads")
        self.assertEqual({key:count for key,count in counts.items() if count != 1}, {},
                         "Identical physical GETs must occur once within a validation")
        native = [r for r in proof["checks"] if r["name"] in NATIVE_GATE_JOBS]
        self.assertEqual(len(api.downloads), len(native), "Every log consumer still downloads/checks its bytes")
        self.assertEqual(fake.writes, [])

    def test_a_new_gate_freshly_reads_changed_pr_checks_status_main_and_each_policy_source(self):
        for mutation, reason in (("pr", "reviewed trusted merged"), ("checks", "substantive success"),
                ("statuses", "failed/pending statuses"), ("main", "Main moved"),
                ("branch", "Unknown branch protection/source"), ("rules", "Missing substantive"),
                ("protection", "Missing substantive")):
            fake, proof, context = gate_fixture(recorded54=True, exclusions=True, final_integration=True)
            api = CountingGateApi(coalesce_fixture_runs(fake, proof))
            self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
            head = INTEGRATION_HEAD
            if mutation == "pr": fake.objects[f"{gate.API_ROOT}/pulls/842"]["head"]["sha"] = "9"*40
            elif mutation == "checks": gate_actual(fake,gate_row(proof,"turn-publication",842),head)["conclusion"] = "failure"
            elif mutation == "statuses": fake.objects[f"{gate.API_ROOT}/commits/{head}/statuses"] = [dict(context="fresh",state="pending")]
            elif mutation == "main": fake.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = "9"*40
            elif mutation == "branch": fake.objects[f"{gate.API_ROOT}/branches/main"]["commit"]["sha"] = "9"*40
            elif mutation == "rules":
                fake.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {"contexts":[]}
                fake.objects[f"{gate.API_ROOT}/rules/branches/main"] = [dict(type="required_status_checks",
                    parameters={"required_status_checks":[{"context":"new required"}]})]
            else:
                fake.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
                fake.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = {"contexts":["new required"]}
            previous = len(api.reads)
            with self.subTest(mutation=mutation), self.assertRaisesRegex(ValueError, reason):
                gate.validate_gate(api, proof, context)
            self.assertGreater(len(api.reads), previous)
            self.assertEqual(fake.writes, [])

    def test_main_change_inside_one_validation_is_not_cached_away(self):
        api, proof, context = gate_fixture(final_integration=True)
        original, reads = api.get, []
        def moving_main(path, **kwargs):
            result = original(path, **kwargs)
            if path == f"{gate.API_ROOT}/git/ref/heads/main":
                reads.append(path)
                if len(reads) == 2: result["object"]["sha"] = "9"*40
            return result
        api.get = moving_main
        with self.assertRaisesRegex(ValueError, "Main changed during gate"):
            gate.validate_gate(api, proof, context)
        self.assertEqual(len(reads), 2)
        self.assertEqual(api.writes, [])

    def test_uncached_main_copies_and_typed_get_arguments_preserve_isolation(self):
        source, calls = {"object":{"sha":R}}, []
        class Reader:
            def get(self,path,**kwargs):
                calls.append((path,kwargs))
                return source
        cache = gate.ValidationReads(Reader())
        main = f"{gate.API_ROOT}/git/ref/heads/main"
        cache.get(main)["object"]["sha"] = "consumer mutation"
        self.assertEqual(source["object"]["sha"],R)
        source["object"]["sha"] = "9"*40
        self.assertEqual(cache.get(main)["object"]["sha"],"9"*40)
        self.assertEqual(len(calls),2)
        cache.get("/typed",maximum=2)
        cache.get("/typed",maximum=2.0)
        cache.get("/typed",maximum=2)
        cache.get("/typed",maximum=2.0)
        cache.get("/typed",missing=False)
        cache.get("/typed",missing=0)
        self.assertEqual(len(calls),6,"Distinct argument types must not alias")

    def test_read_cache_isolation_exact_flags_error_retry_and_bounded_passthrough(self):
        calls, source = [], {"nested":[{"value":"original"}]}
        class Reader:
            fail = True
            def get(self, path, **kwargs):
                calls.append(("get",path,kwargs))
                if path == "/error" and self.fail:
                    self.fail = False
                    raise RuntimeError("synthetic unavailable")
                if path == "/missing" and not kwargs.get("missing"): raise RuntimeError("synthetic 404")
                if kwargs.get("maximum") == 1: raise ValueError("synthetic oversized")
                return None if path == "/missing" else source
            def pages(self, path, key=None):
                calls.append(("pages",path,key))
                if path == "/error-pages" and self.fail:
                    self.fail = False
                    raise ValueError("synthetic incomplete pagination")
                return source["nested"]
            def download(self, *args, **kwargs): calls.append(("download",args,kwargs)); return b"raw"
            def request(self, *args, **kwargs): calls.append(("request",args,kwargs)); return {"write":True}
            def upload(self, *args, **kwargs): calls.append(("upload",args,kwargs)); return {"write":True}
        reader = Reader()
        cache = gate.ValidationReads(reader)
        first = cache.get("/same")
        first["nested"][0]["value"] = "consumer mutation"
        source["nested"][0]["value"] = "underlying mutation"
        self.assertEqual(cache.get("/same"), {"nested":[{"value":"original"}]})
        self.assertEqual(len(calls), 1)
        page = cache.pages("/pages", "rows")
        page[0]["value"] = "consumer mutation"
        source["nested"][0]["value"] = "later underlying mutation"
        self.assertEqual(cache.pages("/pages", "rows"), [{"value":"underlying mutation"}])
        cache.pages("/pages", None)
        cache.pages("/pages", "other")
        self.assertEqual(sum(c[0] == "pages" for c in calls), 3)
        for kwargs in ({}, {"missing":False}, {"missing":True}, {"maximum":4096},
                       {"missing":True,"maximum":4096}, {"maximum":8192}, {"maximum":True}):
            if kwargs == {"maximum":True}:
                with self.assertRaisesRegex(ValueError,"oversized"): cache.get("/flags", **kwargs)
            else:
                cache.get("/flags", **kwargs); cache.get("/flags", **kwargs)
        self.assertEqual(sum(c[:2] == ("get","/flags") for c in calls), 7)
        for _ in range(2):
            with self.assertRaisesRegex(ValueError,"oversized"): cache.get("/flags", maximum=1)
        self.assertEqual(sum(c[:2] == ("get","/flags") for c in calls), 9)
        self.assertIsNone(cache.get("/missing", missing=True))
        self.assertIsNone(cache.get("/missing", missing=True))
        with self.assertRaisesRegex(RuntimeError,"404"): cache.get("/missing")
        with self.assertRaisesRegex(RuntimeError,"unavailable"): cache.get("/error")
        cache.get("/error"); cache.get("/error")
        self.assertEqual(sum(c[:2] == ("get","/error") for c in calls), 2)
        reader.fail = True
        with self.assertRaisesRegex(ValueError,"incomplete"): cache.pages("/error-pages", "rows")
        cache.pages("/error-pages", "rows"); cache.pages("/error-pages", "rows")
        self.assertEqual(sum(c[:2] == ("pages","/error-pages") for c in calls), 2)
        for _ in range(2):
            self.assertEqual(cache.download("/raw", maximum=8, expected="sha256:fixture"), b"raw")
            cache.request("POST", "/write", data={"a":1})
            cache.upload(7, "asset", b"bytes")
        self.assertEqual([c for c in calls if c[0] == "download"],
                         [("download",("/raw",),{"maximum":8,"expected":"sha256:fixture"})]*2)
        self.assertEqual(sum(c[0] == "request" for c in calls), 2)
        self.assertEqual(sum(c[0] == "upload" for c in calls), 2)
        for i in range(600): self.assertIsInstance(cache.get(f"/bounded/{i}"), dict)
        self.assertLessEqual(len(cache.cache), 512)
        before = len(calls)
        cache.get("/bounded/599"); cache.get("/bounded/599")
        self.assertEqual(len(calls)-before, 2, "Capacity is passthrough, never a new release rejection")
        self.assertEqual(gate.ValidationReads(reader).get("/same"), source)

class MainPolicyPermissions(unittest.TestCase):
    def policy_api(self):
        """Real Api.request over synthetic HTTP, never a hosted token or network."""
        api = gate.Api.__new__(gate.Api)
        api.token = "SYNTHETIC NOT A CREDENTIAL"
        root = "/repos/lmaohhh/mercury-souffle"
        objects = {root + "/rules/branches/main": [],
                   root + "/branches/main": {"protected": False, "commit": {"sha": R}},
                   root + "/branches/main/protection/required_status_checks": gate.HTTPError(
                       "https://api.github.com" + root + "/branches/main/protection/required_status_checks",
                       403, "synthetic Administration denial", {}, None)}
        reads = []
        class Opener:
            def open(self, request, timeout):
                path = request.full_url.removeprefix("https://api.github.com")
                reads.append(path)
                value = objects[path]
                if isinstance(value, gate.HTTPError):
                    raise value
                return io.BytesIO(json.dumps(value).encode())
        api.opener = Opener()
        return api, objects, reads

    def test_explicit_unprotected_empty_rules_avoids_administration_only_get(self):
        api, _, reads = self.policy_api()
        try:
            policy = gate.main_policy(api, {"source": R})
        except RuntimeError as error:
            self.fail("Unprotected empty-rules policy unnecessarily read Administration endpoint: " + str(error))
        self.assertEqual(policy, set())
        self.assertEqual(reads, [gate.API_ROOT + "/rules/branches/main", gate.API_ROOT + "/branches/main"])

    def test_full_exact_gate_works_without_administration_read(self):
        api, proof, context = gate_fixture()
        original, reads = api.get, []
        def deny_administration(path, **kwargs):
            reads.append(path)
            if path.endswith("/protection/required_status_checks"):
                raise RuntimeError("GitHub GET failed (403); synthetic Administration denial")
            return original(path, **kwargs)
        api.get = deny_administration
        try:
            result = gate.validate_gate(api, proof, context)
        except RuntimeError as error:
            self.fail("Exact gate unnecessarily read Administration endpoint: " + str(error))
        self.assertEqual(result, {"commit": R, "tree": T})
        self.assertEqual(reads.count(gate.API_ROOT + "/git/ref/heads/main"), 2)
        self.assertFalse(any(path.endswith("/protection/required_status_checks") for path in reads))
        self.assertEqual(api.writes, [])

    def test_protected_or_nonempty_rules_keep_403_and_404_blocking(self):
        for protected, rules in ((True, []), (True, [{"type": "other"}]), (False, [{"type": "other"}])):
            for status in (403, 404):
                api, objects, reads = self.policy_api()
                objects[gate.API_ROOT + "/branches/main"]["protected"] = protected
                objects[gate.API_ROOT + "/rules/branches/main"] = rules
                objects[gate.API_ROOT + "/branches/main/protection/required_status_checks"] = gate.HTTPError(
                    "https://api.github.com" + gate.API_ROOT + "/branches/main/protection/required_status_checks",
                    status, "synthetic Administration denial", {}, None)
                error, message = (RuntimeError, "GitHub GET failed [(]403[)]") if status == 403 else (ValueError, "unreadable/ambiguous")
                with self.subTest(protected=protected, rules=rules, status=status), self.assertRaisesRegex(error, message):
                    gate.main_policy(api, {"source": R})
                self.assertEqual(reads[-1], gate.API_ROOT + "/branches/main/protection/required_status_checks")
                self.assertEqual(len(reads), 3)

    def test_readable_classic_and_active_rule_requirements_are_unioned(self):
        for protected in (False, True):
            api, objects, reads = self.policy_api()
            objects[gate.API_ROOT + "/branches/main"]["protected"] = protected
            objects[gate.API_ROOT + "/rules/branches/main"] = [{"type": "required_status_checks",
                "parameters": {"required_status_checks": [{"context": "rules required"}]}}]
            objects[gate.API_ROOT + "/branches/main/protection/required_status_checks"] = {
                "contexts": ["classic context"], "checks": [{"context": "classic app check"}]}
            with self.subTest(protected=protected):
                self.assertEqual(gate.main_policy(api, {"source": R}),
                                 {"classic context", "classic app check", "rules required"})
            self.assertEqual(len(reads), 3)
        objects[gate.API_ROOT + "/rules/branches/main"] = []
        self.assertEqual(gate.main_policy(api, {"source": R}), {"classic context", "classic app check"})

    def test_protection_must_be_explicit_boolean_before_any_short_circuit(self):
        for protected in (None, 0, 1, "false", "", [], {}, "missing"):
            api, objects, reads = self.policy_api()
            branch = objects[gate.API_ROOT + "/branches/main"]
            if protected == "missing":
                del branch["protected"]
            else:
                branch["protected"] = protected
            with self.subTest(protected=protected), self.assertRaisesRegex(ValueError, "Unknown branch protection/source"):
                gate.main_policy(api, {"source": R})
            self.assertEqual(len(reads), 2)

    def test_unprotected_source_mismatch_is_not_no_policy(self):
        api, objects, reads = self.policy_api()
        objects[gate.API_ROOT + "/branches/main"]["commit"]["sha"] = "9" * 40
        with self.assertRaisesRegex(ValueError, "Unknown branch protection/source"):
            gate.main_policy(api, {"source": R})
        self.assertEqual(len(reads), 2)

    def test_metadata_403_or_404_is_never_no_policy(self):
        for suffix in ("/rules/branches/main", "/branches/main"):
            for status in (403, 404):
                api, objects, reads = self.policy_api()
                path = gate.API_ROOT + suffix
                objects[path] = gate.HTTPError("https://api.github.com" + path, status, "synthetic metadata denial", {}, None)
                with self.subTest(path=path, status=status), self.assertRaisesRegex(RuntimeError, "GitHub GET failed [(]" + str(status) + "[)]"):
                    gate.main_policy(api, {"source": R})
                self.assertEqual(reads[-1], path)
                self.assertNotIn(gate.API_ROOT + "/branches/main/protection/required_status_checks", reads)

    def test_only_an_empty_rules_array_can_short_circuit(self):
        for rules in (None, False, 0, "", {}, [None]):
            api, objects, reads = self.policy_api()
            objects[gate.API_ROOT + "/rules/branches/main"] = rules
            with self.subTest(rules=rules), self.assertRaisesRegex(RuntimeError, "GitHub GET failed [(]403[)]"):
                gate.main_policy(api, {"source": R})
            self.assertEqual(len(reads), 3)


if __name__ == "__main__":
    unittest.main()