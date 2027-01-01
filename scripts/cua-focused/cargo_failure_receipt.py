"""Failure-only, bounded Cargo signals; never export private log text.

Outside runner/: no imports of, or changes to, the authenticated runner.
CLI has no arguments. Inputs and output are fixed descendants of the hosted run.
Signals are observations, not an established root cause. No Cargo/probe is run.
"""
from __future__ import annotations
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys

READ_CAP = 1024 * 1024  # Per log, including a tail sample of an oversized log.
RECEIPT_CAP = 16 * 1024
CODE_CAP = 64
LOG_NAMES = {"stdout": "baseline-time.stdout", "stderr": "baseline-time.stderr"}
STATES = {"ok", "missing", "unsafe", "io_error", "changed"}
EMPTY_HASH = hashlib.sha256(b"").hexdigest()
# Only fixed enums can leave this table. Matched bytes never leave the scanner.
RULES = {
    "cargo_configuration": rb"(?:could not|couldn't) load cargo configuration|failed to (?:parse|load) configuration|failed to read[^\n]{0,512}config\.toml",
    "cargo_cli": rb"unexpected argument|no such command:|requires a value but none was supplied|invalid value[^\n]{0,512}for ['`]-",
    "cargo_unstable_option": rb"only (?:accepted|available) on the nightly|unstable (?:option|feature)|requires (?:the )?unstable-options",
    "lockfile": rb"lock ?file[^\n]{0,512}(?:needs to be updated|cannot be updated|needs to be generated|version|does not exist)|attempting to update the lock file|cannot update[^\n]{0,512}lock ?file",
    "manifest_workspace": rb"failed to (?:load|parse)(?: the)? manifest|failed to load workspace member|could not find [`']?cargo\.toml|no targets specified in the manifest|current package believes it's in a workspace|invalid (?:table header|type)[^\n]{0,512}manifest",
    "path_dependency": rb"failed to (?:read|open)[^\n]{0,512}cargo\.toml|failed to load manifest for (?:workspace member|dependency)|path dependency[^\n]{0,512}(?:not found|does not exist)",
    "dependency_resolution": rb"failed to select a version|no matching package named|package id specification[^\n]{0,512}did not match|depends on[^\n]{0,512}feature[^\n]{0,512}does not have|failed to resolve patches|failed to resolve[^\n]{0,512}dependencies",
    "registry_or_git_fetch": rb"failed to (?:download|fetch|update)|unable to update|failed to load source for dependency|failed to get[^\n]{0,512}as a dependency",
    "git_revision_not_found": rb"\b(?:revision|revspec)[ \t][^\r\n]{1,512} not found\b|\b(?:could not|couldn't) find (?:the )?revision\b",
    "git_reference_not_found": rb"\b(?:reference|remote branch)[ \t][^\r\n]{1,512} not found\b|\b(?:could not|couldn't) find remote ref\b|\bfailed to find (?:remote )?branch\b",
    "git_clone_or_checkout": rb"\b(?:failed|unable) to (?:clone|check ?out)\b",
    "git_protocol": rb"\bunsupported url protocol\b|\b(?:transport|protocol) ['`][^'`\r\n]{1,64}['`] (?:is )?not (?:allowed|supported)\b|\bprotocol error: bad line length character\b|\bexpected flush after ref listing\b",
    "registry_auth": rb"failed to authenticate|authentication (?:required|failed)|no token found|authenticated registries require|credential.provider[^\n]{0,512}(?:not|fail|require)|(?:http[^\n]{0,80}|status(?: code)?[^\n]{0,20})(?:401|403)\b|\b(?:could not|failed to) read (?:username|password)\b|\b(?:terminal|credential) prompts? (?:are |is )?disabled\b",
    "registry_http_not_found": rb"\bhttp(?:/[0-9.]{1,8})?(?: (?:response )?(?:status(?: code)?|error|code))?[: \t]{1,8}404\b|\b(?:failed to (?:get successful|receive) http|http response code said error)[^\r\n]{0,512}\b(?:got|error:)[ \t]{1,8}404\b",
    "registry_rate_limit": rb"\bhttp(?:/[0-9.]{1,8})?(?: (?:response )?(?:status(?: code)?|error|code))?[: \t]{1,8}429\b|\b(?:failed to (?:get successful|receive) http|http response code said error)[^\r\n]{0,512}\b(?:got|error:)[ \t]{1,8}429\b|\bapi rate limit exceeded\b",
    "registry_http_server_error": rb"\bhttp(?:/[0-9.]{1,8})?(?: (?:response )?(?:status(?: code)?|error|code))?[: \t]{1,8}5[0-9]{2}\b|\b(?:failed to (?:get successful|receive) http|http response code said error)[^\r\n]{0,512}\b(?:got|error:)[ \t]{1,8}5[0-9]{2}\b",
    "registry_checksum": rb"\bchecksum for[^\r\n]{0,512}(?:changed between lock files|did not match)\b|\bfailed to verify (?:the )?checksum\b|\bchecksum (?:mismatch|verification failed)\b",
    "git_pack": rb"\bpackfile[^\r\n]{0,512}(?:does not match index|is truncated|is corrupt)\b|\bindex-pack (?:failed|died)\b|\binvalid index-pack output\b|\bobject file[^\r\n]{0,512}is empty\b|\bloose object[^\r\n]{0,512}is corrupt\b",
    "cargo_cache": rb"\bfailed to (?:acquire|lock)(?: the)? package cache(?: lock)?\b|\bfailed to (?:parse|read|write|open)(?: the)? (?:package|registry(?: index)?) cache\b|\bfailed to open cache lock file\b",
    "network_dns": rb"could not resolve (?:host|proxy)|failed to (?:resolve host|lookup address)|name or service not known",
    "network_tls": rb"ssl certificate problem|certificate verify failed|tls handshake|schannel:|certificate[^\n]{0,512}(?:has expired|untrusted)",
    "network_transport": rb"spurious network error|failed to connect|connection (?:timed out|refused|reset)|operation (?:timed out|too slow)|network is unreachable|timeout was reached|http[^\n]{0,80}\b(?:429|5[0-9]{2})\b|\bfailed to (?:receive data|send (?:request|data))\b|\berror sending request\b|\bconnection closed prematurely\b|\bunexpected disconnect while reading sideband packet\b|\bhttp/2 stream[^\r\n]{0,128}\bnot closed cleanly\b|\bstream error in the http/2 framing layer\b|\bfailure when receiving data from the peer\b|\bserver returned nothing \(no headers, no data\)|\b(?:failed to (?:get successful|receive) http|http response code said error)[^\r\n]{0,512}\b(?:got|error:)[ \t]{1,8}(?:429|5[0-9]{2})\b",
    "filesystem_path": rb"(?:system cannot find the (?:file|path) specified|no such file or directory|filename (?:or extension is |is )?too long|file name too long|os error (?:2|3|206)\b)",
    "filesystem_permission": rb"access is denied|permission denied|os error (?:5|13)\b",
    "resource_limit": rb"no space left on device|not enough space on the disk|out of memory|insufficient memory|os error (?:28|112)\b",
    "process_spawn": rb"could not execute process|failed to (?:execute|spawn)|process didn't exit successfully",
    "missing_tool_or_target": rb"linker [^\n]{0,512}not found|program not found|target may not be installed|can't find crate for [`']?(?:std|core)|could not find (?:rustc|cargo|link\.exe)",
    "rust_version": rb"requires rustc|rustc [^\n]{0,512}is not supported|rust version[^\n]{0,512}not supported",
    "build_script": rb"failed to run custom build command|build script failed|build-script-build[^\n]{0,512}exit status",
    "linker": rb"linking with[^\n]{0,512}failed|linker command failed|fatal error lnk[0-9]{4}|error lnk[0-9]{4}",
    "missing_peer": rb"missing hosted native peer|mercury_mcp_native_peer[^\n]{0,512}(?:not defined|not set|missing)|native mcp peer[^\n]{0,512}(?:not found|missing)|hosted setup must compile mcp/native_peer\.rs; missing fixture is a failure|fixture must be an absolute built executable|native peer must be an absolute existing executable|missing peer executable",
}
PATTERNS = {key: re.compile(value, re.IGNORECASE) for key, value in RULES.items()}
CATEGORIES = set(RULES) | {"rust_diagnostic"}
CODE = re.compile(r"E[0-9]{4}")

class Unsafe(ValueError):
    pass

class Changed(ValueError):
    pass


def _ordinary(st, directory=False):
    if (getattr(st, "st_file_attributes", 0) & 0x400 or
            not (stat.S_ISDIR(st.st_mode) if directory else stat.S_ISREG(st.st_mode)) or
            not all(type(n) is int and n > 0 for n in (st.st_dev, st.st_ino)) or
            (not directory and st.st_nlink != 1)):
        raise Unsafe()
    return st


def _stamp(st):
    return (st.st_dev, st.st_ino, st.st_mode, st.st_nlink, st.st_size,
            st.st_mtime_ns, st.st_ctime_ns, getattr(st, "st_file_attributes", 0))


def _object_stamp(st):
    # Windows path stat exposes creation ctime; fstat exposes change ctime.
    # Match shared object fields/birth time, then fence EACH API's full stamp.
    stamp = _stamp(st)
    return stamp[:6] + stamp[7:] + (getattr(st, "st_birthtime_ns", None),)


def _directory_ids(path):
    # Outside-in, before any descent; never resolve/follow a reparse point.
    return tuple((st.st_dev, st.st_ino) for st in
                 (_ordinary(p.lstat(), True) for p in (*reversed(path.parents), path)))


def _row(state, data=b"", size=0, offset=0):
    return dict(state=state, file_bytes=size, sample_offset=offset,
                sampled_bytes=len(data), sample_sha256=hashlib.sha256(data).hexdigest(),
                truncated=size > READ_CAP)


def _read_log(root, slot):
    if slot not in LOG_NAMES:
        raise Unsafe()  # Never accept a filename from a caller or log content.
    directory = root / "static" / "logs"
    path = directory / LOG_NAMES[slot]
    try:
        parents = _directory_ids(directory)
        before = _ordinary(path.lstat())
        if not 0 <= before.st_size < 2**63:
            raise Unsafe()
        flags = os.O_RDONLY | getattr(os, "O_BINARY", 0)
        flags |= getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        fd = os.open(path, flags)
        try:
            stream = os.fdopen(fd, "rb")
        except Exception:
            os.close(fd)
            raise
        with stream:
            opened = _ordinary(os.fstat(stream.fileno()))
            if _object_stamp(before) != _object_stamp(opened):
                raise Changed()
            offset = max(0, before.st_size - READ_CAP)
            stream.seek(offset)
            # No cap+1 read, full-file hash, glob, or arbitrary path lookup.
            data = stream.read(min(before.st_size, READ_CAP))
            if (len(data) != min(before.st_size, READ_CAP) or
                    _stamp(opened) != _stamp(_ordinary(os.fstat(stream.fileno()))) or
                    _stamp(before) != _stamp(_ordinary(path.lstat())) or
                    parents != _directory_ids(directory)):
                raise Changed()
        return _row("ok", data, before.st_size, offset), data
    except FileNotFoundError:
        state = "missing"
    except Unsafe:
        state = "unsafe"
    except Changed:
        state = "changed"
    except OSError:
        state = "io_error"
    return _row(state), b""


def _signals(samples):
    categories, codes = set(), set()
    for data in samples:
        if type(data) is not bytes or len(data) > READ_CAP:
            raise Unsafe()
        for key, pattern in PATTERNS.items():
            if pattern.search(data):
                categories.add(key)
        codes.update(m.decode("ascii") for m in re.findall(rb"\berror\[(E[0-9]{4})\]", data))
        for line in data.splitlines():
            if not line.startswith(b"{") or len(line) > 256 * 1024:
                continue
            try:
                value = json.loads(line)
            except (ValueError, UnicodeError, RecursionError):
                continue
            if not isinstance(value, dict) or value.get("reason") != "compiler-message":
                continue
            message = value.get("message")
            if not isinstance(message, dict) or message.get("level") not in ("error", "fatal"):
                continue
            categories.add("rust_diagnostic")
            code = message.get("code")
            if isinstance(code, dict) and type(code.get("code")) is str and CODE.fullmatch(code["code"]):
                codes.add(code["code"])
    if codes:
        categories.add("rust_diagnostic")
    return sorted(categories), sorted(codes)[:CODE_CAP], len(codes) > CODE_CAP


def _receipt(records):
    if set(records) != set(LOG_NAMES):
        raise Unsafe()
    logs = {slot: records[slot][0] for slot in LOG_NAMES}
    samples = []
    for slot in LOG_NAMES:
        row, data = records[slot]
        # Do not interpret the first potentially partial line of a tail sample.
        if row["sample_offset"]:
            data = data.split(b"\n", 1)[1] if b"\n" in data else b""
        samples.append(data)
    categories, codes, clipped = _signals(samples)
    status = ("complete" if all(r["state"] == "ok" and not r["truncated"] for r in logs.values())
              else "partial" if any(r["state"] == "ok" for r in logs.values()) else "unavailable")
    return dict(schema=1, kind="focused_cargo_failure_v1", phase="baseline_time",
                diagnostic_status=status, match_status="signals_present" if categories else "unknown",
                log_read_cap_bytes=READ_CAP, receipt_cap_bytes=RECEIPT_CAP, logs=logs,
                signal_categories=categories, rust_error_codes=codes, rust_codes_clipped=clipped)


def _encode(receipt):
    # Closed output grammar: no arbitrary exception, path, crate, URL, or message field.
    expected = {"schema", "kind", "phase", "diagnostic_status", "match_status", "log_read_cap_bytes",
                "receipt_cap_bytes", "logs", "signal_categories", "rust_error_codes", "rust_codes_clipped"}
    if type(receipt) is not dict or set(receipt) != expected:
        raise Unsafe()
    if (type(receipt["schema"]) is not int or receipt["schema"] != 1 or
            receipt["kind"] != "focused_cargo_failure_v1" or receipt["phase"] != "baseline_time" or
            type(receipt["log_read_cap_bytes"]) is not int or receipt["log_read_cap_bytes"] != READ_CAP or
            type(receipt["receipt_cap_bytes"]) is not int or receipt["receipt_cap_bytes"] != RECEIPT_CAP or
            type(receipt["rust_codes_clipped"]) is not bool):
        raise Unsafe()
    logs = receipt["logs"]
    if type(logs) is not dict or set(logs) != set(LOG_NAMES):
        raise Unsafe()
    for row in logs.values():
        if type(row) is not dict or set(row) != set(_row("missing")):
            raise Unsafe()
        if row["state"] not in STATES or type(row["truncated"]) is not bool:
            raise Unsafe()
        if not all(type(row[k]) is int and 0 <= row[k] < 2**63
                   for k in ("file_bytes", "sample_offset", "sampled_bytes")):
            raise Unsafe()
        if type(row["sample_sha256"]) is not str or not re.fullmatch(r"[0-9a-f]{64}", row["sample_sha256"]):
            raise Unsafe()
        size = row["file_bytes"]
        if (row["sampled_bytes"] != min(size, READ_CAP) or
                row["sample_offset"] != max(0, size - READ_CAP) or row["truncated"] != (size > READ_CAP) or
                (row["state"] != "ok" and row != _row(row["state"]))):
            raise Unsafe()
    for key, allowed, cap in (("signal_categories", CATEGORIES, len(CATEGORIES)),
                              ("rust_error_codes", None, CODE_CAP)):
        values = receipt[key]
        if (type(values) is not list or len(values) > cap or
                not all(type(v) is str and (v in allowed if allowed is not None else CODE.fullmatch(v)) for v in values) or
                values != sorted(set(values))):
            raise Unsafe()
    status = ("complete" if all(r["state"] == "ok" and not r["truncated"] for r in logs.values())
              else "partial" if any(r["state"] == "ok" for r in logs.values()) else "unavailable")
    if (receipt["diagnostic_status"] != status or
            receipt["match_status"] != ("signals_present" if receipt["signal_categories"] else "unknown")):
        raise Unsafe()
    data = json.dumps(receipt, ensure_ascii=True, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("ascii") + b"\n"
    if len(data) > RECEIPT_CAP:
        raise Unsafe()
    return data


def _run_name(run_id, attempt):
    if not all(type(v) is str and re.fullmatch(r"[1-9][0-9]{0,19}", v) for v in (run_id, attempt)):
        raise Unsafe()
    return "focused-cua-" + run_id + "-" + attempt


def _hosted_root(env):
    if (os.name != "nt" or env.get("GITHUB_ACTIONS") != "true" or
            env.get("GITHUB_REPOSITORY") != "lmaohhh/mercury-souffle" or env.get("BUILD_OUTCOME") != "failure"):
        raise Unsafe()
    temp = Path(env.get("RUNNER_TEMP", ""))
    if not temp.is_absolute() or not re.fullmatch(r"[A-Za-z]:", temp.drive) or ".." in temp.parts:
        raise Unsafe()
    return temp / _run_name(env.get("GITHUB_RUN_ID"), env.get("GITHUB_RUN_ATTEMPT"))


def _publish(root, data):
    if type(data) is not bytes or not 0 < len(data) <= RECEIPT_CAP:
        raise Unsafe()
    before = _directory_ids(root)  # Owned root was created/protected by the unchanged builder.
    results = root / "results"
    results.mkdir(mode=0o700, exist_ok=False)  # Never alter existing measurement results.
    _directory_ids(results)
    if before != _directory_ids(root):
        raise Changed()
    with (results / "cargo-failure.json").open("xb") as stream:
        if stream.write(data) != len(data):
            raise Changed()


def main():
    try:
        if len(sys.argv) != 1:
            return 2
        root = _hosted_root(os.environ)
        record = _receipt({slot: _read_log(root, slot) for slot in LOG_NAMES})
        _publish(root, _encode(record))
        return 0
    except Exception:
        # No exception formatting, stderr echo, traceback, or fallback export.
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
