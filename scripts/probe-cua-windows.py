#!/usr/bin/env python3
"""Hosted-only, bounded exact-owned CUA version and candidate-engine metadata probe."""
from __future__ import annotations

import argparse
import json
from pathlib import Path

from cua_payload import VERSION, verify_directory
from cua_supervisor import MAX_OUTPUT, OwnedJob, collect, run_owned, supervisor_self_test


def check_version(stdout: bytes, stderr: bytes) -> None:
    if stdout not in (f"cua-driver {VERSION}\n".encode(), f"cua-driver {VERSION}\r\n".encode()) or stderr:
        raise ValueError("CUA --version output must be exactly cua-driver 0.88.2 with no stderr")


def probe(driver_root: Path, engine_probe: Path | None) -> dict:
    verify_directory(driver_root)
    driver = (driver_root / "cua-driver.exe").resolve(strict=True)
    stdout, stderr = run_owned([str(driver), "--version"], 15)
    check_version(stdout, stderr)
    result = {"version": VERSION, "version_exact": True, "engine_probe": "NOT RUN"}
    if engine_probe is not None:
        engine_probe = engine_probe.resolve(strict=True)
        stdout, stderr = run_owned([str(engine_probe), str(driver)], 60, engine=True)
        if stderr:
            raise ValueError(f"Unexpected candidate-engine stderr: {stderr[:2048]!r}")
        summary = json.loads(stdout)
        if (summary.get("closed") is not True or summary.get("refreshed") is not True
                or summary.get("tools_call_count") != 0 or summary.get("required_tool_count") != 8):
            raise ValueError("Candidate-engine probe did not prove its metadata-only contract")
        result["engine_probe"] = summary
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver-root", type=Path)
    parser.add_argument("--supervisor-self-test", action="store_true")
    parser.add_argument("--engine-probe", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.supervisor_self_test and (args.driver_root is not None or args.engine_probe is not None):
        parser.error("--supervisor-self-test is independent of driver/engine arguments")
    if not args.supervisor_self_test and args.driver_root is None:
        parser.error("--driver-root is required unless --supervisor-self-test is selected")
    try:
        result = supervisor_self_test() if args.supervisor_self_test else probe(args.driver_root, args.engine_probe)
    except (OSError, ValueError, TimeoutError) as error:
        parser.exit(1, f"CUA check-only runtime probe failed: {error}\n")
    text = json.dumps(result, indent=2) + "\n"
    if args.output:
        with args.output.open("x", encoding="utf-8", newline="\n") as output:
            output.write(text)
    print(text, end="")


if __name__ == "__main__":
    main()