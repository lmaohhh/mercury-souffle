#!/usr/bin/env python3
"""Focused post-merge W1/W2/W5 timing screen; TWO optimized roots only.

Build/measure are explicit hosted Windows actions; allocation and native cases are excluded.

Only verify is read-only. Stdlib mechanism tests do not launch native workers.
Artifacts contain digests/metrics, never fixture bodies or target build directories.
"""
from __future__ import annotations
import argparse
import hashlib
import stat
import json
import os
from pathlib import Path
import platform
import queue
import re
import sys
import threading
import time
from cua_wrapper_perf_common import (ARMS,BASE,CASES,FOCUSED_CASES,HARNESS_KIND,TARGET_CANDIDATE,SCOPE,CALLS,LIMITS,MIB,PREFIX,SELECTOR,
    ArtifactStore,Invalid,calibration_iterations,compact,digest,file_hash,integer,
    read_json,require,response,schedule,strict_json,host_windows,wire_bytes,exact,
    checked_traces,ping_cases,source_row,peer_instance,native_inputs,PEER_NAME,launch_spellings)


def bound_launch_path(value, expected):
    # Admit only spellings derived from the registered path. A link or an
    # alternate name resolving to the right object is not itself sufficient.
    allowed = launch_spellings(expected)
    if value not in allowed:
        return False
    path = Path(value)
    return (str(path.resolve(strict=True)) in allowed and
            (value == str(expected) or path.samefile(expected)))


class LinePump:
    def __init__(self,stream,kind,session,store):
        self.stream=stream;self.kind=kind;self.session=session;self.store=store
        self.queue=queue.Queue(maxsize=64);self.error=None;self.footer=False
        self.request_id=self._line_request=self.reply_to=None
        self.thread=threading.Thread(target=self._read,daemon=True);self.thread.start()
    def _emit(self,line):
        if self.kind=="stdout" and line.startswith(PREFIX):
            require(len(line)<=32768,"worker response line cap")
            try:
                raw=line[len(PREFIX):];parsed=strict_json(raw)
                require(wire_bytes(parsed)==raw,"non-compact response")
            except BaseException:
                self.store.append("console.jsonl",dict(session=self.session,kind="marked-json-error-digest",
                    bytes=len(line),sha256=digest(line)))
                raise
            self.queue.put_nowait((self._line_request,parsed));return
        if self.kind=="stderr":
            self.store.append("console.jsonl",dict(session=self.session,kind="stderr-digest",
                bytes=len(line),sha256=digest(line)))
            return
        text=line.decode("utf8",errors="strict").strip()
        allowed=(not text or re.fullmatch(r"running [0-9]+ tests?",text) or
            re.fullmatch(r"test cua::perf_tests::matched_worker \.\.\.(?: ok)?",text) or text=="ok" or
            re.fullmatch(r"test result: ok\. 1 passed; 0 failed; 0 ignored; [0-9]+ measured; [0-9]+ filtered out; finished in [0-9.]+s",text))
        if not allowed:
            self.store.append("console.jsonl",dict(session=self.session,kind="unexpected-stdout-digest",
                bytes=len(line),sha256=digest(line)))
            raise Invalid("unexpected non-protocol stdout; digest retained")
        if text.startswith("test result: ok."):self.footer=True
        self.store.append("console.jsonl",dict(session=self.session,kind="libtest",text=text))
    def _read(self):
        pending=b"";total=0
        try:
            while True:
                chunk=self.stream.read(4096)
                # Stamp at read, not parse/dequeue. Every line starting in this
                # chunk belongs to the same send, even if get() wakes the caller.
                request_id=self.request_id
                if not chunk:break
                total+=len(chunk);require(total<=MIB,"per-session console cap")
                if not pending:self._line_request=request_id
                pending+=chunk
                while b"\n" in pending:
                    line,pending=pending.split(b"\n",1)
                    require(len(line)<=32768,"stdout line cap")
                    self._emit(line.rstrip(b"\r"))
                    self._line_request=request_id  # first byte of the next line
                require(len(pending)<=32768,"unterminated stdout line cap")
            require(not pending.strip(),"unterminated child output")
            self.queue.put_nowait(None)
        except BaseException as exc:
            self.error=exc
            try:self.queue.put_nowait(None)
            except queue.Full:pass
    def get(self,guard):
        while True:
            guard.check()
            if self.error:raise self.error
            try:
                value=self.queue.get(timeout=.01)
                # Reader can fail after the pre-wait check but before enqueuing EOF.
                if self.error:raise self.error
                if value is None:return None
                self.reply_to,parsed=value
                self.request_id=None
                require(parsed is not None,"null marked response")
                return parsed
            except queue.Empty:continue
    def finish(self,guard):
        self.thread.join(timeout=.1);guard.check()
        require(not self.thread.is_alive(),"console not drained through child exit")
        if self.error:raise self.error


class Worker:
    def __init__(self,run,job,arm,mode,session):
        self.run=run;self.job=job;self.arm=arm;self.mode=mode;self.session=session
        executable=run.build["executables"][{"B0":"baseline","B1":"control","C":"candidate"}[arm]+"-"+mode]
        self.exe_hash=executable["sha256"];exe=run.output/executable["path"]
        home=run.private/session.replace(":","-")
        with run.store.lock:
            home.mkdir(exist_ok=False)
            self.home=home.resolve();run.home_sessions[self.home]=session
        self.completed=hashlib.sha256();self.calls=0;self.commands=0
        self.model=source_row(run.build,arm)["expected"]
        env={k:v for k,v in os.environ.items() if not k.startswith("MERCURY_")}
        env.update(MERCURY_CUA_PERF_MODE="worker",MERCURY_MCP_NATIVE_PEER=str(run.peer),
            TMP=str(home),TEMP=str(home))
        self.pid,self.streams=job.spawn([str(exe),SELECTOR,"--exact","--nocapture","--test-threads=1"],env,home)
        # A failed constructor never reaches the caller's worker map. Register
        # each reader as it starts, before starting its sibling or sending ping.
        self.out=run.start_reader(self.streams[1],"stdout",session)
        self.err=run.start_reader(self.streams[2],"stderr",session)
        self.closed=False
        self.call("ping","W1",1,"clock")
    def call(self,op,case,iterations=1,role="diagnostics"):
        run=self.run;run.guard.check();run.event_id+=1;event_id=run.event_id
        request=dict(id=event_id,op=op,case=case,iterations=iterations)
        run.guard.context=dict(event_id=event_id,session=self.session,request=request,
            scheduled_row=dict(run.active_plan) if role=="timing" else None)
        if op!="ping":require(iterations<=self.cases[case]["max_iterations"],"prepared pool bound")
        raw=compact(request)+b"\n";require(len(raw)<=4096,"request cap")
        run.begin_command(self.job,self.home,request,worker_pid=self.pid)
        before=self.job.peer_cycles()
        worker_before=self.job.exited(self.pid)["cycles"]
        wall_start=time.perf_counter_ns();started=run.guard.clock()-run.guard.started
        result=None
        try:
            # Lock acquisition and both counter snapshots spend the same budget.
            run.guard.check()
            self.out.request_id=event_id
            self.streams[0].write(raw);self.streams[0].flush()
            result=self.out.get(run.guard)
            require(result is not None,"worker EOF before correlated response")
            require(self.out.reply_to==event_id,"premature marked response")
            response(request,result)
            diagnostics=result.get("diagnostics")
            if op=="ping":
                self.cases=ping_cases(diagnostics,run.build["goldens"],self.model,self.mode)
                run.accept_ping(self.arm,self.mode,self.cases)
            traces=checked_traces(request,result,self.cases,run.build)
            self.commands+=1
            if op=="close":
                exact(diagnostics["lifecycle"],dict(commands=self.commands,tool_calls=self.calls,
                    completed_trace_sha256=self.completed.hexdigest(),owned_sessions_remaining=0,
                    all_native_counts_checked_after_close=True),"close lifecycle mismatch")
            else:
                self.completed.update(wire_bytes(result));self.calls+=result["tool_calls"]
            if self.err.error:raise self.err.error
            after=self.job.peer_cycles()
            run.complete_command(self.job,self.session,traces,after-before)
            worker_after=self.job.exited(self.pid)["cycles"]
            wall_ns=time.perf_counter_ns()-wall_start
            require(result["worker_cycles"]<=worker_after-worker_before,"inner cycles exceed observed worker cycles")
            require(result["elapsed_ns"]<=wall_ns,"inner elapsed exceeds observed request wall")
            event=dict(event_id=event_id,session=self.session,arm=self.arm,mode=self.mode,
                role=role,request=request,response=result,exe_sha256=self.exe_hash,
                affinity=self.job.affinity,peer_cycles_before=before,peer_cycles_after=after,
                worker_pid=self.pid,worker_created=self.job.processes[self.pid]["identity"]["created"],
                worker_process_cycles_before=worker_before,worker_process_cycles_after=worker_after,
                request_wall_ns=wall_ns,
                start_s=started,end_s=run.guard.clock()-run.guard.started)
            run.store.append("events.jsonl",event);run.events[event_id]=event
            return event
        except BaseException as exc:
            # No response/fixture bodies on errors. Successful preceding rows remain.
            run.failed_request=dict(event_id=event_id,session=self.session,request=request,
                scheduled_row=dict(run.active_plan) if role=="timing" else None,
                error_class=type(exc).__name__,
                marked_response_sha256=digest(compact(result)) if result is not None else None)
            if isinstance(result,dict):
                run.failed_request["public_observation"]={key:value for key,value in result.items()
                    if key in ("ok","oracle","elapsed_ns","worker_cycles","tool_calls","iterations")
                    and type(value) in (bool,int) and 0<=value<=2**64-1}
            run.guard.context=dict(run.failed_request)
            try:run.store.failure(run.failed_request,name="failure-event.json")
            except BaseException:pass
            raise
    def close(self):
        self.call("close","W1",1,"close");self.streams[0].close()
        while not self.job.exited(self.pid)["exited"]:
            self.run.guard.check();time.sleep(.002)
        state=self.job.exited(self.pid);require(state["exit_code"]==0,"worker failure exit")
        # EOF, ordinary libtest footer and exact process exit must all agree.
        require(self.out.get(self.run.guard) is None,"unmatched extra marked response")
        self.out.finish(self.run.guard);self.err.finish(self.run.guard)
        self.run.readers.difference_update((self.out,self.err))
        require(self.out.footer,"missing exact libtest success footer")
        for stream in self.streams:
            if not stream.closed:stream.close()
        self.closed=True


def clock_evidence():
    info=time.get_clock_info("perf_counter")
    require(info.monotonic and not info.adjustable and info.resolution<=0.000001 and
            "QueryPerformanceCounter" in info.implementation,"high-resolution Windows QPC required")
    return dict(implementation=info.implementation,resolution_s=info.resolution,
                monotonic=info.monotonic,adjustable=info.adjustable,
                event_and_deadline="time.perf_counter",request_wall="time.perf_counter_ns",
                inner="Rust std::time::Instant + QueryProcessCycleTime")


class Measurement:
    def __init__(self,args,build,job_factory=None,guard_factory=None,*,inventory=None):
        from cua_wrapper_perf_win import OwnedJob,Guard,WinAPI
        from cua_wrapper_perf_common import OutputInventory
        clock_evidence()
        self.args=args;self.output=Path(args.output);self.build=build
        if inventory is None and "static_inventory" in build:
            inventory=OutputInventory(self.output,build,complete=False)
        self.inventory=inventory
        self.store=ArtifactStore(self.output/"results")
        self.store.public_names={"run.json","events.jsonl","rows.jsonl","allocations.jsonl","calibration.json",
            "cleanup.jsonl","summary.json","console.jsonl","peer-evidence.json"}
        self.private=self.output/"measure-private";self.private.mkdir(exist_ok=False)
        self.private_stat(self.private);self.private=self.private.resolve()
        if self.inventory is not None:self.inventory.bind()
        self.store.external_size=self.private_output_bytes
        self.peer=self.output/build["peer"]["path"]
        self.inputs={};self.instances=set();self.active=None;self.home_sessions={};self.metadata={};self.frozen=False
        self.job_factory=job_factory or OwnedJob;self.guard_factory=guard_factory or Guard
        self.affinity=WinAPI().affinity()
        self.readers=set()
        self.guard=self.guard_factory(self.store,seconds=115)
        self.event_id=0;self.events={};self.rows=[];self.allocations=[];self.calibration={};self.active_plan={}
        self.phases={};self.failed_request=None;self.sessions=[];self.cleanups=[]
        self.peer_traces=[];self.private_inventory=[]
        # Stream setup still counts against the original watchdog deadline.
        try:
            for name in ("events.jsonl","rows.jsonl","allocations.jsonl","cleanup.jsonl","console.jsonl"):
                (self.store.root/name).touch(exist_ok=False)
        except BaseException as exc:
            self.abort(exc)
            raise

    def start_reader(self,stream,kind,session):
        reader=LinePump(stream,kind,session,self.store)
        self.readers.add(reader)
        return reader

    def abort(self,exc):
        try:
            self.guard.abort("measurement-incomplete:"+type(exc).__name__)
        finally:
            # Reap first: only then are both pipe writers gone. A failed Guard
            # must not short-circuit joining the other reader. No store lock.
            for reader in self.readers:reader.thread.join(timeout=.1)
            if any(reader.thread.is_alive() for reader in self.readers):
                raise Invalid("console not drained after abort") from exc
            self.readers.clear()
        errors=dict(self.store.failure_errors)
        if self.guard.failure:
            for key in ("reap_error","evidence_write_error","cleanup_evidence_error"):
                if key in self.guard.failure:errors[key]=self.guard.failure[key]
        if errors:
            # Keep native exception bodies private and preserve the original cause.
            raise Invalid("measurement cleanup/evidence fault: "+compact(errors).decode("ascii")) from exc
    def accept_ping(self,arm,mode,cases):
        previous=self.metadata.setdefault((arm,mode),cases)
        exact(cases,previous,"ping changed across workers")
        if self.calibration and mode=="time" and len(self.metadata)>=3 and self.frozen:
            for key,value in self.calibration.items():
                require(value["iterations"]<=cases[key]["max_iterations"],"frozen iteration exceeds ping cap")

    def freeze(self):
        # The first timing launch supplies all three pings, before any warm
        # or sample. Only B0 elapsed is used; take the strictest input cap.
        for case,value in self.calibration.items():
            charge=max(self.metadata[arm,"time"][case]["pool_charge_bytes"] for arm in ARMS)
            elapsed=self.events[value["event_id"]]["response"]["elapsed_ns"]
            value["iterations"]=calibration_iterations(case,elapsed,charge)
        self.frozen=True
        self.store.put("calibration.json",self.calibration)

    @staticmethod
    def private_stat(path):
        st=path.lstat()
        require(not stat.S_ISLNK(st.st_mode) and not getattr(st,"st_file_attributes",0)&0x400,
                "private monitor reparse point")
        require(stat.S_ISDIR(st.st_mode) or (stat.S_ISREG(st.st_mode) and st.st_nlink==1),
                "private special file or hard link")
        return st

    def private_output_bytes(self):
        inventory=getattr(self,"inventory",None)
        if inventory is not None:inventory.sample()
        # Never follow a reparse point. D deletes its own command-local tree;
        # only its observed retirement may race the monitor's directory walk.
        self.private_stat(self.private)
        total=0
        for home in self.private.iterdir():
            require(stat.S_ISDIR(self.private_stat(home).st_mode) and home in self.home_sessions,
                    "unexpected private worker home")
            for root in home.iterdir():
                active=self.active
                require(active and home==active["home"] and active["request"]["case"] in ("T1","T2"),
                        "unexpected private command directory")
                require(root.name.startswith("mercury-cua-perf-"),"unexpected private path")
                peer_instance(root.name)
                active["observed"].add(root)
                require(len(active["observed"])<=(2 if active["request"]["op"]=="alloc" else 1),
                        "unexpected private directory count")
                retired=any(p["root"]==root and p.get("exit") for p in active["peers"])
                try:
                    require(stat.S_ISDIR(self.private_stat(root).st_mode),"unexpected private instance")
                    for file in root.iterdir():
                        require(file.name in (PEER_NAME,"reply.template","peer.script","wire.jsonl",
                                              "launch.json","eof.seen"),"unexpected private output")
                        try:
                            st=self.private_stat(file)
                        except FileNotFoundError:
                            # One unlinked child says nothing about its siblings.
                            if retired:continue
                            raise
                        require(stat.S_ISREG(st.st_mode),"unexpected private subtree")
                        key=str(file)
                        if key in self.inputs:
                            self.check_input(file,self.inputs[key],st)
                            continue
                        # Pre-registration copies are dynamic even with correct
                        # basenames. Preserve those peak observations.
                        total+=st.st_size
                        if "exit_charge" in active:
                            active["exit_charge"].discard(file)
                except FileNotFoundError:
                    require(retired,"unexpected private file disappearance")
                    # An interrupted listing is not a complete scan unless the
                    # retired root itself really disappeared.
                    try:self.private_stat(root)
                    except FileNotFoundError:continue
                    raise Invalid("incomplete retired listing")
        return total

    def check_input(self,file,receipt,st=None):
        st=st or self.private_stat(file)
        require(stat.S_ISREG(st.st_mode) and st.st_size==receipt["bytes"] and
                file_hash(file)==receipt["sha256"],"private static input drift")

    def begin_command(self,job,home,request,*,worker_pid):
        with self.store.lock:
            require(self.active is None and not self.inputs and home in self.home_sessions,
                    "overlapping or unowned command")
            self.active=dict(job=job,home=home,worker_pid=integer(worker_pid,1,0xffffffff),
                             request=request,peers=[],observed=set())

    def register_peer(self,job,pid,identity):
        # Invoked by the debug thread AFTER exact image, nested Job and
        # hard-memory checks, BEFORE ContinueDebugEvent. No Guard/Job lock.
        with self.store.lock:
            a=self.active
            require(a and a["job"] is job and a["request"]["case"] in ("T1","T2"),"unowned native command")
            require(integer(identity.get("parent_pid"),1,0xffffffff)==a["worker_pid"],
                    "native peer parent mismatch")
            peers=a["peers"];image=Path(identity["image"]);root=image.parent
            require(len(peers)<(2 if a["request"]["op"]=="alloc" else 1) and
                    all(p.get("exit") and not p["root"].exists() for p in peers),"extra or overlapping native peer")
            instance=peer_instance(root.name)
            require(image.name==PEER_NAME and root.parent==a["home"] and image==image.resolve() and
                    instance not in self.instances,"unowned or duplicate native image path")
            for directory in (self.private,a["home"],root):
                require(stat.S_ISDIR(self.private_stat(directory).st_mode),"private input parent")
            case=a["request"]["case"]
            inputs=dict(native_inputs(self.build["goldens"][case]))
            key=Path(self.build["peer"]["path"]).relative_to("static").as_posix()
            inputs[PEER_NAME]=dict(bytes=integer(self.build["static_sizes"][key],1),sha256=self.build["peer"]["sha256"])
            require({p.name for p in root.iterdir()}==set(inputs),"private static input closure")
            self.store.check()  # include every pre-registration byte
            for name,receipt in inputs.items():self.check_input(root/name,receipt)
            self.inputs.update({str(root/name):v for name,v in inputs.items()})
            self.instances.add(instance)
            peers.append(dict(pid=pid,root=root,inputs=inputs,identity=dict(created=identity["created"],
                parent_pid=identity["parent_pid"],
                path_sha256=digest(identity["image"].encode("utf8")),image_sha256=inputs[PEER_NAME]["sha256"])))

    def peer_exiting(self,job,pid):
        with self.store.lock:
            a=self.active
            require(a and a["job"] is job and a["peers"],"unowned native exit")
            peer=a["peers"][-1];root=peer["root"]
            require(pid==peer["pid"] and "exit" not in peer,"duplicate or unrelated native exit")
            self.store.check()
            names=set(peer["inputs"])|{"eof.seen","launch.json","wire.jsonl"}
            require({f.name for f in root.iterdir()}==names,"private native receipt closure")
            for name,receipt in peer["inputs"].items():self.check_input(root/name,receipt)
            receipt=self.read_transcript(root,a)
            # Rust can dispose immediately after ContinueDebugEvent, without
            # taking this lock. Charge all six files together before releasing
            # EXIT; an optional monitor tick cannot witness this transition.
            for name in peer["inputs"]:del self.inputs[str(root/name)]
            a["exit_charge"]={root/name for name in names}
            try:
                self.store.check()
                require(not a["exit_charge"],"incomplete private exit charge")
            finally:
                del a["exit_charge"]
            peer["exit"]=receipt

    def read_transcript(self,root,active):
        request=active["request"];n=request["iterations"]
        def bounded(name,limit):
            path=root/name
            require(self.private_stat(path).st_size<=limit,"native evidence file cap")
            with path.open("rb") as f:data=f.read(limit+1)
            require(len(data)<=limit,"native evidence read cap")
            return data
        require(bounded("eof.seen",3)==b"EOF","native peer EOF missing")
        launched=strict_json(bounded("launch.json",16384))
        arm=self.home_sessions[active["home"]].split(":")[-1]
        argv=source_row(self.build,arm)["expected"]["native_argv"]
        require(isinstance(launched,dict) and set(launched)=={"args","cwd","executable","environment_names"} and
                launched["args"]==argv and launched["environment_names"]==[] and
                bound_launch_path(launched["cwd"],root) and
                bound_launch_path(launched["executable"],root/PEER_NAME),"native launch binding")
        raw=bounded("wire.jsonl",8*MIB);lines=raw.split(b"\n")
        require(lines.pop()==b"" and len(lines)==5+n,"native transcript framing")
        methods=[];ids=[]
        for i,line in enumerate(lines):
            require(0<len(line)<=2*MIB,"native request cap")
            obj=strict_json(line);require(wire_bytes(obj)==line,"native request not compact")
            if i==0:
                info=obj["params"]["clientInfo"]
                require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+",info["version"]),"native version")
                params=dict(protocolVersion="2025-06-18",capabilities={},
                            clientInfo=dict(name="mercury",version=info["version"]))
                expected=dict(id=1,method="initialize",params=params)
            elif i==1:expected=dict(method="notifications/initialized")
            elif i<=3:expected=dict(id=i,method="tools/list",params={})
            else:expected=dict(id=i,method="tools/call",params=dict(name="list_windows",arguments={}))
            exact(obj,dict(expected,jsonrpc="2.0"),"native request order/identity")
            methods.append(obj["method"])
            if "id" in obj:ids.append(obj["id"])
        canonical=json.dumps(launched,ensure_ascii=False,sort_keys=True,separators=(",",":")).encode()
        return dict(wire_sha256=digest(raw),launch_sha256=digest(canonical),request_ids=ids,
            ordered_methods_sha256=digest(compact(methods)),method_codes="INLL"+"C"*(len(methods)-4),
            tools_list=methods.count("tools/list"),setup_tool_calls=1,all_tool_calls=methods.count("tools/call"),
            eof=True,requests=len(methods))

    def complete_command(self,job,session,traces,cycle_delta):
        # D has disposed before returning success. Match captured, checked exit
        # evidence by ordinal AND exact process/image/instance, never rescan it.
        a=self.active
        require(a["job"] is job and len(traces)==len(a["peers"]),"native lifetime count mismatch")
        cycles=0
        for (stage,trace),peer in zip(traces,a["peers"]):
            root=peer["root"];identity=peer["identity"];pid=peer["pid"]
            observed=job.retired_peer(pid,identity);cycles+=observed
            require("exit" in peer and not root.exists() and root.name==trace["peer_instance"],
                    "native peer missing exit/disposal")
            receipt=peer["exit"]
            require(all(receipt[k]==trace[k] for k in ("wire_sha256","launch_sha256","tools_list",
                "setup_tool_calls","all_tool_calls","eof")),"native worker/debug evidence mismatch")
            request=a["request"]
            self.peer_traces.append(dict(receipt,session=session,event_id=request["id"],case=request["case"],
                stage=stage,peer_instance=root.name,pid=pid,cycles=observed,identity_sha256=digest(compact(identity))))
            self.private_inventory.append(dict(peer_instance=root.name,inputs=peer["inputs"]))
        require(cycles==cycle_delta,"unattributed native cycles")
        with self.store.lock:
            require(a["observed"]=={p["root"] for p in a["peers"]},"unregistered private directory")
            if traces:require(not any(a["home"].iterdir()),"unexpected private native leftovers")
            self.active=None;self.inputs.clear()

    def group(self,order,mode,name):
        images={str(self.output/item["path"]):item["sha256"]
            for key,item in self.build["executables"].items() if key.endswith("-"+mode)}
        images[str(self.peer)]=self.build["peer"]["sha256"]
        job=self.job_factory(images,affinity=self.affinity,peer_root=self.private,
            peer_sha256=self.build["peer"]["sha256"],on_create=self.register_peer,on_exit=self.peer_exiting)
        self.guard.add(job);workers={}
        for arm in order:
            session=name+":"+arm;workers[arm]=Worker(self,job,arm,mode,session);self.sessions.append(session)
        return job,workers
    def close_group(self,job,workers):
        for worker in workers.values():worker.close()
        self.guard.check();receipt=job.reap()
        receipt["sessions"]=[worker.session for worker in workers.values()]
        self.store.append("cleanup.jsonl",receipt);self.cleanups.append(receipt)
        require(not receipt["orphans"] and not receipt["forced"],"orphaned native child after complete close")
        with self.store.lock:
            for worker in workers.values():
                require(worker.closed and not any(worker.home.iterdir()),"unexpected private worker leftovers")
                worker.home.rmdir();del self.home_sessions[worker.home]
    def phase(self,name,seconds,fn):
        self.guard.phase_start(name,seconds);start=self.guard.clock()
        fn();self.phases[name]=self.guard.clock()-start
        self.guard.check();require(self.phases[name]<=seconds,"phase exceeded internal budget")
    def calibrate(self):
        job,workers=self.group(("B0",),"time","calibration");worker=workers["B0"]
        for case in FOCUSED_CASES:
            worker.call("oracle",case,role="calibration-oracle")
            worker.call("warm",case,role="calibration-warm")
            event=worker.call("time",case,role="calibration")
            self.calibration[case]=dict(event_id=event["event_id"])
        self.close_group(job,workers)
    def timing(self):
        current=None;job=None;workers=None;warmed=set()
        for planned in schedule():
            key=(planned["pass"],planned["block"])
            if key!=current:
                if job is not None:self.close_group(job,workers)
                job,workers=self.group(planned["launch_order"],"time","timing:%d:%d"%key)
                if not self.frozen:self.freeze()
                current=key;warmed=set()
            case=planned["case"]
            if case not in warmed:
                for arm in planned["launch_order"]:workers[arm].call("warm",case,role="timing-warm")
                warmed.add(case)
            self.active_plan=dict(planned)
            event=workers[planned["arm"]].call("time",case,self.calibration[case]["iterations"],"timing")
            self.active_plan={}
            golden=self.build["goldens"][case]
            row=dict(planned,event_id=event["event_id"],input_bytes=golden["input_bytes"],
                result_bytes=golden["result_bytes"],
                peer_cycles=event["peer_cycles_after"]-event["peer_cycles_before"])
            self.rows.append(row);self.store.append("rows.jsonl",row)
        self.close_group(job,workers)
    def allocate(self):
        raise Invalid("allocation is outside this timing-only screen; no allocation worker was built")
    def diagnose(self):
        job,workers=self.group(tuple(reversed(ARMS)),"time","diagnostics")
        for case in FOCUSED_CASES:
            for arm in ARMS:workers[arm].call("oracle",case,role="diagnostics")
        self.close_group(job,workers)
    def execute(self):
        try:
            require(self.inventory is not None,"missing static inventory")
            self.store.check()
            self.phase("calibration",5,self.calibrate)
            self.phase("timing",80,self.timing)
            self.phase("diagnostics",10,self.diagnose)
            # Publication uses only the remainder of the original absolute deadline.
            self.guard.phase_start("finalize",max(.001,self.guard.deadline-self.guard.clock()))
            require(not self.peer_traces and not self.instances and not self.allocations,"focused screen forbids native/allocation work")
            self.store.put("peer-evidence.json",dict(peer_sha256=self.build["peer"]["sha256"],
                sessions=self.peer_traces,all_eof=True,unexpected_files=[],
                private_input_inventory=self.private_inventory))
            require(not any(self.private.iterdir()),"unreaped private fixture directory")
            from cua_wrapper_perf_verify import summarize
            self.store.put("summary.json",summarize(self.rows,self.events,self.allocations))
            monitor=self.guard.finish()
            run=dict(schema=1,status="complete",harness_kind=HARNESS_KIND,clocks=clock_evidence(),limits=LIMITS,phases=self.phases,
                build_sha256=file_hash(self.output/"build.json"),overlay_sha256=self.build["overlay_sha256"],
                affinity=self.affinity,monitor=monitor,
                claims=dict(host_idle=False,real_driver=False,installer_or_pgo=False),
                supervision="private Job + debug-event-gated descendants; matched on all arms",
                platform=dict(os=platform.system(),release=platform.release(),version=platform.version(),
                    machine=platform.machine(),processor=platform.processor(),
                    cpu_identifier=os.environ.get("PROCESSOR_IDENTIFIER","unavailable"),
                    logical_cpus=os.cpu_count(),cpu_flags="not queried",power_state="not queried"))
            self.store.put("run.json",run)
            require(self.guard.clock()<=self.guard.deadline,"final artifact deadline")
            self.store.finish()
            require(self.guard.clock()<=self.guard.deadline,"final artifact deadline")
            # Cold inventory verification only after all workers and watchdogs stop.
            self.inventory.unchanged()
            from cua_wrapper_perf_verify import verify_results
            return verify_results(self.store.root,self.build)
        except BaseException as exc:
            self.abort(exc)
            raise


def measure(args):
    require(host_windows() and os.environ.get("GITHUB_ACTIONS")=="true", "focused measurement is hosted Windows only; no local/synthetic fallback")
    from cua_wrapper_perf_verify import verify_build
    build,inventory=verify_build(args,measuring=True) # cold integrity pass before execution
    from cua_wrapper_perf_win import verify_private_directory
    verify_private_directory(args.output)
    return Measurement(args,build,inventory=inventory).execute()


def parser():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--stage",choices=("build","measure","verify"),required=True)
    p.add_argument("--repo",required=True);p.add_argument("--base",required=True)
    p.add_argument("--candidate",required=True);p.add_argument("--overlay-dir",required=True)
    p.add_argument("--overlay-manifest",required=True);p.add_argument("--output",required=True)
    return p


def main(argv=None):
    argv=sys.argv[1:] if argv is None else argv
    if argv and argv[0]=="--_preflight-check":
        require(len(argv)==2 and os.name=="nt" and os.environ.get("GITHUB_ACTIONS")=="true",
                "hosted Windows preflight only")
        from cua_wrapper_perf_win import hosted_preflight,private_directory
        root=Path(argv[1])
        private_directory(root)
        hosted_preflight(root/"probes")
        root.rmdir()  # Only an empty, newly created probe directory.
        print("CUA Windows preflight passed; no performance measurement",flush=True)
        return 0
    if argv and argv[0]=="--_preflight-child":
        require(len(argv)==3,"internal preflight arguments")
        from cua_wrapper_perf_win import preflight_child
        return preflight_child(argv[1],argv[2])
    args=parser().parse_args(argv)
    require(args.base==BASE and args.candidate==TARGET_CANDIDATE,"focused immutable revision pair")
    for name in ("repo","overlay_dir","overlay_manifest","output"):
        require(Path(getattr(args,name)).is_absolute(),"absolute path required: "+name)
    from cua_wrapper_perf_build import revision
    require(revision(args.base)==BASE,"wrong exact baseline");revision(args.candidate)
    if args.stage=="build":
        from cua_wrapper_perf_build import build
        result=build(args)
    elif args.stage=="measure":result=measure(args)
    else:
        from cua_wrapper_perf_verify import verify
        result=verify(args)
    print(compact(result).decode("ascii"));return 0


if __name__=="__main__":
    try:sys.exit(main())
    except (Invalid,OSError,ValueError,KeyError,TypeError) as exc:
        print(compact(dict(status="failed",error_class=type(exc).__name__,
            # Only runner-authored Invalid messages, never native exception bodies.
            reason=str(exc)[:256] if isinstance(exc,Invalid) else "see retained bounded evidence")).decode("ascii"),file=sys.stderr)
        sys.exit(1)
