"""Read-only verifier; recomputes schedule, counts, hashes and paired summaries.

No worker/native execution, rebuild, row repair, retries, discarded samples or writes.
"""
from __future__ import annotations
from collections import Counter,defaultdict
import hashlib
import itertools
import stat
from pathlib import Path
import statistics
from cua_wrapper_perf_common import (ARMS,BASE,CASES,LIMITS,MIB,CALLS,PEER_NAME,PEER_SOURCE,
    checked_traces,exact,native_inputs,ping_cases,source_row,wire_bytes,MCP,launch_spellings,
    allocation,calibration_iterations,compact,digest,distribution,file_hash,integer,
    read_json,require,response,sha,strict_json,confined,noop)


def jsonl(path,cap=8*MIB):
    path=Path(path);require(path.is_file() and path.stat().st_size<=cap,"missing/capped JSONL")
    values=[]
    with path.open("rb") as f:
        for line in f:
            require(line.endswith(b"\n") and len(line)<=65536,"unterminated/oversized artifact line")
            value=strict_json(line)
            if path.name=="events.jsonl":require(wire_bytes(value)+b"\n"==line,"non-compact event witness")
            values.append(value)
    return values


def verify_build(args, *, measuring=False):
    from cua_wrapper_perf_common import BUILD_JSON_CAP, OutputInventory, output_layout
    output=Path(args.output)
    complete=output_layout(output, False if measuring else None)
    build=read_json(output/"build.json",cap=BUILD_JSON_CAP)
    inventory=OutputInventory(output,build,complete=complete)
    require(build.get("schema")==1 and build.get("base")==BASE==args.base and
            build.get("candidate")==args.candidate,"source identity mismatch")
    require(build["overlay_sha256"]==file_hash(args.overlay_manifest),"overlay identity mismatch")
    from cua_wrapper_perf_build import load_overlay, verify_compiler_receipts
    overlay=load_overlay(args.overlay_dir,args.overlay_manifest,for_measurement=True)
    require(overlay["manifest_sha256"]==build["overlay_sha256"],"overlay drift")
    exact(build["overlay"],overlay["manifest"],"overlay manifest drift")
    exact(build["goldens"],overlay["goldens"],"frozen golden manifest drift")
    exact(build["source_contracts"],overlay["source_contracts"],"source model table drift")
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
    verify_compiler_receipts(output / "static", build)
    for mode in ("time","alloc"):
        baseline=build["builds"]["baseline-"+mode]["compiler_artifact"]
        candidate=build["builds"]["candidate-"+mode]["compiler_artifact"]
        require(baseline==candidate,"Cargo feature/profile match")
        require(("cua-perf-alloc" in baseline["features"])==(mode=="alloc"),"allocator feature mismatch")
    peer=confined(output,build["peer"]["path"])
    require(file_hash(peer)==sha(build["peer"]["sha256"]),"peer executable drift")
    verify_sources(output,build)
    for source in build["sources"].values():
        require(set(source["changed"]) <= {"crates/gateway/src/cua.rs",
            "crates/gateway/core/Cargo.toml"}|{p["path"] for p in build["overlay"]["files"]},
            "production overlay changed")
        for name,h in source["pristine"].items():
            if name not in source["changed"]:require(source["overlaid"].get(name)==h,"pristine production mismatch")
    # The fresh inventory already checked every static path, length and hash.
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
    return (build,inventory) if measuring else build


def verify_sources(output,build):
    from cua_wrapper_perf_build import MODULE,PEER_SOURCE as peer_source
    require(set(build["sources"])=={"baseline","candidate"},"archive coverage")
    table=build["source_contracts"]
    require(len(table["spans"])==4 and len(table["models"])==2,"source table shape")
    for label,arm in (("baseline","B0"),("candidate","C")):
        root=output/"static"/"sources"/label
        record=build["sources"][label]
        prefix="sources/"+label+"/"
        files={k[len(prefix):]:v for k,v in build["static_inventory"].items() if k.startswith(prefix)}
        require(files==record["overlaid"] and
                build["static_inventory"].get(label+".tar")==record["archive_sha256"],
                "static source/archive inventory mismatch")
        row=source_row(build,arm)
        for name in (MCP,MODULE):
            require(file_hash(confined(root,name))==record["overlaid"][name],"archive source drift")
        text=confined(root,MODULE).read_bytes().replace(b"\r\n",b"\n")
        seams=[]
        for pair in table["spans"]:
            start=pair["start"].encode();end=pair["end"].encode()
            a=text.find(start);b=text.find(end,a+len(start))
            require(0<=a<b,"source seam boundaries")
            seams.append(digest(text[a:b]))
        mcp=confined(root,MCP).read_bytes().replace(b"\r\n",b"\n")
        require(seams==row["seam_sha256"] and digest(mcp)==row["expected"]["mcp_source_sha256"],
                "production source model mismatch")
        require(row["expected"]["native_argv"]==(["mcp"] if row["source_revision"]==BASE else ["mcp","--legacy-mcp"]),
                "source-bound native argv")
    source=confined(output/"static/sources/candidate",peer_source)
    require(digest(source.read_bytes().replace(b"\r\n",b"\n"))==build["peer"]["source_sha256"]==PEER_SOURCE,
            "candidate native source drift")
    command=build["peer_build"]
    require(command["returncode"]==0 and command["argv"]==["rustc","+stable","--edition=2024","-C",
            "opt-level=3","-C","target-cpu=x86-64",str(source),"-o",str(output/build["peer"]["path"])],
            "common peer build provenance")
    require(set(build["static_inventory"])==set(build["static_sizes"]),"static inventory key mismatch")
    for item in [build["peer"],*build["executables"].values()]:
        key=Path(item["path"]).relative_to("static").as_posix()
        require(build["static_inventory"][key]==item["sha256"] and integer(build["static_sizes"][key],1),
                "static image inventory")
    for label in ("baseline","candidate","control"):
        require(build["executables"][label+"-time"]["sha256"]!=build["executables"][label+"-alloc"]["sha256"],
                "allocation image reused for timing")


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


def command_plan(rows):
    # Replay ALL roles, not just labelled timing samples. The allocation
    # repetition index is implicit in this exact event order.
    def control(prefix,arms,op="ping",mode="time"):
        for arm in arms:
            yield (prefix+":"+arm,arm,mode,"clock" if op=="ping" else "close",op,"W1")
    yield from control("calibration",["B0"])
    for case in CASES:
        for op in ("oracle","warm","time"):
            role="calibration" if op=="time" else "calibration-"+op
            yield ("calibration:B0","B0","time",role,op,case)
    yield from control("calibration",["B0"],"close")
    for group,entries in itertools.groupby(rows,key=lambda r:(r["pass"],r["block"])):
        prefix="timing:%d:%d"%group;block=list(entries);arms=block[0]["launch_order"]
        yield from control(prefix,arms)
        for case,samples in itertools.groupby(block,key=lambda r:r["case"]):
            for arm in arms:yield (prefix+":"+arm,arm,"time","timing-warm","warm",case)
            for sample in samples:
                arm=sample["arm"];yield (prefix+":"+arm,arm,"time","timing","time",case)
        yield from control(prefix,arms,"close")
    yield from control("allocation",ARMS,mode="alloc")
    for rep,case in itertools.product(range(3),CASES):
        for position in range(3):
            arm=ARMS[(rep+position)%3]
            yield ("allocation:"+arm,arm,"alloc","allocation","alloc",case)
    yield from control("allocation",ARMS,"close","alloc")
    yield from control("diagnostics",reversed(ARMS))
    for case,arm in itertools.product(CASES,ARMS):
        yield ("diagnostics:"+arm,arm,"time","diagnostics","oracle",case)
    yield from control("diagnostics",reversed(ARMS),"close")


def transcript(events,build):
    plan=list(command_plan(expected_rows()))
    require(len(events)==len(plan),"command schedule coverage")
    metadata={};sequences=defaultdict(list);native=[];last={}
    for e,step in zip(events,plan):
        req=e["request"];op=req["op"];session=e["session"];result=e["response"]
        require((session,e["arm"],e["mode"],e["role"],op,req["case"])==step,"command schedule mismatch")
        require(e["worker_process_cycles_before"]>=last.get(session,0),"worker process cycles regressed")
        last[session]=e["worker_process_cycles_after"]
        key=e["arm"],e["mode"]
        if op=="ping":
            model=source_row(build,e["arm"])["expected"]
            cases=ping_cases(diagnostic_evidence(e),build["goldens"],model,e["mode"])
            exact(metadata.setdefault(key,cases),cases,"ping changed between launches")
        traces=checked_traces(req,result,metadata[key],build)
        native.extend((e,stage,t) for stage,t in traces)
        sequences[session].append(e)
    require(len(sequences)==43 and len(native)==552,"native/worker lifecycle count")
    return metadata,sequences,native


def verify_lifecycles(sequences):
    for seq in sequences.values():
        # Independent from the runner's incremental accumulator, including
        # the original order of compact object members preserved in JSONL.
        completed=[e["response"] for e in seq[:-1]]
        raw=b"".join(wire_bytes(result) for result in completed)
        lifecycle=dict(commands=len(seq),tool_calls=sum(r["tool_calls"] for r in completed),
            completed_trace_sha256=hashlib.sha256(raw).hexdigest(),owned_sessions_remaining=0,
            all_native_counts_checked_after_close=True)
        exact(diagnostic_evidence(seq[-1])["lifecycle"],lifecycle,"close lifecycle mismatch")


def fields(record, names, kind):
    require(isinstance(record, dict) and set(record) == set(names.split()), kind + " fields")


def seconds(value, maximum, reason):
    # Bounded comparisons exclude infinities and NaNs. Reject booleans too.
    require(type(value) in (float, int) and 0 <= value <= maximum, reason)
    return value


def run_contract(run):
    fields(run, "schema status limits phases build_sha256 overlay_sha256 affinity monitor "
                "claims supervision platform", "run")
    require(type(run["schema"]) is int and run["schema"] == 1 and run["status"] == "complete",
            "run status/limits")
    exact(run["limits"], LIMITS, "run status/limits")
    exact(run["claims"], dict(host_idle=False, real_driver=False, installer_or_pgo=False),
          "unsupported run claims")
    require(run["supervision"] == "private Job + debug-event-gated descendants; matched on all arms",
            "supervision scope")
    platform = run["platform"]
    fields(platform, "os release version machine processor cpu_identifier logical_cpus cpu_flags power_state",
           "platform")
    require(platform["os"] == "Windows" and platform["cpu_flags"] == platform["power_state"] == "not queried"
            and all(isinstance(platform[k], str) for k in platform if k != "logical_cpus"),
            "Windows platform evidence")
    if platform["logical_cpus"] is not None:
        integer(platform["logical_cpus"], 1)
    monitor = run["monitor"]
    fields(monitor, "elapsed_s monitor_ticks artifact_peak_bytes reason", "monitor")
    elapsed = seconds(monitor["elapsed_s"], LIMITS["deadline_s"], "deadline/monitor failure")
    ticks = monitor["monitor_ticks"]
    # _watch waits 5 ms before each successful tick. Allow a partial interval
    # for clock granularity; never infer that every interval was sampled.
    require(elapsed > 0 and monitor["reason"] is None and type(ticks) is int
            and 1 <= ticks <= 1 + elapsed / .005, "deadline/monitor failure")
    peak = monitor["artifact_peak_bytes"]
    require(type(peak) is int and 0 < peak <= LIMITS["artifact_bytes"], "monitor artifact peak")


def verify_clocks(events, run):
    phases = run["phases"]
    fields(phases, "calibration timing allocation diagnostics", "phase")
    elapsed = run["monitor"]["elapsed_s"]
    previous = earliest = 0
    # Worker.call takes QPC samples in this order:
    # previous end, wall start, start_s, inner work, wall stop, end_s.
    # Wall and monotonic spans overlap; neither encloses the other.
    epsilon = 1e-6  # seconds, for float subtraction vs integer ns only
    for phase, group in itertools.groupby(events, key=lambda e: e["session"].split(":", 1)[0]):
        duration = seconds(phases[phase], LIMITS[phase + "_s"], "phase budget exceeded")
        require(duration > 0, "empty phase duration")
        latest_start = None
        for e in group:
            start = seconds(e["start_s"], elapsed, "event clock outside monitor")
            end = seconds(e["end_s"], elapsed, "event clock outside monitor")
            require(previous <= start < end, "event deadline/order")
            wall = e["request_wall_ns"] / 1_000_000_000
            require(0 < wall <= end - previous + epsilon, "event wall outside clock bounds")
            result = e["response"]
            if result["op"] == "ping":
                result = result["diagnostics"]["noop"]
                require(result["worker_cycles"] <= e["worker_process_cycles_after"] -
                        e["worker_process_cycles_before"], "no-op clock cycles")
            inner = result["elapsed_ns"] / 1_000_000_000
            require(inner <= wall and inner <= end - start + epsilon, "event inner clock bounds")
            if latest_start is None:
                latest_start = min(start, end - wall)
            previous = end
        # Earliest feasible placement of this entire phase. A later placement
        # can never help the next phase; unused startup/finalization time is OK.
        begin = max(earliest, previous - duration)
        require(begin <= latest_start + epsilon, "phase interval/order mismatch")
        earliest = begin + duration
    require(earliest <= elapsed + epsilon, "phase total exceeds monitor elapsed")


def verify_console(root, sequences):
    import re
    from cua_wrapper_perf_common import PREFIX, SELECTOR

    footer = re.compile(r"test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; "
                        r"[0-9]+ filtered out; finished in [0-9]+(?:\.[0-9]+)?s")
    title = "test " + SELECTOR + " ..."
    banners = defaultdict(list)
    starts, finishes = [], []
    stdout, stderr = Counter(), Counter()
    for session, seq in sequences.items():
        for event in seq:
            size = len(PREFIX) + len(wire_bytes(event["response"]))
            require(size <= 32768, "console response cap")
            stdout[session] += size + 1
    for row in jsonl(root / "console.jsonl"):
        require(isinstance(row, dict) and isinstance(row.get("session"), str)
                and row["session"] in sequences, "console session")
        session = row["session"]
        if row.get("kind") == "stderr-digest":
            fields(row, "session kind bytes sha256", "console stderr")
            sha(row["sha256"])
            stderr[session] += integer(row["bytes"], 0, 32768) + 1
            continue
        fields(row, "session kind text", "console libtest")
        text = row["text"]
        require(row["kind"] == "libtest" and isinstance(text, str) and len(text) <= 32768,
                "console libtest record")
        stdout[session] += len(text) + 1
        if not text:
            continue
        if text in ("running 1 test", "running 1 tests"):
            starts.append(session)
        elif footer.fullmatch(text):
            finishes.append(session)
            text = "footer"
        else:
            require(text in (title, title + " ok", "ok"), "unexpected libtest line")
        banners[session].append(text)
    # Worker constructors wait for ping; close drains both pumps before
    # closing the next worker. Blank lines and stderr can interleave.
    require(starts == finishes == list(sequences), "libtest banner/footer coverage or order")
    for session, lines in banners.items():
        require(lines[0].startswith("running ") and lines[-1] == "footer" and
                lines[1:-1] in ([title, "ok"], [title + " ok"]), "libtest footer sequence")
        require(max(stdout[session], stderr[session]) <= MIB, "per-session console cap")


def check_sample(sample, cap, role, final=None):
    fields(sample, "cycles rss peak_rss commit peak_commit exited exit_code", "process sample")
    for name in ("rss", "peak_rss", "commit", "peak_commit"):
        value = sample[name]
        require(type(value) is int and 0 <= value <= cap, "process sample memory cap")
    require(sample["rss"] <= sample["peak_rss"] and sample["commit"] <= sample["peak_commit"],
            "process sample peak")
    cycles = integer(sample["cycles"])
    code = integer(sample["exit_code"], 0, 2**32 - 1)
    if final is None:
        require(sample["exited"] is True and code == 0 and cycles > 0, "process final exit code/cycles")
        return
    require(cycles <= final["cycles"], "before sample cycle regression")
    if role == "peer":
        # retired_peer already required a signalled, clean, positive-cycle
        # snapshot before completing this command. observe caches that sample.
        require(sample["exited"] is True and code == 0 and cycles == final["cycles"],
                "peer retirement sample")
    else:
        # The worker sample may be from before exit. Do not equate stale
        # counters with final counters or a pending member with an orphan.
        require((sample["exited"] is True and code == 0) or
                (sample["exited"] is False and code in (0, 259)), "worker before sample exit")


def check_processes(cleanup, affinity):
    fields(cleanup, "sessions before forced orphans final_members closed errors final_processes", "cleanup")
    before = cleanup["before"]
    fields(before, "affinity peak_job_bytes events peer_creation_gating debug_failure processes members",
           "before")
    require(cleanup["final_members"] == [] and cleanup["closed"] is True and cleanup["forced"] is False
            and cleanup["orphans"] == [] and cleanup["errors"] == [], "owned cleanup failure")
    require(before["peer_creation_gating"] == "debug-event-before-execution" and before["debug_failure"] is None
            and integer(before["affinity"], 1) == affinity, "pre-execution peer gating evidence")
    peak = integer(before["peak_job_bytes"], 0, LIMITS["job_bytes"])
    final, gates, samples = cleanup["final_processes"], before["events"], before["processes"]
    require(all(isinstance(items, list) for items in (final, gates, samples, before["members"]))
            and len(final) == len(gates) == len(samples), "gate identity coverage")
    roots, peers, seen = [], [], set()
    for p, gate, initial in zip(final, gates, samples):
        fields(p, "pid role identity last", "final process")
        fields(initial, "pid role identity last", "before process")
        pid = integer(p["pid"], 1, 2**32 - 1)
        ident, role = p["identity"], p["role"]
        fields(ident, "created image_sha256 path_sha256" + (" parent_pid" if role == "peer" else ""),
               "process identity")
        require(pid not in seen and role in ("worker", "peer"), "duplicate or unknown gate identity")
        seen.add(pid)
        integer(ident["created"], 1)
        sha(ident["image_sha256"])
        sha(ident["path_sha256"])
        exact(initial["identity"], ident, "gate identity drift")
        require(pid == integer(initial["pid"], 1) and role == initial["role"], "gate identity drift")
        if role == "worker":
            require(not peers, "worker gate order")
            roots.append(p)
            cap = LIMITS["process_bytes"]
            expected = dict(event="assigned-before-resume", pid=pid, role=role, **ident)
        else:
            parent_pid = integer(ident["parent_pid"], 1, 2**32 - 1)
            require(any(w["pid"] == parent_pid for w in roots), "unknown native peer parent")
            peers.append(p)
            cap = LIMITS["peer_bytes"]
            expected = dict(event="peer-gated-before-execution", pid=pid, **ident)
        exact(gate, expected, "process gate identity")
        check_sample(p["last"], cap, role)
        sample = initial["last"]
        check_sample(sample, cap, role, p["last"])
        # observe samples different processes at different times, not one
        # simultaneous total of all cached (including retired) processes.
        require(max(sample["commit"], sample["rss"]) <= peak, "before sample exceeds Job peak")
    members = before["members"]
    require(all(type(pid) is int and pid in seen for pid in members)
            and len(set(members)) == len(members), "unknown or duplicate before member")
    return roots, peers


def verify_jobs(root,events,seq,build,affinity):
    output=root.parent;groups=jsonl(root/"cleanup.jsonl")
    expected=[list(g) for _,g in itertools.groupby(seq,key=lambda s:s.rsplit(":",1)[0])]
    require(len(groups)==len(expected)==15,"owned Job block cleanup count")
    owned=[];seen=set()
    for group,sessions in zip(groups,expected):
        workers,peers=check_processes(group,affinity)
        require(group["sessions"]==sessions,"cleanup session order")
        require(len(workers)==len(sessions),"root worker count")
        for index, (worker, session) in enumerate(zip(workers, sessions)):
            records=seq[session];first=records[0];identity=worker["identity"]
            label={"B0":"baseline","B1":"control","C":"candidate"}[first["arm"]]
            exe=output/build["executables"][label+"-"+first["mode"]]["path"]
            require(identity["path_sha256"]==digest(str(exe.resolve()).encode()) and
                    identity["image_sha256"]==first["exe_sha256"],"worker image identity")
            require(all((e["worker_pid"],e["worker_created"])==(worker["pid"],identity["created"])
                        for e in records),"worker session identity drift")
            require(records[-1]["worker_process_cycles_after"]<=worker["last"]["cycles"],"worker cycle conservation")
            sample = group["before"]["processes"][index]["last"]
            # peer_cycles() samples this worker between the two close counters.
            close = records[-1]
            bound = "worker_process_cycles_after" if sample["exited"] else "worker_process_cycles_before"
            require(close[bound] <= sample["cycles"], "worker before sample cycles")
        for process in workers+peers:
            key=process["pid"],process["identity"]["created"]
            require(key not in seen,"repeated process identity");seen.add(key)
        owned.extend((sessions,p) for p in peers)
        # Workers within a Job are idle except for one serialized command.
        # Every native child has exited before the next event.
        accum=0
        for e in events:
            if e["session"] not in sessions:continue
            require(integer(e["peer_cycles_before"])==accum,"native before cycles")
            accum=integer(e["peer_cycles_after"],accum)
        require(accum==sum(p["last"]["cycles"] for p in peers),"native Job cycle conservation")
    return owned


def response_order(event, orders):
    # Both crates use the same serde_json Value representation. perf_tests.rs
    # dispatch constructs this envelope in source order; serde_json either
    # preserves insertion order or uses a sorted map. Pin one per binary.
    names = ("id op case ok iterations elapsed_ns worker_cycles tool_calls input_sha256 "
             "result_sha256 oracle diagnostics").split()
    if event["request"]["op"] == "alloc":
        names.append("alloc")
    keys = list(event["response"])
    sorted_map = keys == sorted(names)
    require((sorted_map or keys == names) and
            orders.setdefault(event["exe_sha256"], sorted_map) == sorted_map,
            "native wire serializer drift")


def expected_wire(count, sorted_map):
    # Both pinned workspaces: engine and gateway-core inherit version 0.5.6.
    # mcp.rs initialize/notify/request + utilities.rs request; perf_peer.rs
    # connects, refreshes, warms once, then measures count identical listings.
    encode = compact if sorted_map else wire_bytes
    hello = dict(protocolVersion="2025-06-18", capabilities={},
                 clientInfo=dict(name="mercury", version="0.5.6"))
    frames = [dict(jsonrpc="2.0", id=1, method="initialize", params=hello),
              dict(jsonrpc="2.0", method="notifications/initialized")]
    for index in range(2, 5 + count):
        method = "tools/list" if index < 4 else "tools/call"
        params = {} if index < 4 else dict(name="list_windows", arguments={})
        frames.append(dict(jsonrpc="2.0", id=index, method=method, params=params))
    return digest(b"".join(encode(frame) + b"\n" for frame in frames))


def launch_digests(path, argv):
    # native_peer.rs records current_dir and current_exe. Windows can retain
    # the extended drive prefix on either. Never reopen a disposed directory.
    for home, exe in itertools.product(launch_spellings(path.parent), launch_spellings(path)):
        # perf_fixture.rs hashes sorted UTF-8 JSON (not ASCII escapes).
        yield digest(wire_bytes(dict(args=argv, cwd=home, environment_names=[], executable=exe)))


def verify_native(root,build,events,native,owned):
    peer = read_json(root / "peer-evidence.json")
    fields(peer, "sessions private_input_inventory peer_sha256 all_eof unexpected_files", "native evidence")
    traces = peer["sessions"]
    inventory = peer["private_input_inventory"]
    require(isinstance(traces, list) and isinstance(inventory, list), "native evidence arrays")
    orders, wires = {}, {}
    for event in events:
        response_order(event, orders)
    require(peer["peer_sha256"]==build["peer"]["sha256"] and peer["all_eof"] is True and
            peer["unexpected_files"]==[],"native trace/cleanup evidence")
    require(len(owned)==len(traces)==len(inventory)==len(native)==552,"native lifetime coverage")
    instances=set();ids=set();cycles=Counter();counts=Counter()
    peer_key=Path(build["peer"]["path"]).relative_to("static").as_posix()
    image=dict(bytes=integer(build["static_sizes"][peer_key],1),sha256=peer["peer_sha256"])
    for (event,stage,trace),(sessions,p),observed,static in zip(native,owned,traces,inventory):
        session=event["session"];req=event["request"];instance=trace["peer_instance"]
        ident=p["identity"];identity=digest(compact(ident))
        require(instance not in instances and identity not in ids and session in sessions,"unowned/duplicate native trace")
        # verify_jobs bound this session's PID and creation time to one final worker in this Job.
        require(ident["parent_pid"]==event["worker_pid"],"native peer parent mismatch")
        instances.add(instance);ids.add(identity)
        # The directory is gone: bind only to the resolved owned parent and
        # literal, validated D basenames. Never chase a deleted child path.
        path=(root.parent/"measure-private").resolve()/session.replace(":","-")/instance/PEER_NAME
        require(ident["path_sha256"]==digest(str(path).encode()) and ident["image_sha256"]==image["sha256"],
                "native instance image identity")
        inputs=dict(native_inputs(build["goldens"][req["case"]]));inputs[PEER_NAME]=image
        exact(static,dict(peer_instance=instance,inputs=inputs),"static input inventory")
        count=1 if stage=="allocation_warmup" else req["iterations"]
        key = count, orders[event["exe_sha256"]]
        if key not in wires:
            wires[key] = expected_wire(*key)
        require(trace["wire_sha256"] == wires[key], "native command wire mismatch")
        argv = source_row(build, event["arm"])["expected"]["native_argv"]
        require(trace["launch_sha256"] in launch_digests(path, argv), "native command launch mismatch")
        methods=["initialize","notifications/initialized","tools/list","tools/list"]+["tools/call"]*(1+count)
        expected=dict(session=session,event_id=event["event_id"],case=req["case"],stage=stage,
            peer_instance=instance,pid=p["pid"],cycles=p["last"]["cycles"],identity_sha256=identity,
            wire_sha256=wires[key],launch_sha256=trace["launch_sha256"],
            request_ids=list(range(1,5+count)),method_codes="INLL"+"C"*(count+1),
            ordered_methods_sha256=digest(compact(methods)),tools_list=2,setup_tool_calls=1,
            all_tool_calls=1+count,eof=True,requests=5+count)
        exact(observed,expected,"native observed counters/ownership")
        cycles[event["event_id"]]+=observed["cycles"]
        counts[session.split(":")[0]]+=1
        counts[stage]+=1
    require(counts==dict(calibration=6,timing=504,allocation=36,diagnostics=6,allocation_warmup=18,trace=534),
            "native stage coverage")
    for e in events:
        require(e["peer_cycles_after"]-e["peer_cycles_before"]==cycles[e["event_id"]],"native event cycle mismatch")


def verify_results(root,build):
    root=Path(root)
    from cua_wrapper_perf_common import ArtifactStore, build_bytes, verify_output
    verify_output(root,build)
    expected_files={"run.json","events.jsonl","rows.jsonl","allocations.jsonl","calibration.json",
        "cleanup.jsonl","summary.json","console.jsonl","peer-evidence.json"}
    for path in (root,*root.iterdir()):
        st=path.lstat()
        require(not (getattr(st,"st_file_attributes",0)&0x400) and not stat.S_ISLNK(st.st_mode) and
                (path==root or stat.S_ISREG(st.st_mode)),"result reparse or non-file")
    private=root.parent/"measure-private"
    require(private.is_dir() and not private.is_symlink() and not getattr(private.lstat(),"st_file_attributes",0)&0x400
            and not any(private.iterdir()),"unexpected private fixture output")
    found={p.name for p in root.iterdir()}
    require(found==expected_files,"incomplete/unexpected result files")
    total=sum(p.stat().st_size for p in root.rglob("*") if p.is_file())
    # Ordinary results cannot spend the precharged emergency reserve.
    require(total <= LIMITS["artifact_bytes"] - ArtifactStore.reserve, "measurement artifact cap")
    run=read_json(root/"run.json")
    run_contract(run)
    require(run["build_sha256"]==digest(build_bytes(build)),"run build binding")
    require(run["overlay_sha256"]==build["overlay_sha256"],"run overlay binding")
    integer(run["affinity"], 1)
    event_list=jsonl(root/"events.jsonl");events={}
    frozen={};observed_counts=Counter()
    for index,event in enumerate(event_list,1):
        fields(event, "event_id session arm mode role request response exe_sha256 affinity "
                      "peer_cycles_before peer_cycles_after worker_pid worker_created "
                      "worker_process_cycles_before worker_process_cycles_after request_wall_ns start_s end_s",
               "event")
        integer(event["worker_pid"], 1, 2**32 - 1)
        integer(event["worker_created"], 1)
        integer(event["affinity"], 1)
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
    metadata,sequences,native=transcript(event_list,build)
    cal=read_json(root/"calibration.json")
    require(set(cal)==set(CASES),"calibration cases")
    for case,value in cal.items():
        fields(value, "event_id iterations", "calibration")
        integer(value["event_id"], 1, len(events))
        event=events[value["event_id"]]
        require(event["arm"]=="B0" and event["role"]=="calibration" and
            event["request"]==dict(id=value["event_id"],op="time",case=case,iterations=1),"baseline-only calibration")
        elapsed=event["response"]["elapsed_ns"]
        limit=min(metadata[arm,"time"][case]["max_iterations"] for arm in ARMS)
        n=integer(value["iterations"],1,64)
        require(n==min(limit,(5_000_000+elapsed-1)//elapsed),"common calibration formula")
        for arm in ARMS:
            require(n*metadata[arm,"time"][case]["pool_charge_bytes"]<=LIMITS["pool_bytes"],"prepared pool bound")
    rows=jsonl(root/"rows.jsonl");expected=expected_rows()
    require(len(rows)==len(expected)==1728,"incomplete timing rows")
    joint=Counter();used=set()
    timing_ids=iter(e["event_id"] for e in event_list if e["role"]=="timing")
    for row,planned in zip(rows,expected):
        fields(row, "pass block case arm launch_order measurement_order order launch_position "
                    "measurement_position event_id input_bytes result_bytes peer_cycles", "row")
        integer(row["input_bytes"], 1)
        integer(row["result_bytes"], 1)
        require(integer(row["event_id"],1)==next(timing_ids),"timing event order")
        exact({k: row[k] for k in planned}, planned, "observed schedule mismatch")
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
    keys=set();refs=set();alloc_events=[e["event_id"] for e in event_list if e["request"]["op"]=="alloc"]
    require(len(alloc_events)==72,"allocation event coverage")
    for index,row in enumerate(allocations):
        fields(row, "event_id rep case arm", "allocation row")
        ref=integer(row["event_id"],1,len(event_list));integer(row["rep"],0,2)
        require(ref not in refs and ref==alloc_events[index] and row["rep"]==index//24,"allocation event reuse/order")
        refs.add(ref)
        key=(row["rep"],row["case"],row["arm"]);require(key not in keys,"duplicate allocation row");keys.add(key)
        event=events[row["event_id"]]
        require(event["role"]=="allocation" and event["arm"]==row["arm"] and
            event["request"]["op"]=="alloc" and event["request"]["case"]==row["case"],"allocation correlation")
        allocation(event["response"]["alloc"])
    require(keys==set(itertools.product(range(3),CASES,ARMS)),"allocation coverage")
    require(len(refs)==72 and refs==set(alloc_events),"allocation event coverage")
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
    verify_lifecycles(sequences)
    verify_clocks(event_list, run)
    verify_console(root, sequences)
    owned=verify_jobs(root,event_list,sequences,build,run["affinity"])
    verify_native(root,build,event_list,native,owned)
    calculated=summarize(rows,events,allocations)
    exact(read_json(root / "summary.json"), calculated, "summary recomputation mismatch")
    # summary.put samples size BEFORE its write. Guard.finish may already
    # have stopped the monitor by the next size check (inside run.put).
    floor = total - (root / "run.json").stat().st_size - (root / "summary.json").stat().st_size
    # Every sample includes the full reserve, even if no failure slot was used.
    require(run["monitor"]["artifact_peak_bytes"] >= floor + ArtifactStore.reserve,
            "monitor artifact peak below sampled bytes plus reserve")
    return dict(status="verified",timing_rows=len(rows),joint_cells=len(joint),allocation_rows=len(allocations),
        events=len(events),sessions=len(sessions),native_lifetimes=len(owned),unique_allocation_events=len(refs),
        artifact_bytes=total,summary_sha256=file_hash(root/"summary.json"),
        scope=calculated["scope"])


def verify(args):
    build=verify_build(args)
    return verify_results(Path(args.output)/"results",build)
