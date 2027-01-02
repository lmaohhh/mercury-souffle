"""Build once, reuse artifacts in eight shards, then verify their actual evidence."""
from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from urllib.request import Request
import zipfile

import ci_fixtures
import ci_inventory
import release_gate
import workspace_applicability as applicability

OSES = {"ubuntu-24.04": ("build_ubuntu", "Linux"), "windows-2022": ("build_windows", "Windows")}
SHARDS = 8
MAX_PAYLOAD_BYTES = 3 * 1024 ** 3
PAYLOAD_FILES = {"build.json", "workspace-inventory.json", "workspace-artifacts.jsonl",
                 "workspace-archive.tar.zst", "workspace-fixtures.tar.gz"}
ARCHIVE_COMMAND = ("cargo", "+stable", "nextest", "archive", "--locked", "--workspace", "--features",
                   applicability.NORMAL_FEATURE, "--profile", "ci", "--cargo-message-format=json-render-diagnostics")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def encode(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n").encode()


def write_new(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("xb") as output:
        output.write(data)


def read(path):
    return Path(path).read_bytes()


def json_read(path):
    return ci_inventory.load_json(read(path).decode("utf-8"))


def roots():
    temporary = Path(os.environ["RUNNER_TEMP"])
    return (Path(os.environ["GITHUB_WORKSPACE"]).resolve(strict=True),
            temporary / "workspace-build-evidence", temporary / "workspace-payload",
            temporary / "workspace-shard-evidence")


def validate_context(os_label):
    require(os_label in OSES and os.environ.get("RUNNER_OS") == OSES[os_label][1], "Wrong workspace runner OS")
    require(os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("GITHUB_EVENT_NAME") == "pull_request"
            and os.environ.get("GITHUB_REPOSITORY") == applicability.REPOSITORY, "Trusted PR workflow required")
    event = json_read(os.environ["GITHUB_EVENT_PATH"])
    require(event.get("label", {}).get("name") == "run-ci", "Reviewed run-ci labeling event required")
    for name, expected in applicability.PORTABLE_ENV.items():
        require(os.environ.get(name) == expected, "Wrong normal workspace environment: " + name)


def capture_toolchain():
    require(os.environ.get("RUSTUP_TOOLCHAIN") == "stable", "Explicit updated stable required")
    env = {**os.environ, "RUSTUP_AUTO_INSTALL": "0"}
    result = {"channel": "stable"}
    for name, argv in (("rustc_vv", ["rustc", "-vV"]), ("cargo_v", ["cargo", "-V"])):
        raw = subprocess.check_output(argv, env=env, timeout=30)
        require(0 < len(raw) <= applicability.MAX_TOOLCHAIN_BYTES, "Invalid compiler stdout size")
        result[name] = raw.decode("ascii", errors="strict")
    return result


def phase(name, command, stdout=None, *, evidence=None):
    workspace, build, payload, shard = roots()
    evidence = build if evidence is None else evidence
    argv = [sys.executable, "-B", str(workspace / "scripts/ci_timed.py"), "--name", name,
            "--report", str(evidence / "phases.jsonl")]
    if stdout is not None:
        argv += ["--stdout-file", str(stdout)]
    subprocess.run(argv + ["--", *map(str, command)], check=True)


def timed_stage(name, operation, *args, **kwargs):
    """Log a bounded stage clock without changing evidence schemas or failures."""
    started = time.perf_counter()
    success = False
    try:
        result = operation(*args, **kwargs)
        success = True
        return result
    finally:
        print("MERCURY_CI_STAGE " + json.dumps({"schema_version": 1, "stage": name,
            "elapsed_seconds": round(time.perf_counter() - started, 6), "success": success,
            "run_id": os.environ.get("GITHUB_RUN_ID", ""),
            "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT", "")},
            sort_keys=True, separators=(",", ":"), allow_nan=False), flush=True)


def init_build():
    workspace, evidence, payload, shard = roots()
    applicability.validate_build_inputs()
    evidence.mkdir(exist_ok=False)
    payload.mkdir(exist_ok=False)
    write_new(evidence / "toolchain.json", encode(capture_toolchain()))


def archive_tests():
    workspace, evidence, payload, shard = roots()
    applicability.validate_build_inputs()
    phase("compile-workspace-tests", [*ARCHIVE_COMMAND, "--archive-file", payload / "workspace-archive.tar.zst"],
          evidence / "workspace-artifacts.jsonl")


def archive_options(archive, workspace):
    return ["--archive-file", str(archive), "--extract-to", str(workspace), "--extract-overwrite",
            "--workspace-remap", str(workspace)]


def list_archive(archive, workspace, output):
    environment = {**os.environ, "MERCURY_CI_LIST_ONLY": "discovery", "MERCURY_TEST_REPORT_PROCESS": "worker",
                   "GATEWAY_STATUS_REPORT_URL": "https://receiver.invalid/listing-must-not-execute"}
    with Path(output).open("xb") as stream:
        subprocess.run(["cargo-nextest", "nextest", "list", *archive_options(archive, workspace),
                        "--message-format", "json"], stdout=stream, env=environment, check=True)


def inventory():
    workspace, evidence, payload, shard = roots()
    listing = evidence / "workspace-inventory.json"
    list_archive(payload / "workspace-archive.tar.zst", workspace, listing)
    ci_inventory.selected_tests(json_read(listing), [ci_inventory.load_json(line) for line in
        read(evidence / "workspace-artifacts.jsonl").decode("utf-8").splitlines() if line.strip()])


def record_build(os_label):
    import ci_fanout
    workspace, evidence, payload, shard = roots()
    applicability.validate_build_inputs()
    toolchain = json_read(evidence / "toolchain.json")
    require(capture_toolchain() == toolchain, "Build producer compiler changed during validation")
    ci_fixtures.bundle(workspace, payload / "workspace-fixtures.tar.gz")
    receipt = ci_fanout.create_build_receipt(release_gate.identity(), os_label, toolchain, str(workspace),
        read(evidence / "workspace-inventory.json"), read(evidence / "workspace-artifacts.jsonl"),
        ci_fixtures.digest(payload / "workspace-archive.tar.zst"), ci_fixtures.digest(payload / "workspace-fixtures.tar.gz"))
    write_new(evidence / "build.json", encode(receipt))
    for name in ("build.json", "workspace-inventory.json", "workspace-artifacts.jsonl"):
        write_new(payload / name, read(evidence / name))
    print(json.dumps({"archive_bytes": (payload / "workspace-archive.tar.zst").stat().st_size,
                      "fixture_bytes": (payload / "workspace-fixtures.tar.gz").stat().st_size}))


def upload_marker():
    import ci_fanout
    print(ci_fanout.upload_marker(int(os.environ["CI_UPLOAD_ID"]), os.environ["CI_UPLOAD_DIGEST"],
                                 os.environ["CI_UPLOAD_NAME"]), flush=True)


def download_payload(api, os_label, artifact_id, artifact_digest, destination):
    require(type(artifact_id) is int and artifact_id > 0, "Invalid payload artifact ID")
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", artifact_digest) is not None, "Invalid payload artifact digest")
    meta = api.get(f"{release_gate.API_ROOT}/actions/artifacts/{artifact_id}")
    expected_name = f"workspace-payload-{os_label}-{os.environ['GITHUB_RUN_ID']}-{os.environ['GITHUB_RUN_ATTEMPT']}"
    require(meta["id"] == artifact_id and meta["expired"] is False and meta["name"] == expected_name
            and meta["digest"] == artifact_digest and meta["workflow_run"]["id"] == int(os.environ["GITHUB_RUN_ID"]),
            "Wrong current-attempt workspace payload artifact")
    require(type(meta["size_in_bytes"]) is int and 0 < meta["size_in_bytes"] <= MAX_PAYLOAD_BYTES,
            "Oversized workspace payload")
    destination = Path(destination)
    destination.mkdir(exist_ok=False)
    path = destination / "download.zip"
    request = Request(f"https://api.github.com{release_gate.API_ROOT}/actions/artifacts/{artifact_id}/zip",
                      headers={"Authorization": f"Bearer {api.token}", "Accept": "application/vnd.github+json"})
    hasher, size = hashlib.sha256(), 0
    with api.opener.open(request, timeout=120) as response, path.open("xb") as output:
        while chunk := response.read(1024 * 1024):
            size += len(chunk)
            require(size <= MAX_PAYLOAD_BYTES, "Workspace payload download exceeded limit")
            hasher.update(chunk)
            output.write(chunk)
    require(size == meta["size_in_bytes"] and "sha256:" + hasher.hexdigest() == artifact_digest,
            "Workspace payload download digest/size mismatch")
    with zipfile.ZipFile(path) as archive:
        entries = release_gate.zip_members(archive)
        require(set(entries) == PAYLOAD_FILES and sum(item.file_size for item in entries.values()) <= MAX_PAYLOAD_BYTES,
                "Wrong workspace payload archive layout")
        for name, item in entries.items():
            with archive.open(item) as source, (destination / name).open("xb") as output:
                while chunk := source.read(1024 * 1024):
                    output.write(chunk)
    # This is the just-created transport envelope, not retained test evidence.
    path.unlink()


def receive(os_label):
    workspace, evidence, payload, shard = roots()
    timed_stage("payload-download-and-envelope", download_payload, release_gate.Api(), os_label,
                int(os.environ["CI_PAYLOAD_ID"]), os.environ["CI_PAYLOAD_DIGEST"], payload)
    build = json_read(payload / "build.json")
    expected = release_gate.identity()
    expected["job"] = OSES[os_label][0]
    require(type(build) is dict and build.get("identity") == expected and build.get("os") == os_label,
            "Workspace payload belongs to another source/run/attempt/producer")
    require(build["workspace"] == str(workspace), "Consumer workspace differs from embedded producer paths")
    require(ci_fixtures.digest(payload / "workspace-archive.tar.zst") == build["archive_sha256"]
            and ci_fixtures.digest(payload / "workspace-fixtures.tar.gz") == build["fixtures_sha256"],
            "Workspace payload contents differ from producer manifest")
    shard.mkdir(exist_ok=False)
    timed_stage("archive-extract-and-inventory", list_archive, payload / "workspace-archive.tar.zst",
                workspace, shard / "consumer-inventory.json")
    artifacts = [ci_inventory.load_json(line) for line in read(payload / "workspace-artifacts.jsonl").decode("utf-8").splitlines() if line.strip()]
    producer_selection = ci_inventory.selected_tests(json_read(payload / "workspace-inventory.json"), artifacts)
    consumer_inventory = json_read(shard / "consumer-inventory.json")
    consumer_selection = ci_inventory.selected_tests(consumer_inventory, artifacts)
    require(consumer_selection == producer_selection, "Consumer full inventory differs from archived build selection")
    if os_label == "ubuntu-24.04":
        metadata = workspace / "target/nextest"
        require((metadata / "cargo-metadata.json").is_file(), "Missing extracted Cargo metadata")
        binaries = json_read(metadata / "binaries-metadata.json")
        # nextest 0.9.154 stores original libdirs in the archive, but only remaps
        # them in memory during extraction. Preserve that runtime mapping from
        # the verified full listing, without dropping any compiled binaries.
        binaries["rust-build-meta"]["platforms"] = consumer_inventory["rust-build-meta"]["platforms"]
        write_new(metadata / "runtime-binaries-metadata.json", encode(binaries))
    restored = timed_stage("fixture-restore", ci_fixtures.restore, workspace, payload / "workspace-fixtures.tar.gz")
    timed_stage("fixture-publish", ci_fixtures.publish, *restored,
                os.environ["GITHUB_ENV"], os.environ["GITHUB_PATH"])


def run_shard(index):
    workspace, evidence, payload, shard = roots()
    require(type(index) is int and 1 <= index <= SHARDS, "Shard index outside approved eight-shard plan")
    require(all(os.environ.get(key) for key in ("MERCURY_MCP_NATIVE_PEER", "MERCURY_PYTHON_HOST",
            "MERCURY_TEST_DESKTOP_EXE", "WARLOCK_MCP_TEST_EXE", "LEXICON_ADAPTERS", "PYO3_PYTHON")),
            "Missing explicit shard runtime fixture")
    require(not any(os.environ.get(key) for key in ("MERCURY_CI_LIST_ONLY", "MERCURY_TEST_REPORT_PROCESS", "GATEWAY_STATUS_REPORT_URL")),
            "Discovery-only poison environment leaked into test execution")
    reuse = archive_options(payload / "workspace-archive.tar.zst", workspace)
    if os.environ.get("RUNNER_OS") == "Linux":
        metadata = workspace / "target/nextest"
        cargo = metadata / "cargo-metadata.json"
        binaries = metadata / "runtime-binaries-metadata.json"
        require(cargo.is_file() and binaries.is_file(), "Missing extracted nextest reuse metadata")
        reuse = ["--cargo-metadata", str(cargo), "--binaries-metadata", str(binaries),
                 "--workspace-remap", str(workspace), "--target-dir-remap", str(workspace / "target")]
    phase("execute-workspace-shard", ["cargo-nextest", "nextest", "run",
        *reuse, "--profile", "ci",
        "--partition", f"slice:{index}/{SHARDS}", "--no-fail-fast", "--retries", "0", "--no-tests", "fail"], evidence=shard)


def record_shard(os_label, index):
    import ci_fanout
    workspace, evidence, payload, shard = roots()
    junit = read(workspace / "target/nextest/ci/junit.xml")
    # Preserve a partial/failed raw report before the success-receipt validator.
    write_new(shard / "junit.xml", junit)
    receipt = ci_fanout.create_shard_receipt(release_gate.identity(), os_label, index, read(payload / "build.json"),
        int(os.environ["CI_PAYLOAD_ID"]), os.environ["CI_PAYLOAD_DIGEST"], junit, read(shard / "phases.jsonl"))
    write_new(shard / "shard.json", encode(receipt))


def diagnostics():
    cases = ("output::single_delta_retains_exact_raw_entry_without_rejected_live_text",
             "output::redirected_request_retains_failed_piece_on_its_original_entry_only")
    prefix = ["cargo", "+stable", "test", "--locked", "--workspace", "--features", applicability.NORMAL_FEATURE,
              "--test", "loop_guards", "--"]
    failed = False
    for case in cases:
        listing = subprocess.run(prefix + [case, "--exact", "--list", "--format=terse"],
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8", errors="strict")
        print(listing.stdout, flush=True)
        names = [line[:-6] for line in listing.stdout.splitlines() if line.endswith(": test")]
        if listing.returncode or names != [case]:
            failed = True
            continue
        result = subprocess.run(prefix + [case, "--exact", "--nocapture"], stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, encoding="utf-8", errors="strict")
        print(result.stdout, flush=True)
        summaries = re.findall(r"test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;", result.stdout)
        if result.returncode or summaries != [("1", "0", "0")]:
            failed = True
    require(not failed, "An exact output diagnostic failed or selected a partial inventory")


def aggregate(os_label):
    import ci_fanout
    identity = release_gate.identity()
    result = ci_fanout.validate_aggregate(release_gate.Api(), identity, os_label)
    workspace, evidence, payload, shard = roots()
    write_new(Path(os.environ["RUNNER_TEMP"]) / "workspace-coverage.json", encode(result))
    if os_label == "windows-2022":
        # The verified PRODUCER compiler built the tests; this runner only aggregates.
        contract = {"schema_version": 1, "identity": identity, "toolchain": result["producer_toolchain"],
                    "recipe": copy.deepcopy(applicability.NORMAL_RECIPE)}
        applicability._validate_contract(contract)
        line = applicability.MARKER + json.dumps(contract, sort_keys=True, separators=(",", ":"), allow_nan=False)
        applicability._bounded_text(line, applicability.MAX_RECORD_BYTES, "contract marker line")
        print(line, flush=True)
    print(json.dumps(result, sort_keys=True), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=("init", "archive", "inventory", "record-build", "upload", "receive", "run-shard", "record-shard", "diagnostics", "aggregate"))
    parser.add_argument("--os", required=True, choices=OSES)
    parser.add_argument("--index", type=int)
    args = parser.parse_args()
    try:
        validate_context(args.os)
        handlers = {"init": init_build, "archive": archive_tests, "inventory": inventory,
                    "record-build": lambda: record_build(args.os), "upload": upload_marker,
                    "receive": lambda: receive(args.os), "run-shard": lambda: run_shard(args.index),
                    "record-shard": lambda: record_shard(args.os, args.index), "diagnostics": diagnostics,
                    "aggregate": lambda: aggregate(args.os)}
        handlers[args.action]()
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"Workspace CI failed closed: {error}\n")


if __name__ == "__main__":
    main()
