#!/usr/bin/env python3
"""Matched CUA wrapper benchmark. Build/measure are explicit hosted Windows actions.

Only verify is read-only. Stdlib mechanism tests do not launch native workers.
Artifacts contain digests/metrics, never fixture bodies or target build directories.
"""
from __future__ import annotations
import argparse
import base64
import os
from pathlib import Path
import platform
import queue
import re
import sys
import threading
import time
from cua_wrapper_perf_common import (ARMS,BASE,CASES,CALLS,LIMITS,MIB,PREFIX,SELECTOR,
    ArtifactStore,Invalid,calibration_iterations,compact,digest,file_hash,integer,
    read_json,require,response,schedule,strict_json,host_windows)


class LinePump:
    def __init__(self,stream,kind,session,store):
        self.stream=stream;self.kind=kind;self.session=session;self.store=store
        self.queue=queue.Queue(maxsize=64);self.error=None;self.footer=False
        self.thread=threading.Thread(target=self._read,daemon=True);self.thread.start()
    def _emit(self,line):
        if self.kind=="stdout" and line.startswith(PREFIX):
            require(len(line)<=32768,"worker response line cap")
            try:parsed=strict_json(line[len(PREFIX):])
            except BaseException:
                self.store.append("console.jsonl",dict(session=self.session,kind="marked-json-error-digest",
                    bytes=len(line),sha256=digest(line)))
                raise
            self.queue.put_nowait(parsed);return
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
                if not chunk:break
                total+=len(chunk);require(total<=MIB,"per-session console cap")
                pending+=chunk
                while b"\n" in pending:
                    line,pending=pending.split(b"\n",1)
                    require(len(line)<=32768,"stdout line cap")
                    self._emit(line.rstrip(b"\r"))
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
                return value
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
        home=run.private/session.replace(":","-");home.mkdir(exist_ok=False)
        run.home_sessions[home.resolve()]=session
        env={k:v for k,v in os.environ.items() if not k.startswith("MERCURY_")}
        env.update(MERCURY_CUA_PERF_MODE="worker",MERCURY_MCP_NATIVE_PEER=str(run.peer),
            TMP=str(home),TEMP=str(home))
        self.pid,self.streams=job.spawn([str(exe),SELECTOR,"--exact","--nocapture","--test-threads=1"],env,home)
        self.out=LinePump(self.streams[1],"stdout",session,run.store)
        self.err=LinePump(self.streams[2],"stderr",session,run.store)
        self.closed=False
        self.call("ping","W1",1,"clock")
    def call(self,op,case,iterations=1,role="diagnostics"):
        run=self.run;run.guard.check();run.event_id+=1;event_id=run.event_id
        request=dict(id=event_id,op=op,case=case,iterations=iterations)
        run.guard.context=dict(event_id=event_id,session=self.session,request=request,
            scheduled_row=dict(run.active_plan) if role=="timing" else None)
        raw=compact(request)+b"\n";require(len(raw)<=4096,"request cap")
        before=self.job.peer_cycles()
        worker_before=self.job.exited(self.pid)["cycles"]
        wall_start=time.perf_counter_ns();started=time.monotonic()-run.guard.started
        result=None
        try:
            self.streams[0].write(raw);self.streams[0].flush()
            result=self.out.get(run.guard)
            require(result is not None,"worker EOF before correlated response")
            response(request,result)
            if op in ("oracle","warm","time","alloc"):
                golden=run.build["goldens"][case]
                require(all(result[key]==golden[key] for key in ("input_sha256","result_sha256")),
                    "result/input does not match reviewed source-bound independent oracle")
            if self.err.error:raise self.err.error
            after=self.job.peer_cycles()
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
                start_s=started,end_s=time.monotonic()-run.guard.started)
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
        require(self.out.footer,"missing exact libtest success footer")
        for stream in self.streams:
            if not stream.closed:stream.close()
        self.closed=True


class Measurement:
    def __init__(self,args,build,job_factory=None,guard_factory=None):
        from cua_wrapper_perf_win import OwnedJob,Guard,WinAPI
        self.args=args;self.output=Path(args.output);self.build=build
        self.store=ArtifactStore(self.output/"results")
        self.private=self.output/"measure-private";self.private.mkdir(exist_ok=False)
        self.store.external_size=self.private_output_bytes
        self.peer=self.output/build["peer"]["path"]
        self.job_factory=job_factory or OwnedJob;self.guard_factory=guard_factory or Guard
        self.affinity=WinAPI().affinity()
        self.guard=self.guard_factory(self.store,seconds=115)
        self.event_id=0;self.events={};self.rows=[];self.allocations=[];self.calibration={};self.active_plan={}
        self.phases={};self.failed_request=None;self.sessions=[];self.home_sessions={};self.cleanups=[]
        self.peer_traces=[];self.private_inventory=[]
        # Create every public stream once, even on an early failure.
        for name in ("events.jsonl","rows.jsonl","allocations.jsonl","cleanup.jsonl","console.jsonl"):
            (self.store.root/name).touch(exist_ok=False)
    def private_output_bytes(self):
        # Body/template/executable inputs are inventoried separately, never exported.
        # Mutable native traces, launch/EOF receipts and any unexpected outputs share
        # the same 8MiB cap as public samples, including before EOF is observed.
        total=0
        for p in self.private.rglob("*"):
            require(not p.is_symlink() and not (getattr(p.lstat(),"st_file_attributes",0)&0x400),
                "private monitor reparse point")
            if not p.is_file():continue
            size=p.stat().st_size
            if p.name in ("peer.script","reply.template"):
                require(size<=2*MIB,"private static input cap")
            elif p.suffix.lower()==".exe":
                require(size<=self.peer.stat().st_size,"private peer input size cap")
            else:total+=size
        return total
    def group(self,order,mode,name):
        images={str(self.output/item["path"]):item["sha256"]
            for key,item in self.build["executables"].items() if key.endswith("-"+mode)}
        images[str(self.peer)]=self.build["peer"]["sha256"]
        job=self.job_factory(images,affinity=self.affinity,peer_root=self.private,
            peer_sha256=self.build["peer"]["sha256"])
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
        with self.store.lock:self.retain_closed_group(workers)
    def retain_closed_group(self,workers):
        group_evidence=self.native_evidence(require_traces=False)
        self.peer_traces.extend(group_evidence["sessions"])
        # Exact run-owned, zero-member homes only. Preserve digests and complete safe
        # transcript/counter evidence first; never copy fixture bodies to artifacts.
        for worker in workers.values():
            home=next(p for p,session in self.home_sessions.items() if session==worker.session)
            for p in sorted(home.rglob("*"),key=lambda p:len(p.parts),reverse=True):
                require(not p.is_symlink() and not (getattr(p.lstat(),"st_file_attributes",0)&0x400),
                    "private cleanup reparse point")
                if p.is_file():
                    if p.name in ("peer.script","reply.template") or p.suffix.lower()==".exe":
                        self.private_inventory.append(dict(session=worker.session,name=p.name,
                            bytes=p.stat().st_size,sha256=file_hash(p)))
                    p.unlink()
                elif p.is_dir():p.rmdir()
            home.rmdir()
    def phase(self,name,seconds,fn):
        self.guard.phase_start(name,seconds);start=time.monotonic()
        fn();self.phases[name]=time.monotonic()-start
        self.guard.check();require(self.phases[name]<=seconds,"phase exceeded internal budget")
    def calibrate(self):
        job,workers=self.group(("B0",),"time","calibration");worker=workers["B0"]
        for case in CASES:
            worker.call("oracle",case,role="calibration-oracle")
            worker.call("warm",case,role="calibration-warm")
            event=worker.call("time",case,role="calibration")
            self.calibration[case]=dict(event_id=event["event_id"],
                iterations=calibration_iterations(case,event["response"]["elapsed_ns"],
                    self.build["goldens"][case]["prepared_input_bytes"]))
        self.close_group(job,workers);self.store.put("calibration.json",self.calibration)
    def timing(self):
        current=None;job=None;workers=None;warmed=set()
        for planned in schedule():
            key=(planned["pass"],planned["block"])
            if key!=current:
                if job is not None:self.close_group(job,workers)
                job,workers=self.group(planned["launch_order"],"time","timing:%d:%d"%key)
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
        job,workers=self.group(ARMS,"alloc","allocation")
        for rep in range(3):
            for case in CASES:
                order=ARMS[rep:]+ARMS[:rep]
                for arm in order:
                    event=workers[arm].call("alloc",case,role="allocation")
                    row=dict(rep=rep,case=case,arm=arm,event_id=event["event_id"])
                    self.allocations.append(row);self.store.append("allocations.jsonl",row)
        self.close_group(job,workers)
    def diagnose(self):
        job,workers=self.group(tuple(reversed(ARMS)),"time","diagnostics")
        for case in CASES:
            for arm in ARMS:workers[arm].call("oracle",case,role="diagnostics")
        self.close_group(job,workers)
    def native_evidence(self,require_traces=True):
        traces=[];unexpected=[];all_eof=True
        observed=[p for cleanup in self.cleanups for p in cleanup["final_processes"] if p["role"]=="peer"]
        for wire in sorted(self.private.rglob("wire.jsonl")):
            root=wire.parent;launch=root/"launch.json";eof=root/"eof.seen"
            require(launch.is_file() and eof.is_file() and eof.read_bytes()==b"EOF","native peer EOF/launch missing")
            raw=wire.read_bytes();require(len(raw)<=8*MIB and raw.endswith(b"\n"),"native trace framing/cap")
            methods=[];ids=[];calls=0
            for line in raw.splitlines():
                require(len(line)<=2*MIB,"native request cap")
                value=strict_json(line)
                require(value.get("jsonrpc")=="2.0" and isinstance(value.get("method"),str),"native request envelope")
                methods.append(value["method"])
                if "id" in value:ids.append(integer(value["id"],1))
                if value["method"]=="tools/call":
                    require(value.get("params",{}).get("name")=="list_windows","unexpected native benchmark tool")
                    calls+=1
            require(methods[:4]==["initialize","notifications/initialized","tools/list","tools/list"],
                    "native ordered handshake/second list changed")
            require(len(ids)==len(set(ids)) and ids==sorted(ids),"native request IDs")
            launched=read_json(launch)
            exe=Path(launched["executable"]).resolve()
            require(exe.is_relative_to(self.private.resolve()) and file_hash(exe)==self.build["peer"]["sha256"],
                    "trace peer image identity")
            matches=[p for p in observed if Path(p["identity"]["image"]).resolve()==exe]
            require(len(matches)==1,"native trace lacks unique exact-owned process identity")
            worker_home=self.private/wire.relative_to(self.private).parts[0]
            session=self.home_sessions[worker_home.resolve()]
            template=root/"reply.template"
            require(template.is_file(),"native template absent")
            case="T2" if template.stat().st_size>=MIB else "T1"
            traces.append(dict(session=session,case=case,
                identity_sha256=digest(compact(matches[0]["identity"])),
                template_sha256=file_hash(template),template_bytes=template.stat().st_size,
                wire_sha256=digest(raw),launch_sha256=file_hash(launch),
                newline_framed=True,eof=True,initialize=methods.count("initialize"),
                initialized=methods.count("notifications/initialized"),tools_list=methods.count("tools/list"),
                tool_calls=calls,requests=len(methods),request_ids=ids,
                method_codes="".join({"initialize":"I","notifications/initialized":"N",
                    "tools/list":"L","tools/call":"C"}[method] for method in methods),
                ordered_methods_sha256=digest(compact(methods))))
        if require_traces:require(bool(traces),"no actual native peer traces")
        # No body or target dirs are copied into results. Hash/count allowlist only.
        allowed={"wire.jsonl","launch.json","eof.seen","peer.script","reply.template"}
        for p in self.private.rglob("*"):
            require(not p.is_symlink() and not (getattr(p.lstat(),"st_file_attributes",0)&0x400),"private reparse point")
            if p.is_file() and p.name not in allowed and p.suffix.lower()!=".exe":unexpected.append(p.name)
        require(not unexpected,"unexpected private fixture output")
        return dict(peer_sha256=self.build["peer"]["sha256"],sessions=traces,
            all_eof=all_eof,unexpected_files=unexpected)
    def execute(self):
        try:
            self.phase("calibration",5,self.calibrate)
            self.phase("timing",80,self.timing)
            self.phase("allocation",15,self.allocate)
            self.phase("diagnostics",10,self.diagnose)
            require(bool(self.peer_traces),"no actual native peer traces")
            self.store.put("peer-evidence.json",dict(peer_sha256=self.build["peer"]["sha256"],
                sessions=self.peer_traces,all_eof=True,unexpected_files=[],
                private_input_inventory=self.private_inventory))
            require(not any(self.private.iterdir()),"unreaped private fixture directory")
            from cua_wrapper_perf_verify import summarize
            self.store.put("summary.json",summarize(self.rows,self.events,self.allocations))
            self.guard.phase_start("finalize",max(.001,self.guard.deadline-time.monotonic()))
            monitor=self.guard.finish()
            run=dict(schema=1,status="complete",limits=LIMITS,phases=self.phases,
                build_sha256=file_hash(self.output/"build.json"),overlay_sha256=self.build["overlay_sha256"],
                affinity=self.affinity,monitor=monitor,
                claims=dict(host_idle=False,real_driver=False,installer_or_pgo=False),
                supervision="private Job + debug-event-gated descendants; matched on all arms",
                platform=dict(os=platform.system(),release=platform.release(),version=platform.version(),
                    machine=platform.machine(),processor=platform.processor(),
                    cpu_identifier=os.environ.get("PROCESSOR_IDENTIFIER","unavailable"),
                    logical_cpus=os.cpu_count(),cpu_flags="not queried",power_state="not queried"))
            self.store.put("run.json",run)
            require(time.monotonic()<=self.guard.deadline,"final artifact deadline")
            from cua_wrapper_perf_verify import verify_results
            return verify_results(self.store.root,self.build)
        except BaseException as exc:
            self.guard.abort("measurement-incomplete:"+type(exc).__name__)
            raise


def measure(args):
    require(host_windows(),"measurement requires real hosted Windows; no synthetic fallback")
    from cua_wrapper_perf_verify import verify_build
    build=verify_build(args) # static integrity hashing is outside measured execution
    from cua_wrapper_perf_win import verify_private_directory
    verify_private_directory(args.output)
    return Measurement(args,build).execute()


def parser():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--stage",choices=("build","measure","verify"),required=True)
    p.add_argument("--repo",required=True);p.add_argument("--base",required=True)
    p.add_argument("--candidate",required=True);p.add_argument("--overlay-dir",required=True)
    p.add_argument("--overlay-manifest",required=True);p.add_argument("--output",required=True)
    return p


def main(argv=None):
    argv=sys.argv[1:] if argv is None else argv
    if argv and argv[0]=="--_preflight-child":
        require(len(argv)==3,"internal preflight arguments")
        from cua_wrapper_perf_win import preflight_child
        return preflight_child(argv[1],argv[2])
    args=parser().parse_args(argv)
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
