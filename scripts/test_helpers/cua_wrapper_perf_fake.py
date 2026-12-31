"""SYNTHETIC boundary fakes only. Never a native binary, sample or runtime claim.

These exercise the actual CLI/build/worker parser/Job-owner/verifier pipeline while
replacing subprocess and WinAPI boundaries. All fake result files are temporary.
"""
import io
import json
import os
from pathlib import Path
import queue
import shutil
import threading
import tarfile
import types
from unittest import mock
import cua_wrapper_perf_common as c
import cua_wrapper_perf_build as b
import cua_wrapper_perf_win as w

CANDIDATE="2"*40


import hashlib
from functools import lru_cache

# CI prepares only the two immutable baseline files before entering this
# synthetic pipeline. Read them as data, without subprocesses or extraction.
REPO=Path(__file__).resolve().parents[2]
PREFIX="crates/gateway/src/cua/"
MCP="crates/engine/src/mcp.rs"
MANIFEST="scripts/cua_wrapper_perf_overlay.json"
GOLD=PREFIX+"perf_goldens.json"
MODELS=PREFIX+"perf_source_contracts.json"
SCOPE="start/refresh/warm outside operation timers; close/count-check before response"
ALLOC_SCOPE=("requested Rust bytes: owned input/setup through one operation return; counters/peak frozen "
             "before oracle; final live checked after oracle+teardown; native allocator/RSS excluded")


def encoded(value):
    return json.dumps(value,sort_keys=True,ensure_ascii=False,separators=(",",":")).encode()


def receipt(raw):
    return dict(bytes=len(raw),sha256=hashlib.sha256(raw).hexdigest())


@lru_cache(maxsize=2)
def static_inputs(case):
    # Independent literal recipe from the authored transport and handshake.
    hello=b'{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
    catalog={"tools":[{"name":"list_windows","inputSchema":{"type":"object","additionalProperties":False}}]}
    replies=[encoded(dict(jsonrpc="2.0",id=i,result=catalog)) for i in (2,3)]
    script=b"read\nline "+hello+b"\nread\nread\nline "+replies[0]+b"\nread\nline "+replies[1]+b"\nserve 4\n"
    image=dict(type="image",mimeType="image/png",data="A"*1048576)
    result=dict(content=[image] if case=="T2" else [],unknown=dict(escaped='雪"\\\n',null=None,bool=False))
    reply=b'{"jsonrpc":"2.0","id":@ID@,"result":'+encoded(result)+b'}'
    return {"peer.script":script,"reply.template":reply}


def archive_sources():
    path = Path(os.environ["MERCURY_CUA_TEST_BASE_ARCHIVE"])
    names = {b.MODULE, MCP}
    baseline = {}
    if not path.is_file() or path.stat().st_size > 1024 * 1024:
        raise ValueError("Unexpected baseline source archive")
    with tarfile.open(path, "r:") as stream:
        for item in stream:
            if item.isdir():
                continue
            if (not item.isfile() or item.name not in names or item.name in baseline
                    or not 0 < item.size <= 512 * 1024):
                raise ValueError("Unexpected baseline member")
            with stream.extractfile(item) as source:
                baseline[item.name] = source.read()
    if set(baseline) != names:
        raise ValueError("Incomplete baseline source archive")
    candidate = {name: (REPO / name).read_bytes().replace(b"\r\n", b"\n") for name in names}
    return {"baseline": baseline, "candidate": candidate}


def resources():
    gold = c.read_json(REPO / GOLD)["cases"]
    table = c.read_json(REPO / MODELS)
    for case in ("T1", "T2"):
        required = {k: receipt(raw) for k, raw in static_inputs(case).items()}
        assert gold[case]["native_inputs"] == required
    for row in table["models"]:
        old = row["source_revision"] == c.BASE
        expected = row["expected"]
        assert expected["native_argv"] == (["mcp"] if old else ["mcp", "--legacy-mcp"])
        assert expected["mcp_source_sha256"] == (
            "bcb6d775ba6b9ef8124ca217cd67375ab109c1bebc9904d2c41c4996b71b3165" if old else
            "4973a8781050d385dbc162114c0fb31a6c5194e62a0f1b299afad6f39cb0ed3c")
    return gold, table


def overlay(root):
    root = Path(root)
    manifest = c.read_json(REPO / MANIFEST)
    for item in manifest["files"]:
        name = item["path"]
        source = (REPO / name).read_bytes().replace(b"\r\n", b"\n")
        assert item["sha256"] == c.digest(source)
        file = root / name
        file.parent.mkdir(exist_ok=True, parents=True)
        file.write_bytes(source)
    target = root / MANIFEST
    target.parent.mkdir()
    target.write_bytes((REPO / MANIFEST).read_bytes().replace(b"\r\n", b"\n"))
    return target


def metadata(gold,model,case):
    g=gold[case]
    # Synthetic conservative memory charges, NOT allocator or native samples.
    charge={"W1":32768,"W2":262144,"W3":13*1048576,"W4":2*1048576,"W5":262144,
            "W6":262144,"T1":32768,"T2":2*1048576}[case]
    if case=="W4" and model["capture_wire_flags"]:charge=3*1048576
    m={k:g[k] for k in ("input_bytes","result_bytes","input_sha256","result_sha256","native_inputs") if k in g}
    m.update(fixture_sha256=hashlib.sha256(encoded(g)).hexdigest(),source_transition_model=model,
             pool_charge_bytes=charge,max_iterations=min(64,16777216//charge))
    return m


def requests(n):
    init=dict(protocolVersion="2025-06-18",capabilities={},clientInfo=dict(name="mercury",version="0.5.6"))
    lines=[dict(id=1,method="initialize",params=init),dict(method="notifications/initialized")]
    lines.extend(dict(id=i,method="tools/list",params={}) for i in (2,3))
    lines.extend(dict(id=i,method="tools/call",params=dict(name="list_windows",arguments={})) for i in range(4,n+5))
    return b"".join(encoded(dict(row,jsonrpc="2.0"))+b"\n" for row in lines)


def preflight_fake(root):
    checks={}
    for mode in ("normal","tree","memory","artifact","monitor"):
        checks[mode]=dict(final_members=[],monitor_ticks=1,exit_code=86 if mode=="memory" else 0,
            reason={"tree":"hard-deadline","artifact":"artifact-cap","monitor":"monitor-fault:RuntimeError"}.get(mode),
            observed_grandchild=mode=="tree",nested_observed=mode=="artifact",attempt_bytes=70*c.MIB if mode=="memory" else 0)
    return dict(status="passed",checks=checks,scope="SYNTHETIC PREFLIGHT BOUNDARY FAKE; NOT EXECUTED")


def fake_build(args):
    def run(argv,cwd,env,log):
        out=Path(str(log)+".stdout");err=Path(str(log)+".stderr")
        out.write_bytes(b"");err.write_bytes(b"")
        if argv[0]=="git":
            destination=Path(argv[argv.index("--output")+1])
            files={"Cargo.toml":b'[workspace]\n[profile.release]\nopt-level=3\nlto="fat"\ncodegen-units=1\npanic="unwind"\n',
                "Cargo.lock":b"# SYNTHETIC LOCK FIXTURE\n",
                **archive_sources()["baseline" if argv[-1]==c.BASE else "candidate"],
                b.FEATURE_MANIFEST:b'[package]\nname="mercury-gateway-core"\n[features]\ndefault=[]\n',
            }
            if argv[-1]!=c.BASE:
                files[b.PEER_SOURCE]=(REPO/b.PEER_SOURCE).read_bytes().replace(b"\r\n",b"\n")
            with tarfile.open(destination,"w") as tf:
                for name,data in files.items():
                    info=tarfile.TarInfo(name);info.size=len(data);tf.addfile(info,io.BytesIO(data))
        elif argv[0]=="cargo":
            target=Path(env["CARGO_TARGET_DIR"]);target.mkdir(parents=True)
            exe=target/"synthetic-libtest.exe"
            exe.write_bytes(("SYNTHETIC NOT EXECUTABLE "+target.name).encode())
            out.write_bytes(c.compact(dict(reason="compiler-artifact",target={"name":"mercury_gateway_core"},
                profile={"test":True},fresh=False,features=[b.FEATURE] if "--features" in argv else [],
                executable=str(exe)))+b"\n")
        elif argv[0]=="rustc":
            assert Path(argv[argv.index("-o")-1])==Path(args.output)/"static/sources/candidate"/b.PEER_SOURCE
            Path(argv[argv.index("-o")+1]).write_bytes(b"SYNTHETIC NOT NATIVE PEER")
        else:raise AssertionError("unexpected native command boundary")
        return dict(argv=[str(v) for v in argv],returncode=0,
            stdout_sha256=c.file_hash(out),stderr_sha256=c.file_hash(err))
    def git_lookup(argv,**kw):
        assert argv[:2]==["git","-C"] and argv[3:5]==["rev-parse","--verify"]
        return types.SimpleNamespace(returncode=0,stdout=(argv[-1].split("^")[0]+"\n").encode())
    with mock.patch.object(b,"host_windows",return_value=True),mock.patch.object(b,"run",side_effect=run),mock.patch.object(b,"toolchain",return_value={
        "rustc":"SYNTHETIC toolchain fixture; host: x86_64-pc-windows-msvc","cargo":"SYNTHETIC toolchain fixture"}),        mock.patch.object(b.subprocess,"run",side_effect=git_lookup),        mock.patch.object(w,"private_directory",side_effect=lambda p:Path(p).mkdir()),        mock.patch.object(w,"hosted_preflight",side_effect=preflight_fake):
        return b.build(args)


class Stream:
    def __init__(self):self.q=queue.Queue();self.closed=False
    def read(self,n):return self.q.get(timeout=10)
    def send(self,data):self.q.put(data)
    def close(self):self.closed=True

class Input:
    def __init__(self,api,pid):self.api=api;self.pid=pid;self.closed=False
    def write(self,data):self.api.request(self.pid,c.strict_json(data));return len(data)
    def flush(self):pass
    def close(self):
        if not self.closed:self.api.exit(self.pid)
        self.closed=True


class FakeAPI:
    """Exact-member handle model; no OS process is started or queried."""
    debug_tree=True
    def __init__(self):
        self.n=100;self.jobs={};self.procs={};self.order=[];self.aliases={}
        self.debug_events=queue.Queue();self.continued={};self.retired={}
        self.gold,table=resources()
        self.models={row["source_revision"]==c.BASE:row["expected"] for row in table["models"]}
    def open_store(self,root):
        self.store=c.ArtifactStore(root)
        return self.store
    def debug_kill_on_exit(self):self.order.append(("debug-kill-on-exit",))
    def debug_event(self,timeout_ms):
        try:return self.debug_events.get(timeout=timeout_ms/1000)
        except queue.Empty:return None
    def debug_continue(self,event,status):
        self.order.append(("debug-continue",event.dwProcessId,event.dwDebugEventCode,status))
        if event.dwDebugEventCode==3:self.continued[event.dwProcessId].set()
        if event.dwDebugEventCode==5:self.retired[event.dwProcessId].set()
    def debug_send(self,pid,kind):
        event=w.DEBUG_EVENT();event.dwDebugEventCode=kind;event.dwProcessId=pid;event.dwThreadId=pid
        if kind==3:
            self.continued[pid]=threading.Event()
            event.u.CreateProcessInfo.hProcess=pid
        if kind==5:self.retired[pid]=threading.Event()
        self.debug_events.put(event)
    def new(self):self.n+=1;return self.n
    def affinity(self):return 3
    def job(self,affinity,process_bytes,job_bytes):
        h=self.new();self.jobs[h]=dict(members=set(),affinity=affinity,process_bytes=process_bytes,
            job_bytes=job_bytes);self.order.append(("job",h));return h
    def duplicate(self,h):
        out=self.new();self.aliases[out]=h;return out
    def close(self,h):self.order.append(("close",h))
    def resolve(self,h):return self.aliases.get(h,h)
    def members(self,h):return sorted(self.jobs[self.resolve(h)]["members"])
    def assign(self,job,h):self.jobs[self.resolve(job)]["members"].add(h);self.order.append(("assigned",h))
    def owned(self,job,pid):
        assert pid in self.jobs[self.resolve(job)]["members"];return pid
    def spawn_suspended(self,argv,env,cwd,job,*,debug,check,prepare):
        check()
        pid=self.new();out=Stream();err=Stream();err.send(b"")
        self.procs[pid]=dict(image=str(Path(argv[0]).resolve()),created=pid,
            exited=False,cycles=0,env=env,job=job,out=out,err=err,peers={})
        self.procs[pid].update(lifecycle=hashlib.sha256(),commands=0,calls=0,
            alloc=Path(argv[0]).stem.endswith("-alloc"),
            model=self.models[not Path(argv[0]).stem.startswith("candidate-")])
        self.order.append(("suspended",pid));self.assign(job,pid)
        try:
            check();prepare(pid,pid);check()
        except BaseException:
            self.procs[pid]["exited"]=True;self.jobs[self.resolve(job)]["members"].discard(pid)
            out.close();err.close();self.close(pid)
            raise
        self.order.append(("resumed",pid))
        if debug:self.debug_send(pid,3)
        out.send(b"\nrunning 1 test\ntest cua::perf_tests::matched_worker ... \n")
        return pid,pid,[Input(self,pid),out,err]
    def identity(self,h):return {k:self.procs[h][k] for k in ("image","created")}
    def parent_pid(self,h,pid):
        assert h==pid
        return self.procs[h]["parent_pid"]
    def snapshot(self,h):
        p=self.procs[h]
        return dict(cycles=p["cycles"],rss=100,peak_rss=100,commit=100,peak_commit=100,
            exited=p["exited"],exit_code=0)
    def job_peak(self,h):return 100*len(self.members(h))
    def terminate(self,h):
        for pid in list(self.members(h)):self.exit(pid)
        self.order.append(("terminated",self.resolve(h)))
    def peer(self,pid,case,n):
        p=self.procs[pid];peer=self.new()
        root=Path(p["env"]["TMP"])/f"mercury-cua-perf-00000000-0000-4000-8000-{peer:012x}";root.mkdir()
        exe=root/"mercury-mcp-peer.exe";shutil.copyfile(p["env"]["MERCURY_MCP_NATIVE_PEER"],exe)
        for name,data in static_inputs(case).items():(root/name).write_bytes(data)
        self.procs[peer]=dict(image=str(exe.resolve()),created=peer,exited=False,
            cycles=0,peers={},job=p["job"],root=root,parent_pid=pid)
        self.assign(p["job"],peer);p["peers"][peer]=peer
        self.debug_send(peer,3)
        assert self.continued[peer].wait(2),"fake peer did not pass actual creation gate"
        assert not self.procs[peer]["exited"],"creation gate rejected synthetic peer"
        launch=dict(executable=str(exe),args=p["model"]["native_argv"],cwd=str(root),environment_names=[])
        wire=requests(n)
        (root/"launch.json").write_bytes(encoded(launch));(root/"wire.jsonl").write_bytes(wire)
        (root/"eof.seen").write_bytes(b"EOF")
        self.procs[peer]["cycles"]=100+10*(1+n)
        self.exit(peer)
        assert self.retired[peer].wait(2),"synthetic process exit not continued"
        trace=dict(initialize=1,initialized=1,tools_list=2,setup_tool_calls=1,tool_calls=n,all_tool_calls=n+1,
            close=1,eof=True,request_lines=5+n,newline_frames=5+n,expected_response_flushes=n+4,
            responses_observed=n+4,exact_compact_request_bytes=True,wire_sha256=hashlib.sha256(wire).hexdigest(),
            launch_sha256=hashlib.sha256(encoded(launch)).hexdigest(),peer_image_sha256=c.file_hash(exe),
            peer_cycles_scope="supervisor-exact-job-members",peer_instance=root.name,peer_executable_name=exe.name)
        # Only the in-process fake can share the real monitor lock. The EXIT
        # callback has already revoked all exemptions. Charge the whole tree
        # before unlinking, never across debug continuation or a pipe wait.
        with self.store.lock:
            self.store.check()
            shutil.rmtree(root)
        del p["peers"][peer]
        assert not root.exists()
        return trace

    def trace(self,pid,case,n):
        if case in ("T1","T2"):return self.peer(pid,case,n)
        setup=n if case=="W5" else 0
        return dict(scripted_tool_calls=n*(8 if case=="W6" else 1),setup_tool_calls=setup,
            approvals=setup,owned_wrappers_closed=n,scripted_boundary_oracle=True)

    def request(self,pid,request):
        assert self.continued[pid].wait(2),"fake worker did not pass debug creation event"
        p=self.procs[pid];p["commands"]+=1
        op=request["op"];case=request["case"];n=request["iterations"]
        meta=metadata(self.gold,p["model"],case);assert 1<=n<=meta["max_iterations"]
        calls=0 if op in ("ping","close") else self.gold[case]["tool_calls"]*n
        d=dict(fixture=meta)
        result=dict(request,ok=True,oracle=True,elapsed_ns=n if op=="time" else 0,
            worker_cycles=1000*n if op=="time" else 0,tool_calls=calls,
            input_sha256=meta["input_sha256"],result_sha256=meta["result_sha256"],diagnostics=d)
        if op=="ping":
            d.update(cases={k:metadata(self.gold,p["model"],k) for k in self.gold},
                noop=dict(elapsed_ns=1,worker_cycles=1,iterations=1),allocation_instrumented=p["alloc"],
                native_session_scope=SCOPE)
        elif op=="close":
            assert not p["peers"]
            d["lifecycle"]=dict(commands=p["commands"],tool_calls=p["calls"],
                completed_trace_sha256=p["lifecycle"].hexdigest(),owned_sessions_remaining=0,
                all_native_counts_checked_after_close=True)
        else:
            if op=="alloc":
                assert p["alloc"] and n==1
                d.update(allocation_warmup=self.trace(pid,case,1),allocation_scope=ALLOC_SCOPE)
                result["alloc"]=dict(alloc_calls=1,realloc_calls=0,free_calls=1,total_requested_bytes=10,
                    entry_live_bytes=5,return_live_bytes=15,after_drop_live_bytes=5,peak_live_bytes=15,ledger_balanced=True)
            d["trace"]=self.trace(pid,case,n)
        raw=encoded(result)
        if op!="close":p["lifecycle"].update(raw);p["calls"]+=calls
        p["cycles"]+=1000*n
        p["out"].send(b"\n"+c.PREFIX+raw+b"\n")

    def exit(self,pid):
        p=self.procs[pid]
        if p["exited"]:return
        p["exited"]=True
        self.debug_send(pid,5)
        for child in p.get("peers",{}).values():self.exit(child)
        for job in self.jobs.values():job["members"].discard(pid)
        if "out" in p:
            p["out"].send(b"ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.01s\n\n")
            p["out"].send(b"")
