#!/usr/bin/env python3
"""Fail-closed exact merged-source release gate; identity emitter for hosted test jobs."""
from __future__ import annotations

import argparse
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, HTTPRedirectHandler, build_opener
import zipfile

from cua_payload import strict_json, zip_members
import workspace_applicability as applicability

REPOSITORY = "lmaohhh/mercury-souffle"
REPOSITORY_ID = 1503297397
API_ROOT = f"/repos/{REPOSITORY}"
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
WORKSPACE = {"Workspace checks and tests (ubuntu-24.04)", "Workspace checks and tests (windows-2022)"}
# Frozen owner-required job names, not a prefix/matrix inference or server-policy substitute.
# PR54's nine workflows / 25 substantive jobs are mandatory for ALL required PRs.
CHECK_WORKFLOWS = {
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
    "Windows CUA 0.88.2 metadata only": ".github/workflows/cua-check.yml",
    "Matched CUA wrapper performance (windows-2022)": ".github/workflows/cua-wrapper-perf.yml",
}
MIGRATION_CHECKS = {"Windows CUA 0.88.2 metadata only"}
OPTIONAL_PERFORMANCE_CHECKS = {"Matched CUA wrapper performance (windows-2022)"}
SUBSTANTIVE = set(CHECK_WORKFLOWS) - MIGRATION_CHECKS - OPTIONAL_PERFORMANCE_CHECKS
NATIVE_TESTS = {name for name, path in CHECK_WORKFLOWS.items()
                if path not in {".github/workflows/security.yml", ".github/workflows/standards.yml"}}

# Only the already-recorded PR54 safety cancellations; never a general cancellation waiver.
# Source receipts: parent-d66ac9f6-hosted-run-binding.json / hosted-launch-checkpoint.json.
# Every use still needs explicit excluded_checks rows and current check/run/attempt/job readback.
HISTORICAL_HEAD = "d66ac9f66b11067d4431d9acf73a61d99ffe5599"
HISTORICAL_BASE = "5ecab718a83f4d8daafe37e7ac93b5d2ed2d19b6"
HISTORICAL_MERGE = "aefd73e97b35ac14609ce793649243578d1956ba"
HISTORICAL_REF = "feat/loop-guards-endpoint-protocol"
HISTORICAL_EXCLUSIONS = {
    52733230782: (".github/workflows/cachyos-v3.yml", "pull_request", {
        "Build and smoke CachyOS x86-64-v3 standalone", "Publish the matched Windows and CachyOS test assets"}),
    52733222704: (".github/workflows/desktop-regressions.yml", "push", {
        "Desktop focused regressions (ubuntu-24.04)",
        "Desktop focused regressions (windows-2022 desktop)",
        "Desktop focused regressions (windows-2022 code execution)"}),
}


def expected_workflow(name):
    return CHECK_WORKFLOWS.get(name)  # Unknown policy checks remain additional, never replacements.


def require(condition, message):
    if not condition:
        raise ValueError(message)


class NoTokenRedirect(HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, msg, headers, newurl):
        require(newurl.startswith("https://"), "Non-HTTPS API redirect")
        redirected = super().redirect_request(request, fp, code, msg, headers, newurl)
        if redirected:
            redirected.remove_header("Authorization")
        return redirected


class Api:
    """Only the workflow's existing GITHUB_TOKEN. No retries or ambiguous-write replay."""
    def __init__(self):
        self.token = os.environ.get("GH_TOKEN", "")
        require(bool(self.token) and os.environ.get("GITHUB_ACTIONS") == "true", "Hosted existing token required")
        self.opener = build_opener(NoTokenRedirect())

    def request(self, method, path, data=None, *, missing=False, maximum=4 * 1024 * 1024):
        require(path == API_ROOT or path.startswith(API_ROOT + "/") or path.startswith("/repositories/1503297397/"), "API scope escape")
        request = Request("https://api.github.com" + path, method=method,
            data=None if data is None else json.dumps(data).encode(),
            headers={"Authorization": f"Bearer {self.token}", "Accept": "application/vnd.github+json",
                     "Content-Type": "application/json", "X-GitHub-Api-Version": "2022-11-28"})
        try:
            with self.opener.open(request, timeout=30) as response:
                raw = response.read(maximum + 1)
        except HTTPError as error:
            if missing and error.code == 404:
                return None
            raise RuntimeError(f"GitHub {method} failed ({error.code}); reconcile exact target before retry") from None
        require(len(raw) <= maximum, "Oversized API response")
        return strict_json(raw) if raw else None

    def get(self, path, **kwargs):
        return self.request("GET", path, **kwargs)

    def pages(self, path, key=None):
        rows = []
        for page in range(1, 101):
            data = self.get(path + ("&" if "?" in path else "?") + urlencode(dict(per_page=100, page=page)))
            batch = data if key is None else data[key]
            require(isinstance(batch, list), "Invalid paginated collection")
            rows.extend(batch)
            if len(batch) < 100:
                if key and "total_count" in data:
                    require(len(rows) == data["total_count"], "Incomplete paginated collection")
                return rows
        raise ValueError("Collection exceeded bounded complete pagination")

    def download(self, path, *, maximum, expected=None):
        require(path.startswith(API_ROOT + "/"), "Download API scope escape")
        # Actions redirects require the API media type even for a ZIP or plain-text log.
        media = "application/vnd.github+json" if path.startswith(API_ROOT + "/actions/") else "application/octet-stream"
        request = Request("https://api.github.com" + path,
            headers={"Authorization": f"Bearer {self.token}", "Accept": media})
        with self.opener.open(request, timeout=60) as response:
            data = response.read(maximum + 1)
        require(0 < len(data) <= maximum, "Missing/oversized hosted download")
        if expected:
            require(DIGEST.fullmatch(expected) is not None and "sha256:" + hashlib.sha256(data).hexdigest() == expected,
                    "Hosted download digest mismatch")
        return data

    def upload(self, release_id, name, data):
        require(type(release_id) is int and release_id > 0 and "/" not in name, "Invalid upload identity")
        request = Request(f"https://uploads.github.com{API_ROOT}/releases/{release_id}/assets?" + urlencode({"name": name}),
            data=data, method="POST", headers={"Authorization": f"Bearer {self.token}",
                                             "Content-Type": "application/octet-stream"})
        with self.opener.open(request, timeout=120) as response:
            raw = response.read(1024 * 1024 + 1)
        require(len(raw) <= 1024 * 1024, "Oversized upload response")
        return strict_json(raw)


class ValidationReads:
    """Read-through JSON snapshots for ONE validation, never a publication phase."""
    def __init__(self, api):
        self.api = api
        self.cache = {}

    def _read(self, method, args, kwargs):
        # Preserve omitted flags and value types (notably bool versus int limits).
        key = (method, args, tuple((name, type(value), value) for name, value in sorted(kwargs.items())))
        if key not in self.cache:
            value = getattr(self.api, method)(*args, **kwargs)
            # Capacity limits reuse only, not acceptance. Errors never enter the cache.
            if len(self.cache) >= 512:
                return copy.deepcopy(value)
            self.cache[key] = copy.deepcopy(value)
        return copy.deepcopy(self.cache[key])

    def get(self, path, **kwargs):
        # The initial and terminal main fences must be independent live reads.
        if path == f"{API_ROOT}/git/ref/heads/main":
            return copy.deepcopy(self.api.get(path, **kwargs))
        return self._read("get", (path,), kwargs)

    def pages(self, path, key=None):
        return self._read("pages", (path, key), {})

    def download(self, path, **kwargs):
        return self.api.download(path, **kwargs)

    def request(self, *args, **kwargs):
        return self.api.request(*args, **kwargs)

    def upload(self, *args, **kwargs):
        return self.api.upload(*args, **kwargs)


def commit(api, sha):
    require(isinstance(sha, str) and SHA.fullmatch(sha) is not None, "Expected exact commit SHA")
    obj = api.get(f"{API_ROOT}/git/commits/{sha}")
    require(obj["sha"] == sha and SHA.fullmatch(obj["tree"]["sha"]) is not None, "Commit identity mismatch")
    return obj


def identity() -> dict:
    def git(*args):
        return subprocess.check_output(["git", *args], text=True).strip()
    event = strict_json(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes())
    pr = event.get("pull_request", {})
    return dict(commit=git("rev-parse", "HEAD"), tree=git("rev-parse", "HEAD^{tree}"),
                parents=git("show", "-s", "--format=%P", "HEAD").split(),
                event_head=pr.get("head", {}).get("sha", os.environ["GITHUB_SHA"]),
                base=pr.get("base", {}).get("sha"), repository_id=int(os.environ["GITHUB_REPOSITORY_ID"]),
                run_id=int(os.environ["GITHUB_RUN_ID"]), run_attempt=int(os.environ["GITHUB_RUN_ATTEMPT"]),
                workflow_ref=os.environ["GITHUB_WORKFLOW_REF"], job=os.environ["GITHUB_JOB"])


def checkout_from_log(data: bytes) -> str:
    text = data.decode("utf-8", errors="strict")
    pattern = r'(?m)^[^\r\n]*\[command\][^\r\n]*git(?:\.exe)?"? log -1 --format=%H\r?\n(?:[0-9TZ:.\-]+ )?([0-9a-f]{40})\r?$'
    matches = re.findall(pattern, text)
    require(len(matches) == 1, "Missing/ambiguous exact checkout commit in job log")
    return matches[0]


def require_head_association(run, pr):
    """An explicit head's parents do not identify the base of the PR event."""
    links = run.get("pull_requests")
    require(isinstance(links, list) and len(links) == 1, "Missing or ambiguous PR-head run association")
    link = links[0]
    require(isinstance(link, dict) and type(link.get("number")) is int and link["number"] == pr["number"],
            "Wrong PR-head run association: number")
    for side in ("head", "base"):
        part = link.get(side)
        require(isinstance(part, dict) and part.get("sha") == pr[side]["sha"]
                and ("ref" not in part or part["ref"] == pr[side]["ref"])
                and isinstance(part.get("repo"), dict) and type(part["repo"].get("id")) is int
                and part["repo"]["id"] == REPOSITORY_ID, f"Wrong PR-head run association: {side}")


def test_identity(api, row, run, pr, expected_tree, merge, job, *, workspace_contract=False, local_toolchain=None):
    job_log = None
    workflow_ref = (f"refs/pull/{pr['number']}/merge" if run["event"] == "pull_request"
                    else f"refs/heads/{pr['head']['ref']}")
    if "artifact_id" in row:
        artifact = api.get(f"{API_ROOT}/actions/artifacts/{row['artifact_id']}")
        require(artifact["id"] == row["artifact_id"] and artifact["expired"] is False
                and artifact["workflow_run"]["id"] == run["id"]
                and artifact["digest"] == row["artifact_digest"]
                and artifact["name"] == row["artifact_name"], "Test identity artifact mismatch")
        raw = api.download(f"{API_ROOT}/actions/artifacts/{artifact['id']}/zip", maximum=1024 * 1024,
                           expected=row["artifact_digest"])
        with zipfile.ZipFile(io.BytesIO(raw)) as archive:
            members = zip_members(archive)
            require(set(members) == {"source-identity.json"} and members["source-identity.json"].file_size <= 65536,
                    "Unexpected test identity artifact layout")
            proof = strict_json(archive.read("source-identity.json"))
        require(proof["repository_id"] == REPOSITORY_ID and proof["run_id"] == run["id"]
                and proof["run_attempt"] == run["run_attempt"] and proof["event_head"] == pr["head"]["sha"]
                and proof["workflow_ref"] == f"{REPOSITORY}/{row['workflow']}@{workflow_ref}"
                and proof["job"] == row["job"], "Test source/run/job proof mismatch")
        claimed_base = proof.get("base")
    else:
        # Existing completed checks need not be re-run merely to add an artifact emitter.
        # Parse only the uniquely logged final checkout SHA from the exact successful check job.
        raw = api.download(f"{API_ROOT}/actions/jobs/{job['id']}/logs", maximum=8 * 1024 * 1024)
        job_log = raw
        actual = checkout_from_log(raw)
        require(actual == row["test_commit"], "Actual checkout log differs from reviewed test commit")
        tested = commit(api, actual)
        claimed_base = row.get("test_base")
        proof = dict(commit=actual, tree=tested["tree"]["sha"],
                     parents=[p["sha"] for p in tested["parents"]])
    tested = commit(api, proof["commit"])
    require(proof["tree"] == tested["tree"]["sha"] == expected_tree, "Tests did not exercise exact integrated tree")
    parents = [p["sha"] for p in tested["parents"]]
    require(proof["parents"] == parents, "Tested commit parent proof mismatch")
    base = merge["parents"][0]["sha"]
    require(claimed_base == pr["base"]["sha"] == base, "Integration changed the tested base")
    # Classify the actual checkout (log or artifact), not the workflow name or a row hint.
    is_head = proof["commit"] == pr["head"]["sha"]
    if is_head and run["event"] == "pull_request":
        require_head_association(run, pr)
    require(is_head or parents == [base, pr["head"]["sha"]], "Wrong tested merge parents")
    require(run["event"] != "workflow_dispatch" or is_head,
            "Manual check did not test the exact reviewed head")
    if workspace_contract:
        if job_log is None:
            job_log = api.download(f"{API_ROOT}/actions/jobs/{job['id']}/logs", maximum=8 * 1024 * 1024)
        expected = dict(commit=proof["commit"], tree=expected_tree, parents=parents,
            event_head=pr["head"]["sha"], base=base, repository_id=REPOSITORY_ID,
            run_id=run["id"], run_attempt=run["run_attempt"],
            workflow_ref=f"{REPOSITORY}/{row['workflow']}@{workflow_ref}", job="workspace")
        contract = applicability.parse_contract(job_log, expected)
        if local_toolchain is not None:
            applicability.compare_toolchain(contract, local_toolchain)


def check_run_identity(run, row, check, pr, *, conclusion, event):
    require(run["id"] == row["run_id"] and run["run_attempt"] == row["attempt"]
            and run["path"] == row["workflow"] and run["event"] == event
            and run["head_sha"] == pr["head"]["sha"] and run["head_branch"] == pr["head"]["ref"]
            and run["repository"]["id"] == REPOSITORY_ID and run["head_repository"]["id"] == REPOSITORY_ID
            and run["status"] == "completed" and run["conclusion"] == conclusion
            and run["check_suite_id"] == check["check_suite"]["id"], "Check workflow run identity mismatch")


def check_job(api, row, run, *, conclusion):
    jobs = api.pages(f"{API_ROOT}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", "jobs")
    url = f"https://api.github.com{API_ROOT}/check-runs/{row['check_id']}"
    jobs = [j for j in jobs if j["check_run_url"] == url]
    require(len(jobs) == 1 and jobs[0]["name"] == row["name"] and jobs[0]["status"] == "completed"
            and jobs[0]["conclusion"] == conclusion and jobs[0]["run_id"] == run["id"]
            and jobs[0]["head_sha"] == run["head_sha"], "Wrong successful test job/check identity")
    return jobs[0]


def excluded_checks(api, rows, actual, pr, selected, policy_names):
    """Allow only five historically excluded jobs, never a required PR check or unknown failure."""
    excluded = set()
    for row in rows:
        require(pr["number"] == row["pr"] == 54 and pr["head"]["sha"] == row["head_sha"] == HISTORICAL_HEAD
                and pr["base"]["sha"] == HISTORICAL_BASE and pr["merge_commit_sha"] == HISTORICAL_MERGE
                and pr["head"]["ref"] == HISTORICAL_REF and row["attempt"] == 1
                and row["run_id"] in HISTORICAL_EXCLUSIONS, "Unrecognized historical exclusion identity")
        path, event, names = HISTORICAL_EXCLUSIONS[row["run_id"]]
        require(row["workflow"] == path and row["event"] == event and row["name"] in names,
                "Historical exclusion path/event/job mismatch")
        require(row["check_id"] not in excluded and all(r["check_id"] != row["check_id"] for r in selected),
                "Duplicate/selected check cannot be excluded")
        if event == "push":
            # The required PR Desktop check has independently passed ALL checks above, including checkout.
            replacement = [r for r in selected if r["name"] == row["name"]]
            require(len(replacement) == 1 and replacement[0]["run_id"] == 52733230754
                    and replacement[0].get("event", "pull_request") == "pull_request",
                    "Duplicate push exclusion needs exact successful required PR Desktop job")
        else:
            require(row["name"] not in policy_names and row["name"] not in SUBSTANTIVE | MIGRATION_CHECKS,
                    "Applicable required check cannot be excluded")
        found = [c for c in actual if c["id"] == row["check_id"] and c["name"] == row["name"]]
        require(len(found) == 1, "Historical exclusion is not a current head check")
        check = found[0]
        require(check["head_sha"] == HISTORICAL_HEAD and check["status"] == "completed"
                and check["conclusion"] == "cancelled" and check["app"]["slug"] == "github-actions",
                "Historical exclusion is not the exact cancelled Actions check")
        run = api.get(f"{API_ROOT}/actions/runs/{row['run_id']}")
        check_run_identity(run, row, check, pr, conclusion="cancelled", event=event)
        check_job(api, row, run, conclusion="cancelled")
        excluded.add(row["check_id"])
    return excluded


def deferred_performance_checks(api, actual, pr, selected, policy_names):
    """Recognize unselected optional runs, not successful tests or a name-only waiver."""
    names = OPTIONAL_PERFORMANCE_CHECKS - policy_names - {row["name"] for row in selected}
    deferred = []
    for current in actual:
        name = current.get("name")
        if name not in names or (current["status"] == "completed"
                                  and current["conclusion"] in ("success", "skipped", "neutral")):
            continue
        check_id = current.get("id")
        require(type(check_id) is int and check_id > 0
                and sum(c.get("id") == check_id for c in actual) == 1
                and sum(c.get("name") == name for c in actual) == 1,
                "Ambiguous optional performance check identity")
        # Discover identity through exact repository API readback, never a proof-supplied run ID.
        check = api.get(f"{API_ROOT}/check-runs/{check_id}")
        require(isinstance(check, dict) and type(check.get("id")) is int
                and all(check.get(key) == current.get(key)
                        for key in ("id", "name", "head_sha", "details_url"))
                and check.get("head_sha") == pr["head"]["sha"]
                and isinstance(check.get("app"), dict) and isinstance(current.get("app"), dict)
                and check["app"].get("slug") == current["app"].get("slug") == "github-actions"
                and type(current["app"].get("id")) is int
                and type(check["app"].get("id")) is int
                and check["app"]["id"] == current.get("app", {}).get("id") == 15368,
                "Untrusted optional performance check readback")
        require(isinstance(check.get("check_suite"), dict) and isinstance(current.get("check_suite"), dict),
                "Missing optional performance check suite")
        suite_id = check["check_suite"].get("id")
        require(type(suite_id) is int and suite_id > 0
                and type(current.get("check_suite", {}).get("id")) is int
                and suite_id == current["check_suite"]["id"], "Optional performance suite mismatch")
        suite = api.get(f"{API_ROOT}/check-suites/{suite_id}")
        require(isinstance(suite, dict) and type(suite.get("id")) is int and suite["id"] == suite_id
                and suite.get("head_sha") == pr["head"]["sha"]
                and isinstance(suite.get("app"), dict) and suite["app"].get("slug") == "github-actions"
                and type(suite.get("app", {}).get("id")) is int and suite["app"]["id"] == 15368,
                "Untrusted optional performance suite readback")
        runs = api.pages(f"{API_ROOT}/actions/runs?check_suite_id={suite_id}", "workflow_runs")
        require(len(runs) == 1 and isinstance(runs[0], dict)
                and type(runs[0].get("id")) is int and runs[0]["id"] > 0,
                "Missing/ambiguous optional performance suite run")
        run_id = runs[0]["id"]
        run = api.get(f"{API_ROOT}/actions/runs/{run_id}")
        require(isinstance(run, dict) and type(run.get("id")) is int and run["id"] == run_id
                and type(run.get("run_attempt")) is int and run["run_attempt"] > 0
                and run.get("path") == CHECK_WORKFLOWS[name]
                and run.get("event") in ("pull_request", "workflow_dispatch")
                and run.get("head_sha") == pr["head"]["sha"] and run.get("head_branch") == pr["head"]["ref"]
                and type(run.get("check_suite_id")) is int and run["check_suite_id"] == suite_id
                and type(runs[0].get("check_suite_id")) is int and runs[0]["check_suite_id"] == suite_id
                and type(runs[0].get("run_attempt")) is int and runs[0]["run_attempt"] == run["run_attempt"],
                "Optional performance workflow run identity mismatch")
        for key in ("repository", "head_repository"):
            repository = run.get(key)
            require(isinstance(repository, dict) and type(repository.get("id")) is int
                    and repository["id"] == REPOSITORY_ID and repository.get("full_name") == REPOSITORY,
                    "Untrusted optional performance repository")
        jobs = api.pages(f"{API_ROOT}/actions/runs/{run_id}/attempts/{run['run_attempt']}/jobs", "jobs")
        check_url = f"https://api.github.com{API_ROOT}/check-runs/{check_id}"
        require(all(isinstance(job, dict) for job in jobs), "Malformed optional performance jobs")
        matched = [job for job in jobs if job.get("check_run_url") == check_url]
        require(len(matched) == 1 and sum(job.get("name") == name for job in jobs) == 1,
                "Missing/ambiguous optional performance job/check identity")
        job = matched[0]
        require(type(job.get("id")) is int and job["id"] > 0
                and sum(item.get("id") == job["id"] for item in jobs) == 1
                and job.get("name") == name and type(job.get("run_id")) is int and job["run_id"] == run_id
                and type(job.get("run_attempt")) is int and job["run_attempt"] == run["run_attempt"]
                and job.get("head_sha") == pr["head"]["sha"]
                and job.get("html_url") == check.get("details_url")
                    == f"https://github.com/{REPOSITORY}/actions/runs/{run_id}/job/{job['id']}",
                "Optional performance job/run/attempt/URL mismatch")
        # No completion, success or measured-checkout inference: retain the failed/pending history.
        deferred.append(dict(pr=pr["number"], name=name, workflow=run["path"], check_id=check_id,
            run_id=run_id, attempt=run["run_attempt"], job_id=job["id"],
            status=check["status"], conclusion=check["conclusion"]))
    return deferred


def reviewed_dependencies(proof):
    """Roles are supplied reviewed identities, never task labels or PR-number order."""
    require(isinstance(proof, dict), "Expected release proof object")
    roles = (("pr54", 54, proof.get("pr54_head")),
             ("migration", proof.get("migration_pr"), proof.get("migration_head")),
             ("compaction", proof.get("compaction_pr"), proof.get("compaction_head")))
    # Agent integration treatment: an explicitly reviewed later PR may be the final source.
    # It supplements, never replaces, either original migration/compaction identity.
    if "integration_pr" in proof or "integration_head" in proof:
        roles += (("integration", proof.get("integration_pr"), proof.get("integration_head")),)
    for role, number, reviewed in roles:
        # Preserve the historical PR54 floor, never order the two new roles against one another.
        require(type(number) is int and (role == "pr54" or number > 54),
                f"Expected actual distinct {role} PR number")
        require(isinstance(reviewed, str) and SHA.fullmatch(reviewed) is not None,
                f"Expected exact {role} reviewed head")
    require(len({number for _, number, _ in roles}) == len(roles), "Distinct required PR roles are mandatory")
    require(len({reviewed for _, _, reviewed in roles}) == len(roles), "Distinct reviewed role heads are mandatory")
    return roles


def merged_dependencies(api, proof, roles):
    """Bind every required merge; only a checked required integration may ship."""
    dependencies = []
    for role, number, reviewed in roles:
        pr = api.get(f"{API_ROOT}/pulls/{number}")
        require(type(pr["number"]) is int and pr["number"] == number and pr["state"] == "closed"
                and pr["merged"] is True and pr["merged_at"]
                and pr["base"]["ref"] == "main" and pr["base"]["repo"]["id"] == REPOSITORY_ID
                and pr["head"]["repo"]["id"] == REPOSITORY_ID and pr["head"]["sha"] == reviewed,
                "PR is not the reviewed trusted merged source")
        merge = commit(api, pr["merge_commit_sha"])
        ancestry = api.get(f"{API_ROOT}/compare/{merge['sha']}...{proof['source']}")
        require(ancestry["status"] in ("ahead", "identical")
                and ancestry["merge_base_commit"]["sha"] == merge["sha"], f"{role} merge is not integrated")
        dependencies.append((role, pr, merge))
    require(len({merge["sha"] for _, _, merge in dependencies}) == len(roles), "Distinct merged PR identities are mandatory")
    final_roles = {"integration"} if any(role == "integration" for role, _, _ in roles) else {"migration", "compaction"}
    require(any(role in final_roles and merge["sha"] == proof["source"] and merge["tree"]["sha"] == proof["tree"]
                for role, _, merge in dependencies), "Release is not exact checked final integration")
    for role, pr, merge in dependencies:
        # A single-parent integration still has to match the tested base and tree below.
        # A real merge must not contradict the reviewed second parent.
        parents = [p["sha"] for p in merge["parents"]]
        base = pr["base"]["sha"]
        require(isinstance(base, str) and SHA.fullmatch(base) is not None
                and parents in ([base], [base, pr["head"]["sha"]]), "Unexpected integration merge parents")
    return dependencies


def main_policy(api, proof):
    # Applicable server-side requirements must be represented. Permission failures remain blocking.
    rules = api.get(f"{API_ROOT}/rules/branches/main")
    branch = api.get(f"{API_ROOT}/branches/main")
    require(type(branch.get("protected")) is bool and branch["commit"]["sha"] == proof["source"], "Unknown branch protection/source identity")
    # An explicitly unprotected branch with no active rules needs no Administration-only read.
    if branch["protected"] is False and rules == []:
        return set()
    protection = api.get(f"{API_ROOT}/branches/main/protection/required_status_checks", missing=True)
    # An ambiguous 404 on a protected branch is NOT evidence that no check policy exists.
    require(protection is not None or (branch["protected"] is False and rules == []),
            "Required-check policy unreadable/ambiguous; parent must resolve without new credentials")
    policy_names = set((protection or {}).get("contexts", []))
    policy_names.update(c["context"] for c in (protection or {}).get("checks", []))
    for rule in rules:
        if rule["type"] == "required_status_checks":
            policy_names.update(c["context"] for c in rule["parameters"]["required_status_checks"])
    return policy_names


def validate_selected_check(api, row, actual, pr, merge, *, workspace_contract=False, local_toolchain=None):
    reviewed, expected_tree = pr["head"]["sha"], merge["tree"]["sha"]
    workflow = expected_workflow(row["name"])
    require(workflow is None or row["workflow"] == workflow, "Wrong required-check workflow path")
    found = [c for c in actual if c["id"] == row["check_id"] and c["name"] == row["name"]]
    require(len(found) == 1, "Check ID/name is not current head's latest check")
    check = found[0]
    require(check["head_sha"] == reviewed and check["status"] == "completed" and check["conclusion"] == "success"
            and check["app"]["slug"] == "github-actions", "Selected check is not substantive success")
    run = api.get(f"{API_ROOT}/actions/runs/{row['run_id']}")
    event = row.get("event", "pull_request")
    require(event == "pull_request" or
            (event == "workflow_dispatch" and workflow in {
                ".github/workflows/discord-delivery.yml", ".github/workflows/cua-wrapper-perf.yml",
                ".github/workflows/desktop-regressions.yml", ".github/workflows/native-catalog.yml",
                ".github/workflows/responses-deadline.yml", ".github/workflows/terminal-resolve.yml",
                ".github/workflows/turn-publication.yml"}),
            "Untrusted selected check event")
    check_run_identity(run, row, check, pr, conclusion="success", event=event)
    job = check_job(api, row, run, conclusion="success")
    # Every native focused/payload/perf job needs actual checkout/tree proof, not run.head_sha inference.
    if row["name"] in NATIVE_TESTS:
        test_identity(api, row, run, pr, expected_tree, merge, job,
                      workspace_contract=workspace_contract, local_toolchain=local_toolchain)


def validate_gate(api, proof, context, *, include_dependencies=False, match_workspace_toolchain=False):
    api = ValidationReads(api)
    roles = reviewed_dependencies(proof)
    require(context == dict(repository=REPOSITORY, repository_id=REPOSITORY_ID, event="workflow_dispatch",
                            ref="refs/heads/main", sha=proof["source"]), "Production requires exact trusted main dispatch")
    repository = api.get(API_ROOT)
    require(repository["id"] == REPOSITORY_ID and repository["full_name"] == REPOSITORY
            and repository["default_branch"] == "main", "Wrong repository identity")
    local_toolchain = applicability.record_toolchain() if match_workspace_toolchain else None
    source = commit(api, proof["source"])
    require(source["tree"]["sha"] == proof["tree"], "Release source tree mismatch")
    main = api.get(f"{API_ROOT}/git/ref/heads/main")
    require(main["object"]["type"] == "commit" and main["object"]["sha"] == proof["source"], "Main moved from exact release revision")
    policy_names = main_policy(api, proof)
    dependencies = merged_dependencies(api, proof, roles)
    checks = proof["checks"]
    require(isinstance(checks, list) and 0 < len(checks) <= 200, "Missing/bounded check inventory required")
    exclusions = proof.get("excluded_checks", [])
    require(isinstance(exclusions, list) and len(exclusions) <= 5, "Unbounded historical exclusions")
    require(all(type(row["pr"]) is int for row in checks + exclusions), "Expected exact check PR numbers")
    seen_exclusions = set()
    seen = set()
    for role, pr, merge in dependencies:
        number, reviewed = pr["number"], pr["head"]["sha"]
        actual = api.pages(f"{API_ROOT}/commits/{reviewed}/check-runs?filter=latest", "check_runs")
        statuses = api.pages(f"{API_ROOT}/commits/{reviewed}/statuses")
        latest_status = {}
        for status in statuses:
            latest_status.setdefault(status["context"], status)
        require(all(s["state"] == "success" for s in latest_status.values()), "Current head has failed/pending statuses")
        rows = [r for r in checks if r["pr"] == number]
        required = SUBSTANTIVE | policy_names
        if role == "migration":
            required |= MIGRATION_CHECKS
        require(required <= {r["name"] for r in rows}, "Missing substantive/applicable required check proof")
        for row in rows:
            require((number, row["name"]) not in seen, "Duplicate check proof")
            seen.add((number, row["name"]))
            final_windows = (merge["sha"] == proof["source"]
                             and row["name"] == applicability.WINDOWS_JOB_NAME)
            validate_selected_check(api, row, actual, pr, merge,
                                    workspace_contract=final_windows, local_toolchain=local_toolchain)
        omitted = [r for r in exclusions if r["pr"] == number]
        allowed = excluded_checks(api, omitted, actual, pr, rows, policy_names)
        seen_exclusions.update((number, check_id) for check_id in allowed)
        optional = deferred_performance_checks(api, actual, pr, rows, policy_names)
        deferred_ids = {row["check_id"] for row in optional}
        require(all((c["status"] == "completed" and (c["conclusion"] in ("success", "skipped", "neutral")
                    or c["id"] in allowed)) or c["id"] in deferred_ids for c in actual),
                "Current head has incomplete/failing checks")
    require(len(seen) == len(checks), "Unrecognized PR/check proof rows")
    require(len(seen_exclusions) == len(exclusions), "Unrecognized/duplicate historical exclusion rows")
    require(api.get(f"{API_ROOT}/git/ref/heads/main")["object"]["sha"] == proof["source"], "Main changed during gate")
    result = {"commit": proof["source"], "tree": proof["tree"]}
    if include_dependencies:
        # Compatibility return remains commit/tree; publisher requests validated display data.
        result["dependencies"] = {role: {"pr": pr["number"], "reviewed_head": pr["head"]["sha"], "merge": merge["sha"]}
                                  for role, pr, merge in dependencies}
    return result


def release_proof_bytes():
    """Use exact dispatch-input bytes without a Windows-sized environment value.

    Legacy explicit environment input remains supported. Production workflows
    leave it unset and use the runner's trusted event file instead.
    """
    raw = os.environ.get("RELEASE_GATE_JSON")
    if raw is None:
        event = strict_json(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes())
        require(isinstance(event, dict) and isinstance(event.get("inputs"), dict), "Missing dispatch proof input")
        raw = event["inputs"].get("release_gate_json")
    require(isinstance(raw, str), "Expected exact release-gate JSON text")
    return raw.encode("utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("identity", "workspace-inputs", "workspace", "gate"))
    parser.add_argument("--match-workspace-toolchain", action="store_true",
                        help="Windows preproduction: compare updated stable with final PR evidence")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.action == "workspace-inputs":
            require(not args.match_workspace_toolchain, "Input validation does not compare compilers")
            applicability.validate_build_inputs()
            result = {"workspace_inputs": "supported"}
        elif args.action in ("identity", "workspace"):
            require(not args.match_workspace_toolchain, "Toolchain comparison belongs to the Windows gate")
            result = identity()
            if args.action == "workspace":
                applicability.validate_build_inputs()
                print(applicability.emit_contract(result), flush=True)
        else:
            proof = strict_json(release_proof_bytes())
            context = dict(repository=os.environ["GITHUB_REPOSITORY"], repository_id=int(os.environ["GITHUB_REPOSITORY_ID"]),
                           event=os.environ["GITHUB_EVENT_NAME"], ref=os.environ["GITHUB_REF"], sha=os.environ["GITHUB_SHA"])
            if args.match_workspace_toolchain:
                applicability.validate_build_inputs()
            result = validate_gate(Api(), proof, context, match_workspace_toolchain=args.match_workspace_toolchain)
            with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8", newline="\n") as output:
                output.writelines(f"{key}={value}\n" for key, value in result.items())
        with args.output.open("x", encoding="utf-8", newline="\n") as output:
            output.write(json.dumps(result, indent=2) + "\n")
    except (OSError, ValueError, KeyError, RuntimeError) as error:
        parser.exit(1, f"Release gate failed closed: {error}\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()