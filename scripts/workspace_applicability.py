"""Bounded Windows workspace applicability contract (stdlib only)."""
from __future__ import annotations

import copy
import datetime
import json
import os
import re
import subprocess
from pathlib import Path
import tomllib

SCHEMA_VERSION = 1
MARKER = "MERCURY_WORKSPACE_APPLICABILITY "
WINDOWS_TARGET = "x86_64-pc-windows-msvc"
NORMAL_FEATURE = "mercury-cliproxyapi-launcher/gateway"
PORTABLE_FLAGS = "-C target-cpu=x86-64"
TARGET_FLAGS_ENV = "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS"
MAX_LOG_BYTES = 8 * 1024 * 1024
MAX_RECORD_BYTES = 16 * 1024
MAX_TOOLCHAIN_BYTES = 4096
REPOSITORY = "lmaohhh/mercury-souffle"
REPOSITORY_ID = 1503297397
PR_WORKFLOW = ".github/workflows/pr-check-tests.yml"
WORKSPACE_JOB = "workspace"
WINDOWS_JOB_NAME = "Workspace checks and tests (windows-2022)"
STABLE_UPDATE_COMMAND = ("rustup", "update", "stable")

# Parent workflow-contract tests can verify these without invoking Cargo.
_CARGO_WORKSPACE = ("--locked", "--workspace", "--features", NORMAL_FEATURE)
CHECK_COMMAND = ("cargo", "+stable", "check", *_CARGO_WORKSPACE)
COMPILE_COMMAND = ("cargo", "+stable", "test", *_CARGO_WORKSPACE,
                   "--no-run", "--message-format=json-render-diagnostics")
LIST_COMMAND = ("cargo", "+stable", "nextest", "list", *_CARGO_WORKSPACE,
                "--message-format", "json")
RUN_COMMAND = ("cargo", "+stable", "nextest", "run", *_CARGO_WORKSPACE,
               "--profile", "ci", "--no-fail-fast", "--retries", "0", "--no-tests", "fail")
DOCTEST_COMMAND = ("cargo", "+stable", "test", *_CARGO_WORKSPACE, "--doc", "--no-fail-fast")
PORTABLE_ENV = {"RUSTUP_TOOLCHAIN": "stable", "RUSTFLAGS": PORTABLE_FLAGS,
                TARGET_FLAGS_ENV: PORTABLE_FLAGS, "RUSTDOCFLAGS": PORTABLE_FLAGS}
EMPTY_FLAG_ENV = ("CARGO_ENCODED_RUSTFLAGS", "CARGO_ENCODED_RUSTDOCFLAGS")
FORBIDDEN_OVERRIDES = (
    "RUSTC", "RUSTDOC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP",
    "CARGO_BUILD_TARGET", "CARGO_BUILD_RUSTFLAGS", "CARGO_BUILD_RUSTDOCFLAGS",
    "CARGO_BUILD_RUSTC", "CARGO_BUILD_RUSTDOC", "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_PROFILE",
)
NORMAL_RECIPE = {
    "target": WINDOWS_TARGET, "locked": True, "workspace": True, "default_features": True,
    "features": [NORMAL_FEATURE], "profiles": {"check": "dev", "test": "test"},
    "flags": {"RUSTFLAGS": PORTABLE_FLAGS, TARGET_FLAGS_ENV: PORTABLE_FLAGS,
              "RUSTDOCFLAGS": PORTABLE_FLAGS, **dict.fromkeys(EMPTY_FLAG_ENV, "")},
}
_IDENTITY_KEYS = {"commit", "tree", "parents", "event_head", "base", "repository_id",
                  "run_id", "run_attempt", "workflow_ref", "job"}
_SHA = re.compile(r"[0-9a-f]{40}")
_VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
_STAMP = r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,9})?Z"
_MARKER_LINE = re.compile(r"(?:(?P<timestamp>" + _STAMP + r") )?" + re.escape(MARKER)
                          + r"(?P<payload>[^\r\n]+)")


class ContractError(ValueError):
    """Base error for fail-closed applicability validation."""


class ContractSchemaError(ContractError):
    """Malformed or unsupported contract/log/recipe."""


class ContractIdentityError(ContractError):
    """Contract does not bind to the exact caller-selected source/run/job."""


class ToolchainProbeError(ContractError):
    """The explicit stable toolchain could not be recorded safely."""


class ToolchainMismatchError(ContractError):
    """CI and updated local stable compiler identities differ."""


def _require(condition, message):
    if not condition:
        raise ContractSchemaError(message)


def _mapping(value, keys, label):
    _require(type(value) is dict and value.keys() == set(keys), f"Wrong {label} object fields")


def _bounded_text(value, maximum, label):
    _require(type(value) in (str, bytes), f"Expected {label} text or UTF-8 bytes")
    _require(len(value) <= maximum, f"Oversized {label}")
    try:
        raw = value.encode("utf-8", errors="strict") if type(value) is str else value
        _require(len(raw) <= maximum, f"Oversized {label}")
        return raw.decode("utf-8", errors="strict")
    except UnicodeError:
        raise ContractSchemaError(f"Invalid UTF-8 in {label}") from None


def _validate_identity(identity):
    _mapping(identity, _IDENTITY_KEYS, "source/run/job identity")
    for name in ("commit", "tree", "event_head", "base"):
        _require(type(identity[name]) is str and _SHA.fullmatch(identity[name]) is not None,
                 f"Expected exact lowercase SHA for identity.{name}")
    parents = identity["parents"]
    _require(type(parents) is list and len(parents) in (1, 2)
             and all(type(p) is str and _SHA.fullmatch(p) for p in parents)
             and len(set(parents)) == len(parents), "Expected exact distinct identity.parents")
    for name in ("repository_id", "run_id", "run_attempt"):
        _require(type(identity[name]) is int and 0 < identity[name] <= 9223372036854775807,
                 f"Expected bounded positive integer identity.{name}")
    _require(identity["repository_id"] == REPOSITORY_ID, "Wrong workspace repository_id")
    _require(identity["job"] == WORKSPACE_JOB, "Wrong Windows workspace job key")
    prefix = re.escape(f"{REPOSITORY}/{PR_WORKFLOW}@refs/pull/")
    _require(type(identity["workflow_ref"]) is str
             and re.fullmatch(prefix + r"[1-9][0-9]{0,19}/merge", identity["workflow_ref"]) is not None,
             "Wrong trusted PR workspace workflow_ref")


def _version_header(line, executable):
    match = re.fullmatch(executable + r" (?P<release>" + _VERSION
                         + r") \((?P<commit>[0-9a-f]{7,40}) (?P<date>[0-9]{4}-[0-9]{2}-[0-9]{2})\)", line)
    _require(match is not None, f"Expected stable {executable} version, not beta/nightly/custom")
    try:
        datetime.date.fromisoformat(match["date"])
    except ValueError:
        raise ContractSchemaError(f"Invalid {executable} commit date") from None
    return match


def _compiler_lines(value, label):
    _require(type(value) is str and bool(value), f"Missing exact {label} stdout")
    text = _bounded_text(value, MAX_TOOLCHAIN_BYTES, label)
    _require(text.isascii(), f"Non-ASCII {label} stdout")
    normalized = text.replace("\r\n", "\n")
    _require("\r" not in normalized, f"Malformed line endings in {label} stdout")
    # Preserve original stdout in the contract; only inspection normalizes CRLF.
    return normalized.split("\n")[:-1] if normalized.endswith("\n") else normalized.split("\n")


def _validate_toolchain(toolchain):
    _mapping(toolchain, {"channel", "rustc_vv", "cargo_v"}, "toolchain")
    _require(toolchain["channel"] == "stable", "Expected explicitly selected stable channel")
    lines = _compiler_lines(toolchain["rustc_vv"], "rustc -vV")
    header = _version_header(lines[0], "rustc")
    fields = {}
    for line in lines[1:]:
        key, separator, value = line.partition(": ")
        _require(bool(separator) and key not in fields, "Malformed/duplicate rustc -vV field")
        fields[key] = value
    _mapping(fields, {"binary", "commit-hash", "commit-date", "host", "release", "LLVM version"},
             "rustc -vV")
    _require(fields["binary"] == "rustc" and _SHA.fullmatch(fields["commit-hash"]) is not None
             and fields["commit-hash"].startswith(header["commit"])
             and fields["commit-date"] == header["date"] and fields["release"] == header["release"],
             "Inconsistent exact rustc compiler identity")
    _require(fields["host"] == WINDOWS_TARGET, "Expected x86_64-pc-windows-msvc compiler host")
    _require(re.fullmatch(_VERSION, fields["LLVM version"]) is not None, "Invalid rustc LLVM version")
    cargo_lines = _compiler_lines(toolchain["cargo_v"], "cargo -V")
    _require(len(cargo_lines) == 1, "Expected exact single-line cargo -V stdout")
    _version_header(cargo_lines[0], "cargo")


def _typed_equal(actual, expected):
    if type(actual) is not type(expected):
        return False
    if type(expected) is dict:
        return actual.keys() == expected.keys() and all(_typed_equal(actual[k], v) for k, v in expected.items())
    if type(expected) is list:
        return len(actual) == len(expected) and all(_typed_equal(a, b) for a, b in zip(actual, expected))
    return actual == expected


def _validate_contract(contract):
    _mapping(contract, {"schema_version", "identity", "toolchain", "recipe"}, "contract")
    _require(type(contract["schema_version"]) is int and contract["schema_version"] == SCHEMA_VERSION,
             "Unsupported contract schema_version")
    _validate_identity(contract["identity"])
    _validate_toolchain(contract["toolchain"])
    _require(_typed_equal(contract["recipe"], NORMAL_RECIPE),
             "Wrong normal workspace recipe: target/features/profiles/portable flags")


def _unique_object(pairs):
    result = {}
    for key, value in pairs:
        _require(key not in result, "Duplicate contract JSON key")
        result[key] = value
    return result


def _reject_number(value):
    raise ContractSchemaError("Nonfinite or floating-point contract JSON number")


def _configuration_roots(workspace, home, environment):
    cargo = Path(environment.get("CARGO_HOME") or home / ".cargo")
    if not cargo.is_absolute():
        cargo = workspace / cargo
    return {parent / ".cargo" for parent in (workspace, *workspace.parents)} | {cargo}


def validate_build_inputs(workspace=None, home=None, environment=None):
    """Reject unbound compiler/target/profile config before builds and emission.

    Transport/registry configuration does not select a compiler or build recipe.
    It may remain; unknown or code-affecting tables require explicit support.
    """
    environment = os.environ if environment is None else environment
    for name in (*EMPTY_FLAG_ENV, *FORBIDDEN_OVERRIDES):
        if environment.get(name, ""):
            raise ToolchainProbeError(f"Unsupported workspace environment override: {name}")
    if any(name.startswith("CARGO_PROFILE_") for name in environment):
        raise ToolchainProbeError("Unsupported CARGO_PROFILE_* workspace override")
    workspace = Path.cwd().resolve() if workspace is None else Path(workspace).resolve()
    home = Path.home() if home is None else Path(home)
    for root in _configuration_roots(workspace, home, environment):
        for filename in ("config", "config.toml"):
            path = root / filename
            if not path.exists():
                continue
            try:
                with path.open("rb") as source:
                    configuration = tomllib.load(source)
            except (OSError, ValueError):
                raise ToolchainProbeError("Unreadable/invalid Cargo configuration") from None
            if set(configuration) - {"net", "http", "registry", "registries", "source"}:
                raise ToolchainProbeError("Unsupported effective Cargo configuration")


def record_toolchain():
    """Read exact version stdout; caller must update stable and select it first.

    Uses plain commands so the same RUSTUP_TOOLCHAIN=stable applies to bare
    nested builds. No updates/installs, network calls, or subprocesses at import.
    """
    environment = os.environ.copy()
    if environment.get("RUSTUP_TOOLCHAIN") != "stable":
        raise ToolchainProbeError("Set RUSTUP_TOOLCHAIN=stable after updating stable")
    environment["RUSTUP_AUTO_INSTALL"] = "0"  # A missing installation must fail, not download.
    result = {"channel": "stable"}
    for key, command in (("rustc_vv", ["rustc", "-vV"]), ("cargo_v", ["cargo", "-V"])):
        try:
            completed = subprocess.run(command, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                       timeout=30, env=environment)
            raw = completed.stdout
            if type(raw) is not bytes or not 0 < len(raw) <= MAX_TOOLCHAIN_BYTES:
                raise ToolchainProbeError(f"Missing/oversized {command[0]} version stdout")
            result[key] = raw.decode("ascii", errors="strict")
        except (OSError, subprocess.SubprocessError, UnicodeError):
            raise ToolchainProbeError(f"Failed read-only {command[0]} version query") from None
    try:
        _validate_toolchain(result)
    except ContractSchemaError as error:
        raise ToolchainProbeError(str(error)) from None
    return result


def emit_contract(identity):
    """Return one log marker line (no newline); only the successful job prints it.

    The trusted workflow must verify the command recipe, no Cargo config/profile
    overrides, and successful complete tests. This declaration cannot prove them.
    """
    _validate_identity(identity)  # Never probe on an incomplete caller binding.
    for name, expected in PORTABLE_ENV.items():
        if os.environ.get(name) != expected:
            raise ToolchainProbeError(f"Emitter requires explicit {name}={expected}")
    for name in (*EMPTY_FLAG_ENV, *FORBIDDEN_OVERRIDES):
        if os.environ.get(name, ""):
            raise ToolchainProbeError(f"Unsupported workspace environment override: {name}")
    if any(name.startswith("CARGO_PROFILE_") for name in os.environ):
        raise ToolchainProbeError("Unsupported CARGO_PROFILE_* workspace override")
    contract = {"schema_version": SCHEMA_VERSION, "identity": copy.deepcopy(identity),
                "toolchain": record_toolchain(), "recipe": copy.deepcopy(NORMAL_RECIPE)}
    _validate_contract(contract)
    line = MARKER + json.dumps(contract, sort_keys=True, separators=(",", ":"), allow_nan=False)
    _bounded_text(line, MAX_RECORD_BYTES, "contract marker line")
    return line


def parse_contract(log, expected_identity):
    """Validate one exact trusted Windows job's log, without local tool queries.

    expected_identity must be caller-verified, not copied from untrusted log JSON.
    The caller authenticates the completed job/check and downloads that exact log.
    """
    _validate_identity(expected_identity)
    text = _bounded_text(log, MAX_LOG_BYTES, "job log")
    _require(text.count(MARKER.rstrip()) == 1, "Missing/ambiguous applicability marker in exact job log")
    line = next(line.removesuffix("\r") for line in text.split("\n") if MARKER.rstrip() in line)
    _bounded_text(line, MAX_RECORD_BYTES, "contract marker line")
    match = _MARKER_LINE.fullmatch(line)
    _require(match is not None, "Malformed applicability marker line or GitHub ISO timestamp")
    if match["timestamp"]:
        try:
            datetime.datetime.fromisoformat(match["timestamp"].replace("Z", "+00:00"))
        except ValueError:
            raise ContractSchemaError("Invalid GitHub ISO timestamp") from None
    try:
        contract = json.loads(match["payload"], object_pairs_hook=_unique_object,
                              parse_constant=_reject_number, parse_float=_reject_number)
    except ContractSchemaError:
        raise
    except (ValueError, RecursionError):
        raise ContractSchemaError("Malformed contract JSON") from None
    _validate_contract(contract)
    if contract["identity"] != expected_identity:
        raise ContractIdentityError("Contract source/tree/run/attempt/job differs from exact expected identity")
    return contract


def compare_toolchain(contract, actual):
    """Require byte-for-byte version stdout equality after local stable update.

    Do NOT call on the Ubuntu gate/publisher. Only Windows preproduction records
    actual after its successful rustup update stable with RUSTUP_TOOLCHAIN=stable.
    """
    _validate_contract(contract)
    _validate_toolchain(actual)
    different = [name for name in ("rustc_vv", "cargo_v") if contract["toolchain"][name] != actual[name]]
    if different:
        raise ToolchainMismatchError("CI contract differs from updated local stable: " + ", ".join(different))
