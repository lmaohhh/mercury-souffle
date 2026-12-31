"""Builder regressions on the real overlay; subprocess and Windows boundaries are fakes."""
from __future__ import annotations

import copy
import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest import mock

import cua_wrapper_perf_build as build
from cua_wrapper_perf_common import Invalid


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "scripts/cua_wrapper_perf_overlay.json"
CUA = "crates/gateway/src/cua/"
GOLDENS = CUA + "perf_goldens.json"
CONTRACTS = CUA + "perf_source_contracts.json"
PAYLOAD = {GOLDENS, CONTRACTS} | {
    CUA + "perf_" + name + ".rs" for name in ("tests", "fixture", "alloc", "peer", "contract")
}
MODULE = "crates/gateway/src/cua.rs"
FEATURES = "crates/gateway/core/Cargo.toml"
ATTACHMENT = b"\n#[cfg(test)]\nmod perf_tests;\n"
BASE = "aefd73e97b35ac14609ce793649243578d1956ba"
CANDIDATE = "da2f8b4af6aec7a8f2b664006c1e33eb80adc98f"
PEER = "crates/engine/src/mcp/native_peer.rs"
PEER_FILE = ROOT / PEER
PEER_HASH = "8240577bfb5754d9511e29838cdc58b7d806601f4af59dbd2478da3009cc33f6"
MCP = {
    "merged-pr54": ("bcb6d775ba6b9ef8124ca217cd67375ab109c1bebc9904d2c41c4996b71b3165", ["mcp"]),
    "full-upgrade-correctness-P1-P3": (
        "4973a8781050d385dbc162114c0fb31a6c5194e62a0f1b299afad6f39cb0ed3c", ["mcp", "--legacy-mcp"]),
}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def encoded(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def projected_inputs(case, result_sha):
    # Independent recipe from perf_peer.rs and perf_fixture.rs; no worker output.
    catalog = {"tools": [{"name": "list_windows", "inputSchema": {
        "type": "object", "additionalProperties": False}}]}
    hello = b'{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
    second, third = (encoded(dict(jsonrpc="2.0", id=i, result=catalog)) for i in (2, 3))
    script = (b"read\nline " + hello + b"\nread\nread\nline " + second +
              b"\nread\nline " + third + b"\nserve 4\n")
    content = [] if case == "T1" else [dict(type="image", mimeType="image/png", data="A" * 1048576)]
    body = encoded(dict(content=content, unknown=dict(escaped='雪"\\\n', null=None, bool=False)))
    if sha(body) != result_sha:
        raise AssertionError("authored transport body drift")
    reply = b'{"jsonrpc":"2.0","id":@ID@,"result":' + body + b'}'
    return {key: dict(sha256=sha(data), bytes=len(data))
            for key, data in (("peer.script", script), ("reply.template", reply))}


class Overlay(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name).resolve()
        self.root = self.directory / "overlay"
        self.data = {name: (ROOT / name).read_bytes() for name in PAYLOAD}
        self.manifest = json.loads((ROOT / MANIFEST).read_bytes())
        for name, data in self.data.items():
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
        (self.root / MANIFEST).parent.mkdir()
        (self.root / MANIFEST).write_bytes((ROOT / MANIFEST).read_bytes())

    def load(self):
        return build.load_overlay(self.root, self.root / MANIFEST)

    def write(self, path, data):
        # Rebind the declared hash to reach semantic checks, not just the hash guard.
        (self.root / path).write_bytes(data)
        entry = next(f for f in self.manifest["files"] if f["path"] == path)
        entry["sha256"] = sha(data)
        (self.root / MANIFEST).write_bytes(encoded(self.manifest))

    def resources(self, extended):
        goldens, contracts = (json.loads(self.data[p]) for p in (GOLDENS, CONTRACTS))
        for case in ("T1", "T2"):
            row = goldens["cases"][case]
            row.pop("native_inputs", None)
            if extended:
                row["native_inputs"] = projected_inputs(case, row["result_sha256"])
        for model in contracts["models"]:
            expected = model["expected"]
            expected.pop("native_argv", None)
            expected.pop("mcp_source_sha256", None)
            if extended:
                digest, argv = MCP[model["name"]]
                expected.update(mcp_source_sha256=digest, native_argv=list(argv))
        self.write(GOLDENS, encoded(goldens))
        self.write(CONTRACTS, encoded(contracts))
        return goldens, contracts

    def test_actual_curated_overlay(self):
        try:
            result = build.load_overlay(ROOT, ROOT / MANIFEST)
        except Invalid as error:
            self.fail(f"actual reviewed seven-file overlay was rejected: {error}")
        self.assertEqual(set(result["files"]), PAYLOAD)
        self.assertEqual(result["files"], self.data)
        self.assertEqual(result["attachment"], ATTACHMENT)
        self.assertEqual(result["manifest"], self.manifest)
        self.assertEqual(result["manifest_sha256"], sha((ROOT / MANIFEST).read_bytes()))
        self.assertEqual(result["goldens"], json.loads(self.data[GOLDENS])["cases"])
        self.assertEqual(result["source_contracts"], json.loads(self.data[CONTRACTS]))
        self.assertEqual(set(result["goldens"]), set("W1 W2 W3 W4 W5 W6 T1 T2".split()))
        self.assertEqual(result["goldens"]["W6"]["tool_calls"], 8)
        self.assertEqual(result["goldens"]["W3"]["binding_count"], 4096)
        self.assertEqual(result["goldens"]["T2"]["input_bytes"], 1048754)
        for row in result["goldens"].values():
            self.assertNotIn("prepared_input_bytes", row)

    def test_unextended_overlay_stops_before_creating_the_build_tree(self):
        self.resources(False)
        self.assertNotIn("native_inputs", self.load()["goldens"]["T1"])
        args = SimpleNamespace(repo=ROOT, base=BASE, candidate=CANDIDATE,
                               output=self.directory / "run", overlay_dir=self.root,
                               overlay_manifest=self.root / MANIFEST)
        create = mock.Mock(side_effect=AssertionError("legacy overlay reached build setup"))
        windows = SimpleNamespace(private_directory=create)
        with mock.patch.dict(sys.modules, {"cua_wrapper_perf_win": windows}), \
                mock.patch.object(build, "host_windows", return_value=True):
            with self.assertRaisesRegex(Invalid, "native measurement receipts"):
                build.build(args)
        create.assert_not_called()
        self.assertFalse(args.output.exists())

    def test_unextended_overlay_stops_before_measurement_or_replay(self):
        import cua_wrapper_perf_common as common
        import cua_wrapper_perf_verify as verify

        self.resources(False)
        overlay = self.load()
        args = SimpleNamespace(output=self.directory, base=BASE, candidate=CANDIDATE,
                               overlay_dir=self.root, overlay_manifest=self.root / MANIFEST)
        receipt = dict(schema=1, base=BASE, candidate=CANDIDATE, overlay=overlay["manifest"],
                       goldens=overlay["goldens"], source_contracts=overlay["source_contracts"],
                       overlay_sha256=overlay["manifest_sha256"], runner_files={})
        (self.directory / "build.json").write_bytes(encoded(receipt))
        # Inventory is independent of the authenticated overlay's resource shape.
        with mock.patch.object(common, "output_layout"), mock.patch.object(common, "OutputInventory"):
            for measuring in (True, False):
                with self.subTest(measuring=measuring), self.assertRaisesRegex(Invalid, "native measurement receipts"):
                    try:
                        verify.verify_build(args, measuring=measuring)
                    except KeyError as error:
                        self.fail(f"legacy overlay reached worker validation: {error}")

    def test_both_resource_shapes_pass_through_unchanged(self):
        for extended in (False, True):
            with self.subTest(extended=extended):
                golden, contracts = self.resources(extended)
                result = self.load()
                self.assertEqual(result["goldens"], golden["cases"])
                self.assertEqual(result["source_contracts"], contracts)
                self.assertEqual([r["expected"]["cold_first_capture_serial"]
                                  for r in contracts["models"]], [1, 2])

    def test_declared_hash_and_manifest_path(self):
        for name in sorted(PAYLOAD):
            with self.subTest(name=name):
                (self.root / name).write_bytes(self.data[name] + b" ")
                with self.assertRaisesRegex(Invalid, "hash mismatch"):
                    self.load()
                (self.root / name).write_bytes(self.data[name])
        for path in (self.root / "other.json", self.directory / "outside.json"):
            path.write_bytes(encoded(self.manifest))
            with self.assertRaises(Invalid):
                build.load_overlay(self.root, path)

    def test_missing_extra_duplicate_and_unknown_paths(self):
        original = self.manifest["files"]
        for row in original:
            with self.subTest(omitted=row["path"]):
                (self.root / MANIFEST).write_bytes(encoded(dict(self.manifest, files=[
                    item for item in original if item != row])))
                with self.assertRaises(Invalid):
                    self.load()
        for name in (CUA + "perf_unknown.rs", CUA + "perf_other.json", CUA + "../perf_tests.rs",
                     GOLDENS.upper(), CONTRACTS, "scripts/other.json"):
            with self.subTest(path=name):
                replaced = [dict(row, path=name) if row["path"] == GOLDENS else row for row in original]
                (self.root / MANIFEST).write_bytes(encoded(dict(self.manifest, files=replaced)))
                with self.assertRaises(Invalid):
                    self.load()
        (self.root / MANIFEST).write_bytes(encoded(self.manifest))
        extra = self.root / CUA / "perf_other.rs"
        extra.write_bytes(b"undeclared")
        with self.assertRaisesRegex(Invalid, "unexpected overlay"):
            self.load()
        extra.unlink()
        extra.mkdir()
        with self.assertRaises(Invalid):
            self.load()

    def test_manifest_and_attachment_substitution(self):
        for key, value in (("cfg_attachment", "mod perf_tests;\n"), ("cfg_attachment", {
                "path": "crates/engine/src/mcp.rs", "text": ATTACHMENT.decode()}),
                ("module_attachment", ATTACHMENT.decode()), ("module_parent", FEATURES),
                ("feature_manifest", "Cargo.toml"), ("feature_attachment", "cua-perf-alloc = [1]\n"),
                ("feature", "other"), ("schema", True), ("unexpected", 1)):
            with self.subTest(key=key, value=value), self.assertRaises(Invalid):
                (self.root / MANIFEST).write_bytes(encoded(dict(self.manifest, **{key: value})))
                self.load()

    def test_duplicate_nonfinite_and_malformed_json(self):
        for name in (GOLDENS, CONTRACTS):
            for raw in (b'{"schema":1,' + self.data[name].lstrip()[1:], b'{"schema":NaN}',
                        b'null', b'[]', b'{', b'\xff'):
                with self.subTest(name=name, raw=raw[:16]), self.assertRaises(Invalid):
                    self.write(name, raw)
                    self.load()
            self.write(name, self.data[name])

    def test_rehashed_oracle_and_model_tampering(self):
        gold, table = self.resources(False)
        self.load()
        for path, steps, value in (
            (GOLDENS, ("cases", "W2", "input_sha256"), "0" * 64),
            (GOLDENS, ("cases", "T1", "result_sha256"), "abc"),
            (GOLDENS, ("cases", "W5", "input_bytes"), 21445),
            (GOLDENS, ("cases", "W1", "result_bytes"), True),
            (GOLDENS, ("cases", "W6", "tool_calls"), 1),
            (GOLDENS, ("cases", "W4", "bindings_sha256"), "1" * 64),
            (GOLDENS, ("cases", "W3", "binding_count"), 0),
            (GOLDENS, ("cases", "W1", "prepared_input_bytes"), 5),
            (GOLDENS, ("cases", "W1"), None),
            (GOLDENS, ("token_golden",), "other"),
            (CONTRACTS, ("models", 0, "expected", "capture_wire_flags"), 0),
            (CONTRACTS, ("models", 0, "expected", "warm_capture_serial"), 10),
            (CONTRACTS, ("models", 1, "seam_sha256", 1), "2" * 64),
            (CONTRACTS, ("models", 1, "source_revision"), "a" * 40),
            (CONTRACTS, ("spans", 1, "end"), "bogus"),
            (CONTRACTS, ("models", 1), table["models"][0]),
        ):
            original = gold if path == GOLDENS else table
            data = copy.deepcopy(original)
            row = data
            for key in steps[:-1]:
                row = row[key]
            if value is None:
                del row[steps[-1]]
            else:
                row[steps[-1]] = value
            with self.subTest(steps=steps), self.assertRaises(Invalid):
                self.write(path, encoded(data))
                self.load()
            self.write(path, encoded(original))

    def test_extended_inputs_are_complete_bounded_and_model_specific(self):
        gold, table = self.resources(True)
        self.load()
        inputs = gold["cases"]["T1"]["native_inputs"]
        for value in (None, {}, dict(inputs, extra={}), {"peer.script": inputs["peer.script"]},
                      *(dict(inputs, **{"peer.script": dict(inputs["peer.script"], **change)})
                        for change in ({"bytes": True}, {"bytes": 0}, {"bytes": 2**31},
                                       {"sha256": "A" * 64}, {"path": "other"}))):
            bad = copy.deepcopy(gold)
            if value is None:
                del bad["cases"]["T1"]["native_inputs"]
            else:
                bad["cases"]["T1"]["native_inputs"] = value
            with self.subTest(value=value), self.assertRaises(Invalid):
                self.write(GOLDENS, encoded(bad))
                self.load()
        bad = copy.deepcopy(gold)
        bad["cases"]["W1"]["native_inputs"] = inputs
        self.write(GOLDENS, encoded(bad))
        with self.assertRaises(Invalid):
            self.load()
        self.write(GOLDENS, encoded(gold))
        for key, value in (("native_argv", None), ("native_argv", ["mcp"]),
                           ("mcp_source_sha256", "0" * 64), ("mcp_source_sha256", None)):
            bad = copy.deepcopy(table)
            row = bad["models"][1]["expected"]
            if value is None:
                del row[key]
            else:
                row[key] = value
            self.write(CONTRACTS, encoded(bad))
            with self.subTest(key=key, value=value), self.assertRaises(Invalid):
                self.load()
        self.write(CONTRACTS, encoded(table))
        for row in table["models"]:
            del row["expected"]["native_argv"], row["expected"]["mcp_source_sha256"]
        self.write(CONTRACTS, encoded(table))
        with self.assertRaises(Invalid):
            self.load()

    def test_idempotence_and_existing_attachment_drift(self):
        overlay = self.load()
        root = self.directory / "archive"
        for name, data in ((MODULE, b"// production\n"), (FEATURES, b"[features]\ndefault=[]\n")):
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_bytes(data)
        build.apply_overlay(root, overlay)
        self.assertEqual((root / MODULE).read_bytes(), b"// production\n" + ATTACHMENT)
        self.assertEqual((root / FEATURES).read_bytes(), b"[features]\ncua-perf-alloc = []\ndefault=[]\n")
        self.assertEqual(build.apply_overlay(root, overlay)["changed"], [])
        for path, data in ((MODULE, b"mod perf_tests;\n"), (MODULE, ATTACHMENT * 2),
                           (MODULE, ATTACHMENT + b"mod perf_tests;\n"),
                           (FEATURES, b'[features]\ncua-perf-alloc=["default"]\n'),
                           (GOLDENS, b"{}")):
            target = root / path
            previous = target.read_bytes()
            target.write_bytes(data)
            with self.subTest(path=path, data=data), self.assertRaises(Invalid):
                build.apply_overlay(root, overlay)
            target.write_bytes(previous)


class MatchedBuild(unittest.TestCase):
    """Run the real archive, injection, plan, compiler-log and inventory logic."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name).resolve()
        self.output = self.home / "run"
        self.args = SimpleNamespace(base=BASE, candidate=CANDIDATE, repo=ROOT,
                                    output=self.output, overlay_dir=ROOT,
                                    overlay_manifest=ROOT / MANIFEST)
        self.peer = PEER_FILE.read_bytes().replace(b"\r\n", b"\n")
        self.assertEqual(sha(self.peer), PEER_HASH)
        self.invocations = []
        self.worker_dirs = []
        self.defect = None
        self.preflight = []

    def archive(self, destination, commit):
        self.assertIn(commit, (BASE, CANDIDATE))
        candidate = commit == CANDIDATE
        files = {
            "Cargo.toml": b'[profile.release]\nopt-level=3\nlto="fat"\ncodegen-units=1\npanic="unwind"\n',
            "Cargo.lock": b"# synthetic lock\n",
            MODULE: b"// synthetic original\n",
            FEATURES: b"[features]\ndefault=[]\n",
        }
        if candidate:
            files.update({name: (ROOT / name).read_bytes() for name in (*PAYLOAD, MANIFEST)})
            files[MODULE] += ATTACHMENT
            files[FEATURES] += b"cua-perf-alloc = []\n"
            if self.defect != "absent":
                files[PEER] = self.peer + (b" " if self.defect == "tampered" else b"")
            if self.defect == "lock":
                files["Cargo.lock"] += b" "
            if self.defect == "release":
                files["Cargo.toml"] = files["Cargo.toml"].replace(b"fat", b"thin")
            if self.defect == "payload":
                files[CONTRACTS] += b" "
        # Deliberately no native_peer.rs in the immutable baseline.
        with tarfile.open(destination, "w") as archive:
            for name, data in files.items():
                info = tarfile.TarInfo(name)
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))

    def process(self, argv, **options):
        args = list(map(str, argv))
        self.invocations.append(args)
        stdout = b""
        if args[:2] == ["git", "-C"] and args[3:5] == ["rev-parse", "--verify"]:
            self.assertIn(args[5], [v + "^{commit}" for v in (BASE, CANDIDATE)])
            stdout = args[5][:40].encode() + b"\n"
        elif args[:2] == ["git", "-C"] and args[3:6] == ["archive", "--format=tar", "--output"]:
            self.archive(Path(args[6]), args[7])
        elif args == ["rustc", "+stable", "-vV"]:
            stdout = b"SYNTHETIC\nhost: x86_64-pc-windows-msvc\n"
            if self.defect == "toolchain" and self.invocations.count(args) > 1:
                stdout += b"drift\n"
        elif args == ["cargo", "+stable", "-Vv"]:
            stdout = b"SYNTHETIC cargo\n"
        elif args[:3] == ["cargo", "+stable", "test"]:
            target = Path(options["env"]["CARGO_TARGET_DIR"])
            wanted = ["cargo", "+stable", "test", "--locked", "-p", "mercury-gateway-core",
                      "--lib", "--release", "--no-run", "--message-format=json-render-diagnostics",
                      "--target", "x86_64-pc-windows-msvc"]
            features = []
            if target.name.endswith("-alloc"):
                features = ["cua-perf-alloc"]
                wanted += ["--features", "cua-perf-alloc"]
            self.assertEqual(args, wanted)
            self.assertEqual(options["env"]["RUSTFLAGS"], "-C target-cpu=x86-64")
            for name, value in {"OPT_LEVEL": "3", "CODEGEN_UNITS": "1", "LTO": "fat",
                                "PANIC": "unwind", "STRIP": "symbols"}.items():
                self.assertEqual(options["env"]["CARGO_PROFILE_RELEASE_" + name], value)
            self.assertEqual(options["env"]["CARGO_INCREMENTAL"], "0")
            objects = Path(options["env"].get("CARGO_BUILD_BUILD_DIR", target))
            self.worker_dirs.append((Path(options["cwd"]).name, target, objects))
            target.mkdir(parents=True, exist_ok=True)
            objects.mkdir(parents=True, exist_ok=True)
            # Model a Cargo libtest returned from the intermediate directory.
            # Executables stay feature-specific even on a dependency cache hit.
            exe = objects / (target.name + ".exe")
            if self.defect == "reused" and features:
                exe = objects / (objects.name + ".exe")
            if self.defect == "foreign" and target.name == "candidate-time":
                exe = objects.parent / "baseline-time" / "foreign.exe"
                exe.parent.mkdir(parents=True, exist_ok=True)
            exe.write_bytes(b"SYNTHETIC NON-EXECUTABLE " + target.name.encode())
            if target.name == "candidate-alloc":
                if self.defect == "feature":
                    features = []
                if self.defect == "late_peer":
                    (Path(options["cwd"]) / PEER).write_bytes(b"changed before peer compile")
                if self.defect == "source":
                    (Path(options["cwd"]) / MODULE).write_bytes(b"changed production source")
            options["stdout"].write(encoded(dict(reason="compiler-artifact",
                target={"name": "mercury_gateway_core"}, profile={"test": True},
                features=features, executable=str(exe), fresh=self.defect == "stale")) + b"\n")
        elif args[:3] == ["rustc", "+stable", "--edition=2024"]:
            source = self.output / "static/sources/candidate"
            peer = self.output / "static/inputs/native-peer.exe"
            self.assertEqual(Path(options["cwd"]), source)
            self.assertEqual(args[3:], ["-C", "opt-level=3", "-C", "target-cpu=x86-64",
                                        str(source / PEER), "-o", str(peer)])
            self.assertEqual((source / PEER).read_bytes(), self.peer)
            self.assertFalse(peer.exists())
            peer.write_bytes(b"SYNTHETIC COMMON IMAGE - NOT EXECUTABLE")
        else:
            self.fail(f"unrecognized command boundary: {args}")
        return SimpleNamespace(returncode=0, stdout=stdout, stderr=b"")

    def drive(self, at_preflight=None):
        def fake_preflight(directory):
            self.preflight.append(directory)
            if at_preflight is not None:
                at_preflight(self.output / "static")
            return {"status": "SYNTHETIC ONLY"}
        windows = SimpleNamespace(private_directory=lambda path: path.mkdir(),
                                  hosted_preflight=fake_preflight)
        process = SimpleNamespace(DEVNULL=-3, PIPE=-1, run=self.process)
        with mock.patch.dict(sys.modules, {"cua_wrapper_perf_win": windows}), \
                mock.patch.object(build, "subprocess", process), \
                mock.patch.object(build, "host_windows", return_value=True):
            return build.build(self.args)

    def compiles(self):
        return [a for a in self.invocations if a[:3] == ["rustc", "+stable", "--edition=2024"]]

    def test_candidate_only_peer_compiles_once_and_preserves_receipts(self):
        try:
            status = self.drive()
        except FileNotFoundError as exc:
            if Path(exc.filename) != self.output / "static/sources/baseline" / PEER:
                raise
            self.fail("builder required the nonexistent baseline native_peer.rs")
        raw = (self.output / "build.json").read_bytes()
        record = json.loads(raw)
        self.assertEqual(status["build_sha256"], sha(raw))
        self.assertEqual(status["native_measurement"], "NOT RUN")
        self.assertEqual(self.preflight, [self.output / "preflight-private"])
        self.assertEqual(len(self.compiles()), 1)
        self.assertEqual(record["peer_build"]["argv"], self.compiles()[0])
        self.assertEqual(record["peer_build"]["returncode"], 0)
        self.assertNotIn(PEER, record["sources"]["baseline"]["overlaid"])
        self.assertFalse((self.output / "static/sources/baseline" / PEER).exists())
        self.assertEqual(record["sources"]["candidate"]["pristine"][PEER], PEER_HASH)
        self.assertEqual(record["sources"]["candidate"]["changed"], [])
        self.assertEqual(set(record["sources"]["baseline"]["changed"]), PAYLOAD | {MODULE, FEATURES})
        peer = record["peer"]
        self.assertEqual(peer["source_revision"], CANDIDATE)
        self.assertEqual(peer["source_path"], PEER)
        self.assertEqual(peer["source_sha256"], PEER_HASH)
        self.assertEqual(peer["path"], "static/inputs/native-peer.exe")
        self.assertEqual(peer["sha256"], sha(b"SYNTHETIC COMMON IMAGE - NOT EXECUTABLE"))
        self.assertEqual(peer["bytes"], len(b"SYNTHETIC COMMON IMAGE - NOT EXECUTABLE"))
        self.assertEqual(record["overlay_sha256"], sha((ROOT / MANIFEST).read_bytes()))
        self.assertEqual(record["goldens"], json.loads((ROOT / GOLDENS).read_bytes())["cases"])
        self.assertEqual(record["source_contracts"], json.loads((ROOT / CONTRACTS).read_bytes()))
        for path in (GOLDENS, CONTRACTS):
            data = (ROOT / path).read_bytes()
            self.assertEqual(record["resources"][path], {"sha256": sha(data), "bytes": len(data)})
            for arm in ("baseline", "candidate"):
                self.assertEqual(record["sources"][arm]["overlaid"][path], sha(data))
        self.assertEqual(len(record["builds"]), 4)
        self.assertEqual(len(record["executables"]), 6)
        for mode in ("time", "alloc"):
            self.assertEqual(record["executables"]["control-" + mode]["sha256"],
                             record["executables"]["baseline-" + mode]["sha256"])
        static = self.output / "static"
        inputs = {p.relative_to(static).as_posix(): p.read_bytes()
                  for p in static.rglob("*") if p.is_file()}
        self.assertEqual(record["static_inventory"], {k: sha(v) for k, v in inputs.items()})
        self.assertEqual(record["static_sizes"], {k: len(v) for k, v in inputs.items()})
        self.assertEqual(record["artifact_allowlist"], ["build.json", "results/"])

    def reject(self, defect, reason):
        self.defect = defect
        self.output = self.args.output = self.home / defect
        self.invocations.clear()
        self.worker_dirs.clear()
        self.preflight.clear()
        with self.assertRaisesRegex(Invalid, reason):
            self.drive()
        self.assertFalse((self.output / "build.json").exists())
        self.assertEqual(self.preflight, [])

    def test_wrong_missing_or_changed_candidate_peer_never_compiles(self):
        for defect in ("tampered", "absent", "late_peer"):
            with self.subTest(defect=defect):
                self.reject(defect, "peer source")
                self.assertEqual(self.compiles(), [])
                if defect != "late_peer":
                    self.assertFalse(any(cmd[:3] == ["cargo", "+stable", "test"] for cmd in self.invocations))

    def test_independent_archives_overlap_but_shared_objects_never_do(self):
        original = self.process
        meet = {mode: threading.Barrier(2) for mode in ("time", "alloc")}
        finished = set()
        lock = threading.Lock()

        def observe(argv, **options):
            if argv[:3] != ["cargo", "+stable", "test"]:
                return original(argv, **options)
            source = Path(options["cwd"]).name
            mode = "alloc" if "--features" in argv else "time"
            with lock:
                if mode == "alloc":
                    self.assertIn((source, "time"), finished)
            try:
                meet[mode].wait(timeout=3)
            except threading.BrokenBarrierError:
                self.fail(f"independent {mode} compilers did not overlap")
            result = original(argv, **options)
            with lock:
                finished.add((source, mode))
            return result

        with mock.patch.object(self, "process", observe):
            self.assertEqual(self.drive()["status"], "built")
        self.assertEqual(finished, {(s, m) for s in ("baseline", "candidate") for m in meet})

    def test_two_archive_compilers_split_the_runner_job_budget(self):
        original = self.process
        limits = []

        def observe(argv, **options):
            if argv[:3] == ["cargo", "+stable", "test"]:
                limits.append(options["env"].get("CARGO_BUILD_JOBS"))
            return original(argv, **options)

        with mock.patch.object(self, "process", observe), mock.patch.object(build.os, "cpu_count", return_value=4), \
                mock.patch.dict(build.os.environ, {"CARGO_BUILD_JOBS": "64"}):
            self.drive()
        self.assertEqual(limits, ["2"] * 4)
        record = json.loads((self.output / "build.json").read_bytes())
        self.assertEqual(record["environment"]["CARGO_BUILD_JOBS"], "2")

    def test_failed_pair_drains_without_building_controls_or_publishing(self):
        original = self.process
        entered = threading.Barrier(2)
        done = threading.Event()
        attempted = []

        def fail_candidate(argv, **options):
            if argv[:3] != ["cargo", "+stable", "test"]:
                return original(argv, **options)
            key = Path(options["env"]["CARGO_TARGET_DIR"]).name
            attempted.append(key)
            try:
                entered.wait(timeout=3)
            except threading.BrokenBarrierError:
                self.fail("missing sibling during the failed build")
            if key == "candidate-time":
                return SimpleNamespace(returncode=1)
            result = original(argv, **options)
            done.set()
            return result

        with mock.patch.object(self, "process", fail_candidate), self.assertRaisesRegex(Invalid, "build command failed"):
            self.drive()
        self.assertTrue(done.is_set())
        self.assertCountEqual(attempted, ["baseline-time", "candidate-time"])
        self.assertFalse((self.output / "build.json").exists())
        self.assertFalse((self.output / "static/inputs/control-time.exe").exists())
        self.assertEqual((self.compiles(), self.preflight), ([], []))

    def test_one_cold_dependency_tree_per_source_and_four_distinct_outputs(self):
        with mock.patch.dict(build.os.environ, {"CARGO_BUILD_BUILD_DIR": "foreign-cache"}):
            self.drive()
        self.assertEqual(len(self.worker_dirs), 4)
        self.assertEqual(len({t for _, t, _ in self.worker_dirs}), 4)
        self.assertEqual(len({obj for _, _, obj in self.worker_dirs}), 2)
        record = json.loads((self.output / "build.json").read_bytes())
        for source, target, objects in self.worker_dirs:
            self.assertEqual(objects, self.output / "static/targets" / (source + "-time"))
            self.assertEqual(target.parent, objects.parent)
            self.assertEqual(record["builds"][target.name]["build_dir"], "targets/" + objects.name)
            self.assertEqual(record["builds"][target.name]["target_dir"], "targets/" + target.name)
            self.assertEqual(record["executables"][target.name]["sha256"],
                             sha(b"SYNTHETIC NON-EXECUTABLE " + target.name.encode()))

    def test_shared_objects_cannot_supply_a_cached_or_reused_worker(self):
        for defect, reason in (("stale", "cached worker"), ("reused", "worker output reused"),
                               ("foreign", "compiler executable escape")):
            with self.subTest(defect=defect):
                self.reject(defect, reason)

    def reject_at_publication(self, mutate, reason):
        with self.assertRaisesRegex(Invalid, reason):
            self.drive(mutate)
        self.assertEqual(self.preflight, [self.output / "preflight-private"])
        self.assertFalse((self.output / "build.json").exists())

    def test_late_shared_alloc_output_drift(self):
        def change(static):
            # After the final worker check, before the static inventory. No
            # change to the staged image, log, other mode, length or names.
            exe = static / "targets/candidate-time/candidate-alloc.exe"
            data = (static / "inputs/candidate-alloc.exe").read_bytes()
            self.assertEqual(exe.read_bytes(), data)
            exe.write_bytes(b"!" + data[1:])
        self.reject_at_publication(change, "compiler output")

    def test_late_worker_log_drift(self):
        def change(static):
            log = static / "logs/baseline-alloc.stdout"
            log.write_bytes(b" " + log.read_bytes())  # Same JSON, different run receipt.
        self.reject_at_publication(change, "compiler log")

    def test_late_control_copy_drift(self):
        def change(static):
            (static / "inputs/control-time.exe").write_bytes(b"changed")
        self.reject_at_publication(change, "staged worker")

    @staticmethod
    def cargo_files(static, second_target):
        root = static / "targets/baseline-time/release"
        (root / ".fingerprint/pkg").mkdir(parents=True)
        (root / ".fingerprint/pkg/lib-pkg").write_bytes(b"fingerprint")
        (root / ".cargo-lock").write_bytes(b"")
        (root / "empty").mkdir()
        script = root / "build-script-build.exe"
        script.write_bytes(b"synthetic dependency")
        alias = static / "targets" / second_target / "release/build_script_build-01.exe"
        alias.parent.mkdir(parents=True, exist_ok=True)
        alias.hardlink_to(script)

    def test_shared_alloc_and_local_cargo_links_reach_admission(self):
        import cua_wrapper_perf_common as common

        def populate(static):
            self.cargo_files(static, "baseline-time")
            objects = static / "targets/candidate-time"
            (objects / "local-copy.exe").hardlink_to(objects / "candidate-alloc.exe")
        self.assertEqual(self.drive(populate)["status"], "built")
        record = json.loads((self.output / "build.json").read_bytes())
        common.OutputInventory(self.output, record, complete=False)
        prefix = "targets/baseline-time/release/"
        self.assertEqual(record["static_sizes"][prefix + ".cargo-lock"], 0)
        self.assertEqual(record["static_inventory"][prefix + ".fingerprint/pkg/lib-pkg"], sha(b"fingerprint"))

    def test_compiler_receipts_use_static_relative_paths(self):
        self.drive()
        record = json.loads((self.output / "build.json").read_bytes())
        for label in ("baseline", "candidate"):
            for mode in ("time", "alloc"):
                key = label + "-" + mode
                path = f"targets/{label}-time/{key}.exe"
                image = (self.output / "static/inputs" / (key + ".exe")).read_bytes()
                self.assertEqual(record["builds"][key].get("compiler_output"),
                                 dict(path=path, sha256=sha(image), bytes=len(image)))

    def test_cross_target_dependency_link_stops_publication(self):
        self.reject_at_publication(lambda static: self.cargo_files(static, "baseline-alloc"),
                                   "static link group")

    def test_shared_tree_worker_alias_stops_publication(self):
        def alias(static):
            objects = static / "targets/baseline-time"
            alloc = objects / "baseline-alloc.exe"
            alloc.unlink()
            alloc.hardlink_to(objects / "baseline-time.exe")
        self.reject_at_publication(alias, "worker output reused")

    def test_serialized_build_cap_includes_lf(self):
        import cua_wrapper_perf_common as common

        # Scale only the cap; exercise actual serialization, not a fake len().
        # Equal-width output paths keep the embedded peer argv the same size.
        self.drive()
        reference = (self.output / "build.json").read_bytes()
        self.assertEqual(reference, common.compact(json.loads(reference)) + b"\n")
        self.output = self.args.output = self.home / "fit"
        with mock.patch.object(common, "BUILD_JSON_CAP", len(reference), create=True):
            self.assertEqual(self.drive()["status"], "built")
            raw = (self.output / "build.json").read_bytes()
            self.assertEqual(len(raw), len(reference))
            common.OutputInventory(self.output, json.loads(raw), complete=False)
        self.output = self.args.output = self.home / "big"
        with mock.patch.object(common, "BUILD_JSON_CAP", len(reference) - 1, create=True), \
                self.assertRaisesRegex(Invalid, "build.json cap"):
            self.drive()
        self.assertFalse((self.output / "build.json").exists())
        self.assertEqual(common.BUILD_JSON_CAP, 128 * 1024 * 1024)

    def test_preserved_build_guards(self):
        for defect, reason in (("lock", "lock mismatch"), ("release", "release profile drift"),
                               ("feature", "profile/features"), ("toolchain", "toolchain changed"),
                               ("payload", "different existing overlay"), ("source", "build modified sources")):
            with self.subTest(defect=defect):
                self.reject(defect, reason)


if __name__ == "__main__":
    def deny(event, args):
        if event.startswith(("subprocess.", "socket.", "ctypes.", "os.exec", "os.spawn",
                             "os.system", "os.startfile", "os.posix_spawn", "os.fork")):
            raise RuntimeError("native or network boundary denied: " + event)
    sys.addaudithook(deny)
    unittest.main()
