#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Hermetic fixtures for tools/registry_cell_guard.py (no build)."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GUARD = ROOT / 'tools/registry_cell_guard.py'


def run(script, *args):
    return subprocess.run([sys.executable, str(script), *map(str, args)],
                          cwd=ROOT, capture_output=True, text=True, check=False)


CELL_SOURCE = '''\
use std::sync::atomic::AtomicPtr;
static CELL: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
fn leak(b: Box<u8>) -> *mut u8 { Box::into_raw(b) }
'''

CONSUMER_SOURCE = '''\
static BREG: crate::registry_cell::OptRegistryCell<u8> =
    crate::registry_cell::OptRegistryCell::new(8);
fn breg() -> Option<&'static u8> { BREG.get_or_init(|| None) }
'''


class RegistryCellGuardTests(unittest.TestCase):
    def make_root(self, root):
        (root / 'src').mkdir(parents=True)
        crate = root / 'worldgen'
        src = crate / 'src'
        src.mkdir(parents=True)
        (crate / 'Cargo.toml').write_text(
            '[package]\nname = "worldgen"\n', encoding='utf-8')
        (src / 'registry_cell.rs').write_text(CELL_SOURCE, encoding='utf-8')
        (src / 'block_registry.rs').write_text(CONSUMER_SOURCE, encoding='utf-8')
        return src

    def test_clean_tree_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_root(Path(tmp))
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_into_raw_outside_the_cell_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_root(Path(tmp))
            (src / 'other.rs').write_text(
                'fn leak(b: Box<u8>) -> *mut u8 { Box::into_raw(b) }\n',
                encoding='utf-8')
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('other.rs', result.stdout)
            self.assertIn('into_raw', result.stdout)

    def test_atomic_ptr_outside_the_cell_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_root(Path(tmp))
            (src / 'slot.rs').write_text(
                'use std::sync::atomic::AtomicPtr;\n'
                'static SLOT: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());\n',
                encoding='utf-8')
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('AtomicPtr', result.stdout)

    def test_test_only_code_is_masked(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_root(Path(tmp))
            (src / 'fixture.rs').write_text(
                '#[cfg(test)]\nmod tests {\n'
                '    fn leak(b: Box<u8>) -> *mut u8 { Box::into_raw(b) }\n'
                '}\n',
                encoding='utf-8')
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_ffi_allowlist_entries_still_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_root(Path(tmp))
            for crate in ('client-kernel', 'mod-offload'):
                ffi = Path(tmp) / crate / 'src'
                ffi.mkdir(parents=True)
                (ffi / 'ffi.rs').write_text(
                    'fn handoff(b: Box<u8>) -> *mut u8 { Box::into_raw(b) }\n',
                    encoding='utf-8')
            # The allowlisted paths must sit under a */Cargo.toml crate src/.
            for crate in ('client-kernel', 'mod-offload'):
                (Path(tmp) / crate / 'Cargo.toml').write_text(
                    '[package]\nname = "x"\n', encoding='utf-8')
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_consumer_must_reference_the_cell(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = self.make_root(Path(tmp))
            (src / 'block_registry.rs').write_text(
                'static BREG: AtomicUsize = AtomicUsize::new(0);\n',
                encoding='utf-8')
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('registry_cell::', result.stdout)

    def test_missing_cell_module_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'src').mkdir(parents=True)
            crate = root / 'worldgen'
            src = crate / 'src'
            src.mkdir(parents=True)
            (crate / 'Cargo.toml').write_text(
                '[package]\nname = "worldgen"\n', encoding='utf-8')
            (src / 'block_registry.rs').write_text(CONSUMER_SOURCE, encoding='utf-8')
            result = run(GUARD, '--root', tmp)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('registry_cell.rs', result.stdout)


if __name__ == '__main__':
    unittest.main()
