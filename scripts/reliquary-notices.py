#!/usr/bin/env python3
"""Stage required application/speech notices and verify exact copies in release archives."""

import argparse
import json
import shutil
import subprocess
import tarfile
import zipfile
from pathlib import Path, PurePosixPath


def notices(check_source=True):
    host = subprocess.check_output(["rustc", "--print", "host-tuple"], text=True).strip()
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--filter-platform", host, "--format-version", "1"]
    )
    packages = json.loads(metadata)["packages"]

    def package(name):
        matches = [item for item in packages if item["name"] == name]
        if len(matches) != 1:
            raise SystemExit(f"expected one locked {name} package, found {len(matches)}")
        return matches[0]

    core = package("reliquary-governance")
    revision = core["source"].rsplit("#", 1)[1]
    notice = Path("RELIQUARY-NOTICE")
    source_url = f"https://github.com/Lokee86/Reliquary/archive/{revision}.tar.gz"
    if check_source and source_url not in notice.read_text(encoding="utf-8"):
        raise SystemExit(f"{notice} must offer the locked source: {source_url}")

    def root(name):
        return Path(package(name)["manifest_path"]).parent

    sources = {
        "Mercury-LICENSE": Path("LICENSE"),
        "Upstream-LICENSE": Path("LICENSE-UPSTREAM-AGENT"),
        "SPEECH-NOTICE": Path("SPEECH-NOTICE"),
        "TinyASR-Runtime-Apache-2.0": Path("licenses/TinyASR-Runtime-Apache-2.0"),
        "TinyASR-Models-Apache-2.0": Path("licenses/TinyASR-Models-Apache-2.0"),
        "Silero-VAD-MIT": Path("licenses/Silero-VAD-MIT"),
        "Compaction-Donor-MIT": Path("licenses/Compaction-Donor-MIT"),
        "Reliquary-NOTICE": notice,
        # Governance inherits the MPL text from the locked repository root.
        "Reliquary-MPL-2.0": root("reliquary-governance").parents[1] / "LICENSE",
    }
    if "linux" in host.split("-"):
        glib = root("glib")
        sources["glib-MIT"] = glib / "LICENSE"
        sources["glib-COPYRIGHT"] = glib / "COPYRIGHT"
    return source_url, sources


def verify(archive, sources):
    found = set()

    def check(name, read):
        # Windows ZipFile can emit backslashes. macOS also carries AppleDouble files.
        filename = PurePosixPath(name.replace("\\", "/")).name
        if filename in sources:
            if filename in found or read() != sources[filename].read_bytes():
                raise SystemExit(f"{archive}: duplicate or incorrect {filename}")
            found.add(filename)

    if archive.name.endswith(".tar.gz"):
        with tarfile.open(archive, "r|gz") as bundle:
            for member in bundle:
                if member.isfile():
                    check(member.name, lambda: bundle.extractfile(member).read())
    else:
        with zipfile.ZipFile(archive) as bundle:
            for member in bundle.infolist():
                if not member.is_dir():
                    check(member.filename, lambda: bundle.read(member))
    if missing := sources.keys() - found:
        raise SystemExit(f"{archive}: missing {', '.join(sorted(missing))}")
    print(f"Verified {len(found)} notices in {archive}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    stage = commands.add_parser("stage")
    stage.add_argument("destination", type=Path)
    stage.add_argument("executable", type=Path)
    stage.add_argument("--save-runtime-notices", type=Path)
    stage.add_argument("--no-verify", action="store_true", help="Copy notice files without license validation")
    commands.add_parser("verify").add_argument("archive", nargs="+", type=Path)
    args = parser.parse_args()
    unchecked = args.command == "stage" and args.no_verify
    source_url, sources = notices(check_source=not unchecked)
    if args.command == "stage":
        if not unchecked or args.save_runtime_notices:
            # Capture runtime notices only when requested or explicitly checked.
            output = subprocess.check_output([args.executable.resolve(), "--licenses"], timeout=60)
            if not unchecked and source_url.encode() not in output:
                raise SystemExit(f"{args.executable} does not report the locked Reliquary source")
        args.destination.mkdir(parents=True, exist_ok=True)
        if args.save_runtime_notices:
            args.save_runtime_notices.write_bytes(output)
        for name, path in sources.items():
            shutil.copyfile(path, args.destination / name)
    else:
        for archive in args.archive:
            verify(archive, sources)


if __name__ == "__main__":
    main()
