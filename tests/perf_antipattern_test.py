#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Synthetic regression tests for tools/perf_antipattern_audit.py.

Each case copies the guard's real inputs (scanned sources + ratchet baseline)
into a temp root, injects one anti-pattern, and proves the gate fails with a
file:line finding — plus the negative controls proving comments, literals and
#[cfg(test)] items cannot trip the same checks.
"""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
GUARD = ROOT / 'tools/perf_antipattern_audit.py'
if str(ROOT / 'tools') not in sys.path:
    sys.path.insert(0, str(ROOT / 'tools'))


def run(*args):
    return subprocess.run([sys.executable, str(GUARD), *map(str, args)],
                          cwd=ROOT, capture_output=True, text=True, check=False)


class PerfAntipatternTests(unittest.TestCase):
    def test_live_repository_passes(self):
        result = run('--fail-on-stale')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_clean_fixture_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            result = run('--root', root)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_injected_regressions_fail(self):
        cases = (
            ('client-gpu/src/window.rs',
             'fn render_audit_probe() { std::fs::write("x", b"y"); }',
             'frame_blocking'),
            ('client-gpu/src/window.rs',
             'fn render_audit_probe(device: &Device) { '
             'let _ = device.poll(wgpu::PollType::wait_indefinitely()); }',
             'frame_blocking'),
            ('client-gpu/src/renderer.rs',
             'fn encode_audit_probe(rx: &Receiver<()>) { let _ = rx.recv(); }',
             'frame_blocking'),
            ('client-gpu/src/live_session.rs',
             'fn render_voxel_probe() { std::thread::sleep(std::time::Duration::from_millis(1)); }',
             'frame_blocking'),
            # unbounded_wait scans every client-gpu/src file, frame-named or
            # not — this is the class the HDR histogram readback hid in.
            ('client-gpu/src/hdr_tonemap.rs',
             'fn histogram_probe(device: &Device) { '
             'let _ = device.poll(wgpu::PollType::wait_indefinitely()); }',
             'unbounded_wait'),
            ('client-gpu/src/hdr_tonemap.rs',
             'fn histogram_probe(device: &Device) { let _ = device.poll('
             'wgpu::PollType::Wait { submission_index: None, timeout: None }); }',
             'unbounded_wait'),
            ('client-gpu/src/post_chain.rs',
             'fn readback_probe(rx: &Receiver<()>) { let _ = rx.recv(); }',
             'unbounded_wait'),
            # Nonzero baselines still ratchet: one more recv in renderer.rs
            # must fail even though worker/sync-readback sites are baselined.
            ('client-gpu/src/renderer.rs',
             'fn sync_probe(rx: &Receiver<()>) { let _ = rx.recv(); }',
             'unbounded_wait'),
            ('client-gpu/src/renderer.rs',
             'fn draw_audit_probe(device: &Device) { let _ = device.create_buffer(&d()); }',
             'frame_gpu_create'),
            ('client-gpu/src/window.rs',
             'fn encode_audit_probe(device: &Device) { let _ = device.create_texture(&d()); }',
             'frame_gpu_create'),
            ('src/main.rs', 'fn audit_probe(v: &mut Vec<i32>) { v.remove(0); }',
             'vec_remove_zero'),
            ('worldgen/src/worldgen.rs',
             'fn audit_probe() { std::thread::sleep(std::time::Duration::from_millis(1)); }',
             'server_thread_sleep'),
            ('worldgen/src/feature.rs',
             'fn audit_probe() { for _ in 0..4 { let _ = std::time::SystemTime::now(); } }',
             'hot_loop_systemtime'),
            ('worldgen/src/worldgen.rs',
             'fn audit_probe(&self) { for _ in 0..4 { let _ = self.blocks.clone(); } }',
             'hot_loop_map_clone'),
            ('client-gpu/src/live_session.rs',
             'fn audit_probe(w: &W) {\n    for x in 0..16 {\n        for y in 0..16 {\n'
             '            for z in 0..16 {\n                let _ = w.get_block_state(x, y, z);\n'
             '            }\n        }\n    }\n}',
             'uncached_cube_scan'),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            for name, snippet, rule in cases:
                with self.subTest(rule=rule, file=name):
                    path = root / name
                    original = path.read_text(encoding='utf-8')
                    path.write_text(snippet + '\n' + original, encoding='utf-8')
                    result = run('--root', root)
                    self.assertEqual(result.returncode, 1,
                                     f'{rule} not caught: {result.stdout + result.stderr}')
                    self.assertIn(f'{name}:', result.stdout)
                    self.assertIn(rule, result.stdout)
                    path.write_text(original, encoding='utf-8')

    def test_window_frame_audits_helpers_with_no_render_prefix(self):
        from rust_module_files import expand_rust_module
        module = 'client-gpu/src/window.rs'
        cases = (
            ('fn advance_frame(&mut self, dt: f32) -> (f32, f32) {',
             'std::fs::write("x", b"y");', 'frame_blocking'),
            ('fn poll_live_frame(&mut self, dt: f32, gameplay_modal_open: bool) -> Vec<Vec<u8>> {',
             'let _ = device.create_texture(&descriptor);', 'frame_gpu_create'),
            ('fn stage_live_scene_assets(',
             'let _ = device.create_buffer(&descriptor);', 'frame_gpu_create'),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            self.copy_window_module(root)
            members = [(p.relative_to(root).as_posix(), p)
                       for p in expand_rust_module(root / module, root=root,
                                                   include_tests=False)]
            for anchor, snippet, rule in cases:
                with self.subTest(helper=anchor):
                    matches = [(rel, path) for rel, path in members
                               if anchor in path.read_text(encoding='utf-8')]
                    self.assertEqual(len(matches), 1, matches)
                    name, path = matches[0]
                    original = path.read_text(encoding='utf-8')
                    self.assertEqual(original.count(anchor), 1)
                    start = original.index(anchor)
                    body = original.index('{', start) + 1
                    path.write_text(original[:body] + '\n' + snippet + original[body:],
                                    encoding='utf-8')
                    result = run('--root', root, '--json')
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    findings = json.loads(result.stdout)['findings']
                    self.assertEqual([(f['file'], f['rule'], f['line']) for f in findings],
                                     [(name, rule, original.count('\n', 0, body) + 2)])
                    path.write_text(original, encoding='utf-8')

    def test_window_does_not_treat_unreachable_helpers_as_hot(self):
        from rust_module_files import expand_rust_module
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            self.copy_window_module(root)
            body = 'fn render_frame(&mut self) {'
            matches = [p for p in expand_rust_module(root / 'client-gpu/src/window.rs',
                                                     root=root,
                                                     include_tests=False)
                       if body in p.read_text(encoding='utf-8')]
            self.assertEqual(len(matches), 1, matches)
            path = matches[0]
            original = path.read_text(encoding='utf-8')
            self.assertEqual(original.count(body), 1)
            path.write_text(
                'fn audit_cold_probe() { std::fs::write("x", b"y"); }\n'
                + original.replace(body, body + '\n        // audit_cold_probe();'),
                encoding='utf-8')
            result = run('--root', root, '--fail-on-stale')
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_masked_regions_cannot_trip_checks(self):
        # The same violations inside a comment, a string literal or a
        # cfg(test) item must stay invisible to the gate.
        snippet = (
            '// std::thread::sleep(std::time::Duration::from_millis(1));\n'
            'fn audit_probe() {\n'
            '    let _ = "std::fs::write(\\"x\\", b\\"y\\")";\n'
            '    /* v.remove(0); */\n'
            '}\n'
            '#[cfg(test)]\n'
            'mod audit_tests {\n'
            '    fn t() { std::thread::sleep(std::time::Duration::from_millis(1));\n'
            '             let mut v = Vec::new(); v.remove(0);\n'
            '             let _ = device.poll(wgpu::PollType::wait_indefinitely()); }\n'
            '}\n'
            '#[cfg(all(test, feature = "extra"))]\n'
            'fn cfg_all_test_probe() { std::thread::sleep(std::time::Duration::from_millis(1)); }\n')
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            for name in ('worldgen/src/worldgen.rs', 'client-gpu/src/window.rs'):
                with self.subTest(file=name):
                    path = root / name
                    original = path.read_text(encoding='utf-8')
                    path.write_text(snippet + original, encoding='utf-8')
                    result = run('--root', root)
                    self.assertEqual(result.returncode, 0,
                                     f'masked code tripped the gate: {result.stdout + result.stderr}')
                    path.write_text(original, encoding='utf-8')

    def test_bounded_waits_pass_unbounded_wait_gate(self):
        # The sanctioned shapes — bounded Wait, non-blocking Poll,
        # recv_timeout, try_recv — must not trip unbounded_wait even in a
        # file whose baseline ceiling is zero.
        snippet = (
            'fn audit_probe(device: &Device, rx: &Receiver<()>) {\n'
            '    let _ = device.poll(wgpu::PollType::Wait {\n'
            '        submission_index: None,\n'
            '        timeout: Some(std::time::Duration::from_secs(30)),\n'
            '    });\n'
            '    let _ = device.poll(wgpu::PollType::Poll);\n'
            '    let _ = rx.recv_timeout(std::time::Duration::from_secs(1));\n'
            '    let _ = rx.try_recv();\n'
            '}\n')
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            path = root / 'client-gpu/src/hdr_tonemap.rs'
            original = path.read_text(encoding='utf-8')
            path.write_text(snippet + original, encoding='utf-8')
            result = run('--root', root)
            self.assertEqual(result.returncode, 0,
                             f'bounded waits tripped the gate: {result.stdout + result.stderr}')

    def test_unwired_optimizer_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            # Both registered optimizers lose every non-test use at once.
            (root / 'src/live_mod_bridge.rs').write_text('fn audit_probe() {}\n', encoding='utf-8')
            result = run('--root', root)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('unwired_optimizer', result.stdout)
            self.assertIn('AutoRecipeMemoizer', result.stdout)
            self.assertIn('AdaptivePollBackoff', result.stdout)

    def test_newly_wired_optimizers_fail_when_calls_removed(self):
        # Every optimizer registered in WIRED must produce an
        # 'unwired_optimizer' finding the moment its last production use
        # disappears — proving each entry is live, not decorative.
        cases = (
            ('client-app/src/cli.rs', 'recommend_tuning'),
            ('client-gpu/src/window.rs', 'recommend_tuning'),
            ('src/play_protocol.rs', 'async_chunk_delivery'),
            ('src/play_protocol.rs', 'ChunkPacketCache'),
            ('worldgen/src/worldgen.rs', 'CoordHasher'),
            ('worldgen/src/jigsaw_structures.rs', 'rotated_jigsaws'),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            from rust_module_files import expand_rust_module
            for name, label in cases:
                with self.subTest(file=name, label=label):
                    members = expand_rust_module(root / name, root=root) or [root / name]
                    originals = {path: path.read_text(encoding='utf-8') for path in members}
                    for path in members:
                        path.write_text('fn audit_probe() {}\n', encoding='utf-8')
                    result = run('--root', root)
                    for path, text in originals.items():
                        path.write_text(text, encoding='utf-8')
                    self.assertEqual(result.returncode, 1,
                                     f'{label} not caught: {result.stdout + result.stderr}')
                    self.assertIn('unwired_optimizer', result.stdout)
                    self.assertIn(label, result.stdout)

    def test_decl_head_and_import_do_not_count_as_use(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            (root / 'src/live_mod_bridge.rs').write_text(
                'struct AutoRecipeMemoizer;\n'
                'type AdaptivePollBackoff = u32;\n'
                'use crate::x::{AutoRecipeMemoizer,\n    AdaptivePollBackoff};\n',
                encoding='utf-8')
            result = run('--root', root)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('unwired_optimizer', result.stdout)

    def test_json_report_and_stale_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            result = run('--root', root, '--json')
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            report = json.loads(result.stdout)
            self.assertTrue(report['ok'])
            self.assertFalse(report['findings'])
            self.assertGreaterEqual(report['files_scanned'], 52)
            self.assertIn('vec_remove_zero', report['counts'])
            # A ceiling above the current count is a stale-baseline tip only —
            # pass normally, fail under --fail-on-stale.
            baseline = json.loads(
                (root / 'audit/perf_antipattern_baseline.json').read_text(encoding='utf-8'))
            baseline['vec_remove_zero']['src/main.rs'] += 1
            (root / 'audit/perf_antipattern_baseline.json').write_text(
                json.dumps(baseline), encoding='utf-8')
            result = run('--root', root)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn('DOWN', result.stdout)
            result = run('--root', root, '--fail-on-stale')
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)

    def test_update_baseline_never_raises(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.copy_audit_inputs(root)
            (root / 'audit/perf_antipattern_baseline.json').unlink()
            result = run('--root', root, '--update-baseline')
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            written = json.loads(
                (root / 'audit/perf_antipattern_baseline.json').read_text(encoding='utf-8'))
            self.assertEqual(written['vec_remove_zero']['src/main.rs'], 0)
            # Baselines ratchet downward only: a hand-raised ceiling is pulled
            # back to the real count, never silently kept.
            written['vec_remove_zero']['src/main.rs'] = 99
            (root / 'audit/perf_antipattern_baseline.json').write_text(
                json.dumps(written), encoding='utf-8')
            result = run('--root', root, '--update-baseline')
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            written = json.loads(
                (root / 'audit/perf_antipattern_baseline.json').read_text(encoding='utf-8'))
            self.assertEqual(written['vec_remove_zero']['src/main.rs'], 0)

    def test_ci_calls_both_gates(self):
        workflow = (ROOT / '.github/workflows/ci.yml').read_text()
        self.assertIn('python3 tools/perf_antipattern_audit.py', workflow)
        self.assertIn('python3 tests/perf_antipattern_test.py', workflow)

    @staticmethod
    def copy_window_module(root):
        from rust_module_files import expand_rust_module
        for member in expand_rust_module(ROOT / 'client-gpu/src/window.rs', root=ROOT):
            rel = member.relative_to(ROOT).as_posix()
            dest = root / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(member, dest)

    @staticmethod
    def copy_audit_inputs(root):
        sys.path.insert(0, str(ROOT / 'tools'))
        from perf_antipattern_audit import BASELINE, RULES, WIRED
        names = {BASELINE.as_posix() if isinstance(BASELINE, Path) else BASELINE}
        for _, files, _ in RULES:
            names.update(files)
        for _, _, candidates, _ in WIRED:
            for pattern in candidates:
                if '*' in pattern:
                    names.update(p.relative_to(ROOT).as_posix()
                                 for p in ROOT.glob(pattern) if p.is_file())
                else:
                    names.add(pattern)
        (root / 'Cargo.toml').write_text('[workspace]\n', encoding='utf-8')
        from rust_module_files import expand_rust_module
        expanded = set(names)
        for name in sorted(names):
            if name.endswith('.rs') and (ROOT / name).is_file():
                for member in expand_rust_module(ROOT / name, root=ROOT):
                    expanded.add(member.relative_to(ROOT).as_posix())
        for name in sorted(expanded):
            source = ROOT / name
            if not source.is_file():
                continue
            dest = root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, dest)


if __name__ == '__main__':
    unittest.main()
