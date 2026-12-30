"""Exact source archives and matched, locked ordinary-release builds (hosted only)."""
from __future__ import annotations
import difflib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tomllib
from cua_wrapper_perf_common import (BASE, Invalid, MIB, compact, confined, digest,
    file_hash, read_json, relative, require, sha, host_windows)

MODULE="crates/gateway/src/cua.rs"
FEATURE_MANIFEST="crates/gateway/core/Cargo.toml"
PEER_SOURCE="crates/engine/src/mcp/native_peer.rs"
ATTACHMENT="\n#[cfg(test)]\nmod perf_tests;\n"
FEATURE="cua-perf-alloc"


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


def load_overlay(root, manifest):
    root=Path(root).resolve(); manifest=Path(manifest).resolve()
    require(root.is_dir() and manifest.is_file() and manifest.is_relative_to(root),
            "overlay manifest confinement")
    value=read_json(manifest)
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
    require(isinstance(value["files"],list) and 1<=len(value["files"])<=16,"overlay file count")
    files={}
    for entry in value["files"]:
        require(isinstance(entry,dict) and set(entry)=={"path","sha256"},"overlay file fields")
        name=entry["path"]; relative(name); sha(entry["sha256"])
        require(re.fullmatch(r"crates/gateway/src/cua/perf_[a-z0-9_]+\.rs",name),
                "overlay namespace")
        require(name.casefold() not in {n.casefold() for n in files},"duplicate overlay path")
        p=confined(root,name);require(p.is_file() and p.stat().st_size<=2*MIB,"overlay source cap")
        require(file_hash(p)==entry["sha256"],"overlay hash mismatch")
        files[name]=p.read_bytes()
    require("crates/gateway/src/cua/perf_tests.rs" in files,"worker missing")
    namespace=confined(root,"crates/gateway/src/cua")
    found={p.relative_to(root).as_posix() for p in namespace.glob("perf_*")}
    require(found==set(files),"unexpected overlay namespace file")
    # Reviewed literals live in declared, hash-bound Rust source; never harvest
    # expected hashes from the baseline's measured output. No private bodies here.
    goldens={};marker=b"// MERCURY_CUA_PERF_GOLDEN "
    from cua_wrapper_perf_common import CASES,integer,strict_json
    for raw in files.values():
        for line in raw.splitlines():
            if not line.startswith(marker):continue
            golden=strict_json(line[len(marker):])
            require(set(golden)=={"case","input_sha256","result_sha256","input_bytes",
                "result_bytes","prepared_input_bytes"},"frozen golden fields")
            case=golden["case"];require(case in CASES and case not in goldens,"golden case duplicate")
            sha(golden["input_sha256"]);sha(golden["result_sha256"])
            for key in ("input_bytes","result_bytes","prepared_input_bytes"):
                integer(golden[key],1,16*MIB)
            goldens[case]=golden
    require(set(goldens)==set(CASES),"eight reviewed source-bound goldens required; never learn from timings")
    return dict(manifest=value,manifest_sha256=file_hash(manifest),files=files,goldens=goldens,
                attachment=attachment.encode("utf8"))


def apply_overlay(root, overlay):
    root=Path(root); before=inventory(root); diffs={}
    for name,data in overlay["files"].items():
        path=confined(root,name)
        if path.exists():require(path.read_bytes()==data,"different existing overlay")
        else:path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(data)
    module=confined(root,MODULE); old=module.read_bytes(); addition=overlay["attachment"]
    # Accept only the exact attachment, at most once, including an already-overlaid candidate.
    bare=addition.lstrip(b"\n")
    if bare in old:
        require(old.count(bare)==1,"duplicate cfg attachment")
    else:
        require(b"mod perf_tests" not in old,"different worker attachment")
        module.write_bytes(old+addition)
    cargo=confined(root,FEATURE_MANIFEST); original=cargo.read_bytes()
    parsed=tomllib.loads(original.decode("utf8")); features=parsed.get("features",{})
    if FEATURE in features:require(features[FEATURE]==[],"nonempty existing feature")
    else:
        require(original.count(b"[features]")==1,"features section missing/duplicate")
        eol=b"\r\n" if b"\r\n" in original else b"\n"
        cargo.write_bytes(original.replace(b"[features]"+eol,
            b"[features]"+eol+b"cua-perf-alloc = []"+eol,1))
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


def compiler_executable(log, target_root):
    matches=[]
    with Path(log).open("rb") as f:
        for line in f:
            require(len(line)<=4*MIB,"compiler JSON line cap")
            if not line.strip():continue
            try:value=json.loads(line)
            except ValueError:raise Invalid("non-JSON compiler stdout")
            if (value.get("reason")=="compiler-artifact" and
                value.get("target",{}).get("name")=="mercury_gateway_core" and
                value.get("profile",{}).get("test") is True and value.get("executable")):
                p=Path(value["executable"]).resolve()
                require(p.is_relative_to(Path(target_root).resolve()) and p.is_file(),
                        "compiler executable escape/missing")
                matches.append(p)
    require(len(matches)==1,"expected one gateway libtest executable")
    return matches[0]


def compiler_metadata(log):
    records=[]
    with Path(log).open("rb") as f:
        for line in f:
            value=json.loads(line)
            if (value.get("reason")=="compiler-artifact" and value.get("executable") and
                value.get("target",{}).get("name")=="mercury_gateway_core" and
                value.get("profile",{}).get("test") is True):
                records.append(dict(profile=value["profile"],features=sorted(value.get("features",[])),
                    target=value["target"]["name"]))
    require(len(records)==1,"compiler metadata inventory")
    return records[0]


def clean_environment():
    env={k:v for k,v in os.environ.items() if not (
        (k.startswith(("CARGO_","RUST","MERCURY_")) and k not in ("CARGO_HOME","RUSTUP_HOME")))}
    env.update(RUSTFLAGS="-C target-cpu=x86-64", CARGO_INCREMENTAL="0",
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
    return out


def build(args):
    require(host_windows(),"build requires hosted Windows; no missing-env success")
    repo=Path(args.repo).resolve();output=Path(args.output)
    require(Path(args.repo).is_absolute() and output.is_absolute() and not output.exists(),
            "absolute repo/new output required")
    require(not output.resolve().is_relative_to(repo),"output must not mutate repo")
    require(revision(args.base)==BASE,"wrong baseline");revision(args.candidate)
    overlay=load_overlay(args.overlay_dir,args.overlay_manifest)
    from cua_wrapper_perf_win import private_directory
    private_directory(output)
    static=output/"static";static.mkdir(); sources=static/"sources";sources.mkdir()
    inputs=static/"inputs";inputs.mkdir(); logs=static/"logs";logs.mkdir()
    env=clean_environment();chain=toolchain(env)
    record=dict(schema=1,base=args.base,candidate=args.candidate,
        overlay_sha256=overlay["manifest_sha256"],overlay=overlay["manifest"],goldens=overlay["goldens"],
        toolchain=chain,environment={k:env[k] for k in env if k.startswith(("RUST","CARGO_PROFILE_"))},
        scope="synthetic-fixture ordinary locked release; not installer/PGO/driver latency",
        artifact_allowlist=["build.json","results/"],
        private_inputs="static/ and measure-private/ MUST NOT be uploaded",
        sources={},builds={},executables={},runner_files={
            p.name:file_hash(p) for p in Path(__file__).parent.glob("cua_wrapper_perf*.py")
            if not p.name.startswith("test_")})
    for label,commit in (("baseline",args.base),("candidate",args.candidate)):
        r=subprocess.run(["git","-C",str(repo),"rev-parse","--verify",commit+"^{commit}"],
            stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=30)
        require(r.returncode==0 and r.stdout.decode().strip()==commit,"commit identity")
        archive=static/(label+".tar")
        run(["git","-C",str(repo),"archive","--format=tar","--output",str(archive),commit],
            repo,env,logs/(label+"-archive"))
        root=sources/label;extract_archive(archive,root)
        receipt=apply_overlay(root,overlay);receipt["archive_sha256"]=file_hash(archive)
        record["sources"][label]=receipt
        profile=tomllib.loads((root/"Cargo.toml").read_text("utf8"))["profile"]["release"]
        require(all(profile.get(k)==v for k,v in dict(**{"opt-level":3,"lto":"fat",
            "codegen-units":1,"panic":"unwind"}).items()),"release profile drift")
    b=sources/"baseline"; c=sources/"candidate"
    require(file_hash(b/"Cargo.lock")==file_hash(c/"Cargo.lock"),"lock mismatch")
    require(file_hash(b/PEER_SOURCE)==file_hash(c/PEER_SOURCE),"peer source mismatch")
    for label in ("baseline","candidate"):
        for mode in ("time","alloc"):
            key=label+"-"+mode; target=static/"targets"/key
            build_env=dict(env,CARGO_TARGET_DIR=str(target))
            command=["cargo","+stable","test","--locked","-p","mercury-gateway-core",
                "--lib","--release","--no-run","--message-format=json-render-diagnostics",
                "--target","x86_64-pc-windows-msvc"]
            if mode=="alloc":command += ["--features",FEATURE]
            receipt=run(command,sources/label,build_env,logs/key)
            exe=compiler_executable(str(logs/key)+".stdout",target)
            dest=inputs/(key+".exe");shutil.copyfile(exe,dest)
            require(file_hash(exe)==file_hash(dest),"executable copy mismatch")
            receipt["compiler_artifact"]=compiler_metadata(str(logs/key)+".stdout")
            record["builds"][key]=receipt
            record["executables"][key]=dict(path=dest.relative_to(output).as_posix(),sha256=file_hash(dest))
    for mode in ("time","alloc"):
        baseline=record["builds"]["baseline-"+mode]["compiler_artifact"]
        candidate=record["builds"]["candidate-"+mode]["compiler_artifact"]
        require(baseline==candidate,"Cargo profile/features differ between matched archives")
        require((FEATURE in baseline["features"])==(mode=="alloc"),"allocator feature selection")
        original=inputs/("baseline-"+mode+".exe")
        copy=inputs/("control-"+mode+".exe");shutil.copyfile(original,copy)
        require(file_hash(original)==file_hash(copy),"B0/B1 binary mismatch")
        record["executables"]["control-"+mode]=dict(path=copy.relative_to(output).as_posix(),sha256=file_hash(copy))
    peer=inputs/"native-peer.exe"
    record["peer_build"]=run(["rustc","+stable","--edition=2024","-C","opt-level=3",
        "-C","target-cpu=x86-64",str(b/PEER_SOURCE),"-o",str(peer)],b,env,logs/"peer")
    record["peer"]=dict(path=peer.relative_to(output).as_posix(),sha256=file_hash(peer),
        source_sha256=file_hash(b/PEER_SOURCE))
    require(chain==toolchain(env),"toolchain changed during build")
    # Cargo --locked may not modify any archived source, including the lock.
    for label in ("baseline","candidate"):
        require(inventory(sources/label)==record["sources"][label]["overlaid"],"build modified sources")
    from cua_wrapper_perf_win import hosted_preflight
    record["preflight"]=hosted_preflight(output/"preflight-private")
    record["static_inventory"]=inventory(static)
    record["static_sizes"]={name:confined(static,name).stat().st_size for name in record["static_inventory"]}
    (output/"build.json").write_bytes(compact(record)+b"\n")
    return dict(status="built",build_sha256=file_hash(output/"build.json"),
                native_measurement="NOT RUN",executables=len(record["executables"]))
