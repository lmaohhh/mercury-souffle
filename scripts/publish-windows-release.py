#!/usr/bin/env python3
"""Isolated same-run Zen 4 publisher. Draft-first; no builds, execution or overwrite."""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import tempfile
from urllib.parse import quote
import zipfile

from cua_payload import strict_json, zip_members
from release_gate import API_ROOT, DIGEST, REPOSITORY, REPOSITORY_ID, Api, commit, require, release_proof_bytes, validate_gate

STAGE = runpy.run_path(str(Path(__file__).with_name("stage-windows-release.py")))
VERSION = "0.5.6"
TAG = "v0.5.6"
PREFIX = "Mercury-0.5.6-windows-x86_64-znver4"
WORKFLOW = ".github/workflows/zen4-windows.yml"
MAX_ARTIFACT = 2 * 1024 * 1024 * 1024  # Hosted only; never owner-PC download.


def action_artifact_digest(digest):
    """Validate the pinned upload action's BARE output, then construct API form."""
    require(isinstance(digest, str) and re.fullmatch(r"[0-9a-f]{64}", digest) is not None,
            "Expected bare action artifact SHA256")
    return "sha256:" + digest


def artifact_identity(api, *, run_id, artifact_id, artifact_digest, source):
    run = api.get(f"{API_ROOT}/actions/runs/{run_id}")
    require(run["id"] == run_id and run["path"] == WORKFLOW and run["event"] == "workflow_dispatch"
            and run["head_branch"] == "main" and run["head_sha"] == source
            and run["repository"]["id"] == REPOSITORY_ID, "Not a trusted exact-source same-workflow run")
    # This is the CURRENT run: it cannot be completed while this publisher is active.
    require(run["status"] in ("in_progress", "completed") and run.get("conclusion") in (None, "success"), "Build run failed")
    jobs = api.pages(f"{API_ROOT}/actions/runs/{run_id}/jobs?filter=latest", "jobs")
    for name in ("Exact merged-source release gate", "Windows x64 Zen 4 release"):
        found = [j for j in jobs if j["name"] == name]
        require(len(found) == 1 and found[0]["status"] == "completed" and found[0]["conclusion"] == "success",
                "Gate/build job did not succeed in pinned run")
    artifact = api.get(f"{API_ROOT}/actions/artifacts/{artifact_id}")
    require(artifact["id"] == artifact_id and artifact["name"] == PREFIX and artifact["expired"] is False
            and artifact["workflow_run"]["id"] == run_id and artifact["workflow_run"]["head_sha"] == source
            and artifact["digest"] == artifact_digest and DIGEST.fullmatch(artifact_digest)
            and type(artifact["size_in_bytes"]) is int and 0 < artifact["size_in_bytes"] <= MAX_ARTIFACT,
            "Artifact source/id/digest/name/expiry mismatch")
    return artifact


def extract_artifact(api, artifact, directory):
    raw = api.download(f"{API_ROOT}/actions/artifacts/{artifact['id']}/zip", maximum=MAX_ARTIFACT,
                       expected=artifact["digest"])
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        members = zip_members(archive)
        require(len(members) == 6 and all("/" not in name for name in members), "Artifact is not the six-file release container")
        require(sum(item.file_size for item in members.values()) <= 2 * MAX_ARTIFACT, "Oversized expanded release")
        for name, item in members.items():
            with archive.open(item) as source, (directory / name).open("xb") as target:
                while data := source.read(128 * 1024):
                    target.write(data)


def tag_target(api):
    ref = api.get(f"{API_ROOT}/git/ref/tags/{TAG}", missing=True)
    if ref is None:
        return None
    obj = ref["object"]
    for _ in range(4):
        if obj["type"] == "commit":
            return obj["sha"]
        require(obj["type"] == "tag", "Unexpected tag object type")
        obj = api.get(f"{API_ROOT}/git/tags/{obj['sha']}")["object"]
    raise ValueError("Excessively nested tag")


def ensure_tag(api, source, tree, *, create=False):
    actual = tag_target(api)
    if actual is None:
        require(create, "Pinned tag disappeared; refusing implicit repair")
        releases = api.pages(f"{API_ROOT}/releases")
        require(not any(r["tag_name"] == TAG for r in releases), "Release exists without pinned tag; no automatic repair")
        api.request("POST", f"{API_ROOT}/git/refs", {"ref": f"refs/tags/{TAG}", "sha": source})
        actual = tag_target(api)  # Never infer a successful write from its response.
    require(actual == source and commit(api, actual)["tree"]["sha"] == tree, "Existing tag targets different source/tree")


def release_identity(release, body):
    require(release["tag_name"] == TAG and release["name"] == "Mercury 0.5.6 — Windows Zen 4 only"
            and release["body"] == body and release["prerelease"] is False, "Unrelated/mismatched release identity")


def ensure_draft(api, *, body, source):
    releases = api.pages(f"{API_ROOT}/releases")  # Includes authenticated interrupted drafts.
    found = [r for r in releases if r["tag_name"] == TAG]
    require(len(found) <= 1, "Ambiguous release state")
    if not found:
        created = api.request("POST", f"{API_ROOT}/releases", dict(tag_name=TAG, target_commitish=source,
            name="Mercury 0.5.6 — Windows Zen 4 only", body=body, draft=True, prerelease=False, make_latest="false"))
        release = api.get(f"{API_ROOT}/releases/{created['id']}")
        require(release["draft"] is True, "New release was not a draft")
    else:
        release = api.get(f"{API_ROOT}/releases/{found[0]['id']}")
    release_identity(release, body)
    return release


def verify_assets(api, release, directory, records, *, allow_missing):
    rows = api.pages(f"{API_ROOT}/releases/{release['id']}/assets")
    names = [a["name"] for a in rows]
    require(len(names) == len(set(names)) and set(names) <= set(records), "Extra/duplicate release assets; manual reconciliation required")
    if not allow_missing:
        require(set(names) == set(records), "Published/draft release asset set is incomplete")
    for asset in rows:
        record = records[asset["name"]]
        require(asset["state"] == "uploaded" and asset["size"] == record["bytes"]
                and asset["digest"] == "sha256:" + record["sha256"], "Existing/partial asset differs; never clobber")
        # Independently download each exact uploaded asset on the HOSTED runner.
        data = api.download(f"{API_ROOT}/releases/assets/{asset['id']}", maximum=record["bytes"], expected=asset["digest"])
        require(len(data) == record["bytes"] and data == (directory / asset["name"]).read_bytes(), "Hosted asset readback bytes differ")
    return {a["name"]: a for a in rows}


def updater_version(tag):
    # Match desktop updates.rs: validate the WHOLE tag, strip one prefix, parse u64.
    if not isinstance(tag, str) or re.fullmatch(r"[A-Za-z0-9.+-]+", tag) is None:
        return None
    text = tag[len("souffle-test-"):] if tag.startswith("souffle-test-") else tag.removeprefix("v")
    match = re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)(?:-main\.([0-9]+))?", text.split("+", 1)[0])
    if match is None:
        return None
    values = tuple(int(x or "0") for x in match.groups())
    return values if all(value <= (1 << 64) - 1 for value in values) else None


def updater_candidates(feed):
    require(isinstance(feed, list), "Actual updater feed is not a release list")
    for release in feed:
        require(isinstance(release, dict) and isinstance(release.get("tag_name"), str)
                and isinstance(release.get("html_url"), str) and type(release.get("draft", False)) is bool,
                "Actual updater feed contains a malformed release")
        tag = release["tag_name"]
        if (not release.get("draft", False) and updater_version(tag) is not None
                and release["html_url"] == f"https://github.com/{REPOSITORY}/releases/tag/{tag}"):
            yield release


def updater_newest(feed):
    # Rust Iterator::max_by_key selects the LAST equal maximum, not Python's first.
    newest, greatest = None, None
    for release in updater_candidates(feed):
        version = updater_version(release["tag_name"])
        if greatest is None or version >= greatest:
            newest, greatest = release, version
    return newest


def updater_preflight(api):
    visible = list(updater_candidates(api.get("/repositories/1503297397/releases?per_page=30")))
    for release in visible:
        version = updater_version(release["tag_name"])
        require(version <= updater_version(TAG),
                "Actual updater feed already has a newer version; refuse public promotion")
        require(version != updater_version(TAG) or release["tag_name"] == TAG,
                "Actual updater feed has a competing equal version; refuse any publication write")
    require(sum(release["tag_name"] == TAG for release in visible) <= 1,
            "Actual updater feed has duplicate target releases; reconcile before publication")


def published_readback(api, release_id, body, source, tree, directory, records):
    ensure_tag(api, source, tree)
    release = api.get(f"{API_ROOT}/releases/{release_id}")
    release_identity(release, body)
    require(release["draft"] is False and release["published_at"] and release["prerelease"] is False
            and release["html_url"] == f"https://github.com/{REPOSITORY}/releases/tag/{TAG}", "Publication readback mismatch")
    rows = verify_assets(api, release, directory, records, allow_missing=False)
    for name, asset in rows.items():
        require(asset["browser_download_url"] == f"https://github.com/{REPOSITORY}/releases/download/{TAG}/{quote(name)}",
                "Wrong release download URL")
    latest = api.get(f"{API_ROOT}/releases/latest")
    require(latest["id"] == release_id, "Stable release is not explicit latest")
    feed = api.get("/repositories/1503297397/releases?per_page=30")
    newest = updater_newest(feed)
    require(newest is not None, "Updater feed has no visible release")
    require(newest["id"] == release_id, "Actual updater ordering selects another visible version")
    aliases = (STAGE["INSTALLER"], STAGE["LEGACY_INSTALLER"])
    for name in aliases:
        found = [a for a in newest["assets"] if a["name"] == name]
        require(len(found) == 1 and found[0]["digest"] == "sha256:" + records[name]["sha256"]
                and found[0]["browser_download_url"] == rows[name]["browser_download_url"], "Updater alias missing/digest/URL mismatch")
    return {"release_id": release_id, "source": source, "tree": tree, "assets": rows,
            "overall_workflow_conclusion": "PENDING external parent readback after publisher exits"}


def publish(api, directory, records, *, source, tree, body, release_guard):
    release_guard()
    updater_preflight(api)
    ensure_tag(api, source, tree, create=True)
    release = ensure_draft(api, body=body, source=source)
    existing = verify_assets(api, release, directory, records, allow_missing=release["draft"])
    if not release["draft"]:
        return published_readback(api, release["id"], body, source, tree, directory, records)
    for name in sorted(set(records) - set(existing)):
        api.upload(release["id"], name, (directory / name).read_bytes())
        # Read exact release collection + exact bytes immediately after EACH upload.
        verify_assets(api, release, directory, records, allow_missing=True)
    verify_assets(api, release, directory, records, allow_missing=False)
    ensure_tag(api, source, tree)
    release_guard()
    updater_preflight(api)
    api.request("PATCH", f"{API_ROOT}/releases/{release['id']}",
                dict(draft=False, prerelease=False, make_latest="true"))
    return published_readback(api, release["id"], body, source, tree, directory, records)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifact-id", type=int, required=True)
    digests = parser.add_mutually_exclusive_group(required=True)
    digests.add_argument("--artifact-digest", help="Exact API-form sha256: digest")
    digests.add_argument("--action-artifact-digest", help="Pinned upload action bare hex output")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        proof_bytes = release_proof_bytes()
        proof = strict_json(proof_bytes)
        proof_digest = hashlib.sha256(proof_bytes).hexdigest()
        context = dict(repository=os.environ["GITHUB_REPOSITORY"], repository_id=int(os.environ["GITHUB_REPOSITORY_ID"]),
                       event=os.environ["GITHUB_EVENT_NAME"], ref=os.environ["GITHUB_REF"], sha=os.environ["GITHUB_SHA"])
        api = Api()
        gate = validate_gate(api, proof, context, include_dependencies=True)
        def release_guard():
            current = validate_gate(api, proof, context, include_dependencies=True)
            require(current == gate, "Validated dependency provenance changed before publication")
        notes = os.environ["RELEASE_NOTES"]
        require(0 < len(notes.encode()) <= 16384 and hashlib.sha256(notes.encode()).hexdigest() == os.environ["RELEASE_NOTES_SHA256"],
                "Missing/unreviewed release notes")
        require("zen 4" in notes.lower() and not any(word in notes.lower() for word in ("hold /", "not authorization", "preparation only")),
                "Final reviewed notes must identify Zen 4, not preparation/hold text")
        run_id = int(os.environ["GITHUB_RUN_ID"])
        digest = (action_artifact_digest(args.action_artifact_digest)
                  if args.action_artifact_digest is not None else args.artifact_digest)
        artifact = artifact_identity(api, run_id=run_id, artifact_id=args.artifact_id,
                                     artifact_digest=digest, source=gate["commit"])
        with tempfile.TemporaryDirectory(prefix="mercury-publish-", dir=os.environ["RUNNER_TEMP"]) as temporary:
            directory = Path(temporary)
            extract_artifact(api, artifact, directory)
            records = STAGE["verify_release"](directory, version=VERSION, commit=gate["commit"], run_id=str(run_id))
            dependencies = gate["dependencies"]
            role_body = "".join(f"{role.title()} PR: #{dependencies[role]['pr']}; "
                f"reviewed head `{dependencies[role]['reviewed_head']}`; merge `{dependencies[role]['merge']}`\n"
                for role in ("migration", "compaction"))
            body = notes + (f"\n\nSource: `{gate['commit']}`\nTree: `{gate['tree']}`\n"
                f"Build: https://github.com/{REPOSITORY}/actions/runs/{run_id}\n"
                f"Artifact: `{artifact['id']}` `{artifact['digest']}`\n"
                f"CUA: `0.88.2` / `f5c4e1bfbe292157595242c554881ab4505c30e0`\n"
                + role_body + f"Release-gate proof SHA256: `{proof_digest}`\n")
            result = publish(api, directory, records, source=gate["commit"], tree=gate["tree"], body=body,
                             release_guard=release_guard)
            result.update(dependencies=dependencies, release_gate_sha256=proof_digest)
        with args.output.open("x", encoding="utf-8", newline="\n") as output:
            output.write(json.dumps(result, indent=2) + "\n")
    except (OSError, ValueError, KeyError, RuntimeError) as error:
        parser.exit(1, f"Publication stopped; reconcile exact tag/release/assets before retry: {error}\n")
    print(json.dumps({k: v for k, v in result.items() if k != "assets"}))


if __name__ == "__main__":
    main()