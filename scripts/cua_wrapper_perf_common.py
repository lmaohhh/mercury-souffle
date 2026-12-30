"""Shared bounded data contracts; no native execution on import."""
from __future__ import annotations
import hashlib
import itertools
import json
import math
import os
from pathlib import Path, PurePosixPath
import statistics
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
# Conservative *prepared* per-operation bounds, not inferred requested allocations.
POOL_BYTES = dict(W1=32768, W2=262144, W3=4*MIB, W4=2*MIB,
                  W5=262144, W6=262144, T1=32768, T2=2*MIB)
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


def calibration_iterations(case, elapsed_ns, prepared_input_bytes=None):
    integer(elapsed_ns, 1)
    size=POOL_BYTES[case] if prepared_input_bytes is None else integer(prepared_input_bytes,1,LIMITS["pool_bytes"])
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
    if op in ("time", "warm", "alloc"):
        require(result["tool_calls"] == CALLS[case] * request["iterations"], "observed tool calls")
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
        self.lock=threading.RLock()
        self.reserve=65536  # failure evidence must survive a cap fault
    @synchronized
    def size(self):
        total=0
        for p in self.root.rglob("*"):
            require(not p.is_symlink() and not (getattr(p.lstat(),"st_file_attributes",0)&0x400),
                    "artifact reparse point")
            if p.is_file(): total+=p.stat().st_size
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
        data=compact(value)+b"\n"; target=confined(self.root,name)
        require(self.size()+len(data)<=self.cap-self.reserve,"artifact cap")
        with target.open("ab") as f: f.write(data)
    @synchronized
    def failure(self, value, name="failure.json"):
        # Only bounded public metadata/digests; no exception body/fixture dump.
        data=compact(value)+b"\n"
        require(len(data)<=self.reserve//2 and self.size()+len(data)<=self.cap,
                "failure evidence cap")
        with confined(self.root,name).open("xb") as f: f.write(data)
