"""Focused timing-only ordinary-release build: two roots, shared intermediate graph.

No optimized artifact reuse is authenticated before this build. No debug substitute.
"""
from __future__ import annotations
import difflib
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import time
import tomllib
from cua_wrapper_perf_common import (BASE, Invalid, MIB, compact, confined, digest,
    file_hash, relative, require, sha, host_windows, CASES, integer, strict_json,
    build_bytes, OutputInventory, exact, launch_spellings, HARNESS_KIND, TARGET_CANDIDATE, SCOPE,
    _parents, _stamp)

MODULE="crates/gateway/src/cua.rs"
FEATURE_MANIFEST="crates/gateway/core/Cargo.toml"
PEER_SOURCE="crates/engine/src/mcp/native_peer.rs"
PEER_SOURCE_SHA256 = "8240577bfb5754d9511e29838cdc58b7d806601f4af59dbd2478da3009cc33f6"
ATTACHMENT="\n#[cfg(test)]\nmod perf_tests;\n"
FEATURE="cua-perf-alloc"

OVERLAY_MANIFEST = "scripts/cua_wrapper_perf_overlay.json"
CUA_DIR = "crates/gateway/src/cua"
GOLDENS = CUA_DIR + "/perf_goldens.json"
CONTRACTS = CUA_DIR + "/perf_source_contracts.json"
PAYLOAD = {GOLDENS, CONTRACTS} | {
    f"{CUA_DIR}/perf_{name}.rs" for name in ("tests", "fixture", "alloc", "peer", "contract")
}
# SHA256 of compact, sorted JSON, not the raw payload hashes in the manifest.
# Pin the reviewed schema-1 documents minus ONLY the authorized additions. This
# catches a changed oracle even if a matching manifest was supplied with it.
FROZEN_GOLDENS = "039243b20fac9321b1ba5cbf5e2a958de7811ec1983a02e842b5010daebdf473"
FROZEN_CONTRACTS = "e06e78990352d87c36c215d10ebb8f789eead8e925dbe8aaef6e61528551873e"
MCP_MODELS = {
    "merged-pr54": ("bcb6d775ba6b9ef8124ca217cd67375ab109c1bebc9904d2c41c4996b71b3165", ["mcp"]),
    "full-upgrade-correctness-P1-P3": (
        "4973a8781050d385dbc162114c0fb31a6c5194e62a0f1b299afad6f39cb0ed3c", ["mcp", "--legacy-mcp"]),
}


def revision(value):
    require(isinstance(value,str) and re.fullmatch(r"[0-9a-f]{40}",value),
            "revision must be exact lowercase full commit")
    return value


def inventory(root):
    root=Path(root); out={}
    for p in sorted(root.rglob("*")):
        require(not p.is_symlink() and not (getattr(p.lstat(),"st_file_attributes",0)&0x400),
                "source reparse point")
        if p.is_file():out[p.relative_to(root).as_posix()]=file_hash(p)
    return out


def _read_payload(path, cap):
    require(path.is_file() and path.stat().st_size <= cap, "overlay source cap")
    with path.open("rb") as stream:
        data = stream.read(cap + 1)
    require(0 < len(data) <= cap, "overlay source cap")
    return data


def _document(data):
    try:
        value = strict_json(data.decode("utf8"))
    except (ValueError, RecursionError) as error:
        raise Invalid("invalid overlay JSON") from error
    require(isinstance(value, dict) and type(value.get("schema")) is int and value["schema"] == 1,
            "overlay JSON schema")
    return value


def _frozen(value, identity, reason):
    try:
        require(digest(compact(value)) == identity, reason)
    except (ValueError, RecursionError) as error:
        raise Invalid(reason) from error


def _native_inputs(inputs):
    require(isinstance(inputs, dict) and set(inputs) == {"peer.script", "reply.template"},
            "native input inventory")
    for receipt in inputs.values():
        require(isinstance(receipt, dict) and set(receipt) == {"sha256", "bytes"},
                "native input fields")
        sha(receipt["sha256"])
        integer(receipt["bytes"], 1, 2*MIB - 1)


def _resources(files):
    golden = _document(files[GOLDENS])
    table = _document(files[CONTRACTS])
    cases = golden.get("cases")
    require(isinstance(cases, dict) and set(cases) == set(CASES) and
            all(isinstance(row, dict) for row in cases.values()),
            "eight reviewed source-bound goldens required")
    # The reviewed pair or the complete additive pair; never a hybrid. Strip
    # extensions on copies only. Keep the original rows for fixture hashing.
    extended = "native_inputs" in cases["T1"]
    original = cases.copy()
    if extended:
        for case in ("T1", "T2"):
            original[case] = cases[case].copy()
            _native_inputs(original[case].pop("native_inputs", None))
    _frozen(dict(golden, cases=original), FROZEN_GOLDENS, "reviewed golden drift")

    models = table.get("models")
    require(isinstance(models, list) and len(models) == 2, "source model inventory")
    reviewed = []
    for model in models:
        require(isinstance(model, dict) and isinstance(model.get("expected"), dict),
                "source model fields")
        expected = model["expected"].copy()
        if extended:
            name = model.get("name")
            require(isinstance(name, str) and name in MCP_MODELS, "source model identity")
            pair = (expected.pop("mcp_source_sha256", None), expected.pop("native_argv", None))
            require(pair == MCP_MODELS[name], "source model MCP identity")
        reviewed.append(dict(model, expected=expected))
    _frozen(dict(table, models=reviewed), FROZEN_CONTRACTS, "reviewed source contract drift")
    return cases, table


def load_overlay(root, manifest, *, for_measurement=False):
    root = Path(root).absolute()
    target = confined(root, OVERLAY_MANIFEST)
    require(root.is_dir() and Path(manifest).absolute().as_posix() == target.as_posix(),
            "overlay manifest confinement")
    raw = _read_payload(target, 8*MIB)
    value = _document(raw)
    required={"schema","files","feature_manifest","module_parent","feature"}
    require(required <= value.keys() and value.keys() <= required | {
        "module_attachment","attachment","cfg_attachment","feature_attachment"},
        "overlay fields")
    require(value["schema"]==1 and value["feature_manifest"]==FEATURE_MANIFEST and
            value["module_parent"]==MODULE and value["feature"]==FEATURE,"overlay contract")
    attachments=[value[k] for k in ("module_attachment","attachment","cfg_attachment") if k in value]
    require(len(attachments)==1,"exact cfg attachment required")
    attachment=attachments[0]
    if isinstance(attachment,dict):
        require(set(attachment)=={"path","text"} and attachment["path"]==MODULE,"attachment target")
        attachment=attachment["text"]
    require(attachment in (ATTACHMENT,ATTACHMENT.lstrip("\n")),"non-test attachment")
    if "feature_attachment" in value:
        require(value["feature_attachment"] in ('cua-perf-alloc = []\n',
                'cua-perf-alloc=[]\n'),"nonempty allocator feature")
    require(isinstance(value["files"], list) and len(value["files"]) == len(PAYLOAD),
            "overlay file count")
    files = {}
    for entry in value["files"]:
        require(isinstance(entry, dict) and set(entry) == {"path", "sha256"}, "overlay file fields")
        name = entry["path"]
        relative(name)
        require(name in PAYLOAD, "overlay namespace")
        require(name not in files, "duplicate overlay path")
        data = _read_payload(confined(root, name), 2*MIB)
        require(digest(data) == sha(entry["sha256"]), "overlay hash mismatch")
        files[name] = data
    namespace = confined(root, CUA_DIR)
    found = {p.relative_to(root).as_posix() for p in namespace.iterdir()
             if p.name.casefold().startswith("perf_")}
    require(found == set(files) == PAYLOAD, "unexpected overlay namespace file")
    goldens, source_contracts = _resources(files)
    # _resources authenticates both original and extended pairs, never a
    # hybrid. Only the extended pair binds native inputs, MCP hashes and argv.
    if for_measurement:
        require("native_inputs" in goldens["T1"], "missing native measurement receipts")
    return dict(manifest=value, manifest_sha256=digest(raw), files=files, goldens=goldens,
                source_contracts=source_contracts, attachment=attachment.encode("utf8"))


def apply_overlay(root, overlay):
    root=Path(root); before=inventory(root); diffs={}
    for name,data in overlay["files"].items():
        path=confined(root,name)
        if path.exists():require(path.read_bytes()==data,"different existing overlay")
        else:path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(data)
    module=confined(root,MODULE); old=module.read_bytes(); addition=overlay["attachment"]
    # Accept only the exact attachment, at most once, including an already-overlaid candidate.
    bare=addition.lstrip(b"\n")
    declarations = re.findall(rb"\bmod\s+perf_tests\b", old)
    if bare in old:
        require(old.count(bare) == len(declarations) == 1, "duplicate cfg attachment")
        require(old.startswith(bare) or b"\n" + bare in old, "different worker attachment")
    else:
        require(not declarations, "different worker attachment")
        module.write_bytes(old+addition)
    cargo=confined(root,FEATURE_MANIFEST); original=cargo.read_bytes()
    parsed=tomllib.loads(original.decode("utf8")); features=parsed.get("features",{})
    if FEATURE in features:require(features[FEATURE]==[],"nonempty existing feature")
    else:
        require(original.count(b"[features]")==1,"features section missing/duplicate")
        eol=b"\r\n" if b"\r\n" in original else b"\n"
        cargo.write_bytes(original.replace(b"[features]"+eol,
            b"[features]"+eol+b"cua-perf-alloc = []"+eol,1))
        require(tomllib.loads(cargo.read_text("utf8")).get("features", {}).get(FEATURE) == [],
                "empty allocator feature not attached")
    after=inventory(root)
    allowed=set(overlay["files"])|{MODULE,FEATURE_MANIFEST}
    changed={p for p in set(before)|set(after) if before.get(p)!=after.get(p)}
    require(changed<=allowed,"overlay modified production source")
    for name,raw in ((MODULE,old),(FEATURE_MANIFEST,original)):
        new=confined(root,name).read_bytes()
        diffs[name]="".join(difflib.unified_diff(raw.decode().splitlines(True),
            new.decode().splitlines(True),fromfile=name,tofile=name))
    return dict(pristine=before,overlaid=after,changed=sorted(changed),attachment_diffs=diffs)


def extract_archive(tar_path, destination):
    destination=Path(destination);destination.mkdir(exist_ok=False)
    seen=set()
    with tarfile.open(tar_path,"r:") as tf:
        for member in tf:
            name=member.name.rstrip("/");relative(name)
            require(name.casefold() not in seen,"duplicate archive path")
            seen.add(name.casefold())
            require(member.isfile() or member.isdir(),"archive link/special file")
            target=confined(destination,name)
            if member.isdir():target.mkdir(parents=True,exist_ok=True)
            else:
                target.parent.mkdir(parents=True,exist_ok=True)
                require(member.size<=512*MIB,"archive member cap")
                with tf.extractfile(member) as source, target.open("xb") as dest:
                    shutil.copyfileobj(source,dest)
                require(target.stat().st_size==member.size,"truncated archive")


def _compiler_record(log, expected_sha256=None):
    """Select exactly one gateway libtest from bounded, unambiguous Cargo lines."""
    match = None
    checksum = hashlib.sha256() if expected_sha256 is not None else None
    with Path(log).open("rb") as stream:
        for line in iter(lambda: stream.readline(4*MIB + 1), b""):
            require(len(line) <= 4*MIB, "compiler JSON line cap")
            if checksum is not None:
                checksum.update(line)
            try:
                value = strict_json(line)
            except (ValueError, RecursionError) as error:
                raise Invalid("non-JSON compiler stdout") from error
            require(isinstance(value, dict), "compiler message fields")
            if value.get("reason") != "compiler-artifact" or value.get("executable") is None:
                continue
            target, profile = value.get("target"), value.get("profile")
            require(isinstance(target, dict) and isinstance(profile, dict), "compiler artifact fields")
            if target.get("name") == "mercury_gateway_core" and profile.get("test") is True:
                require(match is None, "expected one gateway libtest executable")
                require(isinstance(value["executable"], str) and value["executable"], "compiler executable path")
                match = value
    require(match is not None, "expected one gateway libtest executable")
    if checksum is not None:
        require(checksum.hexdigest() == expected_sha256, "compiler log drift while reading")
    return match


def compiler_executable(log, target_root, build_root=None, *, expected_sha256=None):
    reported = Path(_compiler_record(log, expected_sha256)["executable"])
    # Cargo may return a libtest in the archive's shared build directory.
    # Establish the allowed prefix before touching any path named in the log.
    for root in (target_root, build_root):
        if root is None:
            continue
        for base in (Path(root), Path(root).resolve()):
            for spelling in launch_spellings(base):
                if reported.is_relative_to(spelling):
                    path = confined(root, reported.relative_to(spelling).as_posix())
                    require(path.is_file(), "compiler executable escape/missing")
                    return path.resolve()
    raise Invalid("compiler executable escape/missing")


def _compiler_metadata(value):
    require(value.get("fresh") is False, "cached worker instead of a fresh libtest")
    features = value.get("features", [])
    require(isinstance(features, list) and all(isinstance(f, str) for f in features), "compiler features")
    return dict(profile=value["profile"], features=sorted(features), target=value["target"]["name"])


def compiler_metadata(log):
    return _compiler_metadata(_compiler_record(log))


def _compiler_root_name(name, key):
    parts = relative(name).parts
    require(len(parts) >= 3 and parts[0] == "targets" and parts[1] in (key, "shared")
            and parts[2] != "sealed-root", "compiler origin directory drift")
    return name


def _compiler_source(static, record, key, cargo):
    label = key.removesuffix("-time")
    revision = BASE if label == "baseline" else TARGET_CANDIDATE
    require(record.get("base" if label == "baseline" else "candidate") == revision,
            "compiler source revision drift")
    manifest = cargo.get("manifest_path")
    require(isinstance(manifest, str) and _compiler_origin_matches(
            static, "sources/" + label + "/" + FEATURE_MANIFEST, manifest),
            "compiler source path drift")
    source = record["sources"][label]
    require(isinstance(source.get("overlaid"), dict) and source["overlaid"],
            "compiler source inventory missing")
    return dict(label=label, revision=revision, archive_sha256=sha(source["archive_sha256"]),
                overlaid_sha256=digest(compact(source["overlaid"])), reported_manifest_path=manifest)


def _compiler_origin_matches(static, name, reported):
    # Lexical comparison only: the original name is retired and may have been
    # reused by a subsequent compile. Never reopen it at a cold boundary.
    return any(Path(reported) == Path(spelling)
               for base in (Path(static) / name, Path(static).resolve() / name)
               for spelling in launch_spellings(base))


def seal_compiler_output(static, key, receipt, record):
    """Relocate the entire original root link group before another Cargo run.

    Windows rename refuses replacement. The exclusive per-worker directory,
    deterministic new names and post-move identity checks are additional fences;
    never retain a copy while leaving a writable compiler alias behind.
    """
    require(key in ("baseline-time", "candidate-time"), "compiler seal key")
    static = Path(static)
    _parents(static)
    root = static.resolve()
    log = confined(root, "logs/" + key + ".stdout")
    checksum = sha(receipt["stdout_sha256"])
    cargo = _compiler_record(log, checksum)
    metadata = _compiler_metadata(cargo)  # Cached/fresh roots still fail before any move.
    source = _compiler_source(static, record, key, cargo)
    exe = compiler_executable(log, static / "targets" / key, static / "targets/shared",
                              expected_sha256=checksum)
    origin = _compiler_root_name(exe.relative_to(root).as_posix(), key)
    require(_compiler_origin_matches(static, origin, cargo["executable"]), "compiler output path drift")
    namespace = confined(root, "targets/" + key + "/sealed-root")
    require(not namespace.exists(), "compiler seal already exists")
    # Metadata-only enumeration uses the exact final inventory's complete-link
    # rules. No candidate root alias is opened until every physical link closes.
    stamps, groups = OutputInventory._scan_static(root, {}, {}, hashing=False, capture=True)
    require(exe in stamps, "compiler root missing from inventory")
    members = sorted(groups.get(stamps[exe][0], (exe,)),
                     key=lambda p: p.relative_to(root).as_posix())
    aliases = []
    for index, member in enumerate(members):
        name = _compiler_root_name(member.relative_to(root).as_posix(), key)
        aliases.append(dict(origin=name, sealed=f"targets/{key}/sealed-root/{index}.exe"))
    for member in members:
        OutputInventory._check_path(root, member, stamps)
    image_hash = file_hash(exe)
    size = integer(exe.stat().st_size, 1)
    for member in members:
        require(file_hash(member) == image_hash, "compiler root alias hash drift")
        OutputInventory._check_path(root, member, stamps)
    namespace.parent.mkdir(parents=True, exist_ok=True)
    namespace.mkdir(exist_ok=False)
    stamp = stamps[exe]
    sealed = []
    for member, alias in zip(members, aliases):
        member = confined(root, alias["origin"])
        require(_stamp(member.lstat()) == stamp, "compiler root changed before sealing")
        dest = confined(root, alias["sealed"])
        require(not dest.exists(), "compiler seal collision")
        member.rename(dest)  # Hosted Windows: atomic no-overwrite, same volume/object.
        current = _stamp(dest.lstat())
        # Renaming may update ctime, but not identity, link count, bytes or mtime.
        require(current[:-1] == stamp[:-1], "compiler root changed during sealing")
        stamp = current
        sealed.append(dest)
    final, groups = OutputInventory._scan_static(root, {}, {}, hashing=False, capture=True)
    require(set(sealed) == set(groups.get(stamp[0], (sealed[0],))), "compiler output alias drift")
    for member, alias in zip(sealed, aliases):
        require(not confined(root, alias["origin"]).exists(), "compiler origin was recreated")
        require(final[member] == stamp and file_hash(member) == image_hash,
                "compiler root changed after sealing")
        OutputInventory._check_path(root, member, final)
    path = aliases[members.index(exe)]["sealed"]
    receipt["compiler_artifact"] = metadata
    receipt["compiler_origin"] = dict(path=origin, reported_executable=cargo["executable"],
                                      aliases=aliases, source=source)
    receipt["compiler_output"] = dict(path=path, sha256=image_hash, bytes=size)
    return confined(root, path)


def verify_compiler_receipts(static, record):
    """Join each retained Cargo message, compiler file and staged image at cold boundaries."""
    hashes, sizes = record["static_inventory"], record["static_sizes"]
    builds, images = record.get("builds"), record["executables"]
    labels, modes = ("baseline", "candidate"), ("time",)
    require(isinstance(builds, dict) and
            set(builds) == {f"{label}-{mode}" for label in labels for mode in modes},
            "compiler build inventory")
    require(set(images) == set(builds) | {"control-time"}, "executable inventory")
    for key, image in images.items():
        name = f"inputs/{key}.exe"
        require(image.get("path") == "static/" + name and hashes.get(name) == sha(image.get("sha256"))
                and integer(sizes.get(name), 1), "staged worker drift")
    for mode in modes:
        require(images["baseline-" + mode]["sha256"] == images["control-" + mode]["sha256"],
                "identical control mismatch")

    static = Path(static)
    root = static.resolve()
    _parents(static)
    stamps, groups = OutputInventory._scan_static(root, hashes, sizes, hashing=False)
    seen = []
    for label in labels:
        for mode in modes:
            key = label + "-" + mode
            worker = builds[key]
            target, objects = "targets/" + key, "targets/shared"
            require(isinstance(worker, dict) and worker.get("target_dir") == target and
                    worker.get("build_dir") == objects,
                    "worker directory binding")
            integer(worker.get("returncode"), 0, 0)
            require(worker.get("argv")==["cargo","+stable","test","--locked","-p","mercury-gateway-core",
                "--lib","--release","--no-run","-vv","--message-format=json-render-diagnostics",
                "--target","x86_64-pc-windows-msvc"],"focused optimized compiler argv")
            for stream in ("stdout", "stderr"):
                require(hashes.get(f"logs/{key}.{stream}") == sha(worker.get(stream + "_sha256")),
                        "compiler log drift")
            cargo = _compiler_record(confined(static, f"logs/{key}.stdout"), worker["stdout_sha256"])
            exact(worker.get("compiler_artifact"), _compiler_metadata(cargo), "compiler metadata drift")

            origin = worker.get("compiler_origin")
            require(isinstance(origin, dict) and set(origin) ==
                    {"path", "reported_executable", "aliases", "source"}, "missing compiler origin receipt")
            exact(origin["source"], _compiler_source(static, record, key, cargo), "compiler source binding drift")
            name = _compiler_root_name(origin["path"], key)
            require(origin["reported_executable"] == cargo["executable"], "compiler origin drift")
            require(_compiler_origin_matches(static, name, cargo["executable"]), "compiler output path drift")
            aliases = origin["aliases"]
            require(isinstance(aliases, list) and aliases and
                    all(isinstance(a, dict) and set(a) == {"origin", "sealed"} for a in aliases),
                    "compiler output alias drift")
            names = [_compiler_root_name(a["origin"], key) for a in aliases]
            require(names == sorted(set(names)) and name in names, "compiler sealed path drift")
            exact(aliases, [dict(origin=n, sealed=f"targets/{key}/sealed-root/{i}.exe")
                            for i, n in enumerate(names)], "compiler sealed path drift")
            # Every original name was retired. The same name in both logs is
            # valid; a new file left at any of those names is not a retained root.
            require(not any(n in hashes for n in names), "compiler origin was recreated")
            output = worker.get("compiler_output")
            require(isinstance(output, dict), "missing compiler output receipt")
            name = aliases[names.index(name)]["sealed"]
            require(output.get("path") == name and name in hashes, "compiler sealed path drift")
            path = confined(root, name)
            members = {confined(root, a["sealed"]) for a in aliases}
            require(members == set(groups.get(stamps[path][0], (path,))), "compiler output alias drift")
            require(not any(path.samefile(other) for other in seen), "worker output reused")
            seen.append(path)
            staged = f"inputs/{key}.exe"
            exact(output, dict(path=name, sha256=hashes[name], bytes=sizes[name]), "compiler output drift")
            require(all(hashes[a["sealed"]] == hashes[name] and sizes[a["sealed"]] == sizes[name]
                        for a in aliases), "compiler root alias hash drift")
            require(file_hash(path) == hashes[name], "compiler output hash drift")
            require(hashes[name] == hashes[staged] and sizes[name] == sizes[staged] and
                    file_hash(confined(root, staged)) == hashes[staged] and
                    not path.samefile(confined(root, staged)),
                    "compiler output differs from staged worker")


def clean_environment():
    env={k:v for k,v in os.environ.items() if not (
        (k.startswith(("CARGO_","RUST","MERCURY_")) and k not in ("CARGO_HOME","RUSTUP_HOME")))}
    # Match the authenticated portable build contract; builds are serial here.
    env.update(CARGO_BUILD_JOBS="2",
        RUSTFLAGS="-C target-cpu=x86-64", CARGO_INCREMENTAL="0",
        CARGO_PROFILE_RELEASE_OPT_LEVEL="3",CARGO_PROFILE_RELEASE_LTO="fat",
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1",CARGO_PROFILE_RELEASE_PANIC="unwind",
        CARGO_PROFILE_RELEASE_STRIP="symbols")
    return env


def run(command,cwd,env,log):
    """Build logs are static inputs, never measurement artifacts."""
    with Path(str(log)+".stdout").open("xb") as out, Path(str(log)+".stderr").open("xb") as err:
        result=subprocess.run(command,cwd=cwd,env=env,stdin=subprocess.DEVNULL,
            stdout=out,stderr=err,timeout=7200,check=False)
    require(result.returncode==0,"build command failed; retain static logs")
    return dict(argv=[str(v) for v in command],returncode=result.returncode,
        stdout_sha256=file_hash(str(log)+".stdout"),stderr_sha256=file_hash(str(log)+".stderr"))


def toolchain(env):
    out={}
    for name,command in (("rustc",["rustc","+stable","-vV"]),
                         ("cargo",["cargo","+stable","-Vv"])):
        r=subprocess.run(command,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,timeout=30,check=False)
        require(r.returncode==0 and len(r.stdout)<=32768,"toolchain query failed")
        out[name]=r.stdout.decode("utf8",errors="strict")
    require("host: x86_64-pc-windows-msvc" in out["rustc"],"portable Windows x64 required")
    require(out["rustc"].startswith("rustc 1.101.0 (4fe83d837 2026-12-22)\n") and
            "commit-hash: 4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25\n" in out["rustc"] and
            out["cargo"].startswith("cargo 1.101.0 (6b5fa4792 2026-12-16)\n"),
            "focused compiler differs from authenticated ordinary-release receipt; no automatic install/fallback")
    return out


def _candidate_peer(candidate, pristine):
    # The standalone test peer did not exist at BASE. Never install it into
    # the old tree or substitute a file from the checkout. Only normalize EOLs
    # for the reviewed LF identity; the raw archive bytes must not change.
    source = confined(candidate, PEER_SOURCE)
    require(source.is_file() and source.stat().st_size <= 2*MIB, "candidate peer source missing or capped")
    raw = source.read_bytes()
    require(digest(raw) == pristine.get(PEER_SOURCE) and
            digest(raw.replace(b"\r\n", b"\n")) == PEER_SOURCE_SHA256,
            "candidate peer source mismatch")
    return source


def build(args):
    require(host_windows() and os.environ.get("GITHUB_ACTIONS")=="true", "focused optimized compilation is hosted Windows only")
    repo=Path(args.repo).resolve();output=Path(args.output)
    require(Path(args.repo).is_absolute() and output.is_absolute() and not output.exists(),
            "absolute repo/new output required")
    require(not output.resolve().is_relative_to(repo),"output must not mutate repo")
    require(revision(args.base)==BASE and revision(args.candidate)==TARGET_CANDIDATE,"wrong focused revision pair")
    overlay=load_overlay(args.overlay_dir,args.overlay_manifest,for_measurement=True)
    require(overlay["manifest_sha256"]=="ae44fb1f9fa56b794f0a90c4a0978727b8d87900df26ee0171f804697e1e1cb5", "merged overlay manifest identity")
    from cua_wrapper_perf_win import private_directory
    private_directory(output)
    static=output/"static";static.mkdir(); sources=static/"sources";sources.mkdir()
    inputs=static/"inputs";inputs.mkdir(); logs=static/"logs";logs.mkdir()
    env=clean_environment();chain=toolchain(env)
    record=dict(schema=1,harness_kind=HARNESS_KIND,base=args.base,candidate=args.candidate,
        overlay_sha256=overlay["manifest_sha256"],overlay=overlay["manifest"],goldens=overlay["goldens"],
        source_contracts=overlay["source_contracts"],
        resources={name: dict(sha256=digest(overlay["files"][name]), bytes=len(overlay["files"][name]))
                   for name in (GOLDENS, CONTRACTS)},
        toolchain=chain,environment={k:env[k] for k in env if k.startswith(("RUST","CARGO_PROFILE_"))
                                    or k in ("CARGO_BUILD_JOBS","CARGO_INCREMENTAL")},
        scope=SCOPE,
        artifact_allowlist=["build.json","results/"],
        private_inputs="static/ and measure-private/ MUST NOT be uploaded",
        sources={},builds={},executables={},runner_files={
            p.name:file_hash(p) for p in Path(__file__).parent.glob("cua_wrapper_perf*.py")
            if not p.name.startswith("test_")})
    # Safety preflight precedes the first expensive compiler. Failure is final.
    from cua_wrapper_perf_win import hosted_preflight
    record["preflight"]=hosted_preflight(output/"preflight-private")
    for label,commit in (("baseline",args.base),("candidate",args.candidate)):
        r=subprocess.run(["git","--no-optional-locks","--no-replace-objects","-C",str(repo),"rev-parse","--verify",commit+"^{commit}"],
            stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=30)
        require(r.returncode==0 and r.stdout.decode().strip()==commit,"commit identity")
        archive=static/(label+".tar")
        run(["git","--no-optional-locks","--no-replace-objects","-C",str(repo),"archive","--format=tar","--output",str(archive),commit],
            repo,env,logs/(label+"-archive"))
        root=sources/label;extract_archive(archive,root)
        receipt=apply_overlay(root,overlay);receipt["archive_sha256"]=file_hash(archive)
        record["sources"][label]=receipt
        profile=tomllib.loads((root/"Cargo.toml").read_text("utf8"))["profile"]["release"]
        require(all(profile.get(k)==v for k,v in dict(**{"opt-level":3,"lto":"fat",
            "codegen-units":1,"panic":"unwind"}).items()),"release profile drift")
    b=sources/"baseline"; c=sources/"candidate"
    require(file_hash(b/"Cargo.lock")==file_hash(c/"Cargo.lock")=="503f0ce1cbc99225e5e8924bc63bdbd98e749c508da859b57ad0e5ee273e7f52", "authenticated identical dependency lock")
    pristine = record["sources"]["candidate"]["pristine"]
    _candidate_peer(c, pristine)
    # Cargo may report both timing roots at the same shared path. Retire each
    # complete root alias group before the next compile; leave dependencies shared.
    def compile_worker(label, mode):
        require(mode=="time","focused builder only admits uninstrumented timing roots")
        key = f"{label}-{mode}"
        target = static / "targets" / key
        objects = static / "targets" / "shared"
        build_env = dict(env, CARGO_TARGET_DIR=str(target), CARGO_BUILD_BUILD_DIR=str(objects))
        command = ["cargo", "+stable", "test", "--locked", "-p", "mercury-gateway-core",
                   "--lib", "--release", "--no-run", "-vv", "--message-format=json-render-diagnostics",
                   "--target", "x86_64-pc-windows-msvc"]
        started = time.perf_counter()
        print(f"CUA build: {key} starting", flush=True)
        receipt = run(command, sources / label, build_env, logs / key)
        receipt.update(target_dir=target.relative_to(static).as_posix(),
                       build_dir=objects.relative_to(static).as_posix())
        exe = seal_compiler_output(static, key, receipt, record)
        print(f"CUA build: {key} finished in {time.perf_counter()-started:.1f}s", flush=True)
        return key, exe, receipt

    workers = {}
    # One reusable optimized intermediate graph; no duplicate dependency builds
    # are requested intentionally. Only the two real time roots are admitted.
    # Cargo still decides freshness; workspace roots/engine may recompile.
    for label in ("baseline", "candidate"):
        key, exe, receipt = compile_worker(label, "time")
        require(not any(exe.samefile(previous) for previous in workers.values()),
                "shared graph replaced a prior root output")
        workers[key] = exe
        dest = inputs / (key + ".exe")
        with exe.open("rb") as src, dest.open("xb") as dst:
            shutil.copyfileobj(src, dst)
        checksum = file_hash(exe)
        require(checksum == file_hash(dest), "executable copy mismatch")
        exact(receipt["compiler_output"], dict(path=exe.relative_to(static.resolve()).as_posix(),
              sha256=checksum, bytes=exe.stat().st_size), "sealed output drift before staging")
        record["builds"][key] = receipt
        record["executables"][key] = dict(path=dest.relative_to(output).as_posix(),sha256=checksum)
    for key, exe in workers.items():
        require(file_hash(exe)==record["executables"][key]["sha256"], "worker changed during build")
    for mode in ("time",):
        baseline=record["builds"]["baseline-"+mode]["compiler_artifact"]
        candidate=record["builds"]["candidate-"+mode]["compiler_artifact"]
        require(baseline==candidate,"Cargo profile/features differ between matched archives")
        require((FEATURE in baseline["features"])==(mode=="alloc"),"allocator feature selection")
        original=inputs/("baseline-"+mode+".exe")
        copy=inputs/("control-"+mode+".exe");shutil.copyfile(original,copy)
        require(file_hash(original)==file_hash(copy),"B0/B1 binary mismatch")
        record["executables"]["control-"+mode]=dict(path=copy.relative_to(output).as_posix(),sha256=file_hash(copy))
    source = _candidate_peer(c, pristine)  # Recheck after both timing roots.
    peer = confined(inputs, "native-peer.exe")
    require(not peer.exists(), "common peer output exists")
    record["peer_build"]=run(["rustc","+stable","--edition=2024","-C","opt-level=3",
        "-C","target-cpu=x86-64",str(source),"-o",str(peer)],c,env,logs/"peer")
    require(peer.is_file() and peer.stat().st_size > 0, "missing common peer image")
    record["peer"]=dict(path=peer.relative_to(output).as_posix(),sha256=file_hash(peer),
        bytes=peer.stat().st_size, source_revision=args.candidate, source_path=PEER_SOURCE,
        source_sha256=PEER_SOURCE_SHA256, archive_source_sha256=pristine[PEER_SOURCE])
    require(chain==toolchain(env),"toolchain changed during build")
    # Cargo --locked may not modify any archived source, including the lock.
    for label in ("baseline","candidate"):
        require(inventory(sources/label)==record["sources"][label]["overlaid"],"build modified sources")
    record["static_inventory"], record["static_sizes"] = OutputInventory.capture_static(static)
    verify_compiler_receipts(static, record)
    image = peer.relative_to(static).as_posix()
    require(record["static_inventory"].get(image) == record["peer"]["sha256"] and
            record["static_sizes"].get(image) == record["peer"]["bytes"], "common peer image drift")
    data = build_bytes(record)  # Enforce the reader's cap, including LF, before publication.
    receipt = output / "build.json"
    with receipt.open("xb") as stream:
        require(stream.write(data) == len(data), "short build.json write")
    checksum = file_hash(receipt)
    require(checksum == digest(data), "build.json publication drift")
    return dict(status="built",build_sha256=checksum,
                native_measurement="NOT RUN",executables=len(record["executables"]))
