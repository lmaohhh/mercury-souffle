#!/usr/bin/env python3
"""Stage already-built Windows downloads; never build, execute or publish a payload."""
from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
INSTALLER = "Mercury-windows-AMD64-setup.exe"
LEGACY_INSTALLER = "Hermes-windows-AMD64-setup.exe"
PORTABLE = "Mercury-windows-AMD64.zip"


def manifest_version(manifest: Path) -> str:
    with manifest.open("rb") as source:
        version = tomllib.load(source).get("workspace", {}).get("package", {}).get("version")
    # Preserve the manifest's identity exactly, including safe prerelease/build suffixes.
    if not isinstance(version, str) or not re.fullmatch(
            r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", version):
        raise ValueError("Expected a filename-safe workspace.package.version in the manifest")
    return version


def sha256(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def stage_release(*, manifest: Path, dist: Path, target_cpu: str, commit: str, run_id: str) -> dict[str, str]:
    version = manifest_version(manifest)
    if target_cpu not in ("x86-64", "znver4"):
        raise ValueError("Expected the explicit payload CPU: x86-64 or znver4, never native")
    if not re.fullmatch(r"[0-9a-f]{40}", commit) or not re.fullmatch(r"[1-9][0-9]*", run_id):
        raise ValueError("Expected the full source commit and numeric GitHub run ID")
    for name in (INSTALLER, PORTABLE):
        path = dist / name
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"Missing or empty Windows payload: {path}")
    output = dist / "release"
    if output.exists() or output.is_symlink():
        raise ValueError(f"Release staging directory already exists; refusing stale or overwritten files: {output}")

    cpu_suffix = "" if target_cpu == "x86-64" else f"-{target_cpu}"
    prefix = f"Mercury-{version}-windows-x86_64{cpu_suffix}"
    installer = prefix + "-setup.exe"
    portable = prefix + ".zip"
    # Prepare a complete, fresh directory beside the inputs, then expose it in one rename.
    with tempfile.TemporaryDirectory(prefix=".mercury-release-", dir=dist) as temporary:
        stage = Path(temporary) / "release"
        stage.mkdir()
        shutil.copyfile(dist / INSTALLER, stage / installer)
        shutil.copyfile(dist / PORTABLE, stage / portable)
        # Existing updaters select this exact asset name and verify GitHub's asset digest.
        # It must accompany the versioned downloads when manually attaching a Release.
        shutil.copyfile(stage / installer, stage / INSTALLER)
        # Older shipped updaters request the pre-rename asset name exactly.
        shutil.copyfile(stage / installer, stage / LEGACY_INSTALLER)
        info = dict(version=version, commit=commit, run_id=run_id, target=TARGET,
                    target_cpu=target_cpu, profile="release", installer=installer, portable=portable,
                    installer_sha256=sha256(stage / installer), portable_sha256=sha256(stage / portable),
                    updater_installer=INSTALLER, legacy_updater_installer=LEGACY_INSTALLER)
        (stage / (prefix + "-BUILD-INFO.txt")).write_text(
            "".join(f"{key}={value}\n" for key, value in info.items()), encoding="utf-8", newline="\n")
        sums = "".join(f"{sha256(path)}  {path.name}\n" for path in sorted(stage.iterdir()))
        (stage / (prefix + "-SHA256SUMS.txt")).write_text(sums, encoding="utf-8", newline="\n")
        stage.rename(output)
    return {"version": version, "artifact_name": prefix}


def verify_release(directory: Path, *, version: str, commit: str, run_id: str, verify_cua: bool = True) -> dict:
    """Read-only byte/provenance consumer for the exact six-file Zen 4 release."""
    prefix = f"Mercury-{version}-windows-x86_64-znver4"
    installer, portable = prefix + "-setup.exe", prefix + ".zip"
    info_name, sums_name = prefix + "-BUILD-INFO.txt", prefix + "-SHA256SUMS.txt"
    names = {installer, portable, info_name, sums_name, INSTALLER, LEGACY_INSTALLER}
    paths = list(directory.iterdir())
    if {p.name for p in paths} != names or any(p.is_symlink() or not p.is_file() or p.stat().st_size <= 0 for p in paths):
        raise ValueError("Release must contain exactly six regular nonempty files")
    expected = {p.name: sha256(p) for p in paths}
    lines = (directory / sums_name).read_text(encoding="utf-8").splitlines()
    sums = {}
    for line in lines:
        match = re.fullmatch(r"([0-9a-f]{64})  ([^/\\]+)", line)
        if not match or match[2] in sums:
            raise ValueError("Invalid/duplicate checksum entry")
        sums[match[2]] = match[1]
    if sums != {name: value for name, value in expected.items() if name != sums_name}:
        raise ValueError("Release checksum set/bytes mismatch")
    if not expected[installer] == expected[INSTALLER] == expected[LEGACY_INSTALLER]:
        raise ValueError("Installer aliases are not byte-identical")
    info = {}
    for line in (directory / info_name).read_text(encoding="utf-8").splitlines():
        key, separator, value = line.partition("=")
        if not separator or key in info:
            raise ValueError("Invalid/duplicate BUILD-INFO entry")
        info[key] = value
    wanted = dict(version=version, commit=commit, run_id=run_id, target=TARGET, target_cpu="znver4",
                  profile="release", installer=installer, portable=portable,
                  installer_sha256=expected[installer], portable_sha256=expected[portable],
                  updater_installer=INSTALLER, legacy_updater_installer=LEGACY_INSTALLER)
    if info != wanted:
        raise ValueError("Release BUILD-INFO provenance mismatch")
    if verify_cua:
        from cua_payload import verify_portable
        verify_portable(directory / portable)
    return {name: {"sha256": expected[name], "bytes": (directory / name).stat().st_size} for name in sorted(names)}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=ROOT / "Cargo.toml")
    parser.add_argument("--dist", type=Path, default=ROOT / "dist")
    parser.add_argument("--target-cpu", choices=("x86-64", "znver4"), required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--github-output", type=Path)
    args = parser.parse_args()
    try:
        result = stage_release(manifest=args.manifest, dist=args.dist, target_cpu=args.target_cpu,
                               commit=args.commit, run_id=args.run_id)
    except (OSError, ValueError) as error:
        parser.exit(1, f"Windows release staging failed: {error}\n")
    if args.github_output:
        with args.github_output.open("a", encoding="utf-8", newline="\n") as output:
            output.writelines(f"{key}={value}\n" for key, value in result.items())
    print(f"Staged {result['artifact_name']} in {args.dist / 'release'}")
    print(f"Verify {result['artifact_name']}-SHA256SUMS.txt before attaching files to a Release.")


if __name__ == "__main__":
    main()
