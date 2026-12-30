#!/usr/bin/env python3
"""Fail-closed exact merged-source release gate; identity emitter for hosted test jobs."""
from __future__ import annotations

import argparse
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

REPOSITORY = "lmaohhh/mercury-souffle"
REPOSITORY_ID = 1503297397
API_ROOT = f"/repos/{REPOSITORY}"
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")
WORKSPACE = {"Workspace checks and tests (ubuntu-24.04)", "Workspace checks and tests (windows-2022)"}
SUBSTANTIVE = WORKSPACE | {"Documentation and crate direction", "Rust source boundaries", "dependencies",
                         "supply-chain", "secrets", "commit-identity", "workflows"}


def expected_workflow(name):
    if name in WORKSPACE:
        return ".github/workflows/pr-check-tests.yml"
    if name in {"Documentation and crate direction", "Rust source boundaries"}:
        return ".github/workflows/standards.yml"
    if name in {"dependencies", "supply-chain", "secrets", "commit-identity", "workflows"} or name.startswith("codeql ("):
        return ".github/workflows/security.yml"
    if name == "Windows CUA 0.88.2 metadata only":
        return ".github/workflows/cua-check.yml"
    return None  # Additional parent-reviewed focused checks retain explicit run/path/check IDs.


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
        request = Request("https://api.github.com" + path,
            headers={"Authorization": f"Bearer {self.token}", "Accept": "application/octet-stream"})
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


def test_identity(api, row, run, pr, expected_tree, merge, job):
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
                and proof["workflow_ref"] == f"{REPOSITORY}/{row['workflow']}@refs/pull/{pr['number']}/merge"
                and proof["job"] == row["job"], "Test source/run/job proof mismatch")
    else:
        # Existing completed checks need not be re-run merely to add an artifact emitter.
        # Parse only the uniquely logged final checkout SHA from the exact successful check job.
        raw = api.download(f"{API_ROOT}/actions/jobs/{job['id']}/logs", maximum=8 * 1024 * 1024)
        actual = checkout_from_log(raw)
        require(actual == row["test_commit"], "Actual checkout log differs from reviewed test commit")
        tested = commit(api, actual)
        proof = dict(commit=actual, tree=tested["tree"]["sha"], base=row["test_base"],
                     parents=[p["sha"] for p in tested["parents"]])
    tested = commit(api, proof["commit"])
    require(proof["tree"] == tested["tree"]["sha"] == expected_tree, "Tests did not exercise exact integrated tree")
    parents = [p["sha"] for p in tested["parents"]]
    require(proof["parents"] == parents == [proof["base"], pr["head"]["sha"]], "Wrong tested merge parents")
    require(merge["parents"][0]["sha"] == proof["base"], "Integration changed the tested base")


def validate_gate(api, proof, context):
    require(context == dict(repository=REPOSITORY, repository_id=REPOSITORY_ID, event="workflow_dispatch",
                            ref="refs/heads/main", sha=proof["source"]), "Production requires exact trusted main dispatch")
    require(type(proof["migration_pr"]) is int and proof["migration_pr"] > 54, "Expected actual migration PR number")
    require(proof["migration_pr"] != 54, "Migration PR and dependency PR must differ")
    repository = api.get(API_ROOT)
    require(repository["id"] == REPOSITORY_ID and repository["full_name"] == REPOSITORY
            and repository["default_branch"] == "main", "Wrong repository identity")
    source = commit(api, proof["source"])
    require(source["tree"]["sha"] == proof["tree"], "Release source tree mismatch")
    main = api.get(f"{API_ROOT}/git/ref/heads/main")
    require(main["object"]["type"] == "commit" and main["object"]["sha"] == proof["source"], "Main moved from exact release revision")
    # Applicable server-side requirements must be represented. Permission failures remain blocking.
    rules = api.get(f"{API_ROOT}/rules/branches/main")
    branch = api.get(f"{API_ROOT}/branches/main")
    require(type(branch.get("protected")) is bool and branch["commit"]["sha"] == proof["source"], "Unknown branch protection/source identity")
    protection = api.get(f"{API_ROOT}/branches/main/protection/required_status_checks", missing=True)
    # An ambiguous 404 on a protected branch is NOT evidence that no check policy exists.
    require(protection is not None or (branch["protected"] is False and rules == []),
            "Required-check policy unreadable/ambiguous; parent must resolve without new credentials")
    policy_names = set((protection or {}).get("contexts", []))
    policy_names.update(c["context"] for c in (protection or {}).get("checks", []))
    for rule in rules:
        if rule["type"] == "required_status_checks":
            policy_names.update(c["context"] for c in rule["parameters"]["required_status_checks"])
    dependency = api.get(f"{API_ROOT}/pulls/54")
    ancestry = api.get(f"{API_ROOT}/compare/{dependency['merge_commit_sha']}...{proof['source']}")
    require(ancestry["status"] in ("ahead", "identical")
            and ancestry["merge_base_commit"]["sha"] == dependency["merge_commit_sha"], "PR54 merge is not integrated")
    checks = proof["checks"]
    require(isinstance(checks, list) and 0 < len(checks) <= 200, "Missing/bounded check inventory required")
    seen = set()
    for number, reviewed in ((54, proof["pr54_head"]), (proof["migration_pr"], proof["migration_head"])):
        pr = api.get(f"{API_ROOT}/pulls/{number}")
        require(pr["number"] == number and pr["state"] == "closed" and pr["merged"] is True and pr["merged_at"]
                and pr["base"]["ref"] == "main" and pr["base"]["repo"]["id"] == REPOSITORY_ID
                and pr["head"]["repo"]["id"] == REPOSITORY_ID and pr["head"]["sha"] == reviewed,
                "PR is not the reviewed trusted merged source")
        merge = commit(api, pr["merge_commit_sha"])
        expected_tree = merge["tree"]["sha"]
        if number != 54:
            require(pr["merge_commit_sha"] == proof["source"] and expected_tree == proof["tree"], "Release is not exact migration merge")
        actual = api.pages(f"{API_ROOT}/commits/{reviewed}/check-runs?filter=latest", "check_runs")
        statuses = api.pages(f"{API_ROOT}/commits/{reviewed}/statuses")
        require(all(c["status"] == "completed" and c["conclusion"] in ("success", "skipped", "neutral") for c in actual),
                "Current head has incomplete/failing checks")
        latest_status = {}
        for status in statuses:
            latest_status.setdefault(status["context"], status)
        require(all(s["state"] == "success" for s in latest_status.values()), "Current head has failed/pending statuses")
        rows = [r for r in checks if r["pr"] == number]
        required = SUBSTANTIVE | policy_names
        if number != 54:
            required |= {"Windows CUA 0.88.2 metadata only"}
        require(required <= {r["name"] for r in rows}, "Missing substantive/applicable required check proof")
        for row in rows:
            require((number, row["name"]) not in seen, "Duplicate check proof")
            seen.add((number, row["name"]))
            workflow = expected_workflow(row["name"])
            require(workflow is None or row["workflow"] == workflow, "Wrong required-check workflow path")
            found = [c for c in actual if c["id"] == row["check_id"] and c["name"] == row["name"]]
            require(len(found) == 1, "Check ID/name is not current head's latest check")
            check = found[0]
            require(check["head_sha"] == reviewed and check["status"] == "completed" and check["conclusion"] == "success"
                    and check["app"]["slug"] == "github-actions", "Selected check is not substantive success")
            run = api.get(f"{API_ROOT}/actions/runs/{row['run_id']}")
            require(run["id"] == row["run_id"] and run["run_attempt"] == row["attempt"]
                    and run["path"] == row["workflow"] and run["event"] == "pull_request"
                    and run["head_sha"] == reviewed and run["repository"]["id"] == REPOSITORY_ID
                    and run["status"] == "completed" and run["conclusion"] == "success"
                    and run["check_suite_id"] == check["check_suite"]["id"], "Check workflow run identity mismatch")
            jobs = api.pages(f"{API_ROOT}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", "jobs")
            job = [j for j in jobs if j["check_run_url"].endswith(f"/check-runs/{row['check_id']}")]
            require(len(job) == 1 and job[0]["name"] == row["name"] and job[0]["conclusion"] == "success", "Wrong successful test job")
            # Workspace and real-payload probes require native tested checkout/tree evidence, not run.head_sha inference.
            if row["name"] in WORKSPACE | {"Windows CUA 0.88.2 metadata only"}:
                test_identity(api, row, run, pr, expected_tree, merge, job[0])
    require(len(seen) == len(checks), "Unrecognized PR/check proof rows")
    require(api.get(f"{API_ROOT}/git/ref/heads/main")["object"]["sha"] == proof["source"], "Main changed during gate")
    return {"commit": proof["source"], "tree": proof["tree"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("identity", "gate"))
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.action == "identity":
            result = identity()
        else:
            proof = strict_json(os.environ["RELEASE_GATE_JSON"].encode())
            context = dict(repository=os.environ["GITHUB_REPOSITORY"], repository_id=int(os.environ["GITHUB_REPOSITORY_ID"]),
                           event=os.environ["GITHUB_EVENT_NAME"], ref=os.environ["GITHUB_REF"], sha=os.environ["GITHUB_SHA"])
            result = validate_gate(Api(), proof, context)
            with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8", newline="\n") as output:
                output.writelines(f"{key}={value}\n" for key, value in result.items())
        with args.output.open("x", encoding="utf-8", newline="\n") as output:
            output.write(json.dumps(result, indent=2) + "\n")
    except (OSError, ValueError, KeyError, RuntimeError) as error:
        parser.exit(1, f"Release gate failed closed: {error}\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()