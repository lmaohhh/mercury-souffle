"""Fail-closed selection for the three desktop-focused CI suites; stdlib only."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess

SUITES = ("slash", "local_search", "code_execution")
LANES = {"all": SUITES, "desktop": ("slash", "local_search"), "code_execution": ("code_execution",)}
SHARED_PATHS = (
    "rust-toolchain.toml",
    ".github/workflows/desktop-regressions.yml",
    "scripts/ci_focused.py",
    "scripts/test_ci_focused.py",
    "scripts/ci_focused_source_contract.json",
    "scripts/ci_timed.py",
    "scripts/test_ci_timed.py",
)
COMMIT = re.compile(r"(?:[0-9a-fA-F]{40}|[0-9a-fA-F]{64})\Z")


def all_suites():
    return dict.fromkeys(SUITES, True)


def valid_path(path):
    return (
        isinstance(path, str)
        and bool(path)
        and "\\" not in path
        and "\0" not in path
        and all(part not in ("", ".", "..") for part in path.split("/"))
    )


def validate_contract(contract):
    if not isinstance(contract, dict) or contract.get("version") != 1:
        raise ValueError("unsupported contract")
    suites = contract.get("suites")
    if not isinstance(suites, dict) or set(suites) != set(SUITES):
        raise ValueError("missing suite")
    for suite in SUITES:
        paths = suites[suite]["paths"]
        for event in ("pull_request", "push"):
            patterns = paths[event]
            if not isinstance(patterns, list) or not patterns:
                raise ValueError("missing paths")
            for pattern in patterns:
                if not isinstance(pattern, str):
                    raise ValueError("invalid pattern")
                base = pattern[:-3] if pattern.endswith("/**") else pattern
                if not valid_path(base) or any(c in base for c in "*?[]{}!\r\n"):
                    raise ValueError("only exact paths and trailing /** are supported")


def select_paths(paths, contract, event="pull_request"):
    """Return booleans; malformed, unsupported, empty or unmatched input means ALL."""
    try:
        validate_contract(contract)
        if event not in ("pull_request", "push") or not isinstance(paths, (list, tuple)):
            return all_suites()
        if not paths or not all(valid_path(path) for path in paths):
            return all_suites()
        if any(path in SHARED_PATHS for path in paths):
            return all_suites()
        selected = {}
        for suite in SUITES:
            patterns = contract["suites"][suite]["paths"][event]
            selected[suite] = any(
                path.startswith(pattern[:-2]) if pattern.endswith("/**") else path == pattern
                for pattern in patterns for path in paths
            )
        # A workflow run is never interpreted as permission to run zero suites.
        return selected if any(selected.values()) else all_suites()
    except (KeyError, TypeError, ValueError):
        return all_suites()


def git(repo, *arguments):
    # Only literal read-only subcommands and validated full commit IDs reach here.
    return subprocess.run(
        ["git", "-C", str(repo), *arguments],
        check=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, timeout=30,
    ).stdout


def commit_token(value):
    if not isinstance(value, str) or not COMMIT.fullmatch(value) or set(value) == {"0"}:
        raise ValueError("not a full nonzero commit ID")
    return value


def diff_paths(data):
    if not isinstance(data, bytes) or not data or not data.endswith(b"\0"):
        raise ValueError("missing NUL-terminated diff")
    paths = data[:-1].decode("utf-8", errors="strict").split("\0")
    if not all(valid_path(path) for path in paths):
        raise ValueError("invalid diff path")
    return paths


def plan_suites(repo, event_name, event_path, contract_path):
    if event_name == "workflow_dispatch" or event_name not in ("pull_request", "push"):
        return all_suites()
    try:
        contract = json.loads(Path(contract_path).read_text(encoding="utf-8"))
        validate_contract(contract)
        event = json.loads(Path(event_path).read_text(encoding="utf-8"))
        if not isinstance(event, dict):
            return all_suites()
        head = commit_token(git(repo, "rev-parse", "--verify", "HEAD^{commit}").decode("ascii").strip())
        if event_name == "pull_request":
            if event.get("action") not in ("opened", "reopened", "synchronize"):
                return all_suites()
            if not isinstance(event.get("pull_request"), dict):
                return all_suites()
            # checkout fetch-depth: 2 provides the actual merge HEAD and its parents.
            # Do not use the PR's head/base refs, payload SHAs, or the second parent.
            parents = git(repo, "show", "-s", "--format=%P", head).decode("ascii").strip().split()
            if len(parents) != 2:
                return all_suites()
            before, _ = map(commit_token, parents)
            after = head
        else:
            before = commit_token(event["before"])
            after = commit_token(event["after"])
            if after != head:
                return all_suites()
        # No fetch: unavailable push endpoints (common with depth 2) mean ALL.
        for revision in (before, after):
            git(repo, "cat-file", "-e", revision + "^{commit}")
        paths = diff_paths(git(repo, "diff", "--name-only", "--no-renames", "-z", before, after, "--"))
        return select_paths(paths, contract, event_name)
    except (OSError, ValueError, KeyError, TypeError, UnicodeError, subprocess.SubprocessError):
        return all_suites()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path(os.environ.get("GITHUB_WORKSPACE", ".")))
    parser.add_argument("--contract", type=Path, default=Path(__file__).with_name("ci_focused_source_contract.json"))
    parser.add_argument("--lane", choices=tuple(LANES), default="all")
    args = parser.parse_args(argv)
    selected = plan_suites(
        args.repo, os.environ.get("GITHUB_EVENT_NAME", ""),
        os.environ.get("GITHUB_EVENT_PATH", ""), args.contract,
    )
    # Keep conservative global selection; only then partition fixed matrix lanes.
    selected = {suite: selected[suite] and suite in LANES[args.lane] for suite in SUITES}
    print(json.dumps(selected, sort_keys=True))
    output = os.environ.get("GITHUB_OUTPUT")
    if output:
        with open(output, "a", encoding="utf-8", newline="\n") as stream:
            for suite in SUITES:
                stream.write(f"{suite}={str(selected[suite]).lower()}\n")
            stream.write(f"any_selected={str(any(selected.values())).lower()}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
