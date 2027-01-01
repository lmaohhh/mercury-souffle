"""One owner-approved stdout-only Cargo excerpt; not standing export authority.

No arguments, arbitrary paths, alternate readers, writes, probes or retries.
The sibling classifier owns hosted/run identity and the unchanged 1 MiB reader.
Redaction is conservative, not a guarantee that every ordinary detail is private.
"""
import importlib.util
import json
import os
from pathlib import Path
import re
import sys
import unicodedata

OUTPUT_CAP = 8192  # Entire ASCII JSON record, including metadata and final LF.
PROCESS_CAP = 64 * 1024
_STATES = {"ok", "missing", "unsafe", "io_error", "changed"}
_ANSI = re.compile(
    r"(?:\x1b\[|\x9b)[0-?]*[ -/]*[@-~]"
    r"|(?:\x1b\]|\x9d)[^\x07\x1b\x9c]*(?:\x07|\x1b\\|\x9c|$)"
    r"|\x1b[PX^_][^\x1b\x9c]*(?:\x1b\\|\x9c|$)|\x1b[@-_]"
)
_CREDENTIAL = re.compile(
    r"auth|bearer|pass(?:word|wd|phrase)|secret|token|cookie|credential|private[ _-]*key"
    r"|(?:api|access|client|signing)[ _-]*key|\bpwd\s*[:=]|\bkey\s*[:=]"
    r"|(?:session|csrf)[ _-]*(?:id|key)?\s*[:=]|github_pat_|gh[pousr]_|ssh-(?:rsa|ed25519)"
    r"|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"
    r"|\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b", re.IGNORECASE
)
_PEM = re.compile(r"-{2,}(BEGIN|END)[^\n-]*PRIVATE[ _-]*KEY-{2,}", re.IGNORECASE)
_BASE64_LINE = re.compile(r"[A-Za-z0-9+/]{32,}={0,2}")
_QUOTED = re.compile(r"\"[^\"\n]*\"|'[^'\n]*'|`[^`\n]*`")
_URL = re.compile(
    r"(?:\b[a-z][a-z0-9+.-]{0,31}://|\bwww\.)[^\s<>\"'`]+"
    r"|\b[A-Za-z0-9._-]+@[A-Za-z0-9._-]+:[^\s<>\"'`]+", re.IGNORECASE
)
_TOKEN = re.compile(r"[^\s<>\"'`|=]+")
_DRIVE = re.compile(r"(?<![A-Za-z0-9])[A-Za-z]:")

class _Closed(ValueError):
    pass


def _classifier():
    # Fixed sibling file only: never search sys.path or accept a caller filename.
    spec = importlib.util.spec_from_file_location(
        "_focused_cargo_excerpt_reader", Path(__file__).with_name("cargo_failure_receipt.py"))
    if spec is None or spec.loader is None:
        raise _Closed()
    reader = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(reader)
    return reader


def _sanitize(data):
    if type(data) is not bytes or len(data) > PROCESS_CAP:
        raise _Closed()
    text, count = _ANSI.subn("", data.decode("utf-8", errors="replace"))
    cleaned = []
    for char in text:
        if char == "\n":
            cleaned.append(char)  # JSON escapes all excerpt newlines on the wire.
        elif char == "\t":
            cleaned.append(" ")
            count += 1
        elif unicodedata.category(char) in {"Cc", "Cf", "Cs", "Zl", "Zp"}:
            count += 1  # Strip hidden controls/separators before credential matching.
        else:
            cleaned.append(char)
    text = "".join(cleaned)
    first_boundary = _PEM.search(text)
    # A tail may contain the end of a block whose opening is outside the sample.
    in_private = bool(first_boundary and first_boundary.group(1).upper() == "END")
    retained = []
    for line in text.splitlines(keepends=True):
        boundary = _PEM.search(line)
        if in_private or boundary:
            in_private = not (boundary and boundary.group(1).upper() == "END")
            count += 1
            continue
        if _CREDENTIAL.search(line) or _BASE64_LINE.fullmatch(line.strip()):
            count += 1
            continue  # Drop the entire line, never just the apparent value.
        retained.append(line)
    text = "".join(retained)

    def quoted(match):
        nonlocal count
        value = match.group()
        if "/" in value or "\\" in value or _DRIVE.search(value):
            count += 1
            return "[path]"  # Includes quoted Windows/UNC paths containing spaces.
        return value

    text = _QUOTED.sub(quoted, text)
    text, urls = _URL.subn("[url]", text)
    count += urls

    def path(match):
        nonlocal count
        value = match.group()
        if "/" in value or "\\" in value or _DRIVE.search(value):
            count += 1
            return "[path]"
        return value

    # Token scanning avoids quadratic path regex backtracking on very long lines.
    text = _TOKEN.sub(path, text)
    commands = text.count("::")
    text = text.replace("::", ": :")
    return text, count + commands


def _wire(base, text, truncated):
    record = dict(base, excerpt=text, excerpt_bytes=len(text.encode("utf-8")), truncated=truncated)
    return json.dumps(record, ensure_ascii=True, sort_keys=True, separators=(",", ":"),
                      allow_nan=False).encode("ascii") + b"\n"


def _fit(base, text, truncated):
    payload = _wire(base, text, truncated)
    if len(payload) <= OUTPUT_CAP:
        return payload
    # Fit the sanitized suffix, not bytes or raw lines. Escapes and metadata count.
    low, high = 0, len(text)
    while low < high:
        middle = (low + high + 1) // 2
        if len(_wire(base, text[-middle:], True)) <= OUTPUT_CAP:
            low = middle
        else:
            high = middle - 1
    payload = _wire(base, text[-low:] if low else "", True)
    if len(payload) > OUTPUT_CAP:
        raise _Closed()
    return payload


def _render(reader, row, data):
    # Refuse unknown or internally inconsistent reader outcomes; no raw fallback.
    if (reader.READ_CAP != 1024 * 1024 or type(row) is not dict or
            set(row) != set(reader._row("missing")) or type(data) is not bytes or
            len(data) > reader.READ_CAP):
        raise _Closed()
    state = row["state"]
    if (type(state) is not str or state not in _STATES or type(row["truncated"]) is not bool or
            not all(type(row[key]) is int and 0 <= row[key] < 2**63
                    for key in ("file_bytes", "sampled_bytes", "sample_offset"))):
        raise _Closed()
    if state == "ok":
        size = row["file_bytes"]
        offset = max(0, size - reader.READ_CAP)
        if len(data) != min(size, reader.READ_CAP) or row != reader._row("ok", data, size, offset):
            raise _Closed()
    elif data or row != reader._row(state):
        raise _Closed()
    base = dict(schema=1, kind="focused_cargo_error_excerpt_v1", state=state,
                file_bytes=row["file_bytes"], sampled_bytes=len(data),
                processed_bytes=0, redaction_count=0)
    if state != "ok":
        return _fit(base, "", False)
    tail = data[-PROCESS_CAP:]
    base["processed_bytes"] = len(tail)  # Charged before dropping a partial line.
    truncated = bool(row["sample_offset"] or len(data) > PROCESS_CAP)
    if truncated:
        # A credential/path prefix may have been clipped. Never retain its suffix.
        tail = tail.partition(b"\n")[2]
    text, base["redaction_count"] = _sanitize(tail)
    return _fit(base, text, truncated)


def main():
    try:
        if len(sys.argv) != 1:
            return 2
        reader = _classifier()
        root = reader._hosted_root(os.environ)
        row, data = reader._read_log(root, "stderr")  # Only baseline-time.stderr.
        payload = _render(reader, row, data)
        if sys.stdout.buffer.write(payload) != len(payload):
            return 1
        sys.stdout.buffer.flush()
        return 0
    except Exception:
        # Numeric failure only: no traceback, exception text, env dump or fallback.
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
