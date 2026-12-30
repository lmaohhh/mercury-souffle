"""Synthetic stdlib mechanism tests; no native/API/performance claims."""
import copy
import os
import itertools
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import cua_wrapper_perf_common as c

class Contracts(unittest.TestCase):
    def test_full_schedule_and_independent_joint_occupancy(self):
        rows=list(c.schedule())
        self.assertEqual(len(rows),1728)
        counts={}
        for r in rows:
            key=(r["pass"],r["case"],r["launch_position"],r["measurement_position"],r["arm"])
            counts[key]=counts.get(key,0)+1
        self.assertEqual(len(counts),432)
        self.assertEqual(set(counts.values()),{4})
        self.assertEqual(rows[0]["case"],"W1")
        self.assertEqual(rows[864]["case"],"T2")
        self.assertEqual(rows[864]["launch_order"],list(reversed(rows[0]["launch_order"])))
    def test_pool_and_shared_calibration_bounds(self):
        self.assertEqual(c.calibration_iterations("W3",1),4)
        self.assertEqual(c.calibration_iterations("W1",10_000_000),1)
        self.assertEqual(c.calibration_iterations("W1",100_000),50)
        with self.assertRaises(c.Invalid):c.calibration_iterations("W1",0)
    def test_strict_json_and_paths(self):
        for raw in ('{"a":1,"a":2}','{"x":NaN}'):
            with self.assertRaises(c.Invalid):c.strict_json(raw)
        for path in ('../a','C:/a','a/./b','a\\b','/a'):
            with self.assertRaises(c.Invalid):c.relative(path)
    def test_dynamic_nested_cap_and_reserved_failure(self):
        with tempfile.TemporaryDirectory() as td:
            store=c.ArtifactStore(Path(td)/"dynamic",70000)
            store.put("nested/a.json",{"v":"x"*1000})
            self.assertGreater(store.size(),1000)
            with self.assertRaises(c.Invalid):store.put("over.json",{"v":"x"*5000})
            store.failure({"status":"incomplete","reason":"cap"})
            self.assertTrue((store.root/"failure.json").is_file())
    def test_allocation_balance_negative(self):
        a=dict(alloc_calls=1,realloc_calls=0,free_calls=1,total_requested_bytes=10,
               entry_live_bytes=5,return_live_bytes=15,after_drop_live_bytes=5,
               peak_live_bytes=15,ledger_balanced=True)
        c.allocation(a)
        for key,value in (("after_drop_live_bytes",4),("peak_live_bytes",14),
                          ("ledger_balanced",False),("alloc_calls",True)):
            bad=dict(a);bad[key]=value
            with self.assertRaises(c.Invalid):c.allocation(bad)



import argparse
import io
import threading
import time
import types
import cua_wrapper_perf_build as b
import cua_wrapper_perf_win as w
import cua_wrapper_perf_verify as v
import cua_wrapper_perf as runner
from test_helpers import cua_wrapper_perf_fake as fake

# Every disposable fixture remains in this packet's owned namespace.
_TEMP=Path(__file__).resolve().parents[2]/"tests"/"tmp"
_TEMP.mkdir(parents=True,exist_ok=True)
tempfile.tempdir=str(_TEMP)


class BuildMechanisms(unittest.TestCase):
    def test_overlay_exact_idempotent_and_production_hashes(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td);manifest=fake.overlay(root/"overlay")
            source=root/"source";(source/b.MODULE).parent.mkdir(parents=True)
            (source/b.MODULE).write_bytes(b"// production\n")
            (source/b.FEATURE_MANIFEST).parent.mkdir(parents=True)
            (source/b.FEATURE_MANIFEST).write_bytes(b"[features]\ndefault=[]\n")
            (source/"Cargo.lock").write_bytes(b"protected-lock")
            overlay=b.load_overlay(root/"overlay",manifest)
            first=b.apply_overlay(source,overlay);second=b.apply_overlay(source,overlay)
            self.assertEqual(first["pristine"]["Cargo.lock"],first["overlaid"]["Cargo.lock"])
            self.assertEqual(second["changed"],[])
            self.assertIn("#[cfg(test)]",first["attachment_diffs"][b.MODULE])
            file=source/"crates/gateway/src/cua/perf_tests.rs";file.write_bytes(b"different")
            with self.assertRaisesRegex(c.Invalid,"different existing overlay"):b.apply_overlay(source,overlay)
    def test_overlay_hash_cfg_namespace_negatives(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td);manifest=fake.overlay(root);good=c.read_json(manifest)
            for key,value in (("module_attachment","mod prod;\n"),("feature","unexpected"),("unknown",1)):
                bad=copy.deepcopy(good);bad[key]=value;manifest.write_bytes(c.compact(bad))
                with self.assertRaises(c.Invalid):b.load_overlay(root,manifest)
            manifest.write_bytes(c.compact(good))
            file=root/good["files"][0]["path"];original=file.read_bytes();file.write_bytes(b"tampered")
            with self.assertRaisesRegex(c.Invalid,"hash mismatch"):b.load_overlay(root,manifest)
            file.write_bytes(original)
            (file.parent/"perf_undeclared.rs").write_bytes(b"extra")
            with self.assertRaisesRegex(c.Invalid,"unexpected overlay"):b.load_overlay(root,manifest)
    def test_archive_rejects_traversal_links_and_case_duplicates(self):
        import tarfile
        for name,kind in (("../escape",None),("link",tarfile.SYMTYPE),("case",None)):
            with tempfile.TemporaryDirectory() as td:
                path=Path(td)/"source.tar"
                with tarfile.open(path,"w") as tf:
                    info=tarfile.TarInfo(name);info.size=0
                    if kind:info.type=kind;info.linkname="elsewhere"
                    tf.addfile(info,io.BytesIO())
                    if name=="case":tf.addfile(tarfile.TarInfo("CASE"),io.BytesIO())
                with self.assertRaises(c.Invalid):b.extract_archive(path,Path(td)/"out")
    def test_compiler_artifact_not_guessed_and_rejects_multiple(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td);exe=root/"actual.exe";exe.write_bytes(b"not executable fixture")
            log=root/"json";record=dict(reason="compiler-artifact",target={"name":"mercury_gateway_core"},
                profile={"test":True},executable=str(exe))
            line=c.compact(record)+b"\n";log.write_bytes(line)
            self.assertEqual(b.compiler_executable(log,root),exe.resolve())
            log.write_bytes(line+line)
            with self.assertRaisesRegex(c.Invalid,"expected one"):b.compiler_executable(log,root)
    def test_release_environment_removes_host_specific_overrides(self):
        with mock.patch.dict(os.environ,{"CARGO_BUILD_TARGET":"hostile","CARGO_BUILD_RUSTFLAGS":"znver4",
            "RUSTC_WRAPPER":"bad","CARGO_HOME":"private-cache","RUSTUP_HOME":"stable-home"}):
            env=b.clean_environment()
            self.assertNotIn("CARGO_BUILD_TARGET",env);self.assertNotIn("RUSTC_WRAPPER",env)
            self.assertEqual(env["RUSTFLAGS"],"-C target-cpu=x86-64")
            self.assertEqual(env["CARGO_HOME"],"private-cache")
    def test_revisions_are_not_repaired(self):
        for bad in ("main","A"*40,"1"*39," 1"*40):
            with self.assertRaises(c.Invalid):b.revision(bad)


    def test_external_private_output_shares_the_artifact_cap(self):
        with tempfile.TemporaryDirectory() as td:
            store=c.ArtifactStore(Path(td)/"out",70000)
            store.external_size=lambda:4400
            with self.assertRaisesRegex(c.Invalid,"artifact cap"):store.put("sample.json",{"x":"a"*100})
            store.failure({"status":"incomplete","reason":"private-output-cap"})
    def test_golden_literals_are_required_before_any_build(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td);manifest=fake.overlay(root)
            value=c.read_json(manifest);source=root/value["files"][0]["path"]
            source.write_bytes(b"// intentionally missing reviewed golden literals\n")
            value["files"][0]["sha256"]=c.file_hash(source);manifest.write_bytes(c.compact(value))
            with self.assertRaisesRegex(c.Invalid,"eight reviewed source-bound goldens"):b.load_overlay(root,manifest)


class ProtocolMechanisms(unittest.TestCase):
    def test_libtest_banners_and_exact_marker_are_separate(self):
        with tempfile.TemporaryDirectory() as td:
            store=c.ArtifactStore(Path(td)/"results")
            raw=(b"running 1 test\ntest cua::perf_tests::matched_worker ... \n"+
                c.PREFIX+b'{"id":7}\n'+b"ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s\n")
            pump=runner.LinePump(io.BytesIO(raw),"stdout","synthetic",store)
            guard=types.SimpleNamespace(check=lambda:None)
            self.assertEqual(pump.get(guard),{"id":7});self.assertIsNone(pump.get(guard))
            pump.finish(guard);self.assertTrue(pump.footer)
            self.assertNotIn("id",(store.root/"console.jsonl").read_text())
    def test_oversized_unmarked_and_duplicate_stdout_fail(self):
        for raw in (b"x"*32769,b"not a libtest banner\n",c.PREFIX+b'{"a":1,"a":2}\n'):
            with tempfile.TemporaryDirectory() as td:
                pump=runner.LinePump(io.BytesIO(raw),"stdout","synthetic",c.ArtifactStore(Path(td)/"out"))
                with self.assertRaises((c.Invalid,ValueError)):
                    pump.get(types.SimpleNamespace(check=lambda:None))
    def test_response_rejects_forged_identity_counts_oracle(self):
        request=dict(id=1,op="time",case="W6",iterations=2)
        result=dict(request,ok=True,oracle=True,tool_calls=16,elapsed_ns=1,worker_cycles=1,
            input_sha256="0"*64,result_sha256="1"*64)
        c.response(request,result)
        for key,value in (("id",2),("case","W1"),("tool_calls",2),("oracle",False),("ok",False),
                          ("worker_cycles",0),("elapsed_ns",True),("extra",0)):
            bad=dict(result);bad[key]=value
            with self.assertRaises(c.Invalid):c.response(request,bad)


class NoThread:
    def __init__(self,*a,**kw):pass
    def start(self):pass
    def join(self,**kw):pass
    def is_alive(self):return False


class SupervisorMechanisms(unittest.TestCase):
    def test_debug_creation_gate_precedes_continue_and_preserves_exceptions(self):
        order=[]
        api=types.SimpleNamespace(close=lambda h:order.append(("close",h)),
            terminate=lambda h:order.append(("terminate",h)),
            debug_continue=lambda e,status:order.append(("continue",e.dwDebugEventCode,status)))
        owner=types.SimpleNamespace(api=api,job=7,debug_failure=None,
            gate_peer_before_execution=lambda pid,h:order.append(("nested-hard-limit",pid)))
        broker=w.DebugBroker(owner,start=False)
        event=w.DEBUG_EVENT();event.dwProcessId=101;event.dwThreadId=102;event.dwDebugEventCode=3
        event.u.CreateProcessInfo.hProcess=101
        broker._dispatch(event)
        self.assertEqual(order[:2],[("nested-hard-limit",101),("continue",3,0x10002)])
        event.dwDebugEventCode=1;event.u.Exception.dwFirstChance=1
        event.u.Exception.ExceptionRecord.ExceptionCode=0x80000003
        broker._dispatch(event);self.assertEqual(order[-1],("continue",1,0x10002))
        broker._dispatch(event);self.assertEqual(order[-1],("continue",1,0x80010001))
        event.u.Exception.ExceptionRecord.ExceptionCode=0xc0000005
        broker._dispatch(event);self.assertEqual(order[-1],("continue",1,0x80010001))
    def test_debug_creation_fault_kills_only_private_job(self):
        order=[]
        def deny(pid,h):raise c.Invalid("untrusted exact-owned image")
        api=types.SimpleNamespace(close=lambda h:None,terminate=lambda h:order.append(("kill",h)),
            debug_continue=lambda e,status:order.append(("continue",e.dwProcessId)))
        owner=types.SimpleNamespace(api=api,job=55,debug_failure=None,gate_peer_before_execution=deny)
        broker=w.DebugBroker(owner,start=False);event=w.DEBUG_EVENT()
        event.dwProcessId=8;event.dwThreadId=9;event.dwDebugEventCode=3
        broker._dispatch(event)
        self.assertEqual(order,[("kill",55),("continue",8)])
        self.assertIsInstance(broker.error,c.Invalid)
        self.assertEqual(owner.debug_failure["event"],3)
    def test_suspended_assignment_precedes_resume_and_memory_fault_reaps(self):
        with tempfile.TemporaryDirectory() as td:
            exe=Path(td)/"fake.exe";exe.write_bytes(b"SYNTHETIC NOT NATIVE")
            api=fake.FakeAPI();job=w.OwnedJob({str(exe):c.file_hash(exe)},api=api)
            pid,streams=job.spawn([str(exe)],{},td)
            self.assertLess(api.order.index(("assigned",pid)),api.order.index(("resumed",pid)))
            api.procs[pid]["cycles"]=10
            self.assertEqual(job.observe(),[pid])
            # A monitor exception must not bypass exact-owned termination/final zero.
            with mock.patch.object(api,"snapshot",side_effect=c.Invalid("memory cap")):
                with self.assertRaises(c.Invalid):job.observe()
            receipt=job.reap(forced=True,grace=0)
            self.assertEqual(receipt["final_members"],[])
            self.assertIn(("terminated",job.job),api.order)
    def test_phase_hard_artifact_and_fault_preserve_before_after_receipts(self):
        for kind in ("hard","phase","artifact","monitor"):
            with tempfile.TemporaryDirectory() as td:
                store=c.ArtifactStore(Path(td)/"evidence");clock=[0.0]
                with mock.patch.object(w.threading,"Thread",NoThread):guard=w.Guard(store,clock=lambda:clock[0])
                order=[]
                class Job:
                    closed=False
                    job=1
                    api=types.SimpleNamespace(duplicate=lambda h:2,close=lambda h:None,terminate=lambda h:None)
                    def evidence(self):order.append("evidence");return {"members":[101]}
                    def observe(self):return [101]
                    def reap(self,forced):order.append("reap");self.closed=True;return {"final_members":[]}
                guard.add(Job())
                if kind=="phase":guard.phase_start("timing",80);clock[0]=81
                elif kind=="hard":clock[0]=116
                elif kind=="artifact":
                    nested=store.root/"nested";nested.mkdir();(nested/"bytes").write_bytes(b"x"*(8*c.MIB-65535))
                if kind=="monitor":
                    with mock.patch.object(store,"check",side_effect=RuntimeError("authored")):
                        guard._watch_once_for_test = None
                        try:guard.tick()
                        except RuntimeError:guard.fail("monitor-fault:RuntimeError")
                else:
                    try:guard.tick()
                    except c.Invalid:guard.fail("artifact-cap")
                self.assertEqual(order,["evidence","reap"])
                before=c.read_json(store.root/"failure.json");after=c.read_json(store.root/"failure-cleanup.json")
                self.assertEqual(before["status"],"incomplete");self.assertEqual(after["reaps"][0]["final_members"],[])
                self.assertEqual(before["reason"],{"hard":"hard-deadline","phase":"phase-deadline",
                    "artifact":"artifact-cap","monitor":"monitor-fault:RuntimeError"}[kind])
                guard.abort("already-failed")
    def test_independent_deadline_ignores_monitor_lock(self):
        with tempfile.TemporaryDirectory() as td:
            store=c.ArtifactStore(Path(td)/"out")
            with mock.patch.object(w.threading,"Thread",NoThread):guard=w.Guard(store,seconds=.001)
            calls=[]
            api=types.SimpleNamespace(terminate=lambda h:calls.append(h),close=lambda h:None)
            guard.deadline_handles=[(api,123)]
            guard._hard_watch(0)
            self.assertEqual(calls,[123]);self.assertTrue(guard.hard_fired)
            self.assertEqual(c.read_json(store.root/"hard-deadline.json")["reason"],"hard-deadline")
            guard._stop_threads()


class SyntheticFullPipeline(unittest.TestCase):
    """Actual Python pipeline; fake subprocess + WinAPI ONLY. No performance evidence."""
    @classmethod
    def setUpClass(cls):
        cls.temp=tempfile.TemporaryDirectory();cls.root=Path(cls.temp.name)
        cls.repo=cls.root/"repo";cls.repo.mkdir()
        cls.manifest=fake.overlay(cls.root/"overlay")
        cls.args=argparse.Namespace(repo=str(cls.repo),base=c.BASE,candidate=fake.CANDIDATE,
            overlay_dir=str(cls.root/"overlay"),overlay_manifest=str(cls.manifest),output=str(cls.root/"run"))
        fake.fake_build(cls.args)
        cls.api=fake.FakeAPI()
        with mock.patch.object(w,"WinAPI",return_value=cls.api),mock.patch.object(w,"verify_private_directory",return_value={}),mock.patch.object(runner,"host_windows",return_value=True),mock.patch.object(runner.platform,"system",return_value="Windows"):
            cls.measured=runner.measure(cls.args)
        cls.build=c.read_json(Path(cls.args.output)/"build.json",128*c.MIB)
        cls.results=Path(cls.args.output)/"results"
    @classmethod
    def tearDownClass(cls):cls.temp.cleanup()
    def test_build_measure_verify_consumer_and_readonly(self):
        before=b.inventory(Path(self.args.output))
        result=v.verify(self.args)
        self.assertEqual(result["timing_rows"],1728);self.assertEqual(result["joint_cells"],432)
        self.assertEqual(result["allocation_rows"],72);self.assertEqual(result["sessions"],43)
        self.assertEqual(before,b.inventory(Path(self.args.output)))
        self.assertTrue(all(not job["members"] for job in self.api.jobs.values()))
    def mutate_artifact(self,name,mutate,match=None):
        path=self.results/name;original=path.read_bytes()
        try:
            if name.endswith(".jsonl"):
                values=[c.strict_json(line) for line in original.splitlines()];mutate(values)
                path.write_bytes(b"".join(c.compact(value)+b"\n" for value in values))
            else:
                value=c.strict_json(original);mutate(value);path.write_bytes(c.compact(value)+b"\n")
            if match:
                with self.assertRaisesRegex(c.Invalid,match):v.verify_results(self.results,self.build)
            else:
                with self.assertRaises(c.Invalid):v.verify_results(self.results,self.build)
        finally:path.write_bytes(original)
    def test_negative_missing_row_and_wrong_order(self):
        self.mutate_artifact("rows.jsonl",lambda rows:rows.pop(),"incomplete timing")
        self.mutate_artifact("rows.jsonl",lambda rows:rows[0].update(launch_position=2),"schedule mismatch")
    def test_negative_duplicate_response_and_hash_oracle(self):
        self.mutate_artifact("events.jsonl",lambda events:events[1].update(event_id=1),"event sequence")
        def mutate(events):
            event=next(e for e in events if e["role"]=="timing")
            event["response"]["result_sha256"]="f"*64
        self.mutate_artifact("events.jsonl",mutate,"oracle/output drift")
    def test_negative_iters_peer_cycles_and_instrumented_timing(self):
        def wrong(events):
            e=next(e for e in events if e["role"]=="timing")
            for obj in (e["request"],e["response"]):obj["iterations"]=1
            e["response"]["tool_calls"]=c.CALLS[e["request"]["case"]]
        self.mutate_artifact("events.jsonl",wrong,"frozen iteration")
        self.mutate_artifact("rows.jsonl",lambda rows:rows[0].update(peer_cycles=999),"peer cycle mismatch")
        self.mutate_artifact("events.jsonl",lambda events:next(e for e in events if e["role"]=="timing").update(mode="alloc"))
    def test_negative_allocator_call_counts_and_balance(self):
        def imbalance(events):next(e for e in events if e["role"]=="allocation")["response"]["alloc"]["after_drop_live_bytes"]=0
        def calls(events):next(e for e in events if e["role"]=="timing")["response"]["tool_calls"]=0
        self.mutate_artifact("events.jsonl",imbalance,"allocation imbalance")
        self.mutate_artifact("events.jsonl",calls,"observed tool calls")
    def test_negative_close_cleanup_secondlist_and_summary(self):
        self.mutate_artifact("cleanup.jsonl",lambda rows:rows[0].update(final_members=[1]),"cleanup failure")
        self.mutate_artifact("peer-evidence.json",lambda value:value["sessions"][0].update(tools_list=1),"native observed counters")
        self.mutate_artifact("summary.json",lambda value:value.update(timing_rows=0),"summary recomputation")
        def no_close(events):next(e for e in events if e["request"]["op"]=="close")["response"]["diagnostics"]={}
        self.mutate_artifact("events.jsonl",no_close,"close lifecycle")
    def test_negative_consistent_forgery_cannot_replace_reviewed_oracle(self):
        def forge(events):
            for event in events:
                if event["request"]["op"] in ("warm","time","alloc","oracle"):
                    event["response"]["result_sha256"]="e"*64
        self.mutate_artifact("events.jsonl",forge,"source-bound literal")
    def test_negative_noop_corroborating_cycles_and_allocation_reps(self):
        def no_clock(events):next(e for e in events if e["request"]["op"]=="ping")["response"]["diagnostics"]={}
        def bad_cycles(events):
            e=next(e for e in events if e["role"]=="timing")
            e["response"]["worker_cycles"]=e["worker_process_cycles_after"]-e["worker_process_cycles_before"]+1
        self.mutate_artifact("events.jsonl",no_clock,"no-op clock")
        self.mutate_artifact("events.jsonl",bad_cycles,"inner cycles exceed")
        self.mutate_artifact("allocations.jsonl",lambda rows:rows.pop(),"three allocation reps")
    def test_each_fake_peer_has_hard_limit_before_creation_continue(self):
        peers=[pid for pid,p in self.api.procs.items() if "root" in p]
        self.assertEqual(len(peers),86)
        for pid in peers:
            continued=next(i for i,value in enumerate(self.api.order)
                if value[:3]==("debug-continue",pid,3))
            assignments=[i for i,value in enumerate(self.api.order) if value==("assigned",pid)]
            self.assertEqual(len(assignments),2)
            self.assertLess(max(assignments),continued)
    def test_case_summary_never_claims_aggregate_speedup(self):
        summary=c.read_json(self.results/"summary.json")
        self.assertEqual(set(summary["cases"]),set(c.CASES))
        self.assertNotIn("overall_speedup",summary)
        for case in summary["cases"].values():
            self.assertEqual(case["mechanism_decision"],"partial-unresolved")
            for pass_value in case["passes"].values():
                self.assertEqual(pass_value["worker_cycles"]["resolution"]["direction"],"unresolved")
                self.assertEqual(pass_value["worker_cycles"]["paired_candidate_minus_b0"]["median"],0)

    def test_negative_deadline_caps_source_binary(self):
        self.mutate_artifact("run.json",lambda value:value["monitor"].update(elapsed_s=116),"deadline/monitor")
        self.mutate_artifact("run.json",lambda value:value["limits"].update(deadline_s=120),"status/limits")
        exe=Path(self.args.output)/self.build["executables"]["control-time"]["path"];old=exe.read_bytes()
        try:
            exe.write_bytes(b"tampered binary")
            with self.assertRaisesRegex(c.Invalid,"executable hash"):v.verify(self.args)
        finally:exe.write_bytes(old)


if __name__=="__main__":unittest.main()
