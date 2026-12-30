#!/usr/bin/env python3
"""Stateful offline publication/gate regressions. Synthetic bytes never leave this test."""
from __future__ import annotations

import copy
import hashlib
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
import zipfile

import release_gate as gate

PUBLISH = runpy.run_path(str(Path(__file__).with_name("publish-windows-release.py")))
STAGE = runpy.run_path(str(Path(__file__).with_name("stage-windows-release.py")))
R, T, H54, H55, M54, T54, B54, B55, TEST54, TEST55 = (c * 40 for c in "abcdef0123")


class FakeGithub:
    """State survives failures after accepted writes, like the real external boundary."""
    def __init__(self):
        self.objects = {}
        self.bytes = {}
        self.writes = []
        self.tags = None
        self.release = None
        self.assets = []
        self.next_id = 10
        self.fail_after = None
        self.unexpected_feed = False
        self.records = {}

    def get(self, path, missing=False):
        if path == gate.API_ROOT + "/git/ref/tags/v0.5.6":
            return None if self.tags is None else {"object": {"type": "commit", "sha": self.tags}}
        if path == gate.API_ROOT + "/releases/latest":
            return copy.deepcopy(self.release)
        if path == "/repositories/1503297397/releases?per_page=30":
            row = copy.deepcopy(self.release)
            if row is not None:
                row["assets"] = copy.deepcopy(self.assets)
            rows = [] if row is None else [row]
            if self.unexpected_feed:
                rows.append(dict(id=999, tag_name="v0.5.6-main.99", draft=False,
                    html_url="https://github.com/lmaohhh/mercury-souffle/releases/tag/v0.5.6-main.99"))
            return rows
        if self.release and path == f"{gate.API_ROOT}/releases/{self.release['id']}":
            return copy.deepcopy(self.release)
        if path in self.objects:
            return copy.deepcopy(self.objects[path])
        if missing:
            return None
        raise AssertionError("Unexpected fake GET " + path)

    def pages(self, path, key=None):
        if path == gate.API_ROOT + "/releases":
            return [] if self.release is None else [copy.deepcopy(self.release)]
        if self.release and path == f"{gate.API_ROOT}/releases/{self.release['id']}/assets":
            return copy.deepcopy(self.assets)
        return self.get(path)

    def download(self, path, maximum, expected=None):
        data = self.bytes[path]
        if expected:
            gate.require("sha256:" + hashlib.sha256(data).hexdigest() == expected, "Synthetic download digest mismatch")
        gate.require(0 < len(data) <= maximum, "Synthetic download bound")
        return data

    def request(self, method, path, data):
        self.writes.append((method, path, copy.deepcopy(data)))
        if method == "POST" and path.endswith("/git/refs"):
            self.tags = data["sha"]
            result = {"object": {"sha": self.tags, "type": "commit"}}
        elif method == "POST" and path.endswith("/releases"):
            self.release = dict(data, id=1, published_at=None,
                html_url=f"https://github.com/{gate.REPOSITORY}/releases/tag/v0.5.6")
            result = self.release
        elif method == "PATCH" and self.release and path.endswith(f"/releases/{self.release['id']}"):
            self.release.update(data)
            self.release["published_at"] = "synthetic published timestamp"
            result = self.release
        else:
            raise AssertionError("Unexpected fake mutation")
        if self.fail_after == path:
            raise OSError("Synthetic response lost AFTER durable acceptance")
        return copy.deepcopy(result)

    def upload(self, release_id, name, data):
        self.writes.append(("UPLOAD", name, hashlib.sha256(data).hexdigest()))
        assert not any(a["name"] == name for a in self.assets)
        self.next_id += 1
        asset = dict(id=self.next_id, name=name, state="uploaded", size=len(data), digest="sha256:" + hashlib.sha256(data).hexdigest(),
            browser_download_url=f"https://github.com/{gate.REPOSITORY}/releases/download/v0.5.6/{name}")
        self.assets.append(asset)
        self.bytes[f"{gate.API_ROOT}/releases/assets/{asset['id']}"] = data
        if self.fail_after == name:
            raise OSError("Synthetic upload response lost AFTER durable acceptance")
        return copy.deepcopy(asset)


def gate_fixture():
    api = FakeGithub()
    def obj(sha, tree, parents):
        api.objects[f"{gate.API_ROOT}/git/commits/{sha}"] = dict(sha=sha, tree={"sha": tree}, parents=[{"sha": p} for p in parents])
    obj(R, T, [B55]); obj(M54, T54, [B54]); obj(TEST54, T54, [B54, H54]); obj(TEST55, T, [B55, H55])
    api.objects[gate.API_ROOT] = dict(id=gate.REPOSITORY_ID, full_name=gate.REPOSITORY, default_branch="main")
    api.objects[f"{gate.API_ROOT}/git/ref/heads/main"] = {"object": {"type":"commit", "sha":R, "url":"synthetic"}}
    api.objects[f"{gate.API_ROOT}/rules/branches/main"] = []
    api.objects[f"{gate.API_ROOT}/branches/main"] = {"protected":False,"commit":{"sha":R}}
    api.objects[f"{gate.API_ROOT}/branches/main/protection/required_status_checks"] = None
    api.objects[f"{gate.API_ROOT}/compare/{M54}...{R}"] = {"status":"ahead", "merge_base_commit":{"sha":M54}}
    proof = dict(source=R, tree=T, migration_pr=55, pr54_head=H54, migration_head=H55, checks=[])
    for number, head, merge, tested, base in ((54,H54,M54,TEST54,B54), (55,H55,R,TEST55,B55)):
        api.objects[f"{gate.API_ROOT}/pulls/{number}"] = dict(number=number, state="closed", merged=True, merged_at="synthetic",
            merge_commit_sha=merge, base={"ref":"main","repo":{"id":gate.REPOSITORY_ID}},
            head={"sha":head,"repo":{"id":gate.REPOSITORY_ID}})
        checks = []
        for i, name in enumerate(sorted(gate.SUBSTANTIVE | ({"Windows CUA 0.88.2 metadata only"} if number == 55 else set()))):
            check_id = number * 100 + i
            run_id = number * 1000 + i
            workflow = (".github/workflows/pr-check-tests.yml" if name in gate.WORKSPACE else
                        ".github/workflows/cua-check.yml" if name.startswith("Windows CUA") else ".github/workflows/standards.yml" if name in {"Documentation and crate direction", "Rust source boundaries"} else ".github/workflows/security.yml")
            checks.append(dict(id=check_id, name=name, head_sha=head, status="completed", conclusion="success",
                               app={"slug":"github-actions"}, check_suite={"id":run_id+1}))
            api.objects[f"{gate.API_ROOT}/actions/runs/{run_id}"] = dict(id=run_id, run_attempt=1, path=workflow,
                event="pull_request", head_sha=head, repository={"id":gate.REPOSITORY_ID}, status="completed", conclusion="success", check_suite_id=run_id+1)
            api.objects[f"{gate.API_ROOT}/actions/runs/{run_id}/attempts/1/jobs"] = [dict(id=run_id+2, name=name, conclusion="success",
                check_run_url=f"https://api.github.com{gate.API_ROOT}/check-runs/{check_id}")]
            api.bytes[f"{gate.API_ROOT}/actions/jobs/{run_id+2}/logs"] = (
                f'2026-12-30T01:00:00Z [command]"C:/Program Files/Git/bin/git.exe" log -1 --format=%H\n'
                f'2026-12-30T01:00:00Z {tested}\n').encode()
            proof["checks"].append(dict(pr=number, name=name, check_id=check_id, run_id=run_id, attempt=1,
                workflow=workflow, test_commit=tested, test_base=base))
        api.objects[f"{gate.API_ROOT}/commits/{head}/check-runs?filter=latest"] = checks
        api.objects[f"{gate.API_ROOT}/commits/{head}/statuses"] = []
    context = dict(repository=gate.REPOSITORY, repository_id=gate.REPOSITORY_ID, event="workflow_dispatch", ref="refs/heads/main", sha=R)
    return api, proof, context


class ExactGate(unittest.TestCase):
    def test_exact_current_merged_heads_checks_checkout_trees(self):
        api, proof, context = gate_fixture()
        self.assertEqual(gate.validate_gate(api, proof, context), {"commit":R, "tree":T})
        self.assertEqual(api.writes, [])

    def test_wrong_context_missing_check_stale_head_unmerged_wrong_tree_and_skipped_refuse(self):
        cases = []
        def context_wrong(api, proof, context): context["event"] = "pull_request"
        def no_check(api, proof, context): proof["checks"].pop()
        def stale(api, proof, context): api.objects[f"{gate.API_ROOT}/pulls/55"]["head"]["sha"] = "9"*40
        def unmerged(api, proof, context): api.objects[f"{gate.API_ROOT}/pulls/54"]["merged"] = False
        def tree(api, proof, context): api.objects[f"{gate.API_ROOT}/git/commits/{TEST55}"]["tree"]["sha"] = "9"*40
        def skipped(api, proof, context): api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"][0]["conclusion"] = "skipped"
        def pending(api, proof, context): api.objects[f"{gate.API_ROOT}/commits/{H55}/check-runs?filter=latest"][0]["status"] = "queued"
        def parents(api, proof, context): api.objects[f"{gate.API_ROOT}/git/commits/{TEST55}"]["parents"][0]["sha"] = "9"*40
        def workflow(api, proof, context): proof["checks"][0]["workflow"] = ".github/workflows/unrelated.yml"
        def main_moved(api, proof, context): api.objects[f"{gate.API_ROOT}/git/ref/heads/main"]["object"]["sha"] = "9"*40
        def missing_policy(api, proof, context): api.objects[f"{gate.API_ROOT}/rules/branches/main"] = [
            dict(type="required_status_checks",parameters={"required_status_checks":[{"context":"additional mandatory check"}]})]
        def ancestry(api, proof, context): api.objects[f"{gate.API_ROOT}/compare/{M54}...{R}"]["status"] = "diverged"
        def unreadable_policy(api, proof, context): api.objects[f"{gate.API_ROOT}/branches/main"]["protected"] = True
        for mutate in (context_wrong,no_check,stale,unmerged,tree,skipped,pending,parents,workflow,main_moved,missing_policy,ancestry,unreadable_policy):
            api, proof, context = gate_fixture()
            mutate(api, proof, context)
            with self.subTest(mutation=mutate.__name__), self.assertRaises(ValueError):
                gate.validate_gate(api, proof, context)
            self.assertEqual(api.writes, [])

    def test_unique_checkout_log_not_an_arbitrary_sha(self):
        with self.assertRaisesRegex(ValueError, "checkout"):
            gate.checkout_from_log((TEST55 + "\n").encode())
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            gate.checkout_from_log((f"[command]git log -1 --format=%H\n{TEST55}\n"*2).encode())

    def test_uploaded_identity_artifact_is_bound_to_same_run_attempt_and_tree(self):
        api, proof, context = gate_fixture()
        row = next(r for r in proof["checks"] if r["pr"] == 55 and r["name"] in gate.WORKSPACE)
        run = api.objects[f"{gate.API_ROOT}/actions/runs/{row['run_id']}"]
        identity = dict(repository_id=gate.REPOSITORY_ID,run_id=run["id"],run_attempt=1,event_head=H55,
            workflow_ref=f"{gate.REPOSITORY}/{row['workflow']}@refs/pull/55/merge",job="workspace",
            commit=TEST55,tree=T,parents=[B55,H55],base=B55)
        def payload():
            with io.BytesIO() as buffer:
                with zipfile.ZipFile(buffer,"w") as archive:
                    archive.writestr("source-identity.json",json.dumps(identity))
                return buffer.getvalue()
        raw = payload()
        digest = "sha256:"+hashlib.sha256(raw).hexdigest()
        row.update(artifact_id=77,artifact_name="synthetic-source-identity",artifact_digest=digest,job="workspace")
        api.objects[f"{gate.API_ROOT}/actions/artifacts/77"] = dict(id=77,expired=False,workflow_run={"id":run["id"]},
            digest=digest,name=row["artifact_name"])
        api.bytes[f"{gate.API_ROOT}/actions/artifacts/77/zip"] = raw
        self.assertEqual(gate.validate_gate(api,proof,context),{"commit":R,"tree":T})
        identity["run_attempt"] = 2
        raw = payload()
        row["artifact_digest"] = "sha256:"+hashlib.sha256(raw).hexdigest()
        api.objects[f"{gate.API_ROOT}/actions/artifacts/77"]["digest"] = row["artifact_digest"]
        api.bytes[f"{gate.API_ROOT}/actions/artifacts/77/zip"] = raw
        with self.assertRaisesRegex(ValueError,"proof mismatch"):
            gate.validate_gate(api,proof,context)


class TrustedArtifact(unittest.TestCase):
    def fixture(self):
        api = FakeGithub()
        api.objects[f"{gate.API_ROOT}/actions/runs/123"] = dict(id=123,path=PUBLISH["WORKFLOW"],event="workflow_dispatch",
            head_branch="main",head_sha=R,repository={"id":gate.REPOSITORY_ID},status="in_progress",conclusion=None)
        api.objects[f"{gate.API_ROOT}/actions/runs/123/jobs?filter=latest"] = [
            dict(name=name,status="completed",conclusion="success") for name in
            ("Exact merged-source release gate","Windows x64 Zen 4 release")]
        api.objects[f"{gate.API_ROOT}/actions/artifacts/321"] = dict(id=321,name=PUBLISH["PREFIX"],expired=False,
            workflow_run={"id":123,"head_sha":R},digest="sha256:"+"e"*64,size_in_bytes=100)
        return api

    def test_same_run_main_dispatch_successful_build_and_pinned_artifact_only(self):
        arguments = dict(run_id=123,artifact_id=321,artifact_digest="sha256:"+"e"*64,source=R)
        self.assertEqual(PUBLISH["artifact_identity"](self.fixture(),**arguments)["id"],321)
        changes = [("run","event","pull_request"),("run","head_sha",H55),("run","path",".github/workflows/unrelated.yml"),
                   ("asset","expired",True),("asset","name","unexpected"),("asset","digest","sha256:"+"f"*64)]
        for which,key,value in changes:
            api = self.fixture()
            path = f"{gate.API_ROOT}/actions/runs/123" if which == "run" else f"{gate.API_ROOT}/actions/artifacts/321"
            api.objects[path][key] = value
            with self.subTest(key=key,value=value),self.assertRaises(ValueError):
                PUBLISH["artifact_identity"](api,**arguments)
        api = self.fixture()
        api.objects[f"{gate.API_ROOT}/actions/runs/123/jobs?filter=latest"][1]["conclusion"] = "skipped"
        with self.assertRaisesRegex(ValueError,"did not succeed"):
            PUBLISH["artifact_identity"](api,**arguments)


    def test_action_digest_output_has_a_distinct_validated_api_boundary(self):
        # The pinned upload action emits bare hex; the API/download gate stays prefixed.
        boundary = PUBLISH.get("action_artifact_digest")
        self.assertTrue(callable(boundary), "Pinned action output requires an explicit validated API-form boundary")
        raw = "e" * 64
        api_digest = boundary(raw)
        self.assertEqual(api_digest, "sha256:" + raw)
        arguments = dict(run_id=123, artifact_id=321, source=R)
        self.assertEqual(PUBLISH["artifact_identity"](self.fixture(), artifact_digest=api_digest, **arguments)["id"], 321)
        with self.assertRaisesRegex(ValueError, "Artifact source/id/digest"):
            PUBLISH["artifact_identity"](self.fixture(), artifact_digest=raw, **arguments)
        for malformed in ("", raw[:-1], raw+"0", "E"*64, "g"*64, "sha256:"+raw, raw+"\n", None):
            with self.subTest(malformed=malformed), self.assertRaises(ValueError):
                boundary(malformed)


class SixFilePublication(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="mercury-publish-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion="0.5.6"\n', encoding="utf-8")
        (self.root / "Mercury-windows-AMD64-setup.exe").write_bytes(b"SYNTHETIC NOT EXECUTABLE INSTALLER FIXTURE\n")
        (self.root / "Mercury-windows-AMD64.zip").write_bytes(b"SYNTHETIC NOT REAL ZIP, verifier CUA isolated in payload tests\n")
        STAGE["stage_release"](manifest=self.root/"Cargo.toml", dist=self.root,target_cpu="znver4",commit=R,run_id="123")
        self.directory = self.root/"release"
        self.records = STAGE["verify_release"](self.directory, version="0.5.6",commit=R,run_id="123",verify_cua=False)
        self.api = FakeGithub()
        self.api.objects[f"{gate.API_ROOT}/git/commits/{R}"] = dict(sha=R, tree={"sha":T}, parents=[])
        self.body = "Synthetic reviewed Zen 4 only notes and fixed exact provenance"

    def publish(self):
        return PUBLISH["publish"](self.api,self.directory,self.records,source=R,tree=T,body=self.body,release_guard=lambda: None)

    def test_real_stager_six_files_byte_aliases_and_hashes(self):
        self.assertEqual(len(self.records), 6)
        installer = self.records["Mercury-windows-AMD64-setup.exe"]["sha256"]
        self.assertEqual(installer, self.records[STAGE["LEGACY_INSTALLER"]]["sha256"])
        for name in ("Mercury-windows-AMD64-setup.exe", PUBLISH["PREFIX"]+"-BUILD-INFO.txt"):
            path = self.directory/name
            original = path.read_bytes()
            path.write_bytes(original+b"tamper")
            with self.assertRaisesRegex(ValueError,"checksum"):
                STAGE["verify_release"](self.directory,version="0.5.6",commit=R,run_id="123",verify_cua=False)
            path.write_bytes(original)
        with self.assertRaisesRegex(ValueError,"provenance"):
            STAGE["verify_release"](self.directory,version="0.5.6",commit=H55,run_id="123",verify_cua=False)

    def test_duplicate_checksums_and_alias_changes_are_not_hidden_by_rehashing(self):
        sums = self.directory/(PUBLISH["PREFIX"]+"-SHA256SUMS.txt")
        original = sums.read_bytes()
        sums.write_bytes(original+original.splitlines(keepends=True)[0])
        with self.assertRaisesRegex(ValueError,"duplicate"):
            STAGE["verify_release"](self.directory,version="0.5.6",commit=R,run_id="123",verify_cua=False)
        sums.write_bytes(original)
        alias = self.directory/STAGE["LEGACY_INSTALLER"]
        alias.write_bytes(b"synthetic different alias")
        lines = []
        for path in sorted(self.directory.iterdir()):
            if path != sums:
                lines.append(hashlib.sha256(path.read_bytes()).hexdigest()+"  "+path.name+"\n")
        sums.write_text("".join(lines),encoding="utf-8",newline="\n")
        with self.assertRaisesRegex(ValueError,"byte-identical"):
            STAGE["verify_release"](self.directory,version="0.5.6",commit=R,run_id="123",verify_cua=False)

    def test_draft_first_exact_asset_readback_publish_then_idempotent_noop(self):
        result = self.publish()
        self.assertEqual(result["release_id"], 1)
        self.assertFalse(self.api.release["draft"])
        self.assertEqual(len(self.api.assets),6)
        post = next(w for w in self.api.writes if w[0] == "POST" and w[1].endswith("/releases"))
        self.assertTrue(post[2]["draft"])
        self.assertEqual(self.api.writes[-1][2], dict(draft=False,prerelease=False,make_latest="true"))
        writes = copy.deepcopy(self.api.writes)
        self.publish()
        self.assertEqual(self.api.writes,writes)

    def test_lost_upload_response_resumes_without_replacement(self):
        name = sorted(self.records)[1]
        self.api.fail_after = name
        with self.assertRaisesRegex(OSError,"AFTER durable"):
            self.publish()
        self.assertTrue(self.api.release["draft"])
        self.api.fail_after = None
        self.publish()
        self.assertEqual(sum(w[0] == "UPLOAD" and w[1] == name for w in self.api.writes),1)
        self.assertEqual(len(self.api.assets),6)

    def test_lost_tag_and_publication_responses_reconcile_on_new_invocation(self):
        for path in (gate.API_ROOT+"/git/refs", gate.API_ROOT+"/releases/1"):
            self.api = FakeGithub()
            self.api.objects[f"{gate.API_ROOT}/git/commits/{R}"] = dict(sha=R,tree={"sha":T},parents=[])
            self.api.fail_after = path
            with self.subTest(path=path), self.assertRaises(OSError): self.publish()
            self.api.fail_after = None
            self.publish()
            self.assertEqual(sum(w[0] == "POST" and w[1].endswith("/git/refs") for w in self.api.writes),1)

    def test_wrong_tag_unrelated_draft_extra_partial_mismatched_bytes_stop(self):
        self.api.tags = H55
        with self.assertRaisesRegex(ValueError,"different source"):
            self.publish()
        self.assertEqual(self.api.writes,[])
        self.api.tags = None
        self.api.fail_after = sorted(self.records)[0]
        with self.assertRaises(OSError): self.publish()
        self.api.fail_after = None
        original = copy.deepcopy(self.api.assets[0])
        for change in (dict(name="unexpected.exe"),dict(state="starter"),dict(digest="sha256:"+"0"*64)):
            self.api.assets[0] = dict(original,**change)
            before = copy.deepcopy(self.api.writes)
            with self.subTest(change=change), self.assertRaises(ValueError): self.publish()
            self.assertEqual(self.api.writes,before)
        self.api.assets[0] = original
        self.api.release["body"] = "unrelated"
        with self.assertRaisesRegex(ValueError,"release identity"): self.publish()

    def test_published_release_without_tag_is_not_automatically_repaired(self):
        self.publish()
        self.api.tags = None
        before = copy.deepcopy(self.api.writes)
        with self.assertRaisesRegex(ValueError,"without pinned tag"):
            self.publish()
        self.assertEqual(self.api.writes,before)

    def test_actual_updater_numeric_ordering_is_not_latest_flag(self):
        self.api.unexpected_feed = True
        with self.assertRaisesRegex(ValueError,"updater feed"):
            self.publish()
        self.assertIsNone(self.api.release, "Updater ordering conflict is caught BEFORE any publication write")
        self.assertEqual(self.api.writes, [])
        self.assertGreater(PUBLISH["updater_version"]("v0.5.6-main.99"), PUBLISH["updater_version"]("v0.5.6"))

    def test_competing_equal_updater_version_refuses_before_any_write(self):
        # Independent updater examples: same numeric key, different visible tags.
        for tag in ("souffle-test-0.5.6", "v0.5.6+build.7", "0.5.6"):
            with self.subTest(tag=tag):
                self.api = FakeGithub()
                self.api.objects[f"{gate.API_ROOT}/git/commits/{R}"] = dict(sha=R, tree={"sha":T}, parents=[])
                original_get = self.api.get
                def competing_feed(path, *args, **kwargs):
                    rows = original_get(path, *args, **kwargs)
                    if path == "/repositories/1503297397/releases?per_page=30":
                        rows.append(dict(id=999, tag_name=tag, draft=False, assets=[],
                            html_url=f"https://github.com/lmaohhh/mercury-souffle/releases/tag/{tag}"))
                    return rows
                self.api.get = competing_feed
                with self.assertRaisesRegex(ValueError, "competing equal"):
                    self.publish()
                self.assertIsNone(self.api.release)
                self.assertIsNone(self.api.tags)
                self.assertEqual(self.api.writes, [])

    def test_updater_version_matches_native_prefix_ascii_and_u64_rules(self):
        examples = {
            "v0.5.6": (0, 5, 6, 0),
            "souffle-test-0.5.6-main.9+build.7": (0, 5, 6, 9),
            "000.05.006": (0, 5, 6, 0),
            "souffle-test-v0.5.6": None,
            "v0.5.6+private/metadata": None,
            "v0.5.6+日本語": None,
            "v18446744073709551616.5.6": None,
            "v0.5.6-main.18446744073709551616": None,
            "v18446744073709551615.5.6": (18446744073709551615, 5, 6, 0),
        }
        for tag, expected in examples.items():
            with self.subTest(tag=tag):
                self.assertEqual(PUBLISH["updater_version"](tag), expected)

    def test_updater_last_equal_and_exact_trusted_page_match_native_selector(self):
        def release(identity, tag, *, draft=False, page=None):
            return dict(id=identity, tag_name=tag, draft=draft,
                html_url=page or f"https://github.com/lmaohhh/mercury-souffle/releases/tag/{tag}")
        first = release(1, "v0.5.6")
        last = release(2, "souffle-test-0.5.6+build.7")
        ignored = [release(3, "v9.0.0", draft=True),
                   release(4, "v9.0.0", page="https://unrelated.example/releases/tag/v9.0.0"),
                   release(5, "v0.5.6+日本語")]
        self.assertEqual(PUBLISH["updater_newest"]([first, last] + ignored)["id"], 2)
        self.assertEqual(PUBLISH["updater_newest"]([last, first] + ignored)["id"], 1)
        self.assertIsNone(PUBLISH["updater_newest"](ignored))




if __name__ == "__main__":
    unittest.main()