"""Read-only verifier; recomputes schedule, counts, hashes and paired summaries.

No worker/native execution, rebuild, row repair, retries, discarded samples or writes.
"""
from __future__ import annotations
from collections import Counter,defaultdict
import itertools
from pathlib import Path
import statistics
from cua_wrapper_perf_common import (ARMS,BASE,CASES,LIMITS,MIB,CALLS,POOL_BYTES,
    allocation,calibration_iterations,compact,digest,distribution,file_hash,integer,
    read_json,require,response,sha,strict_json,confined,noop)


def jsonl(path,cap=8*MIB):
    path=Path(path);require(path.is_file() and path.stat().st_size<=cap,"missing/capped JSONL")
    values=[]
    with path.open("rb") as f:
        for line in f:
            require(line.endswith(b"\n") and len(line)<=65536,"unterminated/oversized artifact line")
            values.append(strict_json(line))
    return values


def verify_build(args):
    output=Path(args.output);build=read_json(output/"build.json",cap=128*MIB)
    require(build.get("schema")==1 and build.get("base")==BASE==args.base and
            build.get("candidate")==args.candidate,"source identity mismatch")
    require(build["overlay_sha256"]==file_hash(args.overlay_manifest),"overlay identity mismatch")
    from cua_wrapper_perf_build import load_overlay,inventory
    overlay=load_overlay(args.overlay_dir,args.overlay_manifest)
    require(overlay["manifest_sha256"]==build["overlay_sha256"],"overlay drift")
    require(overlay["goldens"]==build["goldens"],"frozen golden manifest drift")
    for name,h in build["runner_files"].items():
        p=confined(Path(__file__).parent,name)
        require(file_hash(p)==h,"runner changed after build")
    require(set(build["executables"])=={a+"-"+m for a in ("baseline","control","candidate")
        for m in ("time","alloc")},"executable inventory")
    for key,item in build["executables"].items():
        p=confined(output,item["path"])
        require(p.is_file() and file_hash(p)==sha(item["sha256"]),"executable hash mismatch")
    for mode in ("time","alloc"):
        require(build["executables"]["baseline-"+mode]["sha256"]==
                build["executables"]["control-"+mode]["sha256"],"identical control mismatch")
        require(build["executables"]["baseline-time"]["path"] !=
                build["executables"]["baseline-alloc"]["path"],"allocator binary not separate")
    for mode in ("time","alloc"):
        baseline=build["builds"]["baseline-"+mode]["compiler_artifact"]
        candidate=build["builds"]["candidate-"+mode]["compiler_artifact"]
        require(baseline==candidate,"Cargo feature/profile match")
        require(("cua-perf-alloc" in baseline["features"])==(mode=="alloc"),"allocator feature mismatch")
    peer=confined(output,build["peer"]["path"])
    require(file_hash(peer)==sha(build["peer"]["sha256"]),"peer executable drift")
    for source in build["sources"].values():
        require(set(source["changed"]) <= {"crates/gateway/src/cua.rs",
            "crates/gateway/core/Cargo.toml"}|{p["path"] for p in build["overlay"]["files"]},
            "production overlay changed")
        for name,h in source["pristine"].items():
            if name not in source["changed"]:require(source["overlaid"].get(name)==h,"pristine production mismatch")
    for name,h in build["static_inventory"].items():
        p=confined(output/"static",name)
        require(p.is_file() and file_hash(p)==h and p.stat().st_size==build["static_sizes"][name],
            "static build input drift")
    require(build.get("preflight",{}).get("status")=="passed" and
            set(build["preflight"].get("checks",{}))=={"normal","tree","memory","artifact","monitor"},
            "hosted supervisor preflight missing")
    for name,r in build["preflight"]["checks"].items():
        require(r["final_members"]==[] and r["monitor_ticks"]>0,"preflight cleanup/monitor")
        if name=="normal":require(r["exit_code"]==0 and r["reason"] is None,"normal preflight")
        if name=="tree":require(r["reason"]=="hard-deadline" and r["observed_grandchild"],"tree preflight")
        if name=="artifact":require(r["reason"]=="artifact-cap" and r["nested_observed"],"artifact preflight")
        if name=="monitor":require(r["reason"]=="monitor-fault:RuntimeError","monitor preflight")
        if name=="memory":require(r["exit_code"]==86 and r["attempt_bytes"]==70*MIB,"memory preflight")
    return build


def expected_rows():
    # Separate implementation from the producer schedule: exact row sequence,
    # then a separate joint-occupancy proof from observed rows below.
    out=[];perms=list(itertools.permutations(("B0","B1","C")))
    for p in range(2):
        launches=perms[::1 if p==0 else -1]
        for block,launch in enumerate(launches):
            cases=list(CASES)[::1 if p==0 else -1]
            for case in cases:
                for order_no,order in enumerate(perms[::1 if p==0 else -1]):
                    for position in range(3):
                        arm=order[position]
                        out.append({"pass":p+1,"block":block,"case":case,"arm":arm,
                            "launch_order":list(launch),"measurement_order":list(order),
                            "order":order_no,"launch_position":list(launch).index(arm),
                            "measurement_position":position})
    return out


def diagnostic_evidence(event):
    d=event["response"].get("diagnostics",{})
    # Independent semantic checks are implemented in the frozen common worker;
    # this verifier checks their immutable oracle/call evidence against all rows.
    require(isinstance(d,dict),"diagnostic object")
    return d


def summarize(rows,events,allocations):
    cells=defaultdict(dict)
    per_arm=defaultdict(list)
    for row in rows:
        result=events[row["event_id"]]["response"]
        key=(row["pass"],row["case"],row["block"],row["order"])
        values={"elapsed_ns":result["elapsed_ns"]/result["iterations"],
                "worker_cycles":result["worker_cycles"]/result["iterations"],
                "peer_cycles":row["peer_cycles"]/result["iterations"]}
        cells[key][row["arm"]]=values
        for metric,value in values.items():per_arm[(row["pass"],row["case"],row["arm"],metric)].append(value)
    summaries={}
    for case in CASES:
        passes={}
        for p in (1,2):
            metrics={}
            for metric in ("elapsed_ns","worker_cycles","peer_cycles"):
                paired=[];control=[];candidate_b1=[];control_pct=[];candidate_pct=[];clusters=defaultdict(list)
                for (pp,cc,block,order),values in cells.items():
                    if pp!=p or cc!=case:continue
                    b0=values["B0"][metric];b1=values["B1"][metric];candidate=values["C"][metric]
                    paired.append(candidate-b0);control.append(b1-b0);candidate_b1.append(candidate-b1)
                    clusters[block].append(candidate-b0)
                    if b0:control_pct.append(100*(b1-b0)/b0);candidate_pct.append(100*(candidate-b0)/b0)
                metrics[metric]=dict(arms={a:distribution(per_arm[p,case,a,metric]) for a in ARMS},
                    paired_candidate_minus_b0=distribution(paired),paired_candidate_minus_b1=distribution(candidate_b1),
                    identical_control_minus_b0=distribution(control),
                    launch_cluster_medians=distribution([statistics.median(v) for v in clusters.values()]))
                if control_pct:
                    uncertainty=max(abs(v) for v in control_pct)
                    metrics[metric].update(control_pct=distribution(control_pct),
                        candidate_pct=distribution(candidate_pct),control_abs_max_pct=uncertainty,
                        health="direction-unresolved" if uncertainty>2 else "within-2pct-control-band")
            passes[str(p)]=metrics
        alloc={a:[events[r["event_id"]]["response"]["alloc"] for r in allocations
                  if r["case"]==case and r["arm"]==a] for a in ARMS}
        summaries[case]=dict(passes=passes,allocation={a:{k:distribution([v[k] for v in values])
            for k in values[0] if k!="ledger_balanced"} for a,values in alloc.items()},
            scope="synthetic fixture; pipe elapsed includes peer service" if case.startswith("T") else
                  "synthetic wrapper fixture, not desktop/input latency")
    clocks={a:[noop(e["response"]["diagnostics"]) for e in events.values()
        if e["arm"]==a and e["mode"]=="time" and e["request"]["op"]=="ping"] for a in ARMS}
    clock_summary={a:{metric:distribution([v[metric] for v in values])
        for metric in ("elapsed_ns","worker_cycles")} for a,values in clocks.items()}
    for case,value in summaries.items():
        value["control_direction_flip"]={metric:
            value["passes"]["1"][metric]["identical_control_minus_b0"]["median"]*
            value["passes"]["2"][metric]["identical_control_minus_b0"]["median"]<0
            for metric in ("elapsed_ns","worker_cycles")}
        value["clock_baseline_not_subtracted"]=clock_summary
        directions=[]
        for pass_value in value["passes"].values():
            for metric in ("elapsed_ns","worker_cycles"):
                cell=pass_value[metric]
                baseline=max(clock_summary[a][metric]["maximum"] for a in ARMS)
                control=cell["identical_control_minus_b0"]
                band=max(abs(control["minimum"]),abs(control["maximum"]),baseline)
                effect=cell["paired_candidate_minus_b0"]["median"]
                direction="unresolved" if abs(effect)<=band else ("favorable" if effect<0 else "regression")
                cell["resolution"]={"direction":direction,"observed_noise_band":band,
                    "no_op_not_subtracted":True,"statistical_confidence_interval":False}
                directions.append(direction)
        base_alloc=value["allocation"]["B0"];candidate_alloc=value["allocation"]["C"]
        fewer=candidate_alloc["total_requested_bytes"]["median"]<base_alloc["total_requested_bytes"]["median"]
        peak_ok=candidate_alloc["peak_live_bytes"]["maximum"]<=base_alloc["peak_live_bytes"]["maximum"]
        value["mechanism_decision"]=("reject-targeted-cell-regression" if "regression" in directions or not peak_ok else
            "favorable-mechanism-cell" if all(d=="favorable" for d in directions) and fewer else "partial-unresolved")
        value["allocation_requested_bytes_reduced"]=fewer
        value["peak_requested_bytes_nonregressing"]=peak_ok
    return dict(schema=1,timing_rows=len(rows),allocation_rows=len(allocations),cases=summaries,
        clock_diagnostics=clock_summary,
        scope="ordinary matched release, synthetic fixtures; no universal speedup or idle-host claim",
        decision="cell evidence only; retain/partial/reject requires control/no-op and CPU/peak interpretation")


def verify_results(root,build):
    root=Path(root)
    expected_files={"run.json","events.jsonl","rows.jsonl","allocations.jsonl","calibration.json",
        "cleanup.jsonl","summary.json","console.jsonl","peer-evidence.json"}
    found={p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()}
    require(found==expected_files,"incomplete/unexpected result files")
    total=sum(p.stat().st_size for p in root.rglob("*") if p.is_file())
    require(total<=LIMITS["artifact_bytes"],"measurement artifact cap")
    run=read_json(root/"run.json")
    require(run["schema"]==1 and run["status"]=="complete" and run["limits"]==LIMITS,"run status/limits")
    require(run["build_sha256"]==digest(compact(build)+b"\n"),"run build binding")
    require(run["overlay_sha256"]==build["overlay_sha256"],"run overlay binding")
    require(run["platform"]["os"]=="Windows","Windows platform evidence")
    integer(run["affinity"],1)
    require(run["monitor"]["elapsed_s"]<=115 and run["monitor"]["monitor_ticks"]>0 and
            run["monitor"]["reason"] is None and
            run["monitor"]["artifact_peak_bytes"]<=LIMITS["artifact_bytes"],"deadline/monitor failure")
    require(run["claims"]["host_idle"] is False,"unsupported idleness claim")
    for phase,budget in (("calibration",5),("timing",80),("allocation",15),("diagnostics",10)):
        require(0<=run["phases"][phase]<=budget,"phase budget exceeded")
    event_list=jsonl(root/"events.jsonl");events={}
    frozen={};observed_counts=Counter()
    for index,event in enumerate(event_list,1):
        integer(event["event_id"],1)
        require(event["event_id"]==index and index not in events,"event sequence")
        events[index]=event
        require(event["arm"] in ARMS and event["mode"] in ("time","alloc"),"event identity")
        request=event["request"]
        require(set(request)=={"id","op","case","iterations"} and request["id"]==index,"request identity")
        integer(request["id"],1)
        require(request["op"] in ("ping","warm","time","alloc","oracle","close") and request["case"] in CASES,"request enum")
        integer(request["iterations"],1,64)
        if request["op"] not in ("time",):require(request["iterations"]==1,"diagnostic iterations")
        result=response(request,event["response"])
        require(event["exe_sha256"]==build["executables"][
            {"B0":"baseline","B1":"control","C":"candidate"}[event["arm"]]+"-"+event["mode"]]["sha256"],"event executable binding")
        require(event["affinity"]==run["affinity"],"affinity mismatch")
        before=integer(event["worker_process_cycles_before"])
        after=integer(event["worker_process_cycles_after"],before)
        require(result["worker_cycles"]<=after-before,"inner cycles exceed observed worker cycles")
        require(result["elapsed_ns"]<=integer(event["request_wall_ns"]),"inner elapsed exceeds request wall")
        require(0<=event["start_s"]<=event["end_s"]<=115,"event deadline/order")
        observed_counts[(event["session"],request["op"])]+=1
        if request["op"] in ("time","warm","alloc","oracle"):
            hashes=(result["input_sha256"],result["result_sha256"])
            golden=build["goldens"][request["case"]]
            require(hashes==(golden["input_sha256"],golden["result_sha256"]),
                "independent oracle/output drift from source-bound literal")
            if request["case"] in frozen:require(frozen[request["case"]]==hashes,"independent oracle/output drift")
            else:
                require(request["op"]=="oracle","first case evidence must be independent oracle")
                frozen[request["case"]]=hashes
        if request["op"]=="alloc":require(event["mode"]=="alloc","instrumentation mode mismatch")
        if request["op"]=="time":require(event["mode"]=="time","instrumented timing")
    require(set(frozen)==set(CASES),"missing case oracles")
    cal=read_json(root/"calibration.json")
    require(set(cal)==set(CASES),"calibration cases")
    for case,value in cal.items():
        event=events[value["event_id"]]
        require(event["arm"]=="B0" and event["role"]=="calibration" and
            event["request"]==dict(id=value["event_id"],op="time",case=case,iterations=1),"baseline-only calibration")
        prepared=build["goldens"][case]["prepared_input_bytes"]
        require(value["iterations"]==calibration_iterations(case,event["response"]["elapsed_ns"],prepared),"calibration formula")
        require(value["iterations"]*prepared<=LIMITS["pool_bytes"],"prepared pool bound")
    rows=jsonl(root/"rows.jsonl");expected=expected_rows()
    require(len(rows)==len(expected)==1728,"incomplete timing rows")
    joint=Counter();used=set()
    for row,planned in zip(rows,expected):
        require(all(row.get(k)==v for k,v in planned.items()),"observed schedule mismatch")
        golden=build["goldens"][row["case"]]
        require(row["input_bytes"]==golden["input_bytes"] and row["result_bytes"]==golden["result_bytes"],
                "row fixture byte count")
        event=events[row["event_id"]]
        require(row["event_id"] not in used,"reused timing result");used.add(row["event_id"])
        require(event["role"]=="timing" and event["request"]["op"]=="time" and
            event["request"]["case"]==row["case"] and event["arm"]==row["arm"],"row/event correlation")
        require(event["request"]["iterations"]==cal[row["case"]]["iterations"],"frozen iteration mismatch")
        integer(row["peer_cycles"])
        require(row["peer_cycles"]==event["peer_cycles_after"]-event["peer_cycles_before"],"peer cycle mismatch")
        if row["case"].startswith("W"):require(row["peer_cycles"]>=0,"invalid separate peer cycles")
        joint[(row["pass"],row["case"],row["launch_position"],row["measurement_position"],row["arm"])]+=1
    require(len(joint)==432 and set(joint.values())=={4},"joint occupancy mismatch")
    require(used=={i for i,e in events.items() if e["role"]=="timing"},"unretained timing samples")
    allocations=jsonl(root/"allocations.jsonl")
    require(len(allocations)==72,"three allocation reps/case/arm required")
    keys=set()
    for row in allocations:
        key=(row["rep"],row["case"],row["arm"]);require(key not in keys,"duplicate allocation row");keys.add(key)
        event=events[row["event_id"]]
        require(event["role"]=="allocation" and event["arm"]==row["arm"] and
            event["request"]["op"]=="alloc" and event["request"]["case"]==row["case"],"allocation correlation")
        allocation(event["response"]["alloc"])
    require(keys==set(itertools.product(range(3),CASES,ARMS)),"allocation coverage")
    signatures={}
    for case in CASES:
        for arm in ARMS:
            values=[events[r["event_id"]]["response"]["alloc"] for r in allocations
                if r["case"]==case and r["arm"]==arm]
            signatures[case,arm]={tuple(v[k] for k in ("alloc_calls","realloc_calls","free_calls","total_requested_bytes"))+
                (v["return_live_bytes"]-v["entry_live_bytes"],v["peak_live_bytes"]-v["entry_live_bytes"]) for v in values}
            require(len(signatures[case,arm])==1,"unstable allocation accounting across three reps")
        require(signatures[case,"B0"]==signatures[case,"B1"],"identical binary allocation control mismatch")
    sessions={event["session"] for event in events.values()}
    require(len(sessions)==43,"worker session count")
    for session in sessions:
        require(observed_counts[session,"ping"]==1 and observed_counts[session,"close"]==1,"complete close/no-op protocol")
        seq=[e for e in event_list if e["session"]==session]
        require(seq[0]["request"]["op"]=="ping" and seq[-1]["request"]["op"]=="close","session lifecycle order")
        noop(diagnostic_evidence(seq[0]))
        close=diagnostic_evidence(seq[-1])
        require({"trace_sha256","lifecycle_sha256","counts_sha256"}<=close.keys(),
            "close lifecycle/trace/count digests absent")
        for key in ("trace_sha256","lifecycle_sha256","counts_sha256"):sha(close[key])
    # Every timed session is warmed for every case before its first retained row.
    for session in {e["session"] for e in events.values() if e["role"]=="timing"}:
        for case in CASES:
            seq=[e for e in event_list if e["session"]==session and e["request"]["case"]==case]
            warms=[e for e in seq if e["request"]["op"]=="warm"]
            times=[e for e in seq if e["role"]=="timing"]
            require(len(warms)==1 and len(times)==6 and warms[0]["event_id"]<times[0]["event_id"],"warmup coverage")
    oracle_events=[e for e in event_list if e["role"]=="diagnostics"]
    require({(e["arm"],e["request"]["case"]) for e in oracle_events}==set(itertools.product(ARMS,CASES)),
            "diagnostic oracle coverage")
    cleanups=jsonl(root/"cleanup.jsonl")
    require(len(cleanups)==15,"owned Job block cleanup count")
    seen_sessions=set();peer_identities=set()
    for cleanup in cleanups:
        require(cleanup["final_members"]==[] and cleanup["closed"] is True and
                not cleanup["forced"] and not cleanup["orphans"],"owned cleanup failure")
        require(cleanup["before"]["peak_job_bytes"]<=LIMITS["job_bytes"],"Job peak cap")
        require(cleanup["before"]["peer_creation_gating"]=="debug-event-before-execution" and
            cleanup["before"]["debug_failure"] is None,"pre-execution peer gating evidence")
        require(not cleanup.get("errors"),"cleanup monitor errors")
        roots=set()
        for process in cleanup["final_processes"]:
            last=process["last"];cap=LIMITS["peer_bytes"] if process["role"]=="peer" else LIMITS["process_bytes"]
            require(last["exited"] is True and max(last["peak_rss"],last["peak_commit"])<=cap,
                    "process final exit/memory evidence")
            if process["role"]=="worker":
                require(last["exit_code"]==0,"worker final exit code")
                roots.add((process["pid"],process["identity"]["created"]))
            else:peer_identities.add(digest(compact(process["identity"])))
        require(len(roots)==len(cleanup["sessions"]),"root worker count")
        actual_roots=set()
        for session in cleanup["sessions"]:
            identities={(e["worker_pid"],e["worker_created"]) for e in event_list if e["session"]==session}
            require(len(identities)==1,"worker session identity drift")
            actual_roots.update(identities)
        require(actual_roots==roots,"events not bound to exact-owned worker handles")
        require(not (seen_sessions & set(cleanup["sessions"])),"duplicate cleanup session")
        seen_sessions.update(cleanup["sessions"])
    require(seen_sessions==sessions,"cleanup session coverage")
    peer=read_json(root/"peer-evidence.json")
    require(peer["peer_sha256"]==build["peer"]["sha256"] and peer["sessions"] and
            peer["all_eof"] is True and peer["unexpected_files"]==[],"native trace/cleanup evidence")
    expected_native=Counter();observed_native=Counter();trace_identities=set()
    for event in event_list:
        if event["request"]["case"].startswith("T"):
            expected_native[event["session"],event["request"]["case"]]+=event["response"]["tool_calls"]
    for trace in peer["sessions"]:
        identity=sha(trace["identity_sha256"])
        require(identity in peer_identities and identity not in trace_identities,"unowned/duplicate native trace")
        trace_identities.add(identity)
        require(trace["session"] in sessions and trace["case"] in ("T1","T2"),"native trace session/case")
        observed_native[trace["session"],trace["case"]]+=trace["tool_calls"]
        require((trace["template_bytes"]>=MIB)==(trace["case"]=="T2"),"native payload size class")
        sha(trace["template_sha256"]);sha(trace["wire_sha256"]);sha(trace["launch_sha256"])
        codes=trace["method_codes"];ids=trace["request_ids"]
        require(isinstance(codes,str) and codes[:4]=="INLL" and
            codes[4:]=="C"*trace["tool_calls"] and len(codes)==trace["requests"],"independent native transcript")
        require(len(ids)==len(codes)-1 and ids==sorted(set(ids)) and
            all(type(i) is int and i>0 for i in ids),"native transcript IDs")
        decoded=[{"I":"initialize","N":"notifications/initialized","L":"tools/list","C":"tools/call"}[code]
            for code in codes]
        require(digest(compact(decoded))==trace["ordered_methods_sha256"],"native ordered trace digest")
        require(trace["initialize"]==codes.count("I") and trace["initialized"]==codes.count("N") and
            trace["tools_list"]==codes.count("L") and trace["tool_calls"]==codes.count("C"),"native observed counters")
        require(trace["initialize"]==1 and trace["initialized"]==1 and trace["tools_list"]==2,
                "second real tools/list call count changed")
        require(trace["newline_framed"] and trace["eof"] and trace["tool_calls"]>=1,"native transcript incomplete")
    require(observed_native==expected_native and trace_identities==peer_identities,
            "native observed calls/owned process coverage mismatch")
    calculated=summarize(rows,events,allocations)
    require(read_json(root/"summary.json")==calculated,"summary recomputation mismatch")
    return dict(status="verified",timing_rows=len(rows),joint_cells=len(joint),allocation_rows=len(allocations),
        events=len(events),sessions=len(sessions),artifact_bytes=total,summary_sha256=file_hash(root/"summary.json"),
        scope=calculated["scope"])


def verify(args):
    build=verify_build(args)
    return verify_results(Path(args.output)/"results",build)
