"""Synthetic result-contract checks; inherit the actual offline pipeline and controls."""
import copy
import hashlib
import json
import sys
import unittest
from contextlib import contextmanager

if __name__ == "__main__":
    import ctypes  # initialize the stdlib before denying native resolution
    from ctypes import wintypes

    def deny_external(event, args):
        if event.startswith(("subprocess.", "socket.", "sqlite3.", "ctypes.dl", "ctypes.call_",
                             "os.system", "os.exec", "os.spawn", "os.startfile")):
            raise AssertionError("outside synthetic test boundary: " + event)

    sys.addaudithook(deny_external)

import cua_wrapper_perf_common as c
import cua_wrapper_perf_verify as verifier
import test_cua_wrapper_perf as original
from test_helpers import cua_wrapper_perf_fake as fake


class Evidence(original.SyntheticFullPipeline):
    # Use the real builder, overlay, worker parser, command-local fake and monitor.
    # Re-encode only files under test; never sort retained response members.
    @contextmanager
    def changes(self, *names):
        saved = {name: (self.results / name).read_bytes() for name in names}
        values = {name: ([c.strict_json(line) for line in data.splitlines()]
                         if name.endswith(".jsonl") else c.strict_json(data))
                  for name, data in saved.items()}

        def verify():
            for name, value in values.items():
                encode = c.wire_bytes if name == "events.jsonl" else c.compact
                rows = value if name.endswith(".jsonl") else [value]
                (self.results / name).write_bytes(b"".join(encode(row) + b"\n" for row in rows))
            return verifier.verify_results(self.results, self.build)

        try:
            yield verify, *values.values()
        finally:
            for name, data in saved.items():
                (self.results / name).write_bytes(data)

    def reject(self, name, mutation, message):
        with self.changes(name) as (verify, value):
            mutation(value)
            with self.assertRaisesRegex(c.Invalid, message):
                verify()

    def test_complete_positive_and_sampling_boundaries(self):
        # summary.put samples BEFORE writing. A tick after that isn't guaranteed.
        # Members may still be retiring, and stderr is retained as digest only.
        with self.changes("run.json", "cleanup.jsonl", "console.jsonl") as (verify, run, groups, log):
            before = groups[0]["before"]
            before["members"] = [item["pid"] for item in before["processes"]]
            first = groups[0]["sessions"][0]
            log.insert(0, dict(session=first, kind="stderr-digest", bytes=1,
                               sha256=hashlib.sha256(b"x").hexdigest()))
            # Exercise the combined libtest spelling as well as separate 'ok'.
            title = next(row for row in log if row.get("text", "").startswith("test cua::"))
            title["text"] += " ok"
            log.remove(dict(session=first, kind="libtest", text="ok"))
            floor = sum(path.stat().st_size for path in self.results.iterdir()
                        if path.name not in ("run.json", "summary.json", "console.jsonl", "cleanup.jsonl"))
            floor += sum(len(c.compact(x)) + 1 for x in log + groups)
            self.assertEqual(c.ArtifactStore.reserve, 65536)
            run["monitor"]["artifact_peak_bytes"] = floor + 65536
            result = verify()
            self.assertEqual([result[key] for key in ("events", "timing_rows", "joint_cells",
                "unique_allocation_events", "sessions", "native_lifetimes")], [2222, 1728, 432, 72, 43, 552])
            self.assertLess(floor, result["artifact_bytes"])
            # Only the peak changes; the sampled floor excludes both final puts.
            run["monitor"]["artifact_peak_bytes"] -= 1
            with self.assertRaisesRegex(c.Invalid, "monitor artifact peak"):
                verify()

    def test_retained_cargo_output_at_measurement_and_replay(self):
        # A separate unmeasured tree from the same offline pipeline fixtures.
        args = copy.copy(self.args)
        output = self.root / "admission"
        args.output = str(output)
        fake.fake_build(args)
        original = verifier.verify_build(args)
        self.assertEqual(verifier.verify_build(args, measuring=True)[0], original)
        static = output / "static"
        key = "candidate-alloc"
        log = static / "logs/candidate-alloc.stdout"
        stdout = log.read_bytes()
        artifact = c.strict_json(stdout)
        exe = static / "targets/candidate-alloc/synthetic-libtest.exe"
        self.assertEqual(artifact["executable"], str(exe))
        image = exe.read_bytes()
        # Same bytes in a second admissible location must not make an
        # edited compiler path interchangeable with the recorded one.
        other = static / "targets/candidate-time/other.exe"
        for fault, reason in (("image", "compiler output"), ("path", "compiler output"),
                              ("log", "compiler log"), ("fresh", "cached worker"),
                              ("profile", "compiler metadata"), ("duplicate", "expected one")):
            with self.subTest(fault=fault):
                build = copy.deepcopy(original)
                worker = build["builds"][key]
                exe.write_bytes(image)
                log.write_bytes(stdout)
                other.unlink(missing_ok=True)
                if fault == "image":
                    exe.write_bytes(b"!" + image[1:])
                    # Even rebinding the compiler receipt cannot change the copy.
                    worker["compiler_output"] = dict(path=exe.relative_to(static).as_posix(),
                                                     sha256=c.file_hash(exe), bytes=len(image))
                elif fault == "path":
                    other.write_bytes(image)
                    log.write_bytes(c.compact(dict(artifact, executable=str(other))) + b"\n")
                elif fault == "log":
                    log.write_bytes(b" " + stdout)
                elif fault == "fresh":
                    log.write_bytes(c.compact(dict(artifact, fresh=True)) + b"\n")
                elif fault == "profile":
                    log.write_bytes(c.compact(dict(artifact, profile=dict(test=True, opt_level="0"))) + b"\n")
                else:
                    log.write_bytes(stdout + stdout)
                if fault != "log":
                    worker["stdout_sha256"] = c.file_hash(log)
                # Reach the binding check, not generic static hash drift.
                for path in (log, exe, other):
                    if path.exists():
                        name = path.relative_to(static).as_posix()
                        build["static_sizes"][name] = path.stat().st_size
                        build["static_inventory"][name] = c.file_hash(path)
                (output / "build.json").write_bytes(c.compact(build) + b"\n")
                for measuring in (True, False):
                    with self.subTest(measuring=measuring), self.assertRaisesRegex(c.Invalid, reason):
                        verifier.verify_build(args, measuring=measuring)

    def test_footer_per_session_not_just_a_file(self):
        def footer(rows):
            return next(r for r in rows if r.get("text", "").startswith("test result:"))

        for label, mutate in (
            ("empty", list.clear),
            ("missing", lambda rows: rows.remove(footer(rows))),
            ("duplicate", lambda rows: rows.append(footer(rows))),
            ("foreign", lambda rows: footer(rows).update(session="foreign")),
            ("wrong owner", lambda rows: footer(rows).update(session=rows[-1]["session"])),
            ("fake", lambda rows: footer(rows).update(text="test result: ok. 1 passed")),
            ("earlier", lambda rows: rows.insert(0, rows.pop(rows.index(footer(rows))))),
            ("failure kind", lambda rows: rows.append(dict(session=rows[0]["session"],
                kind="unexpected-stdout-digest", bytes=1, sha256="0" * 64))),
            ("extra", lambda rows: footer(rows).update(body="unexpected")),
        ):
            with self.subTest(console=label):
                self.reject("console.jsonl", mutate, "console|footer|libtest")

    def test_closed_result_shapes(self):
        for name, locate in (
            ("events.jsonl", lambda x: x[0]), ("run.json", lambda x: x["monitor"]),
            ("cleanup.jsonl", lambda x: x[0]["before"]["processes"][0]["last"]),
            ("rows.jsonl", lambda x: x[0]), ("allocations.jsonl", lambda x: x[0]),
            ("calibration.json", lambda x: x["T1"]), ("peer-evidence.json", lambda x: x),
        ):
            with self.subTest(extra=name):
                self.reject(name, lambda x: locate(x).update(body="unexpected"), "fields")

    def test_phase_duration_contains_its_commands(self):
        self.reject("run.json", lambda r: r["phases"].update(timing=0), "phase")
        with self.changes("run.json") as (verify, run):
            timing = [x for x in verifier.jsonl(self.results / "events.jsonl")
                      if x["session"].startswith("timing:")]
            run["phases"]["timing"] = (timing[-1]["end_s"] - timing[0]["start_s"]) / 2
            with self.assertRaisesRegex(c.Invalid, "phase"):
                verify()

    def test_phases_must_fit_in_order_not_just_individually(self):
        with self.changes("run.json") as (verify, run):
            run["phases"].update(calibration=5, timing=80, allocation=15, diagnostics=10)
            run["monitor"]["elapsed_s"] = 115
            # A full five seconds cannot precede the recorded timing ping.
            timing = next(e for e in verifier.jsonl(self.results / "events.jsonl")
                          if e["session"].startswith("timing:"))
            self.assertLess(timing["start_s"], 5)
            with self.assertRaisesRegex(c.Invalid, "phase"):
                verify()

    def test_monitor_bounds_and_pre_summary_peak(self):
        floor = sum(p.stat().st_size for p in self.results.iterdir() if p.name not in ("run.json", "summary.json"))
        for key, value in (("elapsed_s", -1), ("elapsed_s", False), ("elapsed_s", .000001),
                           ("monitor_ticks", True), ("monitor_ticks", 10**12),
                           ("artifact_peak_bytes", 0), ("artifact_peak_bytes", floor - 1)):
            with self.subTest(key=key, value=value):
                self.reject("run.json", lambda r: r["monitor"].update({key: value}), "monitor|phase|peak|clock")

    def test_event_order_elapsed_and_nanoseconds(self):
        for label, mutate in (
            ("late", lambda e: e[0].update(start_s=114, end_s=115)),
            ("overlap", lambda e: e[1].update(start_s=e[0]["start_s"])),
            ("boolean", lambda e: e[0].update(start_s=False)),
            ("impossible wall", lambda e: e[1].update(request_wall_ns=115_000_000_000)),
            ("zero wall", lambda e: e[1].update(request_wall_ns=0)),
        ):
            with self.subTest(event=label):
                self.reject("events.jsonl", mutate, "event|clock|wall|phase")

    def test_wall_clock_samples_straddle_monotonic_samples(self):
        # Wall starts BEFORE start_s and stops BEFORE end_s. Neither duration
        # bounds the other. The previous end and current end do enclose both.
        with self.changes("events.jsonl") as (verify, events):
            first = events[0]
            available = int(first["end_s"] * 1e9)
            self.assertGreater(available, 1000)
            first.update(start_s=first["end_s"] * .75, request_wall_ns=available // 2)
            self.assertEqual(verify()["status"], "verified")
            first["start_s"] = first["end_s"] * .25
            self.assertEqual(verify()["status"], "verified")

    def test_timing_peer_parent_cannot_be_rebound_to_sibling(self):
        event = next(e for e in verifier.jsonl(self.results / "events.jsonl")
                     if e["role"] == "timing" and e["arm"] == "B0" and e["request"]["case"] == "T1")
        with self.changes("cleanup.jsonl", "peer-evidence.json") as (verify, groups, evidence):
            group = next(g for g in groups if event["session"] in g["sessions"])
            final = group["final_processes"]
            sibling = event["session"].rsplit(":", 1)[0] + ":B1"
            other = final[group["sessions"].index(sibling)]
            receipt = next(r for r in evidence["sessions"] if r["event_id"] == event["event_id"])
            i = next(i for i, p in enumerate(final) if p["pid"] == receipt["pid"])
            ident = final[i]["identity"]
            self.assertEqual(ident.get("parent_pid"), event["worker_pid"])
            self.assertNotEqual(other["pid"], event["worker_pid"])
            # Keep all gate/final copies and the trace commitment consistent.
            before = group["before"]
            for row in (ident, before["processes"][i]["identity"], before["events"][i]):
                row["parent_pid"] = other["pid"]
            receipt["identity_sha256"] = hashlib.sha256(fake.encoded(ident)).hexdigest()
            with self.assertRaisesRegex(c.Invalid, "native peer parent"):
                verify()

    def test_pre_reap_samples_and_members_are_not_ignored(self):
        def peer(before):
            return next(p for p in before["processes"] if p["role"] == "peer")["last"]

        for label, mutate in (
            ("peer cap", lambda b: peer(b).update(peak_commit=64 * c.MIB + 1)),
            ("worker cap", lambda b: b["processes"][0]["last"].update(rss=512 * c.MIB + 1)),
            ("foreign", lambda b: b.update(members=[999999])),
            ("duplicate", lambda b: b.update(members=[b["processes"][0]["pid"]] * 2)),
            ("cycle regression", lambda b: peer(b).update(cycles=2**63)),
            ("retired", lambda b: peer(b).update(exited=False, exit_code=259)),
            ("exit", lambda b: peer(b).update(exit_code=7)),
            ("noninteger", lambda b: peer(b).update(commit=True)),
        ):
            with self.subTest(before=label):
                self.reject("cleanup.jsonl", lambda gs: mutate(gs[0]["before"]), "before|sample|member|retir|cycle")

    @staticmethod
    def reclose(events):
        # Independent byte witness: no response prefix, newline, sorting or close.
        by_session = {}
        for event in events:
            h = by_session.setdefault(event["session"], hashlib.sha256())
            result = event["response"]
            if result["op"] == "close":
                result["diagnostics"]["lifecycle"]["completed_trace_sha256"] = h.hexdigest()
            else:
                h.update(json.dumps(result, separators=(",", ":"), ensure_ascii=False).encode())

    def test_coordinated_replacement_including_matching_close_and_receipt(self):
        # A copied hash from a different command is well formed. Replacing
        # EVERY equal-count class defeats a check that just compares peers.
        other_count = hashlib.sha256(fake.requests(2)).hexdigest()
        for target, key, replacement in (("first", "wire_sha256", "0" * 64),
                                         ("ones", "wire_sha256", other_count),
                                         ("prime", "wire_sha256", other_count),
                                         ("first", "launch_sha256", "0" * 64)):
            with self.subTest(target=target, key=key), self.changes(
                    "events.jsonl", "peer-evidence.json") as (verify, events, evidence):
                receipts = evidence["sessions"]
                self.assertEqual((receipts[0]["event_id"], receipts[0]["case"]), (20, "T1"))
                selected = {"first": receipts[:1], "ones": [x for x in receipts if x["all_tool_calls"] == 2],
                            "prime": [x for x in receipts if x["stage"] == "allocation_warmup"][:1]}[target]
                self.assertTrue(selected)
                for receipt in selected:
                    trace = events[receipt["event_id"] - 1]["response"]["diagnostics"][receipt["stage"]]
                    self.assertNotEqual(trace[key], replacement)
                    receipt[key] = trace[key] = replacement
                self.reclose(events)
                with self.assertRaisesRegex(c.Invalid, "native .*" + key.split("_")[0]):
                    verify()


if __name__ == "__main__":
    unittest.main()
