"""Authenticate one current-attempt build plus eight disjoint workspace shards.

GET-only orchestration. Receipts are evidence from authenticated producer uploads,
not self-authenticating declarations. This module never probes a local compiler,
executes a test, interprets runtime fixture packages, or emits applicability.
"""
from __future__ import annotations

import copy
import datetime as dt
import hashlib
import io
import json
import math
from pathlib import PurePosixPath, PureWindowsPath
import re
import stat
import xml.etree.ElementTree as ET
import zipfile

import ci_inventory
import release_gate as gate
import workspace_applicability as applicability

SHARD_TOTAL = 8
UPLOAD_MARKER = "MERCURY_CI_UPLOAD "
OS_TARGETS = {"ubuntu-24.04": ("ubuntu", "x86_64-unknown-linux-gnu"),
              "windows-2022": ("windows", "x86_64-pc-windows-msvc")}
BUILD_STEPS = (
    "Check the normal workspace feature configuration",
    "Compile and archive the complete workspace test inventory once",
    "Verify no compiled binary or ordinary test is filtered out",
    "Run the full workspace doctests separately",
)
SHARD_STEPS = ("Execute one disjoint workspace test shard without retries",)
MAX_RECEIPT = 32 * 1024
MAX_DATA = 16 * 1024 * 1024
MAX_PHASES = 16 * 1024
MAX_ZIP = 32 * 1024 * 1024
MAX_LOG = 8 * 1024 * 1024
MAX_NODES = 500000
MAX_ROWS = 100000
SHA256 = re.compile(r"[0-9a-f]{64}")
BUILD_KEYS = {"schema_version", "kind", "identity", "os", "shard_total", "toolchain", "recipe", "workspace",
              "archive_sha256", "fixtures_sha256", "inventory_sha256", "artifacts_sha256"}
SHARD_KEYS = {"schema_version", "kind", "identity", "os", "shard_total", "shard_index", "build_manifest_sha256",
              "payload_artifact_id", "payload_artifact_digest", "junit_sha256", "phases_sha256"}


def _require(condition, message):
    if not condition:
        raise ValueError(message)


def _mapping(value, keys, label):
    _require(type(value) is dict and value.keys() == set(keys), f"Wrong {label} fields")


def _integer(value, label, maximum=9223372036854775807):
    _require(type(value) is int and 0 < value <= maximum, f"Invalid {label} integer")
    return value


def _bytes(raw, maximum, label):
    _require(type(raw) is bytes and 0 < len(raw) <= maximum, f"Missing/oversized {label} bytes")
    return raw


def _text(raw, maximum, label):
    try:
        return _bytes(raw, maximum, label).decode("utf-8", errors="strict")
    except UnicodeError:
        raise ValueError(f"Invalid UTF-8 in {label}") from None


def _hash(raw):
    return hashlib.sha256(raw).hexdigest()


def _sha(value, label, prefixed=False):
    pattern = gate.DIGEST if prefixed else SHA256
    _require(type(value) is str and pattern.fullmatch(value) is not None, f"Invalid {label} SHA256")
    return value


def _json(raw, maximum=MAX_DATA):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            _require(key not in result, "Duplicate JSON member")
            result[key] = value
        return result

    def reject_constant(value):
        raise ValueError("Nonfinite JSON number")

    try:
        value = json.loads(_text(raw, maximum, "JSON"), object_pairs_hook=unique, parse_constant=reject_constant)
        pending, count = [(value, 0)], 0
        while pending:
            item, depth = pending.pop()
            count += 1
            _require(count <= MAX_NODES and depth <= 32, "Oversized/deep JSON structure")
            if type(item) is dict:
                pending.extend((v, depth + 1) for pair in item.items() for v in pair)
            elif type(item) is list:
                pending.extend((v, depth + 1) for v in item)
            elif type(item) is str:
                item.encode("utf-8", errors="strict")
            elif type(item) is float:
                _require(math.isfinite(item), "Nonfinite JSON number")
        return value
    except (UnicodeError, RecursionError, json.JSONDecodeError):
        raise ValueError("Malformed/oversized strict JSON") from None


def _jsonl(raw, maximum=MAX_DATA):
    lines = _text(raw, maximum, "JSONL").splitlines()
    _require(len(lines) <= MAX_ROWS, "Oversized JSONL row count")
    result = [_json(line.encode(), maximum) for line in lines if line.strip()]
    _require(result and all(type(row) is dict for row in result), "Missing/invalid JSONL objects")
    return result


def _os(os_label):
    _require(type(os_label) is str and os_label in OS_TARGETS, "Unsupported workspace OS")
    return OS_TARGETS[os_label]


def _identity(identity, os_label, role):
    suffix, _ = _os(os_label)
    _require(type(identity) is dict, "Invalid source identity")
    if role == "aggregate":
        expected_job = "workspace" if os_label == "windows-2022" else "workspace_ubuntu"
    else:
        expected_job = ("build_" if role == "build" else "shards_") + suffix
    _require(identity.get("job") == expected_job, "Wrong producer identity job key")
    applicability._validate_identity({**identity, "job": "workspace"})


def _normal_recipe(os_label):
    result = copy.deepcopy(applicability.NORMAL_RECIPE)
    result["target"] = _os(os_label)[1]
    return result


def _toolchain(toolchain, os_label):
    _, target = _os(os_label)
    if os_label == "windows-2022":
        applicability._validate_toolchain(toolchain)
        return
    # Linux validates its own actual host, never relabeling Linux stdout as Windows.
    applicability._mapping(toolchain, {"channel", "rustc_vv", "cargo_v"}, "toolchain")
    _require(toolchain["channel"] == "stable", "Expected explicitly selected stable compiler")
    lines = applicability._compiler_lines(toolchain["rustc_vv"], "rustc -vV")
    header = applicability._version_header(lines[0], "rustc")
    fields = {}
    for line in lines[1:]:
        key, separator, value = line.partition(": ")
        _require(separator and key not in fields, "Malformed/duplicate rustc field")
        fields[key] = value
    _mapping(fields, {"binary", "commit-hash", "commit-date", "host", "release", "LLVM version"}, "rustc")
    _require(fields["binary"] == "rustc" and gate.SHA.fullmatch(fields["commit-hash"]) is not None
             and fields["commit-hash"].startswith(header["commit"]) and fields["commit-date"] == header["date"]
             and fields["release"] == header["release"], "Inconsistent exact compiler identity")
    _require(fields["host"] == target, "Wrong Linux compiler host")
    _require(re.fullmatch(applicability._VERSION, fields["LLVM version"]) is not None, "Invalid rustc LLVM version")
    cargo = applicability._compiler_lines(toolchain["cargo_v"], "cargo -V")
    _require(len(cargo) == 1, "Expected single-line cargo stdout")
    applicability._version_header(cargo[0], "cargo")


def _workspace(value, os_label):
    _require(type(value) is str and 1 < len(value) <= 2048 and not any(c in value for c in "\r\n\0"),
             "Invalid absolute workspace root")
    path = PureWindowsPath(value) if os_label == "windows-2022" else PurePosixPath(value)
    _require(path.is_absolute(), "Relative workspace root")
    normalized = value.replace("\\", "/") if os_label == "windows-2022" else value
    parts = normalized.split("/")[1:]
    _require(all(p and p not in {".", ".."} for p in parts), "Noncanonical workspace root")
    if os_label == "windows-2022":
        _require(re.match(r"[A-Za-z]:/", normalized) is not None, "Expected absolute Windows drive workspace")


def _receipt(value, identity, os_label, kind, index=None):
    _mapping(value, BUILD_KEYS if kind == "build" else SHARD_KEYS, f"{kind} receipt")
    _require(type(value["schema_version"]) is int and value["schema_version"] == 1, "Unsupported receipt version")
    _require(value["kind"] == kind and value["os"] == os_label, "Wrong receipt role/OS")
    _require(type(value["shard_total"]) is int and value["shard_total"] == SHARD_TOTAL, "Wrong eight-shard total")
    _identity(value["identity"], os_label, kind)
    _require(applicability._typed_equal(value["identity"], identity), "Receipt source/run/attempt/job identity mismatch")
    if kind == "build":
        _toolchain(value["toolchain"], os_label)
        _require(applicability._typed_equal(value["recipe"], _normal_recipe(os_label)), "Wrong normal workspace recipe")
        _workspace(value["workspace"], os_label)
        fields = ("archive_sha256", "fixtures_sha256", "inventory_sha256", "artifacts_sha256")
    else:
        _require(type(value["shard_index"]) is int and value["shard_index"] == index and 1 <= index <= SHARD_TOTAL,
                 "Wrong shard index")
        _integer(value["payload_artifact_id"], "payload artifact ID")
        _sha(value["payload_artifact_digest"], "payload artifact digest", True)
        fields = ("build_manifest_sha256", "junit_sha256", "phases_sha256")
    for name in fields:
        _sha(value[name], name)
    return value


def create_build_receipt(identity, os_label, toolchain, workspace, inventory_bytes, artifacts_bytes,
                         archive_digest, fixtures_digest):
    """Return strict v1 build dict. All SHA256 values except API digests are 64 hex."""
    _identity(identity, os_label, "build")
    _json(inventory_bytes)
    _jsonl(artifacts_bytes)
    value = dict(schema_version=1, kind="build", identity=copy.deepcopy(identity), os=os_label, shard_total=SHARD_TOTAL,
        toolchain=copy.deepcopy(toolchain), recipe=_normal_recipe(os_label), workspace=workspace,
        inventory_sha256=_hash(inventory_bytes), artifacts_sha256=_hash(artifacts_bytes),
        archive_sha256=archive_digest, fixtures_sha256=fixtures_digest)
    return _receipt(value, identity, os_label, "build")


def create_shard_receipt(identity, os_label, index, build_bytes, payload_id, payload_digest, junit_bytes, phases_bytes):
    """Return strict v1 shard dict; build_bytes must be the original build.json bytes."""
    _identity(identity, os_label, "shard")
    build_identity = {**identity, "job": "build_" + _os(os_label)[0]}
    _receipt(_json(build_bytes, MAX_RECEIPT), build_identity, os_label, "build")
    _junit(junit_bytes)
    _phases(phases_bytes)
    value = dict(schema_version=1, kind="shard", identity=copy.deepcopy(identity), os=os_label, shard_total=SHARD_TOTAL,
        shard_index=index, build_manifest_sha256=_hash(build_bytes), payload_artifact_id=payload_id,
        payload_artifact_digest=payload_digest, junit_sha256=_hash(junit_bytes), phases_sha256=_hash(phases_bytes))
    return _receipt(value, identity, os_label, "shard", index)


def upload_marker(artifact_id, artifact_digest, artifact_name):
    """Return one generic upload log line, without newline or any side effects."""
    value = dict(artifact_id=artifact_id, artifact_digest=artifact_digest, artifact_name=artifact_name)
    _upload(value)
    return UPLOAD_MARKER + json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def _upload(value):
    _mapping(value, {"artifact_id", "artifact_digest", "artifact_name"}, "upload marker")
    _integer(value["artifact_id"], "artifact ID")
    _sha(value["artifact_digest"], "artifact digest", True)
    _require(type(value["artifact_name"]) is str and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,255}",
             value["artifact_name"]) is not None, "Invalid artifact name")


def _markers(raw, expected_names):
    text = _text(raw, MAX_LOG, "producer log")
    _require(text.count(UPLOAD_MARKER.rstrip()) == len(expected_names), "Wrong/duplicate upload marker count")
    result, ids = {}, set()
    pattern = r"(?:(\d{4}-\d{2}-\d{2}T[0-9:.]+Z) )?" + re.escape(UPLOAD_MARKER) + r"([^\r\n]+)"
    for line in text.splitlines():
        if UPLOAD_MARKER.rstrip() not in line:
            continue
        match = re.fullmatch(pattern, line)
        _require(match is not None, "Malformed upload marker line")
        if match[1]:
            dt.datetime.fromisoformat(match[1].replace("Z", "+00:00"))
        value = _json(match[2].encode(), MAX_RECEIPT)
        _upload(value)
        name, artifact_id = value["artifact_name"], value["artifact_id"]
        _require(name not in result and artifact_id not in ids, "Duplicate artifact name/ID marker")
        result[name] = value
        ids.add(artifact_id)
    _require(set(result) == set(expected_names), "Wrong producer upload artifact names")
    return result


def _phases(raw):
    rows = _jsonl(raw, MAX_PHASES)
    _require(len(rows) == 1, "Missing/duplicate execution phase")
    row = rows[0]
    _mapping(row, {"version", "name", "started_at", "elapsed_seconds", "exit_code"}, "execution phase")
    _require(type(row["version"]) is int and row["version"] == 1
             and row["name"] == "execute-workspace-shard", "Wrong execution phase identity")
    _require(type(row["exit_code"]) is int and row["exit_code"] == 0, "Failed execution phase")
    elapsed = row["elapsed_seconds"]
    _require(type(elapsed) in (int, float) and math.isfinite(elapsed) and 0 <= elapsed <= 604800, "Invalid phase duration")
    _require(type(row["started_at"]) is str and len(row["started_at"]) <= 80, "Invalid phase start time")
    stamp = dt.datetime.fromisoformat(row["started_at"].replace("Z", "+00:00"))
    _require(stamp.utcoffset() is not None, "Missing execution timezone")


def _junit(raw):
    text = _text(raw, MAX_DATA, "JUnit")
    _require("<!DOCTYPE" not in text.upper() and "<!ENTITY" not in text.upper(), "Forbidden XML declaration")
    _require(text.count("<") <= MAX_NODES, "Oversized XML node count")
    try:
        root = ET.fromstring(text)
    except (ET.ParseError, RecursionError):
        raise ValueError("Malformed JUnit XML") from None
    _require(root.tag == "testsuites", "Wrong JUnit root")
    pending = [(root, 0)]
    while pending:
        item, depth = pending.pop()
        _require(depth <= 32, "Deep JUnit XML")
        pending.extend((child, depth + 1) for child in item)
    return text


def _zip(raw, layout):
    _bytes(raw, MAX_ZIP, "evidence ZIP")
    try:
        with zipfile.ZipFile(io.BytesIO(raw)) as archive:
            entries = archive.infolist()
            _require(len(entries) == len(layout) and {e.filename for e in entries} == set(layout), "Wrong/duplicate ZIP layout")
            result = {}
            for entry in entries:
                mode = entry.external_attr >> 16
                _require(not entry.is_dir() and (not stat.S_IFMT(mode) or stat.S_ISREG(mode))
                         and not entry.flag_bits & 1 and entry.compress_type in {zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED},
                         "Unsafe ZIP entry")
                _require(0 < entry.file_size <= layout[entry.filename], "Oversized/empty ZIP member")
                result[entry.filename] = _bytes(archive.read(entry), layout[entry.filename], "ZIP member")
            return result
    except (zipfile.BadZipFile, RuntimeError, NotImplementedError, EOFError):
        raise ValueError("Invalid evidence ZIP") from None


def _run(api, identity):
    run = api.get(f"{gate.API_ROOT}/actions/runs/{identity['run_id']}")
    _require(type(run) is dict, "Invalid workflow run")
    _require(type(run.get("id")) is int and run["id"] == identity["run_id"]
             and type(run.get("run_attempt")) is int and run["run_attempt"] == identity["run_attempt"]
             and run.get("path") == applicability.PR_WORKFLOW and run.get("event") == "pull_request"
             and run.get("head_sha") == identity["event_head"], "Wrong current workflow run/attempt/head")
    for name in ("repository", "head_repository"):
        _require(type(run.get(name)) is dict and type(run[name].get("id")) is int
                 and run[name]["id"] == identity["repository_id"], "Wrong run repository")
    _integer(run.get("check_suite_id"), "check suite ID")
    _require((run.get("status"), run.get("conclusion")) in {("in_progress", None), ("completed", "success")},
             "Workflow run failed/not active aggregate")
    links = run.get("pull_requests")
    pr = int(identity["workflow_ref"].split("@refs/pull/")[1].split("/")[0])
    _require(type(links) is list and len(links) == 1 and type(links[0]) is dict
             and type(links[0].get("number")) is int and links[0]["number"] == pr, "Wrong PR run association")
    for name, expected in (("base", identity["base"]), ("head", identity["event_head"])):
        side = links[0].get(name)
        _require(type(side) is dict and side.get("sha") == expected and type(side.get("repo")) is dict
                 and type(side["repo"].get("id")) is int and side["repo"]["id"] == identity["repository_id"],
                 "Wrong event head/base/repository association")
    tested = gate.commit(api, identity["commit"])
    _require(tested["tree"]["sha"] == identity["tree"]
             and [p["sha"] for p in tested["parents"]] == identity["parents"], "Wrong source tree/ordered parents")
    _require(identity["commit"] == identity["event_head"] or identity["parents"] == [identity["base"], identity["event_head"]],
             "Wrong source merge/base/head")
    return run


def _steps(job, required):
    steps = job.get("steps")
    _require(type(steps) is list and len(steps) <= 200, "Missing/oversized producer steps")
    names, numbers = {}, set()
    for step in steps:
        _require(type(step) is dict and type(step.get("name")) is str, "Invalid producer step")
        name, number = step["name"], _integer(step.get("number"), "step number", 1000)
        _require(number not in numbers and name not in names, "Duplicate producer step")
        numbers.add(number)
        names[name] = step
        _require(step.get("status") == "completed" and step.get("conclusion") in {"success", "skipped"},
                 "Failed/neutral/incomplete producer step")
    for name in required:
        _require(name in names and names[name].get("conclusion") == "success", "Missing/unsuccessful required producer step: " + name)


def _job(api, jobs, name, run, required=None):
    rows = [j for j in jobs if j.get("name") == name]
    _require(len(rows) == 1, "Missing/duplicate producer job: " + name)
    listed = rows[0]
    job_id = _integer(listed.get("id"), "job ID")
    job = api.get(f"{gate.API_ROOT}/actions/jobs/{job_id}")
    for key in ("id", "name", "run_id", "run_attempt", "head_sha", "check_run_url", "status", "conclusion"):
        _require(applicability._typed_equal(job.get(key), listed.get(key)), "Job API/list identity mismatch")
    _require(type(job.get("run_id")) is int and job["run_id"] == run["id"]
             and type(job.get("run_attempt")) is int and job["run_attempt"] == run["run_attempt"]
             and job.get("head_sha") == run["head_sha"], "Foreign job run/attempt/source")
    if required is None:
        _require((job.get("status"), job.get("conclusion")) in {("in_progress", None), ("completed", "success")}, "Wrong aggregate job result")
    else:
        _require(job.get("status") == "completed" and job.get("conclusion") == "success", "Unsuccessful producer job")
        _steps(job, required)
    url = job.get("check_run_url")
    match = re.fullmatch(re.escape("https://api.github.com" + gate.API_ROOT + "/check-runs/") + r"([1-9][0-9]{0,19})", url or "")
    _require(match is not None, "Wrong job/check URL")
    check = api.get(f"{gate.API_ROOT}/check-runs/{match[1]}")
    _require(type(check.get("id")) is int and check["id"] == int(match[1]) and check.get("name") == name
             and check.get("head_sha") == run["head_sha"] and type(check.get("check_suite", {}).get("id")) is int
             and check["check_suite"]["id"] == run["check_suite_id"]
             and check.get("app", {}).get("slug") == "github-actions" and check.get("status") == job["status"]
             and check.get("conclusion") == job["conclusion"], "Wrong job/check mapping")
    details = f"https://github.com/{gate.REPOSITORY}/actions/runs/{run['id']}/job/{job_id}"
    _require(re.fullmatch(re.escape(details) + r"(?:\?pr=[1-9][0-9]{0,19})?", check.get("details_url", "")) is not None,
             "Wrong check/job details URL")
    return job


def _artifact(api, artifacts, marker, run, *, evidence):
    rows = [a for a in artifacts if a.get("name") == marker["artifact_name"]]
    _require(len(rows) == 1, "Missing/duplicate artifact name")
    artifact = api.get(f"{gate.API_ROOT}/actions/artifacts/{marker['artifact_id']}")
    for key in ("id", "name", "digest", "expired", "workflow_run", "size_in_bytes"):
        _require(applicability._typed_equal(artifact.get(key), rows[0].get(key)), "Artifact API/list mismatch")
    _require(type(artifact.get("id")) is int and artifact["id"] == marker["artifact_id"]
             and artifact.get("name") == marker["artifact_name"] and artifact.get("digest") == marker["artifact_digest"]
             and artifact.get("expired") is False, "Wrong artifact ID/name/digest/expiry")
    link = artifact.get("workflow_run")
    _require(type(link) is dict and type(link.get("id")) is int and link["id"] == run["id"]
             and type(link.get("repository_id")) is int and link["repository_id"] == gate.REPOSITORY_ID
             and type(link.get("head_repository_id")) is int and link["head_repository_id"] == gate.REPOSITORY_ID
             and link.get("head_sha") == run["head_sha"], "Foreign artifact run/repository/head")
    _integer(artifact.get("size_in_bytes"), "artifact size", MAX_ZIP if evidence else 10 * 1024**3)
    summary = copy.deepcopy(marker)
    if not evidence:
        return summary, None  # Payload interpretation/download belongs to the shard fixture helper.
    raw = api.download(f"{gate.API_ROOT}/actions/artifacts/{artifact['id']}/zip", maximum=MAX_ZIP, expected=marker["artifact_digest"])
    _bytes(raw, MAX_ZIP, "evidence ZIP")
    _require("sha256:" + _hash(raw) == marker["artifact_digest"], "Downloaded ZIP digest mismatch")
    return summary, raw


def validate_aggregate(api, identity, os_label):
    """Return authenticated {producer_toolchain, coverage, inputs}; raise ValueError.

    Only this caller-selected aggregate may be active. Every selected producer,
    required role, exact checkout, check mapping, upload and raw report is checked.
    The in-progress aggregate's own log is not downloadable; its trusted local
    checkout identity is independently bound to the commit API and producer logs.
    """
    try:
        return _validate_aggregate(api, identity, os_label)
    except (KeyError, TypeError, AttributeError, IndexError, OverflowError) as error:
        raise ValueError("Malformed fan-out API/evidence schema: " + type(error).__name__) from None


def _validate_aggregate(api, identity, os_label):
    _identity(identity, os_label, "aggregate")
    run = _run(api, identity)
    jobs = api.pages(f"{gate.API_ROOT}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", "jobs")
    artifacts = api.pages(f"{gate.API_ROOT}/actions/runs/{run['id']}/artifacts", "artifacts")
    for rows, label in ((jobs, "jobs"), (artifacts, "artifacts")):
        _require(type(rows) is list and 0 < len(rows) <= 10000 and all(type(r) is dict for r in rows), "Invalid " + label)
        ids = [_integer(row.get("id"), label + " ID") for row in rows]
        _require(len(set(ids)) == len(ids), "Duplicate " + label + " ID")
    urls = [j.get("check_run_url") for j in jobs]
    _require(all(type(u) is str for u in urls) and len(set(urls)) == len(urls), "Duplicate/malformed job check URLs")
    shard_names = {f"Workspace shard ({os_label}, {i}/8)" for i in range(1, 9)}
    actual = {j.get("name") for j in jobs if j.get("name", "").startswith(f"Workspace shard ({os_label},")}
    _require(actual == shard_names, "Missing/extra shard job slots")
    aggregate = _job(api, jobs, f"Workspace checks and tests ({os_label})", run)
    build_job = _job(api, jobs, f"Workspace build ({os_label})", run, BUILD_STEPS)
    suffix = f"{os_label}-{run['id']}-{run['run_attempt']}"
    expected_artifact_names = {f"workspace-shard-evidence-{os_label}-{i}-{run['id']}-{run['run_attempt']}" for i in range(1, 9)}
    current_shard_artifacts = [a.get("name") for a in artifacts if type(a.get("name")) is str
        and a["name"].startswith(f"workspace-shard-evidence-{os_label}-")
        and a["name"].endswith(f"-{run['id']}-{run['run_attempt']}")]
    _require(len(current_shard_artifacts) == SHARD_TOTAL and set(current_shard_artifacts) == expected_artifact_names,
             "Missing/duplicate/extra artifact shard slots")
    build_name, payload_name = "workspace-build-evidence-" + suffix, "workspace-payload-" + suffix
    raw_log = api.download(f"{gate.API_ROOT}/actions/jobs/{build_job['id']}/logs", maximum=MAX_LOG)
    _require(gate.checkout_from_log(_bytes(raw_log, MAX_LOG, "producer log")) == identity["commit"], "Wrong actual build checkout")
    markers = _markers(raw_log, {build_name, payload_name})
    payload, _ = _artifact(api, artifacts, markers[payload_name], run, evidence=False)
    build_input, raw = _artifact(api, artifacts, markers[build_name], run, evidence=True)
    files = _zip(raw, {"build.json": MAX_RECEIPT, "workspace-inventory.json": MAX_DATA, "workspace-artifacts.jsonl": MAX_DATA})
    build_identity = {**identity, "job": "build_" + _os(os_label)[0]}
    build = _receipt(_json(files["build.json"], MAX_RECEIPT), build_identity, os_label, "build")
    for field, name in (("inventory_sha256", "workspace-inventory.json"), ("artifacts_sha256", "workspace-artifacts.jsonl")):
        _require(build[field] == _hash(files[name]), "Tampered raw build file: " + name)
    inventory, artifact_rows = _json(files["workspace-inventory.json"]), _jsonl(files["workspace-artifacts.jsonl"])
    junits, shard_inputs, accepted_ids = [], [], {payload["artifact_id"], build_input["artifact_id"]}
    for index in range(1, SHARD_TOTAL + 1):
        job = _job(api, jobs, f"Workspace shard ({os_label}, {index}/8)", run, SHARD_STEPS)
        log = api.download(f"{gate.API_ROOT}/actions/jobs/{job['id']}/logs", maximum=MAX_LOG)
        _require(gate.checkout_from_log(_bytes(log, MAX_LOG, "producer log")) == identity["commit"], "Wrong actual shard checkout")
        name = f"workspace-shard-evidence-{os_label}-{index}-{run['id']}-{run['run_attempt']}"
        marker = _markers(log, {name})[name]
        _require(marker["artifact_id"] not in accepted_ids, "Artifact reused across producer slots")
        accepted_ids.add(marker["artifact_id"])
        shard_input, raw = _artifact(api, artifacts, marker, run, evidence=True)
        data = _zip(raw, {"shard.json": MAX_RECEIPT, "junit.xml": MAX_DATA, "phases.jsonl": MAX_PHASES})
        expected = {**identity, "job": "shards_" + _os(os_label)[0]}
        receipt = _receipt(_json(data["shard.json"], MAX_RECEIPT), expected, os_label, "shard", index)
        _require(receipt["build_manifest_sha256"] == _hash(files["build.json"]), "Shard build manifest mismatch")
        _require(receipt["payload_artifact_id"] == payload["artifact_id"]
                 and receipt["payload_artifact_digest"] == payload["artifact_digest"], "Shard payload artifact mismatch")
        for field, member in (("junit_sha256", "junit.xml"), ("phases_sha256", "phases.jsonl")):
            _require(receipt[field] == _hash(data[member]), "Tampered raw shard file: " + member)
        _phases(data["phases.jsonl"])
        junits.append(_junit(data["junit.xml"]))
        shard_inputs.append({**shard_input, "job_id": job["id"], "shard_index": index,
                             "receipt_sha256": _hash(data["shard.json"]), "junit_sha256": receipt["junit_sha256"],
                             "phases_sha256": receipt["phases_sha256"]})
    verify_many = getattr(ci_inventory, "verify_many", None)
    _require(callable(verify_many), "ci_inventory.verify_many is required")
    coverage = verify_many(inventory, junits, artifact_rows, platform=os_label)
    # A rerun/cancellation during evidence reads must not certify a stale attempt.
    final_run = _run(api, identity)
    _require(final_run["check_suite_id"] == run["check_suite_id"], "Workflow check suite changed during validation")
    return {"producer_toolchain": copy.deepcopy(build["toolchain"]), "coverage": coverage,
            "inputs": {"identity": copy.deepcopy(identity), "os": os_label, "aggregate_job_id": aggregate["id"],
                "build": {**build_input, "job_id": build_job["id"], "manifest_sha256": _hash(files["build.json"]),
                          "workspace": build["workspace"], **{k: build[k] for k in ("archive_sha256", "fixtures_sha256", "inventory_sha256", "artifacts_sha256")}},
                "payload": payload, "shards": shard_inputs}}