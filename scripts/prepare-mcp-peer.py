#!/usr/bin/env python3
"""Compile or privately materialize the standalone MCP peer on a hosted runner.

A new user-private directory is required. No existing ACL is changed. --plan is
read-only; it does not compile, copy, create directories, or emit environment values.
Prebuilt transport requires an exact absolute regular non-link source and its
64-character lowercase SHA256. Transport verifies bytes, not build provenance;
the source digest retained in setup.json identifies the planned standalone source.
"""
from __future__ import annotations

import argparse
from contextlib import contextmanager
import ctypes
from ctypes import wintypes
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys

SOURCE = "crates/engine/src/mcp/native_peer.rs"
ENVIRONMENT = "MERCURY_MCP_NATIVE_PEER"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def absolute_path(value):
    require(not any(ch in str(value) for ch in "\r\n\0"), "Path contains a control character")
    path = Path(value)
    require(path.is_absolute(), "An absolute native path is required (C:/ on Windows)")
    return path


def no_link(path):
    metadata = path.lstat()
    require(not stat.S_ISLNK(metadata.st_mode)
            and not (getattr(metadata, "st_file_attributes", 0) & 0x400), "Symlink/reparse point is not allowed")


def make_plan(repo, output_root, github_env, *, system=None, machine=None):
    system = sys.platform if system is None else system
    machine = platform.machine().lower() if machine is None else machine.lower()
    require(system in ("win32", "linux", "darwin"), "Unsupported hosted platform")
    repo = absolute_path(repo).resolve(strict=True)
    require(repo.is_dir(), "Repository directory required")
    root = absolute_path(output_root)
    require(bool(root.name), "New output directory name required")
    parent = root.parent.resolve(strict=True)
    root = parent / root.name
    require(not os.path.lexists(root), "Output directory must be NEW; refusing existing objects or ACL edits")
    require(not root.is_relative_to(repo), "Private output must be outside the checkout")
    envfile = absolute_path(github_env)
    no_link(envfile)
    envfile = envfile.resolve(strict=True)
    require(envfile.is_file(), "Existing GitHub environment command file required")
    source = repo / SOURCE
    no_link(source)
    require(source.is_file() and source.resolve(strict=True).is_relative_to(repo), "Exact standalone source required")
    require(machine in ("amd64", "x86_64", "arm64", "aarch64"), "Unsupported portable hosted architecture")
    if system == "win32":
        require(machine in ("amd64", "x86_64"), "This MSVC setup supports hosted Windows x64 only")
    binary = root / ("mercury-mcp-native-peer.exe" if system == "win32" else "mercury-mcp-native-peer")
    cpu = "x86-64" if machine in ("amd64", "x86_64") else "generic"
    command = ["rustc", "+stable", "--edition=2024", "--crate-type=bin", "--crate-name=mercury_mcp_native_peer",
               "-C", "opt-level=2", "-C", f"target-cpu={cpu}", str(root / "native_peer.rs"), "-o", "-" if system == "win32" else str(binary)]
    return dict(schema=1, system=system, machine=machine, repo=str(repo), source=str(source),
                source_sha256=sha256(source), output_root=str(root), executable=str(binary),
                github_env=str(envfile), command=command, compiler_environment="vcvars64" if system == "win32" else "inherited",
                environment={ENVIRONMENT: str(binary), **{key: str(root / "test-tmp") for key in ("TMP", "TEMP", "TMPDIR")}})


def _principal_kind(value, sid):
    if not value:
        return "unknown"
    if value == sid:
        return "user"
    if value in ("BA", "S-1-5-32-544"):
        return "administrators"
    return "alias" if re.fullmatch("[A-Z]{2}", value) else "other"


def _acl_mismatch(sddl, sid):
    # Diagnostics only: never treat a display alias as a verified principal,
    # and never log raw SIDs, descriptor strings or paths on rejection.
    owner = sddl.partition("D:")[0].removeprefix("O:") if sddl.startswith("O:") else ""
    ace = sddl.partition("(")[2].partition(")")[0].split(";")
    trustee = ace[-1] if len(ace) == 6 else ""
    full = len(ace) == 6 and ace[2] == "FA"
    return ("Fixture owner/DACL is not current-user-only: "
            f"owner={_principal_kind(owner, sid)} aces={sddl.count('(')} "
            f"trustee={_principal_kind(trustee, sid)} full={full}")


def validate_acl_sddl(sddl, sid, *, directory, protected):
    require(re.fullmatch(r"S-1-[0-9-]+", sid) is not None, "Invalid current-user SID")
    # Owner + exactly one full-control allow ACE for that same current user. No
    # inherited writable sandbox principals, Administrators/Everyone or null DACL.
    match = re.fullmatch(r"O:" + re.escape(sid) + r"D:([A-Z]*)\(A;([A-Z]*);FA;;;" + re.escape(sid) + r"\)", sddl)
    if match is None:
        raise ValueError(_acl_mismatch(sddl, sid))
    dacl_flags, ace_flags = match.groups()
    require(not protected or "P" in dacl_flags, "Fixture root DACL is not protected")
    require(ace_flags in ("", "ID", "OICI", "OICIID"), "Unexpected/inherit-only fixture ACE flags")
    require(not directory or "OICI" in ace_flags, "Private directory must propagate its user-only DACL")
    return sddl


def windows_api():
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    security = ctypes.WinDLL("advapi32", use_last_error=True)
    pointer = ctypes.c_void_p
    specifications = [
        (kernel, "GetCurrentProcess", [], wintypes.HANDLE),
        (kernel, "CloseHandle", [wintypes.HANDLE], wintypes.BOOL),
        (kernel, "LocalFree", [pointer], pointer),
        (kernel, "CreateDirectoryW", [wintypes.LPCWSTR, pointer], wintypes.BOOL),
        (kernel, "CreateFileW", [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, pointer,
                                wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE], wintypes.HANDLE),
        (security, "OpenProcessToken", [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)], wintypes.BOOL),
        (security, "GetTokenInformation", [wintypes.HANDLE, ctypes.c_int, pointer, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)], wintypes.BOOL),
        (security, "ConvertSidToStringSidW", [pointer, ctypes.POINTER(pointer)], wintypes.BOOL),
        (security, "ConvertStringSecurityDescriptorToSecurityDescriptorW", [wintypes.LPCWSTR, wintypes.DWORD, ctypes.POINTER(pointer), pointer], wintypes.BOOL),
        (security, "GetNamedSecurityInfoW", [wintypes.LPWSTR, ctypes.c_int, wintypes.DWORD, pointer, pointer, pointer, pointer, ctypes.POINTER(pointer)], wintypes.DWORD),
        (security, "IsValidSid", [pointer], wintypes.BOOL),
        (security, "GetLengthSid", [pointer], wintypes.DWORD),
        (security, "IsValidAcl", [pointer], wintypes.BOOL),
        (security, "GetAclInformation", [pointer, pointer, wintypes.DWORD, ctypes.c_int], wintypes.BOOL),
        (security, "GetAce", [pointer, wintypes.DWORD, ctypes.POINTER(pointer)], wintypes.BOOL),
        (security, "ConvertSecurityDescriptorToStringSecurityDescriptorW", [pointer, wintypes.DWORD, wintypes.DWORD, ctypes.POINTER(pointer), pointer], wintypes.BOOL),
    ]
    for library, name, args, result in specifications:
        function = getattr(library, name)
        function.argtypes, function.restype = args, result
    return kernel, security


def wincheck(result):
    if not result:
        raise ctypes.WinError(ctypes.get_last_error())


def _numeric_sid(kernel, security, pointer):
    require(pointer and security.IsValidSid(pointer), "Invalid fixture SID")
    encoded = ctypes.c_void_p()
    wincheck(security.ConvertSidToStringSidW(pointer, ctypes.byref(encoded)))
    try:
        require(encoded, "Missing numeric fixture SID")
        return ctypes.wstring_at(encoded)
    finally:
        if encoded:
            kernel.LocalFree(encoded)


def _verify_alias_sids(kernel, security, owner, dacl, sid, flags):
    # GetNamedSecurityInfoW owns both pointers through the same returned descriptor.
    # Neither a well-known name nor a matching pair of aliases establishes identity.
    require(dacl and security.IsValidAcl(dacl), "Invalid fixture DACL")
    require(_numeric_sid(kernel, security, owner) == sid, "Fixture owner is not the current user")
    # ACL_SIZE_INFORMATION: AceCount, AclBytesInUse, AclBytesFree.
    info = (ctypes.c_uint32 * 3)()
    wincheck(security.GetAclInformation(dacl, ctypes.byref(info), ctypes.sizeof(info), 2))
    require(info[0] == 1 and info[1] >= 24, "Expected one fixture ACE")
    ace = ctypes.c_void_p()
    wincheck(security.GetAce(dacl, 0, ctypes.byref(ace)))
    require(ace, "Missing fixture ACE")
    # ACCESS_ALLOWED_ACE: four-byte ACE_HEADER, ACCESS_MASK, then inline SID.
    header = ctypes.string_at(ace, 8)
    size = int.from_bytes(header[2:4], "little")
    require(header[0] == 0 and 16 <= size <= info[1] - 8, "Invalid fixture allow ACE")
    require(int.from_bytes(header[4:], "little") == 0x1f01ff, "Expected full file control")
    require(header[1] == {"": 0, "ID": 16, "OICI": 3, "OICIID": 19}.get(flags), "Unexpected fixture ACE flags")
    trustee = ctypes.c_void_p(ace.value + 8)
    require(_numeric_sid(kernel, security, trustee) == sid, "Fixture trustee is not the current user")
    require(8 + security.GetLengthSid(trustee) == size, "Incorrect fixture ACE extent")


def _check_readback(kernel, security, owner, dacl, sddl, sid, *, directory, protected):
    # Windows may abbreviate either principal in the display form. Keep the strict
    # numeric parser; fill only those two slots after independently checking both.
    rendered = re.fullmatch(r"O:([A-Z]{2}|S-1-[0-9-]+)D:([A-Z]*)\(A;([A-Z]*);FA;;;([A-Z]{2}|S-1-[0-9-]+)\)", sddl)
    checked = sddl
    if rendered and (len(rendered[1]) == 2 or len(rendered[4]) == 2):
        _verify_alias_sids(kernel, security, owner, dacl, sid, rendered[3])
        require(all(len(p) == 2 or p == sid for p in (rendered[1], rendered[4])), "Inconsistent numeric fixture SID")
        checked = f"O:{sid}D:{rendered[2]}(A;{rendered[3]};FA;;;{sid})"
    validate_acl_sddl(checked, sid, directory=directory, protected=protected)
    return sddl


def current_sid(kernel, security):
    token = wintypes.HANDLE()
    wincheck(security.OpenProcessToken(kernel.GetCurrentProcess(), 8, ctypes.byref(token)))
    try:
        size = wintypes.DWORD()
        security.GetTokenInformation(token, 1, None, 0, ctypes.byref(size))
        require(0 < size.value <= 65536, "Invalid TokenUser size")
        buffer = ctypes.create_string_buffer(size.value)
        wincheck(security.GetTokenInformation(token, 1, buffer, size, ctypes.byref(size)))
        # TOKEN_USER starts with SID_AND_ATTRIBUTES, whose first field is PSID.
        sid = ctypes.cast(buffer, ctypes.POINTER(ctypes.c_void_p))[0]
        return _numeric_sid(kernel, security, ctypes.c_void_p(sid))
    finally:
        kernel.CloseHandle(token)


def verify_private(path, *, directory=False, protected=False):
    no_link(path)
    if os.name != "nt":
        metadata = path.stat()
        require(metadata.st_uid == os.getuid() and metadata.st_mode & 0o077 == 0, "Fixture is not user-private")
        return "mode-current-user-only"
    kernel, security = windows_api()
    sid = current_sid(kernel, security)
    descriptor, encoded = ctypes.c_void_p(), ctypes.c_void_p()
    owner, dacl = ctypes.c_void_p(), ctypes.c_void_p()
    status = security.GetNamedSecurityInfoW(str(path), 1, 5, ctypes.byref(owner), None,
                                            ctypes.byref(dacl), None, ctypes.byref(descriptor))
    if status:
        raise ctypes.WinError(status)
    try:
        wincheck(security.ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, 1, 5, ctypes.byref(encoded), None))
        return _check_readback(kernel, security, owner, dacl, ctypes.wstring_at(encoded), sid,
                               directory=directory, protected=protected)
    finally:
        if encoded:
            kernel.LocalFree(encoded)
        kernel.LocalFree(descriptor)


@contextmanager
def _private_attributes(kernel, security, *, directory):
    sid = current_sid(kernel, security)
    descriptor = ctypes.c_void_p()
    flags = "OICI" if directory else ""
    wincheck(security.ConvertStringSecurityDescriptorToSecurityDescriptorW(
        f"O:{sid}D:P(A;{flags};FA;;;{sid})", 1, ctypes.byref(descriptor), None))
    try:
        class Attributes(ctypes.Structure):
            _fields_ = [("length", wintypes.DWORD), ("descriptor", ctypes.c_void_p), ("inherit", wintypes.BOOL)]
        yield Attributes(ctypes.sizeof(Attributes), descriptor, False)
    finally:
        kernel.LocalFree(descriptor)


def create_private_directory(path):
    require(not os.path.lexists(path), "Refusing existing fixture directory; no ACL edits")
    if os.name != "nt":
        path.mkdir(mode=0o700)
    else:
        kernel, security = windows_api()
        with _private_attributes(kernel, security, directory=True) as attributes:
            # Atomic, protected creation. Never change an existing object's ACL.
            wincheck(kernel.CreateDirectoryW(str(path), ctypes.byref(attributes)))
    return verify_private(path, directory=True, protected=True)


def _private_windows_opener(name, flags):
    import msvcrt

    required = os.O_CREAT | os.O_EXCL | os.O_WRONLY
    require(flags & required == required, "Exclusive fixture output required")
    kernel, security = windows_api()
    with _private_attributes(kernel, security, directory=False) as attributes:
        # GENERIC_WRITE, no sharing, CREATE_NEW, FILE_ATTRIBUTE_NORMAL.
        handle = kernel.CreateFileW(name, 0x40000000, 0, ctypes.byref(attributes), 1, 0x80, None)
        wincheck(handle and handle != ctypes.c_void_p(-1).value)
    try:
        # The CRT descriptor now owns the handle; open() closes it on all paths.
        return msvcrt.open_osfhandle(handle, os.O_BINARY | os.O_NOINHERIT | os.O_WRONLY)
    except BaseException:
        kernel.CloseHandle(handle)
        raise


def parse_msvc_environment(output):
    environment = {}
    for line in output.splitlines():
        if "=" in line and not line.startswith("="):
            key, value = line.split("=", 1)
            require(bool(key) and "\0" not in line, "Malformed MSVC environment")
            environment[key] = value
    upper = {key.upper(): value for key, value in environment.items()}
    require(all(upper.get(key) for key in ("PATH", "LIB", "INCLUDE")), "Incomplete MSVC compiler environment")
    require(upper.get("VSCMD_ARG_TGT_ARCH") == "x64", "Expected MSVC x64 compiler environment")
    return environment


def msvc_environment():
    # Use the runner's installed VS toolchain, not Git-bash link.exe or a download.
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    require(vswhere.is_file(), "Hosted Visual Studio discovery tool is missing")
    result = subprocess.run([str(vswhere), "-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                             "-property", "installationPath"], check=True, capture_output=True, text=True, timeout=30)
    lines = result.stdout.strip().splitlines()
    require(len(lines) == 1, "Missing/ambiguous installed MSVC toolchain")
    installation = absolute_path(lines[0]).resolve(strict=True)
    batch = installation / "VC/Auxiliary/Build/vcvars64.bat"
    require(batch.is_file(), "MSVC vcvars64.bat is missing")
    command = Path(os.environ["SystemRoot"]) / "System32/cmd.exe"
    # Windows command-line string intentionally avoids list2cmdline escaping the
    # nested cmd /s /c quotation. Both paths come from installed host components.
    line = f'"{command}" /d /s /c ""{batch}" >nul && set"'
    configured = subprocess.run(line, check=True, capture_output=True, text=True, timeout=60)
    environment = parse_msvc_environment(configured.stdout)
    path_value = next(value for key, value in environment.items() if key.upper() == "PATH")
    linker = shutil.which("link.exe", path=path_value)
    require(linker is not None, "MSVC linker is missing")
    linker = Path(linker).resolve(strict=True)
    require(linker.is_relative_to(installation / "VC/Tools/MSVC"), "Refusing non-MSVC linker")
    return environment, str(linker)


def publish_environment(path, values):
    for key, value in values.items():
        require(re.fullmatch(r"[A-Z][A-Z0-9_]*", key) is not None, "Invalid environment name")
        absolute_path(value)
    # Emit only after compiler success, output validation and private ACL readback.
    with path.open("a", encoding="utf-8", newline="\n") as output:
        output.writelines(f"{key}={value}\n" for key, value in values.items())


def _private_step(stage, operation, path, **options):
    try:
        return operation(path, **options)
    except ValueError as exc:
        raise ValueError(f"{stage}: {exc}") from exc


def prepare(plan):
    require(plan["system"] == sys.platform, "Plan platform differs from this host")
    root, source, executable = (Path(plan[key]) for key in ("output_root", "source", "executable"))
    require(sha256(source) == plan["source_sha256"], "Standalone source changed after planning")
    acl = _private_step("root", create_private_directory, root)
    temporary = root / "test-tmp"
    # Python 3.13 mkdir(0o700) on Windows admits Administrators too. Apply
    # the same atomic, protected, current-user-only policy as the root.
    _private_step("test-tmp", create_private_directory, temporary)
    _private_step("test-tmp", verify_private, temporary, directory=True, protected=True)
    copied = root / "native_peer.rs"
    shutil.copyfile(source, copied)
    require(sha256(copied) == plan["source_sha256"], "Standalone source copy differs")
    environment, command = os.environ.copy(), list(plan["command"])
    windows = plan["system"] == "win32"
    # rustc does not consume Cargo RUSTFLAGS. Keep the explicit default ISA.
    if windows:
        environment, linker = msvc_environment()
        command.extend(["-C", "linker=" + linker])
        # A compiler-created file inherits directory ACEs, not the directory's
        # owner. Send the linked bytes to a new file owned by TokenUser instead.
        with open(executable, "xb", opener=_private_windows_opener) as output:
            subprocess.run(command, check=True, cwd=root, env=environment, timeout=120, stdout=output)
    else:
        subprocess.run(command, check=True, cwd=root, env=environment, timeout=120)
    require(executable.is_file() and executable.stat().st_size > 0, "rustc produced no native fixture")
    if not windows:
        executable.chmod(0o700)
    executable_acl = _private_step("executable", verify_private, executable, protected=windows)
    require(sha256(source) == sha256(copied) == plan["source_sha256"], "Source changed during compilation")
    receipt = {**plan, "command": command, "executable_sha256": sha256(executable), "executable_bytes": executable.stat().st_size,
               "directory_acl": acl, "executable_acl": executable_acl, "native_compilation": "completed", "peer_execution": "not performed"}
    with (root / "setup.json").open("x", encoding="utf-8", newline="\n") as output:
        output.write(json.dumps(receipt, indent=2) + "\n")
    publish_environment(Path(plan["github_env"]), plan["environment"])
    return receipt


def _private_posix_opener(name, flags):
    required = os.O_CREAT | os.O_EXCL | os.O_WRONLY
    require(flags & required == required, "Exclusive fixture output required")
    descriptor = os.open(name, flags | getattr(os, "O_NOFOLLOW", 0), 0o700)
    try:
        # Set only our new open object, never chmod a path/race winner. Ensure
        # user execute permission even under a restrictive inherited umask.
        os.fchmod(descriptor, 0o700)
        return descriptor
    except BaseException:
        os.close(descriptor)
        raise


def _prebuilt_metadata(path):
    # Do not resolve an input through a symlink, junction, or other reparse point.
    for ancestor in reversed(path.parents):
        no_link(ancestor)
    metadata = path.lstat()
    require(not stat.S_ISLNK(metadata.st_mode)
            and not (getattr(metadata, "st_file_attributes", 0) & 0x400), "Symlink/reparse point is not allowed")
    require(stat.S_ISREG(metadata.st_mode), "Prebuilt source must be a regular file")
    require(metadata.st_size > 0, "Prebuilt source must be nonempty")
    return metadata


def _metadata_stamp(metadata):
    return (metadata.st_dev, metadata.st_ino, metadata.st_mode, metadata.st_size,
            metadata.st_mtime_ns, metadata.st_ctime_ns, metadata.st_nlink,
            getattr(metadata, "st_birthtime_ns", None), getattr(metadata, "st_file_attributes", 0))


def _shared_identity(metadata):
    # Windows path stat reports creation time in st_ctime on some Python
    # versions, whereas fstat reports change time. Compare full before/after
    # stamps within each API; never compare ctime (or path-derived mode) across.
    return metadata.st_dev, metadata.st_ino, metadata.st_size, metadata.st_mtime_ns


def _check_prebuilt(path, original, stream, opened, expected_sha256, *, initial=False):
    def unchanged():
        current, handle = _prebuilt_metadata(path), os.fstat(stream.fileno())
        require(_metadata_stamp(current) == _metadata_stamp(original)
                and _metadata_stamp(handle) == _metadata_stamp(opened)
                and _shared_identity(current) == _shared_identity(handle), "Prebuilt source changed during transport")

    unchanged()
    stream.seek(0)
    actual = hashlib.file_digest(stream, "sha256").hexdigest()
    require(actual == expected_sha256, "Prebuilt SHA256 mismatch" if initial else "Prebuilt source changed during transport")
    unchanged()
    stream.seek(0)


@contextmanager
def _checked_prebuilt(prebuilt, expected_sha256):
    require(isinstance(expected_sha256, str) and re.fullmatch(r"[0-9a-f]{64}", expected_sha256) is not None,
            "Prebuilt SHA256 must be exactly 64 lowercase hexadecimal characters")
    path = absolute_path(prebuilt)
    require(".." not in path.parts, "Exact absolute prebuilt path required; no parent traversal")
    original = _prebuilt_metadata(path)

    def opener(name, flags):
        # Nonblocking protects against a raced FIFO on Unix; no-follow refuses
        # a raced symlink. Windows identity and reparse checks bracket the read.
        return os.open(name, flags | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0))

    with open(path, "rb", opener=opener) as stream:
        opened = os.fstat(stream.fileno())
        require(stat.S_ISREG(opened.st_mode) and opened.st_size > 0,
                "Opened prebuilt source must be a nonempty regular file")
        require(_shared_identity(original) == _shared_identity(opened), "Prebuilt source changed before reading")
        _check_prebuilt(path, original, stream, opened, expected_sha256, initial=True)
        yield path, original, stream, opened


def _transport_description(plan, prebuilt, expected_sha256):
    return {**plan, "prebuilt": str(prebuilt), "prebuilt_sha256": expected_sha256,
            "command": [], "compiler_environment": "not used (prebuilt transport)",
            "native_compilation": "not performed (prebuilt transport)", "peer_execution": "not performed"}


def _transport_readbacks(root, executable, *, windows):
    return (_private_step("root", verify_private, root, directory=True, protected=True),
            _private_step("test-tmp", verify_private, root / "test-tmp", directory=True, protected=True),
            _private_step("executable", verify_private, executable, protected=windows))


def _transported_bytes(executable, expected_sha256):
    metadata = _prebuilt_metadata(executable)
    require(sha256(executable) == expected_sha256, "Transported peer differs from expected SHA256")
    return metadata.st_size


def materialize(plan, prebuilt, expected_sha256):
    """Copy a digest-pinned prebuilt into NEW private outputs; never compile/run.

    The caller supplies artifact/build provenance separately. A retained
    source_sha256 describes this checkout, not a claim that transport compiled it.
    """
    require(plan["system"] == sys.platform, "Plan platform differs from this host")
    root, source, executable = (Path(plan[key]) for key in ("output_root", "source", "executable"))
    no_link(source)
    require(sha256(source) == plan["source_sha256"], "Standalone source changed after planning")
    windows = plan["system"] == "win32"
    opener = _private_windows_opener if windows else _private_posix_opener
    # Hold the verified input handle from before private creation through final
    # readbacks. Independently recheck its path identity, metadata, and bytes.
    with _checked_prebuilt(prebuilt, expected_sha256) as (path, original, stream, opened):
        _private_step("root", create_private_directory, root)
        _private_step("test-tmp", create_private_directory, root / "test-tmp")
        _private_step("test-tmp", verify_private, root / "test-tmp", directory=True, protected=True)
        with open(executable, "xb", opener=opener) as output:
            shutil.copyfileobj(stream, output)
        _check_prebuilt(path, original, stream, opened, expected_sha256)
        require(sha256(source) == plan["source_sha256"], "Standalone source changed during transport")
        directory_acl, temporary_acl, executable_acl = _transport_readbacks(root, executable, windows=windows)
        count = _transported_bytes(executable, expected_sha256)
        receipt = {**_transport_description(plan, path, expected_sha256), "materialization": "completed",
                   "executable_sha256": expected_sha256, "executable_bytes": count,
                   "directory_acl": directory_acl, "test_tmp_acl": temporary_acl, "executable_acl": executable_acl}
        setup = root / "setup.json"
        with open(setup, "x", encoding="utf-8", newline="\n", opener=opener) as output:
            output.write(json.dumps(receipt, indent=2) + "\n")
        _private_step("setup", verify_private, setup, protected=windows)
        _transport_readbacks(root, executable, windows=windows)
        require(json.loads(setup.read_text(encoding="utf-8")) == receipt, "Transport setup readback differs")
        require(_transported_bytes(executable, expected_sha256) == count, "Transported peer differs in size")
        _check_prebuilt(path, original, stream, opened, expected_sha256)
        no_link(source)
        require(sha256(source) == plan["source_sha256"], "Standalone source changed during transport")
        no_link(Path(plan["github_env"]))
        publish_environment(Path(plan["github_env"]), plan["environment"])
    return receipt


def parser():
    result = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    result.add_argument("--repo", required=True)
    result.add_argument("--output-root", required=True)
    result.add_argument("--github-env", required=True)
    result.add_argument("--prebuilt", help="Exact absolute prebuilt peer to transport instead of compiling")
    result.add_argument("--prebuilt-sha256", help="Paired full 64-character lowercase SHA256 of --prebuilt")
    result.add_argument("--plan", action="store_true", help="Read-only validated setup plan, no compilation, transport or writes")
    return result


def main(argv=None):
    arguments = parser()
    args = arguments.parse_args(argv)
    try:
        require((args.prebuilt is None) == (args.prebuilt_sha256 is None), "--prebuilt and --prebuilt-sha256 must be paired")
        plan = make_plan(args.repo, args.output_root, args.github_env)
        if args.prebuilt is not None and args.plan:
            with _checked_prebuilt(args.prebuilt, args.prebuilt_sha256) as (path, _, _, _):
                result = {**_transport_description(plan, path, args.prebuilt_sha256),
                          "native_compilation": "NOT RUN (plan only)", "materialization": "NOT RUN (plan only)"}
        elif args.prebuilt is not None:
            result = materialize(plan, args.prebuilt, args.prebuilt_sha256)
        else:
            result = {**plan, "native_compilation": "NOT RUN (plan only)"} if args.plan else prepare(plan)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        arguments.exit(1, f"Native MCP peer setup failed: {error}\n")
    print(json.dumps(result, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())