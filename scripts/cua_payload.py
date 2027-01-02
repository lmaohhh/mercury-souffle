#!/usr/bin/env python3
"""Pinned CUA payload staging/inspection. No runtime or installer execution."""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import tempfile
from urllib.request import Request, urlopen
import zipfile

VERSION = "0.88.2"
RELEASE_COMMIT = "f5c4e1bfbe292157595242c554881ab4505c30e0"
ARCHIVE_SHA256 = "e272d0aa91465354887c0b9c6091b972224910341482427486fff2c07d53895b"
ARCHIVE_BYTES = 26_227_837
ARCHIVE_URL = (f"https://github.com/trycua/cua/releases/download/cua-driver-rs-v{VERSION}/"
               f"cua-driver-rs-{VERSION}-windows-x86_64-binary.zip")
# Verified upstream central-directory inventory; the entire archive is verified before extraction.
MEMBERS = {"cua-driver.exe": 28_376_912, "cua-driver-uia.exe": 16_990_544,
           "cua_driver_sdk.dll": 21_663_056, "cua_driver_node_runtime.node": 637_776,
           "cua_driver_abi.h": 7_962}
PE_FILES = tuple(name for name in MEMBERS if name != "cua_driver_abi.h")
NOTICE_PATHS = {"LICENSE": "LICENSE.md",
                "THIRD_PARTY_NOTICES.md": "libs/cua-driver/rust/THIRD_PARTY_NOTICES.md"}
# Existing immutable tree evidence. Root license metadata is explicitly resolved on the hosted runner.
NOTICES_BLOB = "e6560da3f29ff4011469a7ef647ed29c15a870e2"
RECEIPT = "mercury-cua-driver.json"
SUPPLIER = "mercury-cua-supplier.json"
MAX_NOTICE_BYTES = 1024 * 1024


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def file_hash(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def strict_json(data: bytes):
    def pairs(rows):
        result = {}
        for key, value in rows:
            if key in result:
                raise ValueError(f"Duplicate JSON key: {key}")
            result[key] = value
        return result
    return json.loads(data, object_pairs_hook=pairs)


def safe_name(name: str) -> str:
    if (not isinstance(name, str) or not name or "\\" in name or ":" in name
            or any(ord(c) < 32 for c in name) or name.startswith("/")
            or any(p in ("", ".", "..") or p.endswith((" ", ".")) for p in name.split("/"))
            or any(re.fullmatch(r"(?i:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?", p) for p in name.split("/"))
            or str(PurePosixPath(name)) != name):
        raise ValueError(f"Unsafe payload name: {name!r}")
    return name


def zip_members(archive: zipfile.ZipFile) -> dict[str, zipfile.ZipInfo]:
    result, folded = {}, set()
    for item in archive.infolist():
        name = safe_name(item.filename[:-1] if item.is_dir() else item.filename)
        if name.casefold() in folded:
            raise ValueError(f"Duplicate/case-colliding archive member: {name}")
        folded.add(name.casefold())
        mode = item.external_attr >> 16
        if stat.S_ISLNK(mode) or (item.flag_bits & 1):
            raise ValueError("Links/encrypted members are not permitted")
        if not item.is_dir():
            # Empty package/data files are valid; required sizes are checked by consumers.
            result[name] = item
    return result


def verify_archive(path: Path) -> None:
    if path.stat().st_size != ARCHIVE_BYTES:
        raise ValueError("Pinned archive byte size mismatch")
    if file_hash(path) != ARCHIVE_SHA256:
        raise ValueError("Pinned archive SHA256 mismatch")
    with zipfile.ZipFile(path) as archive:
        members = zip_members(archive)
        if set(members) != set(MEMBERS) or len(archive.infolist()) != len(MEMBERS):
            raise ValueError("Pinned archive layout mismatch")
        if any(members[name].file_size != size for name, size in MEMBERS.items()):
            raise ValueError("Pinned archive member size mismatch")
        # Reading every member verifies ZIP CRC as well as the whole-archive hash.
        for item in members.values():
            with archive.open(item) as source:
                while source.read(128 * 1024):
                    pass


def fetch(url: str, maximum: int) -> bytes:
    request = Request(url, headers={"User-Agent": "Mercury-CUA-pinned-staging",
                                    "Accept": "application/vnd.github+json"})
    metadata_urls = {f"https://api.github.com/repos/trycua/cua/contents/{path}?ref={RELEASE_COMMIT}"
                     for path in NOTICE_PATHS.values()}
    if url in metadata_urls and (token := os.environ.get("MERCURY_CUA_GITHUB_TOKEN")):
        # urllib omits unredirected headers when following redirects, including CDN URLs.
        request.add_unredirected_header("Authorization", "Bearer " + token)
    with urlopen(request, timeout=30) as response:
        if not response.url.startswith("https://"):
            raise ValueError("Non-HTTPS payload redirect")
        data = response.read(maximum + 1)
    if not data or len(data) > maximum:
        raise ValueError("Missing/oversized upstream payload")
    return data


def fetch_notice(name: str) -> tuple[bytes, dict]:
    path = NOTICE_PATHS[name]
    url = f"https://api.github.com/repos/trycua/cua/contents/{path}?ref={RELEASE_COMMIT}"
    metadata = strict_json(fetch(url, 2 * MAX_NOTICE_BYTES))
    if (metadata.get("type") != "file" or metadata.get("path") != path
            or metadata.get("encoding") != "base64" or type(metadata.get("size")) is not int
            or not 0 < metadata["size"] <= MAX_NOTICE_BYTES
            or not re.fullmatch(r"[0-9a-f]{40}", metadata.get("sha", ""))):
        raise ValueError(f"Missing/invalid supplier notice metadata: {path}")
    content = base64.b64decode("".join(metadata["content"].split()), validate=True)
    blob = hashlib.sha1(b"blob " + str(len(content)).encode() + b"\0" + content).hexdigest()
    if len(content) != metadata["size"] or blob != metadata["sha"]:
        raise ValueError("Supplier notice bytes do not match pinned-ref metadata")
    if name == "THIRD_PARTY_NOTICES.md" and (blob != NOTICES_BLOB or len(content) != 18_277):
        raise ValueError("Supplier notice differs from reviewed immutable tree")
    if not content.strip() or b"<html" in content[:512].lower():
        raise ValueError("Supplier notice is empty/HTML")
    return content, {"source": url, "git_blob": blob, "bytes": len(content), "sha256": digest(content)}


def receipt_for(directory: Path) -> dict:
    # Preserve gateway's deny_unknown_fields receipt schema. Supplemental provenance is
    # itself hashed by that receipt, not new top-level fields that would break the consumer.
    names = set(MEMBERS) | set(NOTICE_PATHS) | {SUPPLIER}
    return dict(package="cua-driver", version=VERSION, binary="cua-driver.exe",
                archive_sha256=ARCHIVE_SHA256, release_commit=RELEASE_COMMIT,
                files={name: file_hash(directory / name) for name in sorted(names)})


def verify_records(receipt: dict, records: dict[str, tuple[int, str]], supplier: dict) -> None:
    if not isinstance(receipt, dict) or set(receipt) != {"package", "version", "binary", "archive_sha256", "release_commit", "files"}:
        raise ValueError("CUA receipt schema does not match gateway deny_unknown_fields")
    for key, value in dict(package="cua-driver", version=VERSION, binary="cua-driver.exe",
                           archive_sha256=ARCHIVE_SHA256, release_commit=RELEASE_COMMIT).items():
        if receipt.get(key) != value or type(receipt.get(key)) is not type(value):
            raise ValueError(f"Wrong CUA receipt {key}")
    if not isinstance(supplier, dict) or supplier.get("archive_bytes") != ARCHIVE_BYTES or type(supplier.get("archive_bytes")) is not int:
        raise ValueError("Wrong CUA supplier archive byte size")
    if supplier.get("required_files") != sorted(MEMBERS):
        raise ValueError("Wrong CUA required file coverage")
    names = set(MEMBERS) | set(NOTICE_PATHS) | {SUPPLIER}
    files = receipt.get("files")
    if not isinstance(files, dict) or set(files) != names or set(records) != names:
        raise ValueError("CUA receipt file-map/layout coverage mismatch")
    for name in names:
        safe_name(name)
        size, actual = records[name]
        if not isinstance(files[name], str) or not re.fullmatch(r"[0-9a-f]{64}", files[name]) or actual != files[name]:
            raise ValueError(f"CUA file hash mismatch: {name}")
        if size <= 0 or (name in MEMBERS and size != MEMBERS[name]):
            raise ValueError(f"CUA file byte size mismatch: {name}")
    notices = supplier.get("notices")
    if not isinstance(notices, dict) or set(notices) != set(NOTICE_PATHS):
        raise ValueError("CUA supplier notice coverage mismatch")
    for name, path in NOTICE_PATHS.items():
        entry = notices[name]
        if (not isinstance(entry, dict) or entry.get("source") !=
                f"https://api.github.com/repos/trycua/cua/contents/{path}?ref={RELEASE_COMMIT}"
                or not re.fullmatch(r"[0-9a-f]{40}", entry.get("git_blob", ""))
                or entry.get("bytes") != records[name][0] or entry.get("sha256") != records[name][1]):
            raise ValueError("CUA supplier notice provenance mismatch")
        if name == "THIRD_PARTY_NOTICES.md" and (entry["git_blob"] != NOTICES_BLOB or entry["bytes"] != 18_277):
            raise ValueError("CUA supplier notice pin mismatch")


def verify_notice_bytes(supplier: dict, contents: dict[str, bytes]) -> None:
    for name, data in contents.items():
        if not 0 < len(data) <= MAX_NOTICE_BYTES or not data.strip() or b"<html" in data[:512].lower():
            raise ValueError("Supplier notice is missing/oversized/HTML")
        blob = hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()
        if blob != supplier["notices"][name]["git_blob"]:
            raise ValueError("Supplier notice content does not match pinned-ref Git blob")


def plain_file(path: Path) -> bool:
    info = path.lstat()
    return (stat.S_ISREG(info.st_mode) and not path.is_symlink()
            and not (getattr(info, "st_file_attributes", 0) & 0x400))


def verify_directory(directory: Path) -> dict:
    if directory.is_symlink() or (directory.stat().st_file_attributes & 0x400 if os.name == "nt" else False):
        raise ValueError("CUA root must not be a link/reparse point")
    paths = list(directory.iterdir())
    if any(not plain_file(p) for p in paths) or {p.name for p in paths} != set(MEMBERS) | set(NOTICE_PATHS) | {SUPPLIER, RECEIPT}:
        raise ValueError("CUA directory must contain exactly the pinned flat payload/notices/receipt")
    if (directory / RECEIPT).stat().st_size > MAX_NOTICE_BYTES:
        raise ValueError("Oversized CUA receipt")
    receipt = strict_json((directory / RECEIPT).read_bytes())
    records = {p.name: (p.stat().st_size, file_hash(p)) for p in paths if p.name != RECEIPT}
    if (directory / SUPPLIER).stat().st_size > MAX_NOTICE_BYTES:
        raise ValueError("Oversized supplier provenance")
    supplier = strict_json((directory / SUPPLIER).read_bytes())
    verify_records(receipt, records, supplier)
    for name in NOTICE_PATHS:
        if (directory / name).stat().st_size > MAX_NOTICE_BYTES:
            raise ValueError("Oversized supplier notice")
    verify_notice_bytes(supplier, {name: (directory / name).read_bytes() for name in NOTICE_PATHS})
    for name in PE_FILES:
        with (directory / name).open("rb") as source:
            head = source.read(64)
            if len(head) < 64 or head[:2] != b"MZ":
                raise ValueError(f"Not a PE payload: {name}")
            offset = int.from_bytes(head[60:64], "little")
            if not 64 <= offset <= MEMBERS[name] - 4:
                raise ValueError("Invalid PE header offset")
            source.seek(offset)
            if source.read(4) != b"PE\0\0":
                raise ValueError("Missing PE header")
    return receipt


def stage(directory: Path) -> dict:
    if os.name != "nt" or os.environ.get("GITHUB_ACTIONS") != "true":
        raise ValueError("CUA download/staging is hosted-Windows-only")
    if directory.exists() or directory.is_symlink():
        raise ValueError("CUA staging destination already exists; no replacement/deletion permitted")
    directory.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".mercury-cua-", dir=directory.parent) as temporary:
        work = Path(temporary)
        archive = work / "upstream.zip"
        archive.write_bytes(fetch(ARCHIVE_URL, ARCHIVE_BYTES))
        verify_archive(archive)
        payload = work / "payload"
        payload.mkdir()
        with zipfile.ZipFile(archive) as upstream:
            for name in MEMBERS:
                with upstream.open(name) as source, (payload / name).open("xb") as target:
                    shutil.copyfileobj(source, target, 128 * 1024)
        notices = {}
        for name in NOTICE_PATHS:
            data, notices[name] = fetch_notice(name)
            (payload / name).write_bytes(data)
        supplier = dict(archive_bytes=ARCHIVE_BYTES, required_files=sorted(MEMBERS), notices=notices)
        (payload / SUPPLIER).write_text(json.dumps(supplier, indent=2) + "\n", encoding="utf-8", newline="\n")
        receipt = receipt_for(payload)
        (payload / RECEIPT).write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8", newline="\n")
        verify_directory(payload)
        payload.rename(directory)
    return receipt


def verify_portable(path: Path) -> dict:
    with zipfile.ZipFile(path) as archive:
        members = zip_members(archive)
        required = {"Mercury/Mercury.exe", "Mercury/mercury-python-host.exe", "Mercury/python/Lib/os.py"}
        if (not required <= members.keys()
                or any(members[name].file_size <= 0 for name in required)):
            raise ValueError("Portable application/Python launch layout is incomplete")
        prefix = "Mercury/cua-driver/"
        for name in members:
            if name.casefold().startswith(prefix.casefold()) and not name.startswith(prefix):
                raise ValueError("Noncanonical Windows CUA directory casing")
        driver = {name[len(prefix):]: item for name, item in members.items() if name.startswith(prefix)}
        if set(driver) != set(MEMBERS) | set(NOTICE_PATHS) | {SUPPLIER, RECEIPT}:
            raise ValueError("Portable CUA file-map/layout mismatch")
        if driver[RECEIPT].file_size > MAX_NOTICE_BYTES:
            raise ValueError("Oversized portable receipt")
        receipt = strict_json(archive.read(driver[RECEIPT]))
        records = {}
        for name, item in driver.items():
            if name == RECEIPT:
                continue
            with archive.open(item) as source:
                records[name] = (item.file_size, hashlib.file_digest(source, "sha256").hexdigest())
        if driver[SUPPLIER].file_size > MAX_NOTICE_BYTES:
            raise ValueError("Oversized portable supplier provenance")
        supplier = strict_json(archive.read(driver[SUPPLIER]))
        verify_records(receipt, records, supplier)
        if any(driver[name].file_size > MAX_NOTICE_BYTES for name in NOTICE_PATHS):
            raise ValueError("Oversized portable supplier notice")
        verify_notice_bytes(supplier, {name: archive.read(driver[name]) for name in NOTICE_PATHS})
    return receipt


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("stage", "verify", "portable"))
    parser.add_argument("path", type=Path)
    args = parser.parse_args()
    try:
        result = {"stage": stage, "verify": verify_directory, "portable": verify_portable}[args.action](args.path)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        parser.exit(1, f"CUA payload check failed: {error}\n")
    print(json.dumps({"package": result["package"], "version": result["version"],
                      "archive_sha256": result["archive_sha256"], "file_count": len(result["files"])}))


if __name__ == "__main__":
    main()