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
        self.assertEqual(c.calibration_iterations("W3",1,4*c.MIB),4)
        self.assertEqual(c.calibration_iterations("W1",10_000_000,32768),1)
        self.assertEqual(c.calibration_iterations("W1",100_000,32768),50)
        with self.assertRaises(c.Invalid):c.calibration_iterations("W1",0,32768)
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

class BuildMechanisms(unittest.TestCase):
    def test_fixture_preserves_frozen_worker_contracts(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "overlay"
            manifest = fake.overlay(root)
            for name in (fake.MODELS, fake.GOLD):
                with self.subTest(name=name):
                    self.assertEqual(c.read_json(root / name), c.read_json(fake.REPO / name))
            with self.subTest(name="all overlay bytes"):
                self.assertEqual(c.read_json(manifest), c.read_json(fake.REPO / fake.MANIFEST))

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
            value=c.read_json(manifest);source=root/fake.GOLD
            resource=c.read_json(source);del resource["cases"]["W6"]
            source.write_bytes(c.compact(resource))
            next(i for i in value["files"] if i["path"]==fake.GOLD)["sha256"]=c.file_hash(source)
            manifest.write_bytes(c.compact(value))
            with self.assertRaisesRegex(c.Invalid,"golden|eight|cases|resource"):b.load_overlay(root,manifest)


class ProtocolMechanisms(unittest.TestCase):
    def test_live_and_replayed_launch_evidence_agree_on_exact_drive_spellings(self):
        from pathlib import PureWindowsPath

        prefix = "\\\\?\\"
        files = {"eof.seen": b"EOF", "wire.jsonl": fake.requests(1)}
        # A Windows resolver may preserve either field's extended prefix.
        class Drive(PureWindowsPath):
            def resolve(self, *, strict=False):
                return self

            def samefile(self, other):
                return str(self).removeprefix(prefix) == str(other)

            def open(self, mode):
                return io.BytesIO(files[self.name])

            def lstat(self):
                return types.SimpleNamespace(st_size=len(files[self.name]), st_mode=0o100600, st_nlink=1)

        root = Drive(r"C:\owned space\雪\mercury-cua-perf-00000000-0000-4000-8000-000000000001")
        exe = root / c.PEER_NAME
        _, table = fake.resources()
        sources = {name: dict(pristine={c.MCP: c.digest(blobs[c.MCP])},
                              overlaid={c.MCP: c.digest(blobs[c.MCP])})
                   for name, blobs in fake.archive_sources().items()}
        run = runner.Measurement.__new__(runner.Measurement)
        run.build = dict(sources=sources, source_contracts=table)
        active = dict(home=root.parent, request=dict(iterations=1))
        def read(launch):
            files["launch.json"] = fake.encoded(launch)
            with mock.patch.object(runner, "Path", Drive):
                return run.read_transcript(root, active)["launch_sha256"]

        for arm in ("B0", "B1", "C"):
            run.home_sessions = {root.parent: "timing:0:" + arm}
            argv = ["mcp", "--legacy-mcp"] if arm == "C" else ["mcp"]
            expected = set()
            for left, right in itertools.product(("", prefix), repeat=2):
                launch = dict(args=argv, cwd=left + str(root), executable=right + str(exe),
                              environment_names=[])
                digest = c.digest(fake.encoded(launch))
                expected.add(digest)
                with self.subTest(arm=arm, cwd=left, exe=right):
                    try:
                        self.assertEqual(read(launch), digest)
                    except c.Invalid as error:
                        self.fail(f"owned Windows spelling rejected: {error}")
            self.assertEqual(set(v.launch_digests(exe, argv)), expected)
            plain = dict(launch, cwd=str(root), executable=str(exe))
            for key, value in (("args", []), ("environment_names", ["PATH"]), ("cwd", str(root.parent)),
                               ("cwd", str(root).lower()), ("cwd", str(root) + "\\."),
                               ("executable", str(root / "other.exe")), ("executable", prefix * 2 + str(exe)),
                               ("executable", str(exe) + " ")):
                with self.subTest(arm=arm, field=key, value=value), self.assertRaisesRegex(c.Invalid, "native launch binding"):
                    read(dict(plain, **{key: value}))
            with mock.patch.object(Drive, "samefile", return_value=False), self.assertRaises(c.Invalid):
                read(launch)
            with mock.patch.object(Drive, "resolve", return_value=root.parent), self.assertRaises(c.Invalid):
                read(launch)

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


    def test_oracle_measures_eight_not_zero(self):
        request=dict(id=101,op="oracle",case="W6",iterations=1)
        good=dict(request,ok=True,oracle=True,tool_calls=8,elapsed_ns=0,worker_cycles=0,
            input_sha256="0"*64,result_sha256="1"*64)
        c.response(request,good)
        with self.assertRaisesRegex(c.Invalid,"observed tool calls"):
            c.response(request,dict(good,tool_calls=0))

    def test_compact_response_required_before_hashing(self):
        with tempfile.TemporaryDirectory() as td:
            raw=c.PREFIX+b'{"id": 1}\n'
            pump=runner.LinePump(io.BytesIO(raw),"stdout","synthetic",c.ArtifactStore(Path(td)/"out"))
            with self.assertRaisesRegex(c.Invalid,"compact response"):
                pump.get(types.SimpleNamespace(check=lambda:None))

    def test_unregistered_static_names_never_free(self):
        for name in ("unexpected.exe","peer.script","reply.template"):
            with self.subTest(name=name),tempfile.TemporaryDirectory() as td:
                root=Path(td);m=object.__new__(runner.Measurement)
                m.private=root/"private";m.private.mkdir();m.peer=root/"real.exe"
                m.peer.write_bytes(b"x"*c.MIB);m.inputs={};m.active=None;m.home_sessions={}
                m.store=c.ArtifactStore(root/"out");m.store.external_size=m.private_output_bytes
                for i in range(9):
                    d=m.private/str(i);d.mkdir();(d/name).write_bytes(b"x"*c.MIB)
                with self.assertRaisesRegex(c.Invalid,"private|artifact cap"):
                    m.store.check()


    def test_canonical_response_order_and_digest_witness(self):
        # Compact is not synonymous with sorted. The native serde feature
        # set may preserve insertion order; the exact bytes must survive.
        raw=b'{"op":"ping","id":1}'
        with tempfile.TemporaryDirectory() as td:
            store=c.ArtifactStore(Path(td)/"out");path=store.root/"events.jsonl"
            pump=runner.LinePump(io.BytesIO(c.PREFIX+raw+b"\n"),"stdout","synthetic",store)
            guard=types.SimpleNamespace(check=lambda:None);marked=pump.get(guard)
            self.assertIsNone(pump.get(guard));pump.finish(guard)
            store.append("events.jsonl",dict(response=marked))
            self.assertEqual(path.read_bytes(),b'{"response":'+raw+b'}\n')
            self.assertEqual(c.wire_bytes(v.jsonl(path)[0]["response"]),raw)
            path.write_bytes(b'{"response":{"op": "ping","id":1}}\n')
            with self.assertRaisesRegex(c.Invalid,"compact event"):v.jsonl(path)

    def test_only_registered_result_names_in_live_public_tree(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td);peer=root/"peer.exe";peer.write_bytes(b"synthetic-not-executable")
            args=types.SimpleNamespace(output=td)
            with mock.patch.object(w,"WinAPI",return_value=types.SimpleNamespace(affinity=lambda:3)):
                m=runner.Measurement(args,dict(peer=dict(path=peer.name)),guard_factory=lambda *a,**k:None)
            m.store.check()
            (m.store.root/"unknown.json").write_bytes(b"unexpected")
            with self.assertRaisesRegex(c.Invalid,"unexpected public"):m.store.check()

    def test_authored_ping_without_builder(self):
        gold,table=fake.resources();self.assertEqual(len(gold),8)
        self.assertEqual(gold["W3"]["binding_count"],4096)
        self.assertEqual(gold["T2"]["result_sha256"],"b59036f2cc1dab47d13efab95e5e119efabbad5d3d1747f4363ce5f2c552b03d")
        self.assertEqual(gold["W6"]["tool_calls"],8)
        for row in table["models"]:
            model=row["expected"];cases={k:fake.metadata(gold,model,k) for k in gold}
            ping=dict(fixture=cases["W1"],cases=cases,allocation_instrumented=False,
                native_session_scope=fake.SCOPE,noop=dict(iterations=1,elapsed_ns=1,worker_cycles=1))
            self.assertEqual(c.ping_cases(ping,gold,model,"time"),cases)
            for key,val in (("max_iterations",64),("pool_charge_bytes",0),("pool_charge_bytes",16777217),
                            ("fixture_sha256","1"*64),("input_bytes",7),("source_transition_model",{})):
                tamper=copy.deepcopy(ping);tamper["cases"]["W3"][key]=val
                with self.assertRaises(c.Invalid):c.ping_cases(tamper,gold,model,"time")
            for key in ("T1","T2"):
                tamper=copy.deepcopy(ping);del tamper["cases"][key]["native_inputs"]
                with self.assertRaises(c.Invalid):c.ping_cases(tamper,gold,model,"time")
            tamper=copy.deepcopy(ping);del tamper["cases"]["W5"]
            with self.assertRaises(c.Invalid):c.ping_cases(tamper,gold,model,"time")

    def test_static_registration_hash_full_path_and_precharge(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td);m=object.__new__(runner.Measurement)
            m.private=root/"private";home=m.private/"calibration-B0";home.mkdir(parents=True)
            m.store=c.ArtifactStore(root/"results");m.store.external_size=m.private_output_bytes
            m.peer=root/"real.exe";m.peer.write_bytes(b"synthetic input")
            gold,_=fake.resources();m.build={"goldens":gold,"peer":dict(fake.receipt(m.peer.read_bytes()),
                path="static/inputs/native-peer.exe"),"static_sizes":{"inputs/native-peer.exe":m.peer.stat().st_size}}
            m.home_sessions={home.resolve():"calibration:B0"};m.instances=set();m.inputs={};m.active=None
            root=home/"mercury-cua-perf-aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";root.mkdir()
            exe=root/"mercury-mcp-peer.exe";exe.write_bytes(m.peer.read_bytes())
            for name,data in fake.static_inputs("T1").items():(root/name).write_bytes(data)
            job=object();m.begin_command(job,home,dict(id=10,op="oracle",case="T1",iterations=1),worker_pid=101)
            before=sum(p.stat().st_size for p in root.iterdir());self.assertEqual(m.store.size(),before)
            m.register_peer(job,111,dict(image=str(exe),created=100,parent_pid=101))
            self.assertEqual(m.store.size(),0);self.assertGreaterEqual(m.store.peak,before)
            with self.assertRaises(c.Invalid):m.register_peer(job,111,dict(image=str(exe),created=100,parent_pid=101))
            for target in (exe,root/"peer.script",root/"reply.template"):
                saved=target.read_bytes();target.write_bytes(b"!"+saved[1:])
                with self.assertRaisesRegex(c.Invalid,"static input"):m.store.size()
                target.write_bytes(saved)
            (home/"reply.template").write_bytes((root/"reply.template").read_bytes())
            with self.assertRaisesRegex(c.Invalid,"private"):m.store.size()

    def _at_exit(self, td, case):
        # Use the real store and registration callback; no sampler thread or
        # synchronized fake-worker disposal can fill in a missed EXIT charge.
        m=object.__new__(runner.Measurement)
        base=Path(td).resolve();m.private=base/"private";home=m.private/"calibration-B0"
        root=home/"mercury-cua-perf-aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        root.mkdir(parents=True)
        m.home_sessions={home:"calibration:B0"};m.instances=set();m.inputs={};m.active=None
        m.store=c.ArtifactStore(base/"results");m.store.external_size=m.private_output_bytes
        public=b"unrelated history\n";(m.store.root/"events.jsonl").write_bytes(public)
        gold,table=fake.resources();image=b"synthetic input";exe=root/c.PEER_NAME
        sources={name:dict(pristine={c.MCP:c.digest(blobs[c.MCP])},
                           overlaid={c.MCP:c.digest(blobs[c.MCP])})
                 for name,blobs in fake.archive_sources().items()}
        m.build=dict(goldens=gold,source_contracts=table,sources=sources,
                     peer=dict(fake.receipt(image),path="static/inputs/native-peer.exe"),
                     static_sizes={"inputs/native-peer.exe":len(image)})
        exe.write_bytes(image)
        for name,data in fake.static_inputs(case).items():(root/name).write_bytes(data)
        owner=types.SimpleNamespace(registered={111},on_exit=m.peer_exiting)
        m.begin_command(owner,home,dict(id=10,op="oracle",case=case,iterations=1),worker_pid=101)
        m.register_peer(owner,111,dict(image=str(exe),created=100,parent_pid=101))
        launch=dict(args=["mcp"],cwd=str(root),executable=str(exe),environment_names=[])
        (root/"launch.json").write_bytes(fake.encoded(launch))
        (root/"wire.jsonl").write_bytes(fake.requests(1));(root/"eof.seen").write_bytes(b"EOF")
        combined=m.store.reserve+len(public)+sum(p.stat().st_size for p in root.iterdir())
        self.assertEqual(len(m.inputs),3);self.assertLess(m.store.peak,combined)
        broker=object.__new__(w.OwnedJob.ReceiptBroker)
        broker.api=mock.Mock();broker.owner=owner;broker.active={111};broker.job=object()
        broker.errors=[];broker.error=None
        return m,broker,root,combined

    def test_exit_charges_all_six_files_before_continuation_without_a_monitor_tick(self):
        for case,short,kill_fails in itertools.product(("T1","T2"),(0,1),(False,True)):
            if kill_fails and not short:continue
            with self.subTest(case=case,short=short,kill_fails=kill_fails), tempfile.TemporaryDirectory() as td:
                m,broker,root,total=self._at_exit(td,case);m.store.cap=total-short
                peer=m.active["peers"][0];observed=[]
                def continued(event,status):
                    observed.append((m.store.peak,dict(m.inputs),"exit" in peer,broker.api.terminate.called))
                    # Rust can unlink immediately, without consulting Python's lock.
                    for p in root.iterdir():p.unlink()
                    root.rmdir()
                broker.api.debug_continue.side_effect=continued
                event=types.SimpleNamespace(dwDebugEventCode=5,dwProcessId=111)
                if kill_fails:broker.api.terminate.side_effect=OSError("kill refused")
                try:broker._dispatch(event)
                except OSError as exc:
                    self.assertTrue(kill_fails);self.assertEqual(str(exc),"kill refused")
                self.assertEqual(broker.owner.registered,set())
                self.assertEqual(m.store.peak,total,"EXIT missed combined private bytes")
                self.assertFalse(m.inputs)
                if short:
                    self.assertIsInstance(broker.error,c.Invalid);self.assertEqual(str(broker.error),"artifact cap")
                    broker.api.terminate.assert_called_once_with(broker.job);self.assertNotIn("exit",peer)
                else:
                    self.assertIsNone(broker.error);broker.api.terminate.assert_not_called()
                    self.assertTrue(peer["exit"]["eof"])
                self.assertEqual(observed,[] if kill_fails else [(total,{},not short,bool(short))])
                self.assertEqual(root.exists(),kill_fails)

    def test_exit_requires_an_intact_charge_even_after_transcript_validation(self):
        for omission in ("home","peer","wire.jsonl"):
            with self.subTest(omission=omission), tempfile.TemporaryDirectory() as td:
                m,broker,root,_=self._at_exit(td,"T1");listing=Path.iterdir
                def omit(path):
                    entries=list(listing(path))
                    if not m.inputs:
                        if omission=="home" and path==m.private:return iter(())
                        if omission=="peer" and path==root.parent:return iter(())
                        if path==root:entries=[p for p in entries if p.name!=omission]
                    return iter(entries)
                with mock.patch.object(Path,"iterdir",omit), self.assertRaisesRegex(c.Invalid,"incomplete private exit charge"):
                    m.peer_exiting(broker.owner,111)
                self.assertNotIn("exit",m.active["peers"][0]);self.assertFalse(m.inputs)

    def test_interrupted_listing_requires_the_retired_directory_to_be_gone(self):
        with tempfile.TemporaryDirectory() as td:
            m,broker,root,_=self._at_exit(td,"T1");m.peer_exiting(broker.owner,111)
            listing=Path.iterdir
            def interrupted(path):
                if path==root:raise FileNotFoundError("partial listing")
                return listing(path)
            with mock.patch.object(Path,"iterdir",interrupted), self.assertRaisesRegex(c.Invalid,"incomplete retired listing"):
                m.store.size()
            for file in root.iterdir():file.unlink()
            root.rmdir();self.assertEqual(m.store.size(),(m.store.root/"events.jsonl").stat().st_size)

    def test_retired_fixture_disposal_waits_for_the_directory_sample(self):
        from concurrent.futures import ThreadPoolExecutor

        with tempfile.TemporaryDirectory() as td:
            base=Path(td).resolve();home=base/"worker";home.mkdir()
            source=base/"synthetic.exe";source.write_bytes(b"synthetic")
            store=c.ArtifactStore(base/"results");api=fake.FakeAPI();api.store=store
            worker=api.new();job=api.job(1,1,1)
            api.procs[worker]=dict(env={"TMP":str(home),"MERCURY_MCP_NATIVE_PEER":str(source)},
                                   model=api.models[True],job=job,peers={})
            original=api.debug_send;remove=fake.shutil.rmtree
            ready=threading.Event();resume=threading.Event();attempt=threading.Event()
            order=[];lock=store.lock
            class Lock:
                def __enter__(self):
                    order.append("lock");attempt.set();lock.acquire()
                def __exit__(self,*args):lock.release()
            store.lock=Lock()
            def send(pid,kind):
                original(pid,kind)
                if kind==3:api.continued[pid].set()
                if kind==5:
                    ready.set()
                    if not resume.wait(3):raise AssertionError("monitor did not enumerate")
                    api.retired[pid].set()
            def delete(path):
                order.append("remove");attempt.set();return remove(path)
            def sample():
                size=sum(f.lstat().st_size for root in home.iterdir() for f in root.iterdir())
                order.append("charge")
                return size
            store.external_size=sample
            with (mock.patch.object(api,"debug_send",send),
                  mock.patch.object(fake.shutil,"rmtree",delete),
                  ThreadPoolExecutor(max_workers=1) as pool):
                with lock:
                    result=pool.submit(api.peer,worker,"T1",1)
                    self.assertTrue(ready.wait(2))
                    root,=home.iterdir();entries=list(root.iterdir())
                    resume.set();self.assertTrue(attempt.wait(2))
                    self.assertEqual(order,["lock"],"removal raced the monitor's pending lstat")
                    charge=sum(f.lstat().st_size for f in entries)
                self.assertTrue(result.result(timeout=3)["eof"])
            self.assertGreater(charge,0)
            self.assertEqual(store.peak,store.reserve+charge)
            self.assertLess(order.index("charge"),order.index("remove"))
            self.assertEqual(list(home.iterdir()),[])

    def test_retired_peer_unlink_does_not_hide_surviving_charge(self):
        from concurrent.futures import ThreadPoolExecutor

        def node(name,mode,size=0):
            path=mock.Mock();path.name=name
            path.lstat.return_value=types.SimpleNamespace(st_mode=mode,st_nlink=1,st_size=size)
            return path
        m=object.__new__(runner.Measurement)
        m.private=node("private",0o040700);home=node("worker",0o040700)
        root=node("mercury-cua-perf-aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",0o040700)
        gone=node("eof.seen",0o100600,3);live=node("peer.script",0o100600,7)
        m.private.iterdir.return_value=[home];home.iterdir.return_value=[root]
        m.home_sessions={home:"worker"};m.inputs={}
        peer=dict(root=root,exit=dict(eof=True))
        m.active=dict(home=home,request=dict(case="T1",op="time"),peers=[peer],observed=set())
        gate=threading.Barrier(2,timeout=5)
        def listing():
            entries=[gone,live]
            gate.wait();gate.wait()  # unlink after enumeration, before the first lstat
            return iter(entries)
        def dispose():
            gate.wait();gone.lstat.side_effect=FileNotFoundError;gate.wait()
        root.iterdir.side_effect=listing
        with ThreadPoolExecutor(max_workers=1) as pool:
            done=pool.submit(dispose)
            charge=m.private_output_bytes()
            done.result()
        self.assertEqual(charge,7)
        root.iterdir.side_effect=None;root.iterdir.return_value=[gone,live]
        del peer["exit"]
        with self.assertRaisesRegex(c.Invalid,"unexpected private file disappearance"):
            m.private_output_bytes()

    def test_reparse_even_when_privately_named(self):
        with tempfile.TemporaryDirectory() as td:
            m=object.__new__(runner.Measurement);m.private=Path(td);m.home_sessions={};m.inputs={};m.active=None
            home=m.private/"worker";home.mkdir();m.home_sessions[home.resolve()]="worker"
            real=Path.lstat
            def reparse(path):
                if path==home:return types.SimpleNamespace(st_file_attributes=0x400,st_mode=0o040700)
                return real(path)
            with mock.patch.object(Path,"lstat",reparse):
                with self.assertRaisesRegex(c.Invalid,"reparse"):m.private_output_bytes()


class NoThread:
    def __init__(self,*a,**kw):pass
    def start(self):pass
    def join(self,**kw):pass
    def is_alive(self):return False


class SupervisorMechanisms(unittest.TestCase):
    def test_monitor_origin_survives_a_cross_thread_failure_without_private_text(self):
        for error in (c.Invalid("private-marker"), PermissionError(13, "private-marker")):
            with self.subTest(kind=type(error).__name__), tempfile.TemporaryDirectory() as td:
                store=c.ArtifactStore(Path(td)/"results")
                with mock.patch.object(w.threading,"Thread",NoThread):
                    guard=w.Guard(store)
                guard.phase_start("timing",80)
                guard.context={"event_id":17,"request":{"op":"time","case":"T1"}}
                guard.stop.wait=mock.Mock(side_effect=[False,True])
                with mock.patch.object(store,"external_size",side_effect=error):
                    guard._watch()
                guard.abort("already-failed")
                reason="monitor-fault:"+type(error).__name__
                with self.assertRaises(c.Invalid) as raised:
                    guard.check()
                self.assertEqual(str(raised.exception),reason)
                saved=c.read_json(store.root/"failure.json")
                self.assertEqual(saved["reason"],reason)
                origin=saved.get("monitor_origin",{})
                self.assertEqual(origin.get("phase"),"timing")
                self.assertEqual(origin["event_id"],17)
                self.assertEqual(origin["errno"],getattr(error,"errno",None))
                self.assertRegex(origin["site"],r"^common:[0-9]+$")
                notes="".join(getattr(raised.exception,"__notes__",()))
                self.assertIn(origin["site"],notes)
                self.assertNotIn("private-marker",notes+str(saved))
                self.assertNotIn(str(store.root),notes+str(saved))

    def test_timing_peer_requires_calling_worker_as_immediate_parent(self):
        with tempfile.TemporaryDirectory() as td:
            api=fake.FakeAPI();base=Path(td).resolve()
            def image(name):
                path=base/name;path.parent.mkdir(parents=True,exist_ok=True)
                path.write_bytes(b"synthetic")
                return dict(path=name,**fake.receipt(path.read_bytes()))
            peer=image("static/inputs/native-peer.exe")
            build=dict(goldens=api.gold,peer=peer,static_sizes={"inputs/native-peer.exe":peer["bytes"]},
                       executables={key+"-time":image(key+"-time.exe") for key in ("baseline","control","candidate")})
            def model(build,arm):return dict(expected=api.models[arm!="C"])
            with mock.patch.object(w,"WinAPI",return_value=api), mock.patch.object(runner,"source_row",model):
                # Real broker and callbacks, fake pipes, no racing watchdog.
                with mock.patch.object(w.threading,"Thread",NoThread):
                    run=runner.Measurement(types.SimpleNamespace(output=str(base)),build)
                api.store=run.store
                try:
                    job,workers=run.group(c.ARMS,"time","timing:1:0")
                    b0,b1=workers["B0"],workers["B1"]
                    good=b0.call("time","T1",role="timing")
                    self.assertEqual(good["worker_pid"],b0.pid)
                    self.assertGreater(good["peer_cycles_after"],good["peer_cycles_before"])
                    # B0 still receives the command. Only the launcher changes:
                    # same Job, identical control binary, B0 home and T1 inputs.
                    launch=api.peer
                    def sibling(pid,case,n):
                        self.assertEqual(pid,b0.pid)
                        return launch(b1.pid,case,n)
                    with (mock.patch.dict(api.procs[b1.pid]["env"],TMP=str(b0.home),TEMP=str(b0.home)),
                          mock.patch.object(api,"peer",sibling),
                          self.assertRaisesRegex(AssertionError,"creation gate rejected synthetic peer")):
                        b0.call("time","T1",role="timing")
                    self.assertIsInstance(job.debugger.error,c.Invalid)
                    self.assertRegex(str(job.debugger.error),"native peer parent")
                    bad=job.debug_failure["pid"]
                    self.assertEqual(api.procs[bad]["root"].parent,b0.home)
                    self.assertLess(api.order.index(("terminated",job.job)),
                                    api.order.index(("debug-continue",bad,3,0x10002)))
                    self.assertNotIn(bad,job.claimed)
                    self.assertFalse(run.inputs or run.active["peers"])
                    self.assertEqual(len(run.peer_traces),1)
                finally:
                    run.guard.abort("test cleanup")
                    for reader in run.readers:
                        reader.thread.join(timeout=2)
                        self.assertFalse(reader.thread.is_alive())

    def test_failed_ping_drains_footer_before_artifact_cleanup(self):
        with tempfile.TemporaryDirectory() as td:
            home=Path(td).resolve();exe=home/"baseline-time.exe";exe.write_bytes(b"synthetic")
            build=dict(peer=dict(path=exe.name,sha256=c.file_hash(exe)),
                       executables={"baseline-time":dict(path=exe.name,sha256=c.file_hash(exe))})
            api=fake.FakeAPI();args=types.SimpleNamespace(output=str(home))
            pending=threading.Event();release=threading.Event();finished=threading.Event()
            emit=runner.LinePump._emit;join=threading.Thread.join
            pumps=[]
            def delay(pump,line):
                if line==b"ok":
                    pumps.append(pump.thread);pending.set()
                    if not release.wait(3):raise AssertionError("missing release")
                    emit(pump,line);finished.set();return
                emit(pump,line)
            def tracked_join(thread,*args,**kwargs):
                if thread in pumps:release.set()
                return join(thread,*args,**kwargs)
            def fail_ping(worker,*args):
                # Deliver EOF and stall the real stdout reader before its final append.
                worker.streams[0].close()
                self.assertTrue(pending.wait(2))
                raise c.Invalid("failed handshake")
            with (mock.patch.object(w,"WinAPI",return_value=api),
                  mock.patch.object(runner,"source_row",return_value={"expected":{}}),
                  mock.patch.object(runner.Worker,"call",fail_ping),
                  mock.patch.object(runner.LinePump,"_emit",delay),
                  mock.patch.object(threading.Thread,"join",tracked_join)):
                run=runner.Measurement(args,build)
                try:
                    with self.assertRaisesRegex(c.Invalid,"failed handshake") as failed:
                        run.group(("B0",),"time","calibration")
                    run.abort(failed.exception)
                    self.assertTrue(finished.is_set(),"abort returned before the footer write")
                    self.assertFalse(pumps[0].is_alive())
                    self.assertFalse(any(j["members"] for j in api.jobs.values()))
                finally:
                    release.set()
                    for thread in pumps:join(thread,timeout=2)
                    if not run.guard.stop.is_set():run.guard.abort("test cleanup")

    def test_calibration_rejects_close_already_read_with_t2(self):
        api = fake.FakeAPI()
        dispatch, pair = api.request, []
        close = dict(id=26, op="close", case="W1", iterations=1)

        def request(pid, cmd):
            if cmd == close:
                return  # Ignore the actual close. Input.close still emits footer and EOF.
            if cmd["id"] != 25:
                return dispatch(pid, cmd)
            self.assertEqual(cmd, dict(id=25, op="time", case="T2", iterations=1))
            # The ordinary fake computes the exact lifecycle digest over #1-25.
            out = api.procs[pid]["out"]
            with mock.patch.object(out, "send", pair.append):
                dispatch(pid, cmd)
                dispatch(pid, close)
            out.send(b"".join(pair))  # One read, independent of thread scheduling.

        api.request = request
        with (tempfile.TemporaryDirectory() as td,
              mock.patch.object(w, "WinAPI", return_value=api),
              mock.patch.object(runner, "source_row", return_value={"expected": api.models[True]})):
            exe = Path(td)/"static"/"baseline-time.exe"
            exe.parent.mkdir()
            exe.write_bytes(b"synthetic")
            image = dict(path="static/" + exe.name, sha256=c.file_hash(exe))
            build = dict(peer=image, executables={"baseline-time": image}, goldens=api.gold,
                         static_sizes={exe.name: exe.stat().st_size})
            run = runner.Measurement(types.SimpleNamespace(output=td), build)
            api.store = run.store
            try:
                with self.assertRaisesRegex(c.Invalid, "premature marked response"):
                    run.phase("calibration", 5, run.calibrate)
                failed = c.read_json(run.store.root/"failure-event.json")
                self.assertEqual(failed["request"], close)
                reply = c.strict_json(pair[1].strip().removeprefix(c.PREFIX))
                self.assertEqual(failed["marked_response_sha256"], c.digest(c.compact(reply)))
                self.assertEqual(list(run.events), list(range(1, 26)))
            finally:
                run.abort(c.Invalid("synthetic close"))
            self.assertFalse(run.readers)
            self.assertFalse(any(j["members"] for j in api.jobs.values()))

    def test_publication_uses_remaining_global_time_not_completed_diagnostics(self):
        # Drive the real phase transition and deadline checks; stop at the
        # first publication rather than inventing a successful result set.
        class Published(Exception):
            pass
        for publication, expected in ((10.01, None), (115.01, "hard-deadline")):
            with self.subTest(publication=publication):
                now = [0.0]
                store = mock.Mock()
                with mock.patch.object(w.threading, "Thread", NoThread):
                    guard = w.Guard(store, clock=lambda: now[0])
                run = object.__new__(runner.Measurement)
                run.guard, run.store, run.inventory = guard, store, object()
                run.phases = {}
                run.calibrate = run.timing = run.allocate = lambda: None
                run.diagnose = lambda: now.__setitem__(0, 9.99)
                run.peer_traces = run.instances = range(552)
                run.private_inventory = []
                run.build = {"peer": {"sha256": "1" * 64}}
                run.abort = mock.Mock()
                def write(name, value):
                    self.assertEqual(name, "peer-evidence.json")
                    now[0] = publication
                    guard.check()
                    raise Published()
                store.put.side_effect = write
                try:
                    run.execute()
                except Published:
                    failure = None
                except c.Invalid as exc:
                    failure = str(exc)
                else:
                    self.fail("publication never exercised")
                self.assertEqual(failure, expected)
                self.assertEqual(guard.reason, expected)
                self.assertEqual(guard.deadline, 115)
                self.assertEqual(guard.phase, "finalize")
                self.assertEqual(run.phases["diagnostics"], 9.99)
                store.put.assert_called_once()

    def test_phase_uses_the_watchdog_clock_even_when_system_ticks_stand_still(self):
        # On Windows Python 3.12 the system tick can outlast a whole request.
        now = [10.0]
        measurement = object.__new__(runner.Measurement)
        measurement.phases = {}
        measurement.guard = types.SimpleNamespace(
            clock=lambda: now[0], phase_start=mock.Mock(), check=mock.Mock())
        def advance():
            now[0] += 0.000125
        with mock.patch.object(runner, "time", types.SimpleNamespace(monotonic=lambda: 4.0)):
            measurement.phase("timing", 80, advance)
        self.assertAlmostEqual(measurement.phases["timing"], 0.000125, places=10)
        measurement.guard.phase_start.assert_called_once_with("timing", 80)
        measurement.guard.check.assert_called_once_with()

    def test_default_watchdog_uses_the_high_resolution_monotonic_counter(self):
        # Fractional counter origins exercise both rounding directions across 256s.
        for start in (None, 200.0000001, 200.0000006):
            with self.subTest(start=start), mock.patch.object(w.threading, "Thread", NoThread):
                if start is None:
                    guard = w.Guard(mock.Mock())
                    self.assertIs(guard.clock, time.perf_counter)
                else:
                    guard = w.Guard(mock.Mock(), clock=lambda: start)
                    self.assertEqual(guard.started, start)
                # Check the absolute deadline: subtracting two floats can lose a bit.
                self.assertEqual(guard.deadline, guard.started + 115)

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
            guard._stop_threads()
            self.assertEqual(c.read_json(store.root/"hard-deadline.json")["reason"],"hard-deadline")


class SyntheticFullPipeline(unittest.TestCase):
    """Actual Python pipeline; fake subprocess + WinAPI ONLY. No performance evidence."""
    @classmethod
    def setUpClass(cls):
        cls.temp=tempfile.TemporaryDirectory();cls.addClassCleanup(cls.temp.cleanup);cls.root=Path(cls.temp.name)
        cls.repo=cls.root/"repo";cls.repo.mkdir()
        cls.manifest=fake.overlay(cls.root/"overlay")
        cls.args=argparse.Namespace(repo=str(cls.repo),base=c.BASE,candidate=fake.CANDIDATE,
            overlay_dir=str(cls.root/"overlay"),overlay_manifest=str(cls.manifest),output=str(cls.root/"run"))
        fake.fake_build(cls.args)
        cls.api=fake.FakeAPI()
        # Isolate all host metadata. platform.release() alone can resolve a
        # hostname and query the Windows registry in an otherwise fake run.
        with (
            mock.patch.object(w, "WinAPI", return_value=cls.api),
            mock.patch.object(runner, "ArtifactStore", cls.api.open_store),
            mock.patch.object(w, "verify_private_directory", return_value={}),
            mock.patch.object(runner, "host_windows", return_value=True),
            mock.patch.multiple(runner.platform, system=lambda: "Windows",
                release=lambda: "synthetic", version=lambda: "synthetic",
                machine=lambda: "AMD64", processor=lambda: "synthetic"),
        ):
            cls.measured=runner.measure(cls.args)
        cls.build=c.read_json(Path(cls.args.output)/"build.json",128*c.MIB)
        cls.results=Path(cls.args.output)/"results"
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
            e["response"]["diagnostics"]["trace"].update(scripted_tool_calls=1,owned_wrappers_closed=1)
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
        self.assertEqual(len(peers),6+2*6*2*3*(1+6)+3*2*3*2+2*3)  # 552 command-local, not 86 persistent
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


    def test_72_labels_cannot_reuse_24_allocation_events(self):
        def collapse(rows):
            first={}
            for row in rows:
                row["event_id"]=first.setdefault((row["arm"],row["case"]),row["event_id"])
            self.assertEqual(len(rows),72)
            self.assertEqual(len({r["event_id"] for r in rows}),24)
        self.mutate_artifact("allocations.jsonl",collapse,"allocation event")

    def test_w6_oracle_zero_is_not_complete(self):
        def zero(events):
            item=next(e for e in events if e["request"]["op"]=="oracle" and e["request"]["case"]=="W6")
            self.assertEqual(item["response"]["tool_calls"],8)
            item["response"]["tool_calls"]=0
        self.mutate_artifact("events.jsonl",zero,"observed tool calls")

    def test_lifecycle_positive_exact_nonclose_bytes(self):
        import hashlib
        grouped={}
        for e in v.jsonl(self.results/"events.jsonl"):
            grouped.setdefault(e["session"],[]).append(e["response"])
        self.assertEqual(len(grouped),43)
        for seq in grouped.values():
            self.assertEqual(seq[-1]["op"],"close")
            raw=b"".join(json.dumps(r,ensure_ascii=False,separators=(",",":")).encode() for r in seq[:-1])
            self.assertEqual(seq[-1]["diagnostics"].get("lifecycle"),dict(commands=len(seq),
                tool_calls=sum(r["tool_calls"] for r in seq[:-1]),owned_sessions_remaining=0,
                all_native_counts_checked_after_close=True,completed_trace_sha256=hashlib.sha256(raw).hexdigest()))

    def test_replaced_close_digest_is_not_a_witness(self):
        def replace(events):
            close=next(e for e in events if e["request"]["op"]=="close")["response"]["diagnostics"]
            for key in ("trace_sha256","lifecycle_sha256","counts_sha256"):
                if key in close:close[key]="d"*64
            if "lifecycle" in close:close["lifecycle"]["completed_trace_sha256"]="d"*64
        self.mutate_artifact("events.jsonl",replace,"close lifecycle")

    def test_actual_ping_and_per_command_disposal(self):
        pings=[e for e in v.jsonl(self.results/"events.jsonl") if e["request"]["op"]=="ping"]
        self.assertEqual(len(pings),43)
        for ping in pings:
            d=ping["response"]["diagnostics"]
            self.assertEqual(set(d.get("cases",{})),set(c.CASES))
            self.assertEqual(d["fixture"],d["cases"]["W1"])
        self.assertEqual(len(c.read_json(self.results/"peer-evidence.json")["sessions"]),552)


    def test_common_pool_across_arms_and_missing_base_peer(self):
        self.assertNotIn(b.PEER_SOURCE,self.build["sources"]["baseline"]["pristine"])
        self.assertEqual(self.build["sources"]["candidate"]["pristine"][b.PEER_SOURCE],
            "8240577bfb5754d9511e29838cdc58b7d806601f4af59dbd2478da3009cc33f6")
        self.assertNotIn("prepared_input_bytes",self.build["goldens"]["W4"])
        # Baseline W4 permits eight; synthetic candidate only five. Same for BOTH passes.
        events=v.jsonl(self.results/"events.jsonl")
        self.assertEqual({e["request"]["iterations"] for e in events if e["role"]=="timing" and e["request"]["case"]=="W4"},{5})
        self.assertEqual({e["request"]["iterations"] for e in events if e["role"]=="timing" and e["request"]["case"]=="W3"},{1})
        self.assertFalse(any((Path(self.args.output)/"measure-private").iterdir()))
        print("SYNTHETIC ONLY",self.measured)

    def test_native_command_primes_and_ownership(self):
        peer=c.read_json(self.results/"peer-evidence.json");traces=peer["sessions"]
        self.assertEqual(len({x["peer_instance"] for x in traces}),552)
        self.assertEqual(sum(x["stage"]=="allocation_warmup" for x in traces),18)
        self.assertEqual(sum(x["setup_tool_calls"] for x in traces),552)
        self.assertTrue(all(x["cycles"]>0 and x["tools_list"]==2 and x["eof"] for x in traces))
        self.assertFalse(any(p["root"].exists() for p in self.api.procs.values() if "root" in p))
        def persistent(value):
            old={}
            for x in value["sessions"]:old.setdefault((x["session"],x["case"]),x)
            self.assertEqual(len(old),86);value["sessions"]=list(old.values())
        self.mutate_artifact("peer-evidence.json",persistent,"native")
        for key in ("identity_sha256","peer_instance"):
            def duplicate(value):value["sessions"][1][key]=value["sessions"][0][key]
            self.mutate_artifact("peer-evidence.json",duplicate,"native")
        for key,val in (("identity_sha256","a"*64),("cycles",0),("stage","allocation_warmup"),
                        ("wire_sha256","a"*64),("launch_sha256","a"*64),("setup_tool_calls",0)):
            def change(value):value["sessions"][0][key]=val
            self.mutate_artifact("peer-evidence.json",change,"native")
        def unowned(rows):
            p=next(p for p in rows[0]["final_processes"] if p["role"]=="peer")
            p["identity"]["created"]+=1
        self.mutate_artifact("cleanup.jsonl",unowned,"identity|gate|native")
        def bad_exit(rows):next(p for p in rows[0]["final_processes"] if p["role"]=="peer")["last"]["exit_code"]=7
        self.mutate_artifact("cleanup.jsonl",bad_exit,"exit")

    def test_tampered_trace_counts_or_private_fields(self):
        for key,value in (("setup_tool_calls",0),("tools_list",1),("close",0),("eof",1),("responses_observed",99),
                          ("peer_executable_name","other.exe"),("peer_instance","../unsafe"),("body","not-public")):
            def mutate(events):
                e=next(e for e in events if e["request"]["case"]=="T1" and e["role"]=="allocation")
                e["response"]["diagnostics"]["allocation_warmup"][key]=value
            self.mutate_artifact("events.jsonl",mutate,"native")
        def w5(events):next(e for e in events if e["request"]["case"]=="W5")["response"]["diagnostics"]["trace"]["approvals"]=0
        self.mutate_artifact("events.jsonl",w5,"scripted")

    def test_close_counts_sessions_and_changed_response_bytes(self):
        for key,value in (("commands",42),("tool_calls",0),("owned_sessions_remaining",1),
                          ("all_native_counts_checked_after_close",False)):
            def bad(events):next(e for e in events if e["role"]=="close")["response"]["diagnostics"]["lifecycle"][key]=value
            self.mutate_artifact("events.jsonl",bad,"close lifecycle")
        def changed(events):events[0]["response"]["diagnostics"]["noop"]["elapsed_ns"]+=1
        self.mutate_artifact("events.jsonl",changed,"close lifecycle")

    def test_cross_arm_source_swaps_and_orphan_events(self):
        def swap(events):
            pings=[e for e in events if e["role"]=="clock"]
            other=next(e for e in pings if e["arm"]=="C")
            pings[0]["response"]["diagnostics"]["cases"]["W2"]=other["response"]["diagnostics"]["cases"]["W2"]
        self.mutate_artifact("events.jsonl",swap,"fixture|model")
        def orphan(events):
            e=copy.deepcopy(next(e for e in events if e["role"]=="allocation"));events.append(e)
            e["event_id"]=e["request"]["id"]=e["response"]["id"]=len(events)
        self.mutate_artifact("events.jsonl",orphan,"schedule|coverage|events")
        def hidden(value):value["private_input_inventory"][0]["inputs"]["peer.script"]["sha256"]="a"*64
        self.mutate_artifact("peer-evidence.json",hidden,"static input|inventory")


if __name__=="__main__":unittest.main()
