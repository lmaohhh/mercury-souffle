"""Transport the existing workspace runtime fixtures; never execute their bytes."""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import sys
import tarfile

import ci_inventory

MAX_FILES = 30000
MAX_TOTAL = 2 * 1024 ** 3
MAX_MANIFEST = 8 * 1024 ** 2


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def safe_name(name):
    require(type(name) is str and bool(name) and "\\" not in name and ":" not in name
            and not any(c in name for c in "\r\n\0"), "Invalid fixture archive path")
    path = PurePosixPath(name)
    require(not path.is_absolute() and all(p not in ("", ".", "..") for p in path.parts)
            and str(path) == name, "Unsafe fixture archive path")
    if sys.platform == "win32":
        devices = {"CON", "PRN", "AUX", "NUL", *(f"COM{i}" for i in range(1, 10)), *(f"LPT{i}" for i in range(1, 10))}
        for component in path.parts:
            require(component == component.rstrip(" .") and not any(ord(c) < 32 or c in '<>"|?*' for c in component)
                    and component.split(".", 1)[0].upper() not in devices, "Ambiguous or reserved Windows fixture path")
    return path


def reserve_destination(name, names, directories):
    parts = safe_name(name).parts
    key = tuple(part.casefold() for part in parts) if sys.platform == "win32" else parts
    require(key not in names and key not in directories and not any(key[:i] in names for i in range(1, len(key))),
            "Colliding fixture destination")
    names.add(key)
    directories.update(key[:i] for i in range(1, len(key)))


def require_executable_mode(path, row):
    if sys.platform != "win32" and row["mode"] & 0o111:
        require(path.stat().st_mode & row["mode"] & 0o111 == row["mode"] & 0o111,
                "Existing fixture lacks required execute permission")


def regular(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and not (getattr(info, "st_file_attributes", 0) & 0x400),
            "Fixture must be a regular non-reparse file")
    return info


def source_files(root):
    """Dereference only internal runtime aliases into regular archive members."""
    boundary = root.resolve(strict=True)
    require(boundary.is_dir(), "Missing fixture directory")
    def visit(path, depth):
        require(depth <= 32 and path.resolve(strict=True).is_relative_to(boundary),
                "Fixture symlink escapes its source tree or recurses")
        if path.is_dir():
            for child in sorted(path.iterdir()):
                yield from visit(child, depth + 1)
        else:
            require(path.resolve(strict=True).is_file(), "Unsupported fixture source")
            yield path, path.relative_to(root).as_posix()
    yield from visit(root, 0)


def bundle(workspace, output, environment=None):
    environment = os.environ if environment is None else environment
    workspace = Path(workspace).resolve(strict=True)
    output = Path(output)
    require(not os.path.lexists(output), "Fixture archive must be NEW")
    require(not output.resolve().is_relative_to(workspace / "target"), "Fixture archive may not contain itself")
    windows = sys.platform == "win32"
    suffix = ".exe" if windows else ""
    required = ("PYO3_PYTHON", "MERCURY_PYTHON_HOST", "MERCURY_TEST_DESKTOP_EXE",
                "MERCURY_MCP_NATIVE_PEER", "WARLOCK_MCP_TEST_EXE", "LEXICON_ADAPTERS")
    values = {}
    for key in required:
        value = environment.get(key, "")
        require(bool(value) and Path(value).is_absolute(), "Missing absolute fixture: " + key)
        values[key] = Path(value).resolve(strict=True)
    python = values["PYO3_PYTHON"]
    runtime = workspace / "target/python-runtime"
    require(python.is_relative_to(runtime) and "python" in python.relative_to(runtime).parts,
            "Pinned Python must be in the bundled runtime")
    python_root = next(parent for parent in python.parents if parent.name == "python" and parent.is_relative_to(runtime))
    require(values["MERCURY_PYTHON_HOST"] == workspace / ("target/debug/mercury-python-host" + suffix)
            and values["MERCURY_TEST_DESKTOP_EXE"] == workspace / ("target/debug/mercury" + suffix),
            "Unexpected baseline native fixture host")
    warlock = values["WARLOCK_MCP_TEST_EXE"]
    require(warlock.parent.name == "bin" and values["LEXICON_ADAPTERS"] == warlock.parent.parent / "adapters",
            "Warlock executable and adapters must remain together")
    files, destination_names, destination_directories = {}, set(), set()
    def add(source, name):
        reserve_destination(name, destination_names, destination_directories)
        regular(source.resolve(strict=True))
        files[name] = source
    for path, relative in source_files(python_root):
        add(path, python_root.relative_to(workspace).as_posix() + "/" + relative)
    restored = {key: path.relative_to(workspace).as_posix() for key, path in values.items()
                if key in ("PYO3_PYTHON", "MERCURY_PYTHON_HOST", "MERCURY_TEST_DESKTOP_EXE")}
    if not windows:
        config = Path(environment.get("PYO3_CONFIG_FILE", ""))
        require(config.is_absolute() and config.resolve(strict=True).is_relative_to(runtime), "Missing pinned Python config")
        restored["PYO3_CONFIG_FILE"] = config.relative_to(workspace).as_posix()
        name = restored["PYO3_CONFIG_FILE"]
        if name in files:
            require(files[name].resolve(strict=True) == config.resolve(strict=True), "Duplicate fixture config differs")
        else:
            add(config, name)
    for key in ("MERCURY_PYTHON_HOST", "MERCURY_TEST_DESKTOP_EXE"):
        add(values[key], restored[key])
    for dirname in ("bin", "adapters"):
        for path, relative in source_files(warlock.parent.parent / dirname):
            add(path, "target/ci-fixtures/warlock/" + dirname + "/" + relative)
    restored["WARLOCK_MCP_TEST_EXE"] = "target/ci-fixtures/warlock/bin/" + warlock.name
    restored["LEXICON_ADAPTERS"] = "target/ci-fixtures/warlock/adapters"
    peer_name = "target/ci-fixtures/mercury-mcp-native-peer" + suffix
    add(values["MERCURY_MCP_NATIVE_PEER"], peer_name)
    restored["MERCURY_CI_PEER_INPUT"] = peer_name
    require(0 < len(files) <= MAX_FILES, "Fixture archive file count exceeded")
    sizes = {name: source.stat().st_size for name, source in files.items()}
    require(sum(sizes.values()) <= MAX_TOTAL, "Fixture archive byte limit exceeded")
    metadata = {}
    for name, source in files.items():
        info = source.stat()
        require(info.st_size == sizes[name], "Fixture source changed before hashing")
        executable = bool(info.st_mode & 0o111) or source.suffix.lower() == ".exe"
        metadata[name] = {"sha256": digest(source), "size": info.st_size, "mode": 0o755 if executable else 0o644}
    manifest = {"version": 1, "workspace": str(workspace), "system": sys.platform,
                "environment": restored, "files": metadata}
    raw = json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()
    require(len(raw) <= MAX_MANIFEST, "Fixture manifest too large")
    with output.open("xb") as destination, tarfile.open(fileobj=destination, mode="w:gz", compresslevel=3) as archive:
        member = tarfile.TarInfo("fixtures.json")
        member.size, member.mode = len(raw), 0o644
        archive.addfile(member, io.BytesIO(raw))
        for name, source in sorted(files.items()):
            row = metadata[name]
            member = tarfile.TarInfo(name)
            member.size, member.mode = row["size"], row["mode"]
            with source.open("rb") as stream:
                archive.addfile(member, stream)
            require(source.stat().st_size == row["size"] and digest(source) == row["sha256"],
                    "Fixture source changed while bundling")
    return manifest


def _manifest(archive, workspace):
    members, names, destination_names, directories, total = [], set(), set(), set(), 0
    for member in archive:
        require(len(members) < MAX_FILES + 1, "Invalid fixture archive member count")
        reserve_destination(member.name, destination_names, directories)
        require(member.isfile() and member.name not in names and 0 <= member.size <= MAX_TOTAL,
                "Duplicate or nonregular fixture archive member")
        names.add(member.name)
        members.append(member)
        if member.name != "fixtures.json":
            total += member.size
            require(total <= MAX_TOTAL, "Fixture archive byte limit exceeded")
    require("fixtures.json" in names, "Missing fixture manifest")
    require(archive.getmember("fixtures.json").size <= MAX_MANIFEST, "Oversized fixture manifest")
    manifest = ci_inventory.load_json(archive.extractfile("fixtures.json").read().decode("utf-8"))
    require(type(manifest) is dict and set(manifest) == {"version", "workspace", "system", "environment", "files"}
            and type(manifest["version"]) is int and manifest["version"] == 1, "Invalid fixture manifest")
    require(manifest["system"] == sys.platform, "Fixture platform differs")
    require(manifest["workspace"] == str(workspace), "Fixture workspace must match producer absolute workspace")
    files = manifest["files"]
    require(type(files) is dict and set(files) == names - {"fixtures.json"}, "Unknown or omitted fixture archive member")
    total = 0
    for name, row in files.items():
        require(name.startswith("target/") and type(row) is dict and set(row) == {"sha256", "size", "mode"}, "Invalid fixture entry")
        require(type(row["size"]) is int and 0 <= row["size"] <= MAX_TOTAL
                and type(row["mode"]) is int and row["mode"] in (0o644, 0o755)
                and type(row["sha256"]) is str and re.fullmatch("[0-9a-f]{64}", row["sha256"]), "Invalid fixture metadata")
        require(archive.getmember(name).size == row["size"], "Fixture archive size mismatch")
        total += row["size"]
    require(total <= MAX_TOTAL, "Fixture archive byte limit exceeded")
    for name, row in files.items():
        with archive.extractfile(name) as stream:
            require(hashlib.file_digest(stream, "sha256").hexdigest() == row["sha256"], "Fixture digest mismatch")
    env = manifest["environment"]
    expected = {"PYO3_PYTHON", "MERCURY_PYTHON_HOST", "MERCURY_TEST_DESKTOP_EXE",
                "WARLOCK_MCP_TEST_EXE", "LEXICON_ADAPTERS", "MERCURY_CI_PEER_INPUT"}
    if sys.platform != "win32":
        expected.add("PYO3_CONFIG_FILE")
    require(type(env) is dict and set(env) == expected, "Missing runtime fixture environment")
    for key, value in env.items():
        safe_name(value)
        require(value in files or (key == "LEXICON_ADAPTERS" and any(n.startswith(value + "/") for n in files)),
                "Runtime fixture environment points outside archive")
    return manifest


def restore(workspace, archive_path):
    workspace = Path(workspace).resolve(strict=True)
    with tarfile.open(archive_path, "r:gz") as archive:
        manifest = _manifest(archive, workspace)
        # Validate all existing destinations before writing any transported bytes.
        for name, row in manifest["files"].items():
            path = workspace / name
            require(path.resolve().is_relative_to(workspace), "Fixture destination escapes workspace")
            for parent in path.parents:
                if parent == workspace:
                    break
                require(not parent.is_symlink() and not (parent.exists() and getattr(parent.lstat(), "st_file_attributes", 0) & 0x400),
                        "Fixture destination crosses a symlink/reparse point")
                require(not os.path.lexists(parent) or parent.is_dir(), "Fixture destination ancestor is not a directory")
            if os.path.lexists(path):
                regular(path)
                require(digest(path) == row["sha256"], "Existing fixture destination differs; refusing overwrite")
                require_executable_mode(path, row)
        for name, row in manifest["files"].items():
            path = workspace / name
            if not path.exists():
                path.parent.mkdir(parents=True, exist_ok=True)
                with path.open("xb") as destination, archive.extractfile(name) as source:
                    while chunk := source.read(1024 * 1024):
                        destination.write(chunk)
                path.chmod(row["mode"])
            require(path.stat().st_size == row["size"] and digest(path) == row["sha256"], "Restored fixture digest mismatch")
            require_executable_mode(path, row)
    env = {key: str(workspace / name) for key, name in manifest["environment"].items()}
    env["MERCURY_CI_PEER_SHA256"] = manifest["files"][manifest["environment"]["MERCURY_CI_PEER_INPUT"]]["sha256"]
    paths = [str(Path(env["PYO3_PYTHON"]).parent)] if sys.platform == "win32" else []
    return env, paths


def publish(environment, paths, envfile, pathfile):
    for key, value in environment.items():
        require(re.fullmatch("[A-Z][A-Z0-9_]*", key) and type(value) is str and value
                and not any(c in value for c in "\r\n\0"), "Invalid fixture environment command")
    require(all(type(p) is str and Path(p).is_absolute() and not any(c in p for c in "\r\n\0") for p in paths),
            "Invalid fixture PATH command")
    with Path(envfile).open("a", encoding="utf-8", newline="\n") as output:
        output.writelines(f"{key}={value}\n" for key, value in environment.items())
    with Path(pathfile).open("a", encoding="utf-8", newline="\n") as output:
        output.writelines(path + "\n" for path in paths)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=("bundle", "restore"))
    parser.add_argument("--archive", type=Path, required=True)
    args = parser.parse_args()
    try:
        root = Path(os.environ["GITHUB_WORKSPACE"])
        if args.action == "bundle":
            result = bundle(root, args.archive)
            print(json.dumps({"fixture_files": len(result["files"]), "fixture_archive_bytes": args.archive.stat().st_size,
                              "fixture_archive_sha256": digest(args.archive)}))
        else:
            publish(*restore(root, args.archive), os.environ["GITHUB_ENV"], os.environ["GITHUB_PATH"])
    except (OSError, ValueError, KeyError, tarfile.TarError) as error:
        parser.exit(1, f"CI runtime fixture transport failed: {error}\n")


if __name__ == "__main__":
    main()
