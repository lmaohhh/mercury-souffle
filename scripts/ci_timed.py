"""Time one CI phase without capturing output or changing command semantics."""
import argparse
import contextlib
import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import time


def phase_name(value):
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,79}", value):
        raise argparse.ArgumentTypeError("phase names use lowercase letters, digits and hyphens")
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--name", required=True, type=phase_name)
    parser.add_argument("--report", required=True, type=Path)
    parser.add_argument("--stdout-file", type=Path, help="write command stdout directly, without a nested shell")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        parser.error("supply a command after --")

    # Fail before expensive work if the requested receipt cannot be created.
    args.report.parent.mkdir(parents=True, exist_ok=True)
    with args.report.open("a", encoding="utf-8"):
        pass
    row = {"version": 1, "name": args.name,
           "started_at": datetime.datetime.now(datetime.timezone.utc).isoformat()}
    print(f"CI_PHASE start {args.name}", flush=True)
    start = time.perf_counter()
    try:
        # Inherit the runner's cwd, environment, stdout/stderr and process ownership.
        # No shell, retries, ignored failures, altered test threads or captured output.
        with contextlib.ExitStack() as stack:
            stdout = None
            if args.stdout_file:
                args.stdout_file.parent.mkdir(parents=True, exist_ok=True)
                stdout = stack.enter_context(args.stdout_file.open("wb"))
            code = subprocess.run(command, check=False, stdout=stdout).returncode
    except OSError as error:
        code = 127
        row["error"] = str(error)
    except KeyboardInterrupt:
        code = 130
        row["error"] = "interrupted"
    row.update(elapsed_seconds=round(time.perf_counter() - start, 6), exit_code=code)
    with args.report.open("a", encoding="utf-8", newline="\n") as output:
        output.write(json.dumps(row, sort_keys=True) + "\n")
    print(f"CI_PHASE end {args.name}: {row['elapsed_seconds']:.3f}s exit={code}", flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8", newline="\n") as output:
            output.write(f"- **{args.name}**: {row['elapsed_seconds']:.3f}s; exit `{code}`\n")
    return code if 0 <= code <= 255 else 1


if __name__ == "__main__":
    raise SystemExit(main())
