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


def overlay(root):
    root=Path(root);file=root/"crates/gateway/src/cua/perf_tests.rs"
    file.parent.mkdir(parents=True)
    source=b"// SYNTHETIC TEST OVERLAY; NEVER COMPILED\n"
    for case in c.CASES:
        golden=dict(case=case,input_sha256=c.digest(("SYNTHETIC INPUT "+case).encode()),
            result_sha256=c.digest(("SYNTHETIC ORACLE "+case).encode()),
            input_bytes=10,result_bytes=20,prepared_input_bytes=c.POOL_BYTES[case])
        source+=b"// MERCURY_CUA_PERF_GOLDEN "+c.compact(golden)+b"\n"
    file.write_bytes(source)
    manifest=dict(schema=1,files=[dict(path=file.relative_to(root).as_posix(),sha256=c.file_hash(file))],
        feature_manifest=b.FEATURE_MANIFEST,module_parent=b.MODULE,feature=b.FEATURE,module_attachment=b.ATTACHMENT)
    target=root/"scripts/cua_wrapper_perf_overlay.json";target.parent.mkdir()
    target.write_bytes(c.compact(manifest)+b"\n")
    return target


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
                b.MODULE:b"// SYNTHETIC ARCHIVED SOURCE\n",
                b.FEATURE_MANIFEST:b'[package]\nname="mercury-gateway-core"\n[features]\ndefault=[]\n',
                b.PEER_SOURCE:b"// SYNTHETIC PEER SOURCE; NEVER COMPILED\n"}
            with tarfile.open(destination,"w") as tf:
                for name,data in files.items():
                    info=tarfile.TarInfo(name);info.size=len(data);tf.addfile(info,io.BytesIO(data))
        elif argv[0]=="cargo":
            target=Path(env["CARGO_TARGET_DIR"]);target.mkdir(parents=True)
            exe=target/"synthetic-libtest.exe"
            exe.write_bytes(("SYNTHETIC NOT EXECUTABLE "+target.name).encode())
            out.write_bytes(c.compact(dict(reason="compiler-artifact",target={"name":"mercury_gateway_core"},
                profile={"test":True},features=[b.FEATURE] if "--features" in argv else [],
                executable=str(exe)))+b"\n")
        elif argv[0]=="rustc":Path(argv[argv.index("-o")+1]).write_bytes(b"SYNTHETIC NOT NATIVE PEER")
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
        self.debug_events=queue.Queue();self.continued={}
    def debug_kill_on_exit(self):self.order.append(("debug-kill-on-exit",))
    def debug_event(self,timeout_ms):
        try:return self.debug_events.get(timeout=timeout_ms/1000)
        except queue.Empty:return None
    def debug_continue(self,event,status):
        self.order.append(("debug-continue",event.dwProcessId,event.dwDebugEventCode,status))
        if event.dwDebugEventCode==3:self.continued[event.dwProcessId].set()
    def debug_send(self,pid,kind):
        event=w.DEBUG_EVENT();event.dwDebugEventCode=kind;event.dwProcessId=pid;event.dwThreadId=pid
        if kind==3:
            self.continued[pid]=threading.Event()
            event.u.CreateProcessInfo.hProcess=pid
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
    def assign(self,job,h):self.jobs[job]["members"].add(h);self.order.append(("assigned",h))
    def owned(self,job,pid):
        assert pid in self.jobs[job]["members"];return pid
    def spawn_suspended(self,argv,env,cwd,job,debug=False):
        pid=self.new();out=Stream();err=Stream();err.send(b"")
        self.procs[pid]=dict(image=str(Path(argv[0]).resolve()),created=pid,
            exited=False,cycles=0,env=env,job=job,out=out,err=err,peers={})
        self.order.append(("suspended",pid));self.assign(job,pid);self.order.append(("resumed",pid))
        if debug:self.debug_send(pid,3)
        out.send(b"\nrunning 1 test\ntest cua::perf_tests::matched_worker ... \n")
        return pid,pid,[Input(self,pid),out,err]
    def identity(self,h):return {k:self.procs[h][k] for k in ("image","created")}
    def snapshot(self,h):
        p=self.procs[h]
        return dict(cycles=p["cycles"],rss=100,peak_rss=100,commit=100,peak_commit=100,
            exited=p["exited"],exit_code=0)
    def job_peak(self,h):return 100*len(self.members(h))
    def terminate(self,h):
        for pid in list(self.members(h)):self.exit(pid)
        self.order.append(("terminated",self.resolve(h)))
    def peer(self,pid,case):
        p=self.procs[pid]
        if case in p["peers"]:return p["peers"][case]
        root=Path(p["env"]["TMP"])/("synthetic-peer-"+case);root.mkdir()
        exe=root/"peer.exe";shutil.copyfile(p["env"]["MERCURY_MCP_NATIVE_PEER"],exe)
        (root/"peer.script").write_text("SYNTHETIC",encoding="ascii")
        (root/"reply.template").write_bytes(b"SYNTHETIC"+(b"x"*c.MIB if case=="T2" else b""))
        (root/"launch.json").write_bytes(c.compact(dict(executable=str(exe),args=[],cwd=str(root),environment_names=[])))
        wire=root/"wire.jsonl"
        with wire.open("wb") as f:
            for index,method in enumerate(("initialize","notifications/initialized","tools/list","tools/list")):
                request=dict(jsonrpc="2.0",method=method)
                if index!=1:request["id"]=index+1
                f.write(c.compact(request)+b"\n")
        peer=self.new();self.procs[peer]=dict(image=str(exe.resolve()),created=peer,exited=False,
            cycles=0,peers={},job=p["job"],root=root)
        self.assign(p["job"],peer);p["peers"][case]=peer
        self.debug_send(peer,3)
        assert self.continued[peer].wait(2),"fake peer did not pass actual creation gate"
        return peer
    def request(self,pid,request):
        assert self.continued[pid].wait(2),"fake worker did not pass debug creation event"
        p=self.procs[pid];op=request["op"];case=request["case"];iterations=request["iterations"]
        calls=c.CALLS[case]*iterations if op in ("time","warm","alloc","oracle") else 0
        if case.startswith("T") and calls:
            peer=self.peer(pid,case);child=self.procs[peer];wire=child["root"]/"wire.jsonl"
            start=len(wire.read_bytes().splitlines())+1
            with wire.open("ab") as f:
                for i in range(calls):f.write(c.compact(dict(jsonrpc="2.0",id=start+i,
                    method="tools/call",params=dict(name="list_windows",arguments={})))+b"\n")
            child["cycles"]+=calls*10
        result=dict(request,ok=True,oracle=True,elapsed_ns=iterations if op=="time" else 0,
            worker_cycles=1000*iterations if op=="time" else 0,tool_calls=calls,
            input_sha256=c.digest(("SYNTHETIC INPUT "+case).encode()),
            result_sha256=c.digest(("SYNTHETIC ORACLE "+case).encode()))
        if op=="ping":result["diagnostics"]=dict(noop_elapsed_ns=1,noop_worker_cycles=1,synthetic=True)
        if op=="close":result["diagnostics"]=dict(trace_sha256="0"*64,lifecycle_sha256="1"*64,
            counts_sha256="2"*64,synthetic=True)
        if op=="alloc":result["alloc"]=dict(alloc_calls=1,realloc_calls=0,free_calls=1,
            total_requested_bytes=10,entry_live_bytes=5,return_live_bytes=15,
            after_drop_live_bytes=5,peak_live_bytes=15,ledger_balanced=True)
        p["cycles"]+=1000*iterations
        p["out"].send(b"\n"+c.PREFIX+c.compact(result)+b"\n")
    def exit(self,pid):
        p=self.procs[pid]
        if p["exited"]:return
        p["exited"]=True
        self.debug_send(pid,5)
        for child in p.get("peers",{}).values():self.exit(child)
        if "root" in p:(p["root"]/"eof.seen").write_bytes(b"EOF")
        for job in self.jobs.values():job["members"].discard(pid)
        if "out" in p:
            p["out"].send(b"ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.01s\n\n")
            p["out"].send(b"")
