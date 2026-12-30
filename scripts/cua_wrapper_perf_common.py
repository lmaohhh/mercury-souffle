"""Shared bounded data contracts; no native execution on import."""
from __future__ import annotations
import hashlib
import itertools
import json
import math
import os
from pathlib import Path, PurePosixPath
import statistics
import stat
import re
import time
import threading

BASE = "aefd73e97b35ac14609ce793649243578d1956ba"
ARMS = ("B0", "B1", "C")
CASES = ("W1", "W2", "W3", "W4", "W5", "W6", "T1", "T2")
PERMS = tuple(itertools.permutations(ARMS))
PREFIX = b"MERCURY_CUA_BENCH "
SELECTOR = "cua::perf_tests::matched_worker"
MIB = 1024 * 1024
LIMITS = dict(deadline_s=115, calibration_s=5, timing_s=80,
              allocation_s=15, diagnostics_s=10, artifact_bytes=8*MIB,
              process_bytes=512*MIB, peer_bytes=64*MIB, job_bytes=2048*MIB,
              pool_bytes=16*MIB, iterations=64)
CALLS = dict.fromkeys(CASES, 1)
CALLS["W6"] = 8

class Invalid(RuntimeError):
    pass

def require(condition, message):
    if not condition:
        raise Invalid(message)

def digest(data):
    return hashlib.sha256(data).hexdigest()

def file_hash(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(MIB), b""):
            h.update(chunk)
    return h.hexdigest()

def compact(value):
    return json.dumps(value, ensure_ascii=True, sort_keys=True,
                      separators=(",", ":"), allow_nan=False).encode("ascii")

def wire_bytes(value):
    # D hashes serde_json::to_vec(response), not a sorted reconstruction of
    # a possibly insertion-ordered object. Preserve the parsed member order.
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"),
                      allow_nan=False).encode("utf8")


def strict_json(data):
    def pairs(items):
        out = {}
        for key, value in items:
            require(key not in out, "duplicate JSON field")
            out[key] = value
        return out
    def bad(value):
        raise Invalid("nonfinite JSON number")
    return json.loads(data, object_pairs_hook=pairs, parse_constant=bad)

def read_json(path, cap=8*MIB):
    require(Path(path).stat().st_size <= cap, "JSON cap")
    return strict_json(Path(path).read_bytes())

def relative(path):
    require(isinstance(path, str) and path and "\\" not in path and ":" not in path,
            "invalid relative path")
    p = PurePosixPath(path)
    reserved={"con","prn","aux","nul"}|{prefix+str(i) for prefix in ("com","lpt") for i in range(1,10)}
    require(all(not any(ord(ch)<32 for ch in part) and not part.endswith(("."," ")) and
        part.split(".")[0].casefold() not in reserved for part in path.split("/")),"unsafe Windows path")
    require(not p.is_absolute() and all(v not in ("", ".", "..") for v in path.split("/")),
            "path traversal")
    return p

def confined(root, name):
    p = Path(root).joinpath(*relative(name).parts)
    require(p.resolve().is_relative_to(Path(root).resolve()), "path escape")
    for parent in (p, *p.parents):
        if parent == Path(root).parent:
            break
        require(not parent.is_symlink(), "symlink forbidden")
        if parent.exists():
            require(not (getattr(parent.lstat(), "st_file_attributes", 0) & 0x400),
                    "reparse point forbidden")
    return p

def host_windows():
    return os.name=="nt"


def integer(value, minimum=0, maximum=2**64-1):
    require(type(value) is int and minimum <= value <= maximum, "integer bounds")
    return value

def sha(value):
    require(isinstance(value, str) and len(value)==64 and
            all(c in "0123456789abcdef" for c in value), "invalid sha256")
    return value

def schedule():
    for pass_no in (1, 2):
        launches = PERMS if pass_no==1 else tuple(reversed(PERMS))
        cases = CASES if pass_no==1 else tuple(reversed(CASES))
        orders = PERMS if pass_no==1 else tuple(reversed(PERMS))
        for block, launch in enumerate(launches):
            for case in cases:
                for order_no, order in enumerate(orders):
                    for position, arm in enumerate(order):
                        yield {
                            "pass":pass_no,"block":block,"case":case,"arm":arm,
                            "launch_order":list(launch),"measurement_order":list(order),
                            "order":order_no,"launch_position":launch.index(arm),
                            "measurement_position":position}


def calibration_iterations(case, elapsed_ns, pool_charge_bytes):
    integer(elapsed_ns, 1)
    require(case in CASES,"unknown calibration case")
    size=integer(pool_charge_bytes,1,LIMITS["pool_bytes"])
    return min(64, max(1, math.ceil(5_000_000 / elapsed_ns)),
               max(1, LIMITS["pool_bytes"] // size))

def response(request, result):
    required = {"id", "op", "case", "ok", "iterations", "elapsed_ns", "worker_cycles",
                "tool_calls", "input_sha256", "result_sha256", "oracle"}
    require(isinstance(result, dict) and required <= result.keys() and
            result.keys() <= required | {"alloc", "diagnostics", "error"}, "response fields")
    for key in ("id", "op", "case", "iterations"):
        require(type(result[key]) is type(request[key]) and result[key]==request[key],
                "uncorrelated response " + key)
    require(result["ok"] is True and result["oracle"] is True, "worker/oracle failed")
    for key in ("elapsed_ns", "worker_cycles", "tool_calls"):
        integer(result[key])
    sha(result["input_sha256"]); sha(result["result_sha256"])
    op, case = request["op"], request["case"]
    if op == "time":
        integer(result["elapsed_ns"], 1)
        integer(result["worker_cycles"], 1)
    else:
        require(result["elapsed_ns"]==0 and result["worker_cycles"]==0, "untimed metrics")
    require("error" not in result,"error field on success")
    if op in ("time", "warm", "alloc", "oracle"):
        require(result["tool_calls"] == CALLS[case] * request["iterations"], "observed tool calls")
    else:
        require(op in ("ping","close") and case=="W1" and request["iterations"]==1 and
                result["tool_calls"]==0,"control request counts")
    if op == "alloc":
        allocation(result.get("alloc"))
    else:
        require("alloc" not in result, "allocator in timing response")
    if "diagnostics" in result:
        require(isinstance(result["diagnostics"], dict) and
                len(compact(result["diagnostics"]))<=16384, "diagnostics cap")
    return result

def allocation(a):
    keys = {"alloc_calls", "realloc_calls", "free_calls", "total_requested_bytes",
            "entry_live_bytes", "return_live_bytes", "after_drop_live_bytes",
            "peak_live_bytes", "ledger_balanced"}
    require(isinstance(a, dict) and set(a)==keys, "allocation fields")
    for key in keys - {"ledger_balanced"}:
        integer(a[key])
    require(a["alloc_calls"]+a["realloc_calls"]>0 and a["total_requested_bytes"]>0,
            "unobserved allocation diagnostics")
    require(a["ledger_balanced"] is True and
            a["entry_live_bytes"]==a["after_drop_live_bytes"], "allocation imbalance")
    require(a["peak_live_bytes"]>=max(a["entry_live_bytes"],a["return_live_bytes"]),
            "allocation peak")

def noop(d):
    require(isinstance(d,dict),"clock diagnostic object")
    source=d.get("noop",d)
    ns=source.get("noop_elapsed_ns",source.get("elapsed_ns"))
    cycles=source.get("noop_worker_cycles",source.get("noop_cycles",source.get("worker_cycles")))
    require(ns is not None and cycles is not None,"missing observed no-op clock/cycle baseline")
    integer(ns);integer(cycles)
    return {"elapsed_ns":ns,"worker_cycles":cycles}

PEER_NAME="mercury-mcp-peer.exe"
PEER_SOURCE="16bc72860e4b6921f30206dbc054c322effc20b19c30535dc113784296ee7f00"
MCP="crates/engine/src/mcp.rs"
NATIVE_SCOPE="start/refresh/warm outside operation timers; close/count-check before response"
ALLOCATION_SCOPE=("requested Rust bytes: owned input/setup through one operation return; counters/peak "
                  "frozen before oracle; final live checked after oracle+teardown; native allocator/RSS excluded")


def exact(value,expected,message):
    # True and 1, and 1 and 1.0, must not be interchangeable on the wire.
    require(compact(value)==compact(expected),message)


def peer_instance(name):
    require(isinstance(name,str) and re.fullmatch(
        r"mercury-cua-perf-[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}",name),
        "native peer instance")
    return name


def native_inputs(golden):
    inputs=golden.get("native_inputs")
    require(isinstance(inputs,dict) and set(inputs)=={"peer.script","reply.template"},"static input inventory")
    for value in inputs.values():
        require(isinstance(value,dict) and set(value)=={"sha256","bytes"},"static input receipt")
        sha(value["sha256"]);integer(value["bytes"],1,2*MIB)
    return inputs


def source_row(build,arm):
    label={"B0":"baseline","B1":"baseline","C":"candidate"}[arm]
    source=build["sources"][label]
    h=sha(source["pristine"][MCP])
    require(h==source["overlaid"][MCP],"changed MCP production source")
    rows=[r for r in build["source_contracts"]["models"] if r["expected"]["mcp_source_sha256"]==h]
    require(len(rows)==1,"missing or ambiguous source transition model")
    row=rows[0]
    require((row["source_revision"]==BASE)==(label=="baseline"),"wrong source model for archive")
    return row


def fixture_metadata(meta,golden,case,model):
    require(isinstance(meta,dict),"fixture metadata missing")
    size=integer(golden["input_bytes"],1,LIMITS["pool_bytes"])
    integer(golden["result_bytes"],1,8*MIB);sha(golden["bindings_sha256"])
    integer(golden["binding_count"],0,4096)
    require(integer(golden["tool_calls"],1)==CALLS[case],"source-bound fixture calls")
    charge=integer(meta.get("pool_charge_bytes"),size,LIMITS["pool_bytes"])
    expected=dict(input_sha256=sha(golden["input_sha256"]),result_sha256=sha(golden["result_sha256"]),
                  input_bytes=size,result_bytes=golden["result_bytes"],pool_charge_bytes=charge,
                  max_iterations=min(64,LIMITS["pool_bytes"]//charge),fixture_sha256=digest(compact(golden)),
                  source_transition_model=model)
    if case in ("T1","T2"):
        expected["native_inputs"]=native_inputs(golden)
        require((golden["native_inputs"]["reply.template"]["bytes"]>=MIB)==(case=="T2"),
                "native payload size class")
    else:require("native_inputs" not in golden,"unexpected scripted inputs")
    exact(meta,expected,"fixture or source model drift")


def ping_cases(d,goldens,model,mode):
    require(isinstance(d,dict) and isinstance(d.get("noop"),dict),"missing no-op clock")
    clock=d["noop"]
    require(set(clock)=={"elapsed_ns","worker_cycles","iterations"} and integer(clock["iterations"])==1,
            "invalid no-op clock")
    integer(clock["elapsed_ns"]);integer(clock["worker_cycles"])
    require(set(d)=={"fixture","cases","noop","allocation_instrumented","native_session_scope"} and
            d["allocation_instrumented"] is (mode=="alloc") and d["native_session_scope"]==NATIVE_SCOPE,
            "ping instrumentation/scope")
    cases=d["cases"]
    require(isinstance(cases,dict) and set(cases)==set(goldens)==set(CASES),"eight ping cases")
    for case in CASES:fixture_metadata(cases[case],goldens[case],case,model)
    exact(d["fixture"],cases["W1"],"ping fixture mismatch")
    return cases


def native_trace(trace,n,image):
    require(isinstance(trace,dict),"native trace missing")
    expected=dict(initialize=1,initialized=1,tools_list=2,setup_tool_calls=1,tool_calls=n,
        all_tool_calls=n+1,close=1,eof=True,request_lines=5+n,newline_frames=5+n,
        expected_response_flushes=n+4,responses_observed=n+4,exact_compact_request_bytes=True,
        wire_sha256=sha(trace.get("wire_sha256")),launch_sha256=sha(trace.get("launch_sha256")),
        peer_instance=peer_instance(trace.get("peer_instance")),peer_executable_name=PEER_NAME,
        peer_image_sha256=sha(image),peer_cycles_scope="supervisor-exact-job-members")
    exact(trace,expected,"native observed counters/identity")


def checked_traces(request,result,cases,build):
    op=request["op"];case=request["case"];n=request["iterations"];g=build["goldens"][case]
    require(all(result[k]==g[k] for k in ("input_sha256","result_sha256")),
            "independent oracle/output drift from source-bound literal")
    d=result.get("diagnostics")
    require(isinstance(d,dict),"missing worker diagnostics")
    if op=="close":require(set(d)=={"fixture","lifecycle"},"close lifecycle fields")
    exact(d.get("fixture"),cases[case],"fixture drift since ping")
    require(n<=cases[case]["max_iterations"],"prepared pool bound")
    if op in ("close","ping"):return []
    fields={"fixture","trace"};stages=[]
    if op=="alloc":
        fields.update(("allocation_warmup","allocation_scope"))
        require(d.get("allocation_scope")==ALLOCATION_SCOPE,"requested allocation scope")
        stages.append(("allocation_warmup",1))
    stages.append(("trace",n));require(set(d)==fields,"executable diagnostic fields")
    traces=[]
    for stage,count in stages:
        trace=d[stage]
        if case.startswith("T"):
            native_trace(trace,count,build["peer"]["sha256"])
            traces.append((stage,trace))
        else:
            setup=count if case=="W5" else 0
            exact(trace,dict(scripted_tool_calls=CALLS[case]*count,setup_tool_calls=setup,
                             approvals=setup,owned_wrappers_closed=count,scripted_boundary_oracle=True),
                  "scripted boundary trace")
    return traces


def distribution(values):
    require(bool(values), "empty distribution")
    v=sorted(values)
    def quantile(q):
        at=(len(v)-1)*q; lo=int(at); hi=min(lo+1,len(v)-1)
        return v[lo] + (v[hi]-v[lo])*(at-lo)
    return dict(n=len(v), median=statistics.median(v), minimum=v[0], maximum=v[-1],
                p10=quantile(.1), p90=quantile(.9), iqr=quantile(.75)-quantile(.25))

def synchronized(fn):
    def call(self,*args,**kwargs):
        with self.lock:return fn(self,*args,**kwargs)
    return call

class ArtifactStore:
    """One owned dynamic root; static inputs are deliberately elsewhere."""
    def __init__(self, root, cap=8*MIB):
        self.root=Path(root); self.cap=cap
        self.root.mkdir(parents=True, exist_ok=False)
        self.peak=0
        self.external_size=lambda:0
        self.public_names=None
        self.lock=threading.RLock()
        self.reserve=65536  # failure evidence must survive a cap fault
    @synchronized
    def size(self):
        total=0
        pending=[self.root]
        while pending:
            root=pending.pop();directory=root.lstat()
            require(stat.S_ISDIR(directory.st_mode) and not (getattr(directory,"st_file_attributes",0)&0x400),
                    "artifact reparse point")
            for p in root.iterdir():
                st=p.lstat()
                require(not stat.S_ISLNK(st.st_mode) and not (getattr(st,"st_file_attributes",0)&0x400),
                        "artifact reparse point")
                if self.public_names is not None:
                    require(p.name in self.public_names and stat.S_ISREG(st.st_mode),"unexpected public path")
                if stat.S_ISDIR(st.st_mode):pending.append(p)
                else:
                    require(stat.S_ISREG(st.st_mode) and st.st_nlink==1,"artifact special file or link")
                    total+=st.st_size
        total+=self.external_size()
        self.peak=max(total,self.peak)
        return total
    @synchronized
    def check(self):
        require(self.size() <= self.cap-self.reserve, "artifact cap")
    @synchronized
    def put(self, name, value):
        data=compact(value)+b"\n"; target=confined(self.root,name)
        require(not target.exists(), "artifact overwrite")
        require(self.size()+len(data)<=self.cap-self.reserve, "artifact cap")
        target.parent.mkdir(parents=True,exist_ok=True)
        with target.open("xb") as f: f.write(data)
    @synchronized
    def append(self, name, value):
        data=(wire_bytes(value) if name=="events.jsonl" else compact(value))+b"\n"
        target=confined(self.root,name)
        require(self.size()+len(data)<=self.cap-self.reserve,"artifact cap")
        with target.open("ab") as f: f.write(data)
    @synchronized
    def failure(self, value, name="failure.json"):
        # Only bounded public metadata/digests; no exception body/fixture dump.
        data=compact(value)+b"\n"
        require(len(data)<=self.reserve//2 and self.size()+len(data)<=self.cap,
                "failure evidence cap")
        with confined(self.root,name).open("xb") as f: f.write(data)
