"""Focused derivative contracts; original eight-case metadata/oracles stay pinned."""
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
# Focused derivative: full eight-case ping/oracle documents remain immutable.
FOCUSED_CASES = ("W1", "W2", "W5")
HARNESS_KIND = "focused-postmerge-cua-timing-v1"
TARGET_CANDIDATE = "d4222982e3c8c19e5de6f81812d2bebe16e2ddd8"
SCOPE = "synthetic authored wrapper W1/W2/W5; ordinary optimized timing only; cold startup, allocations, native transport, driver and production traffic NOT measured"
PERMS = tuple(itertools.permutations(ARMS))
PREFIX = b"MERCURY_CUA_BENCH "
SELECTOR = "cua::perf_tests::matched_worker"
MIB = 1024 * 1024
BUILD_JSON_CAP = 128 * MIB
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

def build_bytes(record):
    data = compact(record) + b'\n'
    require(len(data) <= BUILD_JSON_CAP, 'build.json cap')
    return data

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
        cases = FOCUSED_CASES if pass_no==1 else tuple(reversed(FOCUSED_CASES))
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
PEER_SOURCE="8240577bfb5754d9511e29838cdc58b7d806601f4af59dbd2478da3009cc33f6"
MCP="crates/engine/src/mcp.rs"
NATIVE_SCOPE="start/refresh/warm outside operation timers; close/count-check before response"
ALLOCATION_SCOPE=("requested Rust bytes: owned input/setup through one operation return; counters/peak "
                  "frozen before oracle; final live checked after oracle+teardown; native allocator/RSS excluded")


def exact(value,expected,message):
    # True and 1, and 1 and 1.0, must not be interchangeable on the wire.
    require(compact(value)==compact(expected),message)


def launch_spellings(path):
    """Names the native peer may report for an owned absolute path."""
    if not path.is_absolute():
        return ()
    text = str(path)
    if len(path.drive) == 2 and path.drive.endswith(":"):
        return text, "\\\\?\\" + text
    return (text,)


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

# The builder leaves only these two entries; preflight-private is transient.
_BUILD = {'build.json', 'static'}
_COMPLETE = _BUILD | {'results', 'measure-private'}
_RESULTS = {'run.json', 'events.jsonl', 'rows.jsonl', 'allocations.jsonl', 'calibration.json',
            'cleanup.jsonl', 'summary.json', 'console.jsonl', 'peer-evidence.json'}


def _no_reparse(st):
    require(not getattr(st, 'st_file_attributes', 0) & 0x400 and not stat.S_ISLNK(st.st_mode),
            'output reparse point')


def _ordinary(st, directory=False):
    _no_reparse(st)
    if directory:
        require(stat.S_ISDIR(st.st_mode), 'output directory required')
    else:
        require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1, 'output special file or link')
    return st


def _identity(st):
    require(st.st_ino, 'unidentified output object')
    return st.st_dev, st.st_ino


def _stamp(st):
    return (_identity(st), st.st_mode, st.st_nlink, st.st_size, st.st_mtime_ns, st.st_ctime_ns)


def _directory(path):
    return _identity(_ordinary(path.lstat(), True))


def _parents(path):
    # Check from the outside in, before any resolve/open/descent.
    return tuple(_directory(p) for p in (*reversed(path.parents), path))


def output_layout(output, complete=None):
    _parents(output)
    entries = {p.name for p in output.iterdir()}
    if complete is None:
        complete = entries == _COMPLETE
    require(entries == (_COMPLETE if complete else _BUILD), 'unexpected output layout')
    _ordinary((output/'build.json').lstat())
    _directory(output/'static')
    if complete:
        _directory(output/'results')
        _directory(output/'measure-private')
    return complete


_CARGO_TARGETS = {'baseline-time', 'candidate-time', 'shared'}


def _target_link(st, name):
    # A candidate only. Do not open it until the entire group is accounted for.
    _no_reparse(st)
    require(stat.S_ISREG(st.st_mode) and type(st.st_nlink) is int and st.st_nlink > 1,
            'invalid static file or link count')
    require(all(type(n) is int and n > 0 for n in _identity(st)), 'unidentified static link')
    parts = name.parts
    require(len(parts) >= 3 and parts[0] == 'targets' and parts[1] in _CARGO_TARGETS,
            'link outside Cargo target')
    return "focused-shared-optimized-graph"


class OutputInventory:
    """Fresh exact file receipts at cold boundaries, sampled metadata during work."""
    def __init__(self, output, build, *, complete=None):
        complete = output_layout(output, complete)
        self.output = output
        self.owner = _directory(output)
        self.static = output/'static'
        self.build_file = output/'build.json'
        self.sizes = dict(build['static_sizes'])
        self.hashes = dict(build['static_inventory'])
        require(self.hashes and self.hashes.keys() == self.sizes.keys(), 'static inventory keys')
        if complete:
            self.check_results(output/'results')
        receipt = _ordinary(self.build_file.lstat())
        self.build_stamp = _stamp(receipt)
        data = build_bytes(build)
        require(receipt.st_size == len(data) and
                file_hash(self.build_file) == digest(data), 'build.json binding drift')
        self._links = None
        self.snapshot = self.scan(hashing=True)
        for key, item in [*build['executables'].items(), ('native-peer', build['peer'])]:
            name = 'inputs/'+key+'.exe'
            require(item['path'] == 'static/'+name and self.hashes.get(name) == item['sha256'],
                    'static executable hash/path drift')
        require(self.sizes['inputs/native-peer.exe'] == integer(build['peer']['bytes'], 1),
                'static peer size drift')
        self.children = {p.name for p in self.snapshot if p.parent == self.static}
        self.samples = itertools.cycle(self.snapshot)
        self.dynamic = None

    @staticmethod
    def check_results(root):
        require(root.name == 'results', 'output result path')
        require(not any((root.parent/'measure-private').iterdir()), 'unexpected private fixture output')
        paths = list(root.iterdir())
        require({p.name for p in paths} == _RESULTS, 'incomplete/unexpected result files')
        total = sum(_ordinary(p.lstat()).st_size for p in paths)
        require(total <= LIMITS['artifact_bytes'] - ArtifactStore.reserve, 'measurement artifact cap')

    @classmethod
    def capture_static(cls, static):
        """Publish only the same file/link topology a cold scan can admit."""
        _parents(static)
        hashes, sizes = {}, {}
        stamps, _ = cls._scan_static(static, hashes, sizes, hashing=True, capture=True)
        require(hashes and hashes.keys() == sizes.keys(), 'static inventory keys')
        require({p.name for p in stamps if p.parent == static} ==
                {k.partition('/')[0] for k in hashes}, 'unexpected static directory')
        return hashes, sizes

    def scan(self, *, hashing):
        stamps, links = self._scan_static(self.static, self.hashes, self.sizes, hashing=hashing)
        if self._links is None:
            self._links = links
        else:
            require(links == self._links, 'static link membership drift')
        return stamps

    @classmethod
    def _scan_static(cls, static, hashes, sizes, *, hashing, capture=False):
        # Enumerate actual names; never open a path taken from the manifest.
        # Cargo can leave empty target directories; only files have receipts.
        stamps = {}
        singles = set()
        groups = {}
        found = set()
        top = {k.partition('/')[0] for k in hashes}
        pending = [static]
        while pending:
            folder = pending.pop()
            stamps[folder] = _stamp(_ordinary(folder.lstat(), True))
            for path in folder.iterdir():
                st = path.lstat()
                key = path.relative_to(static).as_posix()
                if stat.S_ISDIR(st.st_mode):
                    _ordinary(st, True)
                    require(capture or folder != static or key in top, 'unexpected static directory')
                    pending.append(path)
                    continue
                require((capture or key in hashes) and key not in found, 'unexpected static output file')
                name = relative(key)
                require(name.as_posix() == key and path not in stamps, 'static path mismatch')
                message = ('static executable hash or size drift' if key.startswith('inputs/')
                           else 'static build input drift')
                if capture:
                    sizes[key] = st.st_size
                require(st.st_size == integer(sizes[key]), message)
                identity = _identity(st)
                if st.st_nlink == 1:
                    _ordinary(st)
                    require(identity not in singles, 'duplicate single-link static file')
                    singles.add(identity)
                    if capture:
                        hashes[key] = file_hash(path)
                    elif hashing:
                        require(file_hash(path) == sha(hashes[key]), message)
                else:
                    target = _target_link(st, name)
                    # No candidate link is opened until the group is complete.
                    receipt = (target, st.st_nlink, st.st_size, None if capture else sha(hashes[key]))
                    expected, members = groups.setdefault(identity, (receipt, set()))
                    require(receipt == expected, 'static link group mismatch')
                    members.add(path)
                stamps[path] = _stamp(st)
                found.add(key)
        require(found == (sizes if capture else hashes).keys(), 'missing static inventory entry')

        # st_nlink counts names outside the tree too. Only distinct, enumerated
        # names with matching receipts in one build may exhaust that count.
        links = {}
        for identity, ((_, count, _, checksum), members) in groups.items():
            require(identity not in singles and len(members) == count, 'incomplete static link group')
            links[identity] = frozenset(members)
            if hashing:
                for path in members:
                    cls._check_path(static, path, stamps)
                    actual = file_hash(path)
                    if capture:
                        if checksum is None:
                            checksum = actual
                        hashes[path.relative_to(static).as_posix()] = actual
                    require(actual == checksum, 'static build input drift')
            for path in members:
                cls._check_path(static, path, stamps)
        return stamps, links

    def bind(self):
        self.dynamic = {p: _directory(self.output/p) for p in ('results', 'measure-private')}
        self.sample()

    def sample(self):
        # No second hash of a large target or build.json on the hot path.
        require(_directory(self.output) == self.owner and
                {p.name for p in self.output.iterdir()} == _COMPLETE, 'unexpected output entry')
        for name, identity in self.dynamic.items():
            require(_directory(self.output/name) == identity, 'output root replaced')
        require(_stamp(_ordinary(self.build_file.lstat())) == self.build_stamp, 'build.json drift')
        require(_stamp(_ordinary(self.static.lstat(), True)) == self.snapshot[self.static] and
                {p.name for p in self.static.iterdir()} == self.children, 'static layout drift')
        path = next(self.samples)
        # Check the selected file's bound aliases, not the whole target tree.
        for member in self._links.get(self.snapshot[path][0], (path,)):
            self._check_path(self.static, member, self.snapshot)

    @staticmethod
    def _check_path(static, path, stamps):
        parents = [path]
        while path != static:
            path = path.parent
            parents.append(path)
        for path in reversed(parents):
            st = path.lstat()
            _no_reparse(st)
            # The admitted stamp binds identity, file type, exact link count,
            # size and timestamps. Never infer permission from the live count.
            require(_stamp(st) == stamps[path], 'static metadata drift')

    def unchanged(self):
        self.sample()
        require(self.scan(hashing=False) == self.snapshot, 'static metadata drift')


def verify_output(root, build):
    require(root.name == 'results', 'unexpected output result path')
    OutputInventory(root.parent, build, complete=True)


class ArtifactStore:
    """Ordinary usage excludes a single, physically precharged emergency reserve."""
    reserve = 65536
    capacity = {'failure.json': 32768, 'failure-cleanup.json': 16384,
                'hard-deadline.json': 8192, 'failure-event.json': 8192}

    def __init__(self, root, cap=8*MIB):
        self.root = Path(root)
        self.cap = cap
        require(sum(self.capacity.values()) == self.reserve <= cap and
                max(self.capacity.values()) <= self.reserve//2, 'failure reserve')
        self.root.mkdir(parents=True, exist_ok=False)
        self.owner = _parents(self.root)
        self.peak = self.reserve
        self.external_size = lambda: 0
        self.public_names = None
        self.lock = threading.RLock()
        self.slots = {}
        self.published = set()
        self.released = set()
        self.failure_errors = {}
        for name, length in self.capacity.items():
            path = self.root/(name+'.slot')  # not an upload extension
            with path.open('xb') as f:
                require(f.write(b' '*length) == length, 'short emergency reservation')
                f.flush()
                self.slots[name] = _identity(_ordinary(os.fstat(f.fileno())))
            self._owned(path, name)

    def _owned(self, path, name):
        st = _ordinary(path.lstat())
        require(_identity(st) == self.slots[name] and st.st_size == self.capacity[name],
                'emergency slot drift')

    def _root(self):
        require(_parents(self.root) == self.owner, 'artifact root replaced')

    @synchronized
    def size(self):
        self._root()
        reserved = {(name if name in self.published else name+'.slot'): name
                    for name in self.slots if name not in self.released}
        total = 0
        pending = [self.root]
        while pending:
            root = pending.pop()
            _directory(root)
            for p in root.iterdir():
                if root == self.root and p.name in reserved:
                    self._owned(p, reserved.pop(p.name))
                    continue
                st = p.lstat()
                if self.public_names is not None:
                    require(p.name in self.public_names and stat.S_ISREG(st.st_mode), 'unexpected public path')
                if stat.S_ISDIR(st.st_mode):
                    _ordinary(st, True)
                    pending.append(p)
                else:
                    total += _ordinary(st).st_size
        require(not reserved, 'missing emergency slot')
        total += self.external_size()
        self.peak = max(total+self.reserve, self.peak)
        return total

    @synchronized
    def check(self):
        require(self.size() <= self.cap-self.reserve, 'artifact cap')

    def _target(self, name, data):
        require(name not in self.capacity and not name.endswith('.slot') and
                (self.public_names is None or name in self.public_names), 'unexpected public path')
        require(self.size()+len(data) <= self.cap-self.reserve, 'artifact cap')
        return confined(self.root, name)

    @synchronized
    def put(self, name, value):
        data = compact(value)+b'\n'
        target = self._target(name, data)
        require(not target.exists(), 'artifact overwrite')
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open('xb') as f:
            require(f.write(data) == len(data), 'short artifact write')

    @synchronized
    def append(self, name, value):
        data = (wire_bytes(value) if name == 'events.jsonl' else compact(value))+b'\n'
        with self._target(name, data).open('ab') as f:
            require(f.write(data) == len(data), 'short artifact append')

    @synchronized
    def failure(self, value, name='failure.json'):
        # The faulty tree/monitor is not an authority for an already charged
        # slot. Check just the owner chain and the one file, never size().
        require(name in self.slots and name not in self.published, 'unexpected failure receipt')
        try:
            data = compact(value)
            length = self.capacity[name]
            require(len(data)+1 <= length, 'failure evidence cap')
            self._root()
            path = self.root/(name+'.slot')
            target = self.root/name
            try:
                target.lstat()
            except FileNotFoundError:
                pass
            else:
                raise Invalid('failure receipt exists')
            # A read-only verifier can still reject after successful physical
            # retirement. Its logical reserve has never been returned to use.
            late = name in self.released
            if not late:
                self._owned(path, name)
            with path.open('x+b' if late else 'r+b') as f:
                identity = _identity(_ordinary(os.fstat(f.fileno())))
                if late:
                    self.slots[name] = identity
                    self.released.remove(name)
                require(identity == self.slots[name], 'emergency slot replaced')
                payload = data.ljust(length-1)+b'\n'
                require(f.write(payload) == length, 'short failure receipt')
                f.flush()
                f.seek(0)
                require(f.read(length+1) == payload, 'failure receipt readback')
            self._root()
            self._owned(path, name)
            path.rename(target)  # Windows: no replacement of an existing destination
            self._owned(target, name)
            self.published.add(name)
        except BaseException as exc:
            self.failure_errors[name] = type(exc).__name__
            raise

    @synchronized
    def finish(self):
        require(not self.published and not self.failure_errors, 'incomplete artifact store')
        self.check()
        for name in self.slots:
            self._root()
            path = self.root/(name+'.slot')
            self._owned(path, name)
            require(path.read_bytes() == b' '*self.capacity[name], 'changed emergency slot')
            self._owned(path, name)
            path.unlink()
            self.released.add(name)

    def clean_probe(self, mode):
        # Only the authored preflight layout, after watchdog and Job drain.
        self._root()
        expected = {'tree': 'grandchild.pid', 'monitor': 'grandchild.pid',
                    'memory': 'memory-attempt.json', 'artifact': 'nested/growth.bin'}
        body = expected.get(mode)
        slots = {(name if name in self.published else name+'.slot'):name
                 for name in self.slots if name not in self.released}
        names = set(slots) | ({body.split('/')[0]} if body else set())
        require({p.name for p in self.root.iterdir()} == names, 'unexpected preflight output')
        for path, name in slots.items():
            self._owned(self.root/path, name)
        if body:
            path = self.root/body
            if path.parent != self.root:
                _directory(path.parent)
                require(list(path.parent.iterdir()) == [path], 'unexpected nested probe output')
            _ordinary(path.lstat())
            path.unlink()
            if path.parent != self.root:
                path.parent.rmdir()
        for path, name in slots.items():
            self._owned(self.root/path, name)
            (self.root/path).unlink()
        self.root.rmdir()
