"""Synthetic B8 boundary tests: no worker, host, disk, DLL or live timer."""
import ctypes  # pre-import the stdlib, never load the WinAPI backend
import ctypes.wintypes
import io
from pathlib import PurePosixPath
import stat
import sys
from types import SimpleNamespace as NS
import unittest
from unittest import mock


def deny_native(event, args):
    if event.startswith(("subprocess.", "socket.", "ctypes.dl", "ctypes.call_function",
                         "os.system", "os.spawn", "os.exec", "os.startfile")):
        raise AssertionError(event)


if __name__ == "__main__":
    sys.addaudithook(deny_native)

import cua_wrapper_perf_common as c
import cua_wrapper_perf as runner
import cua_wrapper_perf_verify as v
import cua_wrapper_perf_win as w


class MemoryPath(PurePosixPath):
    """Only model the file operations used here. Refuse link traversal."""
    @classmethod
    def reset(cls):
        cls.nodes = {}
        cls.serial = 0
        cls.deny = set()
        cls.reads = []
        cls('/').create(True)

    def create(self, directory=False):
        if self in self.nodes:
            raise FileExistsError()
        type(self).serial += 1
        self.nodes[self] = NS(st_mode=stat.S_IFDIR if directory else stat.S_IFREG,
                              st_size=0, st_dev=1, st_ino=self.serial, st_nlink=1,
                              st_file_attributes=0, st_mtime_ns=0, st_ctime_ns=0, data=b'')

    def lstat(self):
        if self not in self.nodes:
            raise FileNotFoundError()
        return self.nodes[self]

    stat = lstat

    def resolve(self):
        return self

    def exists(self):
        return self in self.nodes

    def is_file(self):
        return self.exists() and stat.S_ISREG(self.lstat().st_mode)

    def is_symlink(self):
        return self.exists() and stat.S_ISLNK(self.lstat().st_mode)

    def is_dir(self):
        return self.exists() and stat.S_ISDIR(self.lstat().st_mode)

    def iterdir(self):
        if self.lstat().st_file_attributes & 1024:
            raise AssertionError('followed directory reparse point')
        return iter([p for p in self.nodes if p != self and p.parent == self])

    def rglob(self, pattern):
        assert pattern == '*'
        return (p for p in self.nodes if self in p.parents)

    def mkdir(self, parents=False, exist_ok=False):
        if parents and not self.parent.exists():
            self.parent.mkdir(parents=True)
        if not (exist_ok and self.is_dir()):
            self.create(True)

    def touch(self, exist_ok=False):
        self.create()

    def unlink(self):
        del self.nodes[self]

    def rename(self, other):
        if other.exists():
            raise FileExistsError()
        self.nodes[other] = self.nodes.pop(self)
        return other

    def open(self, mode='rb', **kw):
        if mode != 'rb' and self in self.deny:
            raise PermissionError('synthetic refusal')
        if 'x' in mode or (not self.exists() and ('a' in mode or 'w' in mode)):
            self.create()
        node = self.lstat()
        if node.st_file_attributes & 1024:
            raise AssertionError('followed file reparse point')
        if 'r' in mode:
            self.reads.append(self)

        class Stream(io.BytesIO):
            def fileno(stream):
                return node

            def flush(stream):
                if mode != 'rb':
                    node.data = stream.getvalue()
                    node.st_size = len(node.data)
                    node.st_mtime_ns += 1

            def close(stream):
                if not stream.closed:
                    stream.flush()
                super().close()

        handle = Stream(b'' if 'w' in mode else node.data)
        if 'a' in mode:
            handle.seek(0, 2)
        return handle

    def write_bytes(self, data):
        with self.open('wb') as f:
            return f.write(data)

    def read_bytes(self):
        with self.open('rb') as f:
            return f.read()


FILES = {'run.json', 'events.jsonl', 'rows.jsonl', 'allocations.jsonl', 'calibration.json',
         'cleanup.jsonl', 'summary.json', 'console.jsonl', 'peer-evidence.json'}


class Accounting(unittest.TestCase):
    def setUp(self):
        MemoryPath.reset()
        for module in (c, runner, v, w):
            self.enterContext(mock.patch.object(module, 'Path', MemoryPath))
        self.enterContext(mock.patch.object(c, 'open', MemoryPath.open, create=True))
        self.enterContext(mock.patch.object(c, 'os', NS(fstat=lambda node: node)))
        self.enterContext(mock.patch.object(w, 'WinAPI', return_value=NS(affinity=lambda: 1)))
        self.enterContext(mock.patch.object(w, 'threading', NS(
            Thread=lambda **kw: NS(start=lambda: None, join=lambda **kw: None, is_alive=lambda: False),
            Event=w.threading.Event, Lock=w.threading.Lock, RLock=w.threading.RLock)))
        self.root = MemoryPath('/output')
        self.root.mkdir()
        self.results = self.root / 'results'

    def layout(self):
        # Real build structure; no preflight-private leftover. Stop deliberately
        # at the next (overlay/status) check, not a fake passing benchmark.
        self.args = NS(output=self.root, base=c.BASE, candidate='a'*40,
                       overlay_manifest=MemoryPath('/overlay'))
        self.args.overlay_manifest.write_bytes(b'overlay control')
        images = {a+'-'+m: a+'-'+m for a in ('baseline','control','candidate')
                  for m in ('time','alloc')}
        images['native-peer'] = 'native-peer'
        build = dict(schema=1, base=c.BASE, candidate=self.args.candidate, overlay_sha256='0'*64,
                     static_inventory={}, static_sizes={}, executables={})
        files = {f'inputs/{key}.exe': value.replace('control','baseline').encode()
                 for key, value in images.items()}
        for arm in ('baseline','candidate'):
            files.update({arm+'.tar': b'tar', 'sources/'+arm+'/Cargo.lock': b'lock',
                          'logs/'+arm+'-archive.stdout': b'',
                          'targets/'+arm+'-time/release/item': b'ordinary target'})
        for name, data in files.items():
            p = self.root/'static'/name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
            build['static_inventory'][name] = c.digest(data)
            build['static_sizes'][name] = len(data)
            if p.suffix == '.exe':
                receipt = dict(path='static/'+name, sha256=c.digest(data))
                if p.stem == 'native-peer':
                    build['peer'] = dict(receipt, bytes=len(data))
                else:
                    build['executables'][p.stem] = receipt
        (self.root/'build.json').write_bytes(c.compact(build)+b'\n')
        self.build = build

    def complete_layout(self):
        self.layout()
        self.results.mkdir()
        (self.root/'measure-private').mkdir()
        for name in FILES:
            (self.results/name).write_bytes(b'{"schema":0}\n')
        # The closed schema must reject an incomplete file before reading its status.
        with self.assertRaisesRegex(c.Invalid, 'run fields'):
            v.verify_results(self.results, self.build)
        incomplete = dict(schema=1, status='incomplete', limits=c.LIMITS, phases={},
                          build_sha256='0' * 64, overlay_sha256='1' * 64, affinity=[],
                          monitor={}, claims={}, supervision='', platform={})
        (self.results/'run.json').write_bytes(c.compact(incomplete) + b'\n')
        with self.assertRaisesRegex(c.Invalid, 'run status'):
            v.verify_results(self.results, self.build)

    def test_build_and_completed_tree_admission(self):
        self.layout()
        with self.assertRaisesRegex(c.Invalid, 'overlay identity'):
            v.verify_build(self.args)
        for path in ('unknown.exe', 'static/inputs/extra', 'static/targets/foreign', 'preflight-private'):
            p = self.root/path
            p.write_bytes(b'x')
            p.lstat().st_size = 9*c.MIB
            with self.subTest(path=path), self.assertRaisesRegex(c.Invalid, 'output|static'):
                v.verify_build(self.args)
            p.unlink()

    def test_result_inventory_is_fresh(self):
        self.complete_layout()
        for path in ('unknown.exe', 'static/unlisted.exe', 'static/targets/extra'):
            p = self.root/path
            p.write_bytes(b'x')
            p.lstat().st_size = 9*c.MIB
            with self.subTest(path=path), self.assertRaisesRegex(c.Invalid, 'output|static'):
                v.verify_results(self.results, self.build)
            p.unlink()
        for path in ('static/sources/baseline/Cargo.lock', 'build.json'):
            p = self.root/path
            original = p.read_bytes()
            p.write_bytes(b'!'+original[1:])
            with self.subTest(path=path), self.assertRaisesRegex(c.Invalid, 'build|static'):
                v.verify_results(self.results, self.build)
            p.write_bytes(original)
        p = self.root/'static/logs/baseline-archive.stdout'
        p.unlink()
        with self.assertRaisesRegex(c.Invalid, 'static'):
            v.verify_results(self.results, self.build)

    def test_exact_receipt_types_and_keys(self):
        self.complete_layout()
        for field, key, value in [('static_sizes','logs/candidate-archive.stdout',False),
                                  ('static_sizes','inputs/extra.exe',1),
                                  ('static_inventory','../outside','0'*64),
                                  ('static_sizes','inputs/native-peer.exe',1)]:
            build = {**self.build, field:{**self.build[field],key:value}}
            (self.root/'build.json').write_bytes(c.compact(build)+b'\n')
            with self.subTest(key=key), self.assertRaisesRegex(c.Invalid, 'static|integer|inventory'):
                v.verify_results(self.results, build)

    def test_no_output_reparse_or_hardlinks(self):
        self.complete_layout()
        for path in ('static', 'static/inputs', 'static/inputs/native-peer.exe', 'build.json',
                     'results/summary.json', 'static/targets/candidate-time/release/item'):
            node = (self.root/path).lstat()
            node.st_nlink = 2
            if stat.S_ISREG(node.st_mode):
                with self.subTest(link=path), self.assertRaisesRegex(c.Invalid, 'link|static|output'):
                    v.verify_results(self.results, self.build)
            node.st_nlink = 1
            node.st_file_attributes = 1024
            with self.subTest(reparse=path), self.assertRaisesRegex(c.Invalid, 'reparse|output|static'):
                v.verify_results(self.results, self.build)
            node.st_file_attributes = 0

    def cargo_layout(self, prefix='targets/candidate-time', other=None):
        MemoryPath.reset()
        self.root.mkdir()
        self.layout()
        static = self.root/'static'
        folder = 'release/build/serde-1234567890abcdef'
        first = static/prefix/folder/'build-script-build.exe'
        second = static/(other or prefix)/folder/'build_script_build-1234567890abcdef.exe'
        pdb = static/'inputs/native-peer.pdb'
        for path, data in ((first, b'build script'), (second, b'build script'), (pdb, b'symbols')):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            name = path.relative_to(static).as_posix()
            self.build['static_inventory'][name] = c.digest(data)
            self.build['static_sizes'][name] = len(data)
        # Separate observations of one file, so inconsistent stats can be injected.
        second.lstat().st_ino = first.lstat().st_ino
        first.lstat().st_nlink = second.lstat().st_nlink = 2
        (self.root/'build.json').write_bytes(c.compact(self.build)+b'\n')
        return first, second, pdb

    def test_cargo_groups_and_peer_symbols(self):
        for key in ('baseline-time', 'baseline-alloc', 'candidate-time', 'candidate-alloc'):
            with self.subTest(key=key):
                a, b, pdb = self.cargo_layout('targets/'+key)
                with self.assertRaisesRegex(c.Invalid, 'overlay identity'):
                    v.verify_build(self.args)
                inventory = c.OutputInventory(self.root, self.build, complete=False)
                self.assertTrue({a, b, pdb} <= set(inventory.snapshot))
                self.results.mkdir()
                (self.root/'measure-private').mkdir()
                inventory.bind()
                MemoryPath.reads.clear()
                iterdir = MemoryPath.iterdir
                def top_only(path):
                    self.assertIn(path, (self.root, self.root/'static'))
                    return iterdir(path)
                with mock.patch.object(MemoryPath, 'iterdir', top_only):
                    for _ in range(len(inventory.snapshot)):
                        inventory.sample()
                self.assertEqual(MemoryPath.reads, [])
                inventory.unchanged()
                for name in FILES:
                    (self.results/name).write_bytes(b'{}')
                c.verify_output(self.results, self.build)
                self.assertTrue({a, b, pdb} <= set(MemoryPath.reads))

    def test_cargo_group_scope(self):
        for prefix, other in [('targets/candidate-time', 'targets/baseline-time'),
                              ('targets/candidate-time', 'targets/candidate-alloc'),
                              ('targets/control-time', None), ('targets/candidate-time-extra', None),
                              ('logs', None), ('sources/baseline', None), ('inputs', None)]:
            self.cargo_layout(prefix, other)
            with self.subTest(prefix=prefix, other=other), self.assertRaises(c.Invalid):
                c.OutputInventory(self.root, self.build)
        self.cargo_layout()
        a, b = (self.root/'static/inputs'/name for name in ('baseline-time.exe', 'control-time.exe'))
        b.lstat().st_ino = a.lstat().st_ino
        a.lstat().st_nlink = b.lstat().st_nlink = 2
        with self.assertRaises(c.Invalid):
            c.OutputInventory(self.root, self.build)

    def test_cargo_group_receipts(self):
        for fault in ('omitted alias', 'unlisted pdb', 'missing alias', 'different hash', 'different size'):
            a, b, pdb = self.cargo_layout()
            path = pdb if fault == 'unlisted pdb' else b
            key = path.relative_to(self.root/'static').as_posix()
            if fault == 'missing alias':
                path.unlink()
            elif fault.startswith('different'):
                # Each path still matches its own receipt, but not its alias.
                data = b'X'*a.stat().st_size + (b'!' if fault == 'different size' else b'')
                path.write_bytes(data)
                self.build['static_inventory'][key] = c.digest(data)
                self.build['static_sizes'][key] = len(data)
            else:
                del self.build['static_inventory'][key], self.build['static_sizes'][key]
            (self.root/'build.json').write_bytes(c.compact(self.build)+b'\n')
            with self.subTest(fault=fault), self.assertRaises(c.Invalid):
                c.OutputInventory(self.root, self.build)

    def test_cargo_group_identity_and_count(self):
        a, b, _ = self.cargo_layout()
        for field, left, right in [('st_nlink', 3, 3), ('st_nlink', 2, 1), ('st_nlink', 2, 3),
                                   ('st_ino', 0, 0), ('st_dev', 1, 2), ('st_dev', 0, 0),
                                   ('st_file_attributes', 0, 1024), ('st_mode', stat.S_IFREG, stat.S_IFLNK)]:
            with self.subTest(field=field, values=(left, right)), \
                    mock.patch.object(a.stat(), field, left), mock.patch.object(b.stat(), field, right), \
                    self.assertRaises(c.Invalid):
                c.OutputInventory(self.root, self.build)

    def test_cargo_group_drift_at_sample_and_cold_scan(self):
        a, b, _ = self.cargo_layout()
        inventory = c.OutputInventory(self.root, self.build)
        self.results.mkdir()
        (self.root/'measure-private').mkdir()
        inventory.bind()
        for field, value in [('st_nlink', 3), ('st_ino', 999), ('st_file_attributes', 1024)]:
            with self.subTest(field=field), mock.patch.object(b.stat(), field, value):
                inventory.samples = iter([a])  # The other alias drifted.
                with self.assertRaises(c.Invalid):
                    inventory.sample()
                inventory.samples = iter([inventory.static])  # Force the cold scan to catch it.
                with self.assertRaises(c.Invalid):
                    inventory.unchanged()

    def test_live_roots_and_cold_only_hashes(self):
        self.layout()
        m = runner.Measurement(self.args, self.build, guard_factory=lambda *a, **kw: None)
        MemoryPath.reads.clear()
        for _ in range(5):
            m.store.check()
        self.assertFalse(any('static' in p.parts for p in MemoryPath.reads))
        for name in ('escape.exe','static/escape.exe','preflight-private'):
            p = self.root/name
            p.write_bytes(b'new')
            with self.subTest(name=name), self.assertRaisesRegex(c.Invalid, 'output|static'):
                m.store.check()
            p.unlink()
        (self.root/'build.json').lstat().st_nlink = 2
        with self.assertRaisesRegex(c.Invalid, 'link|output|build'):
            m.store.check()

    def test_reserve_exact_fit_no_second_monitor(self):
        store = c.ArtifactStore(self.results)
        calls = []
        def broken():
            calls.append(True)
            raise c.Invalid('private static input drift')
        store.external_size = lambda: 8*c.MIB-65536
        store.check()
        store.external_size = lambda: 8*c.MIB-65535
        with self.assertRaisesRegex(c.Invalid, 'artifact cap'):
            store.check()
        store.external_size = broken
        with self.assertRaisesRegex(c.Invalid, 'private static'):
            store.check()
        g = w.Guard(store, clock=lambda: 1)
        g.fail('monitor-fault:Invalid')
        self.assertEqual(len(calls), 1)
        self.assertEqual(c.read_json(self.results/'failure.json')['reason'], 'monitor-fault:Invalid')
        self.assertEqual(c.read_json(self.results/'failure-cleanup.json')['reaps'], [])

    def test_slots_share_one_reserve_and_success_is_exact(self):
        store = c.ArtifactStore(self.results)
        self.assertEqual(store.reserve, 65536)
        self.assertEqual(sum(p.stat().st_size for p in self.results.iterdir()), 65536)
        self.assertEqual(store.size(), 0)
        for name in FILES:
            store.put(name, {})
        store.finish()
        self.assertEqual({p.name for p in self.results.iterdir()}, FILES)
        self.assertEqual(store.size(), 9*3)

    def test_foreign_slot_never_written_or_disposed(self):
        store = c.ArtifactStore(self.results)
        slots = list(self.results.iterdir())
        self.assertTrue(slots)
        for p in slots:
            p.lstat().st_ino += 100
        with self.assertRaises(c.Invalid):
            store.failure({'reason':'cap'})
        with self.assertRaises(c.Invalid):
            store.finish()
        self.assertEqual(set(self.results.iterdir()), set(slots))

    def test_single_use_names_and_caps(self):
        store = c.ArtifactStore(self.results)
        with self.assertRaises(c.Invalid):
            store.failure({}, 'unlisted.json')
        with self.assertRaises(c.Invalid):
            store.failure({'reason':'x'*32768})
        for name in ('failure-event.json','hard-deadline.json','failure.json','failure-cleanup.json'):
            store.failure({'reason':'safe'}, name)
            self.assertLessEqual((self.results/name).stat().st_size, 32768)
            with self.assertRaises(c.Invalid):
                store.failure({}, name)
        self.assertLessEqual(sum(p.stat().st_size for p in self.results.iterdir()), 65536)

    def job(self, fault=False):
        rows = [dict(pid=i+10, role='worker' if i < 3 else 'peer',
                     identity=dict(created=i+42, path_sha256='b'*64, image_sha256='a'*64),
                     last=dict(rss=12000, commit=12000, peak_rss=13000, peak_commit=13000,
                               cycles=11000, exited=True, exit_code=0)) for i in range(45)]
        before = dict(processes=rows, events=[dict(event='assigned', **r['identity']) for r in rows],
                      members=[10,11,12], peak_job_bytes=80000, debug_failure=None)
        record = dict(before=before, forced=True, closed=True, orphans=[10],
                      final_members=[10] if fault else [], final_processes=rows,
                      errors=['OSError'] if fault else [])
        self.assertGreater(len(c.compact(record)), 32768)
        job = NS(closed=False, evidence=lambda: before, called=False)
        def reap(forced):
            job.called = forced
            job.prewritten = (self.results/'failure.json').exists()
            job.last_reap = record
            job.closed = True
            if fault:
                raise c.Invalid('cleanup failed')
            return record
        job.reap = reap
        return job

    def test_late_forced_cleanup_after_overshoot(self):
        store = c.ArtifactStore(self.results)
        store.external_size = lambda: 9*c.MIB
        g = w.Guard(store, clock=lambda: 1)
        job = self.job()
        g.jobs.append(job)
        g.fail('artifact-cap')
        self.assertTrue(job.called and job.prewritten)
        self.assertFalse(g.failure.get('cleanup_evidence_error'))
        self.assertEqual(c.read_json(self.results/'failure.json')['reason'], 'artifact-cap')
        summary = c.read_json(self.results/'failure-cleanup.json')['reaps'][0]
        self.assertEqual(summary['final_members'], [])
        self.assertTrue(summary['forced'] and summary['closed'])
        self.assertEqual(summary['process_count'], 45)
        self.assertEqual(summary['sha256'], c.digest(c.compact(job.last_reap)))
        self.assertNotIn('before', summary)

    def test_forced_cleanup_fits_even_with_full_timing_group(self):
        store = c.ArtifactStore(self.results)
        g = w.Guard(store, clock=lambda: 1)
        g.jobs.append(self.job())
        g.fail('phase-deadline')
        self.assertTrue(g.jobs[0].prewritten)
        self.assertNotIn('cleanup_evidence_error', g.failure)
        self.assertEqual(len(g.reaps[0]['final_processes']), 45)
        data = (self.results/'failure-cleanup.json').read_bytes()
        self.assertLessEqual(len(data), 32768)
        self.assertEqual(c.strict_json(data)['reason'], 'phase-deadline')

    def test_unknown_public_file_does_not_prevent_publication(self):
        store = c.ArtifactStore(self.results)
        store.public_names = FILES | {'failure.json', 'failure-cleanup.json'}
        rogue = self.results/'unlisted'
        rogue.write_bytes(b'foreign')
        with self.assertRaisesRegex(c.Invalid, 'unexpected public'):
            store.check()
        g = w.Guard(store, clock=lambda: 1)
        g.fail('monitor-fault:Invalid')
        self.assertFalse(g.failure.get('evidence_write_error'))
        self.assertFalse(g.failure.get('cleanup_evidence_error'))
        self.assertEqual(rogue.read_bytes(), b'foreign')

    def test_partial_disposal_or_refusal_fails_closed(self):
        store = c.ArtifactStore(self.results)
        reserved = list(self.results.iterdir())
        self.assertTrue(reserved)
        for path in reserved:
            path.lstat().st_nlink = 2
        with self.assertRaises(c.Invalid):
            store.finish()
        with self.assertRaises(c.Invalid):
            store.failure({'reason':'monitor-fault'})
        self.assertEqual(set(self.results.iterdir()), set(reserved))

    def test_reap_error_retains_actual_last_members(self):
        g = w.Guard(c.ArtifactStore(self.results), clock=lambda: 1)
        g.jobs.append(self.job(fault=True))
        g.fail('phase-deadline')
        self.assertEqual(g.failure['reap_error'], 'Invalid')
        reaps = c.read_json(self.results/'failure-cleanup.json')['reaps']
        self.assertTrue(reaps)
        self.assertEqual(reaps[0]['final_members'], [10])
        self.assertEqual(reaps[0]['errors'], ['OSError'])
        self.assertEqual(reaps[0]['reap_error'], 'Invalid')

    def test_disk_refusal_is_not_success_and_does_not_prevent_reap(self):
        store = c.ArtifactStore(self.results)
        MemoryPath.deny.update(self.results.iterdir())
        MemoryPath.deny.update([self.results/'failure.json', self.results/'failure-cleanup.json'])
        g = w.Guard(store, clock=lambda: 1)
        job = self.job()
        g.jobs.append(job)
        g.fail('phase-deadline')
        self.assertTrue(job.called)
        self.assertEqual(g.failure.get('evidence_write_error'), 'PermissionError')
        self.assertEqual(g.failure.get('cleanup_evidence_error'), 'PermissionError')
        self.assertFalse((self.results/'failure.json').exists())


if __name__ == '__main__':
    unittest.main()
