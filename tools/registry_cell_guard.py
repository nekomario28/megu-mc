#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Confine the leaked-generation registry cell to worldgen/src/registry_cell.rs.

`breg()` and the modded item table publish one immutable, intentionally
leaked generation through a raw pointer. The unsafe dereference and the
`Box::into_raw` leak that make that sound live in exactly one reviewed
module; this guard fails when the publication primitives spread:

* `AtomicPtr` — atomic publication of a raw address — is allowed only in
  `worldgen/src/registry_cell.rs`.
* `into_raw` — the leak primitive — is allowed only in
  `worldgen/src/registry_cell.rs` and the two FFI boundaries that hand boxed
  ownership to C callers.
* `worldgen/src/block_registry.rs` must keep naming `registry_cell::`, so the dense
  registries cannot silently bypass the cell.

`Box::leak`-based variants are not matched here: they still owe the general
unsafe ratchet a documented `unsafe` site for the dereference half, and no
such registry exists today. Test-only code is masked before scanning, as in
the other production guards.

Usage: python3 tools/registry_cell_guard.py [--root DIR]
Exit: 0 pass, 1 findings, 2 unreadable input.
"""
import argparse
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cfg_fork_audit as cf
import hardcode_guard_audit as hg

ROOT = Path(__file__).resolve().parents[1]

CELL = 'worldgen/src/registry_cell.rs'
CONSUMER = 'worldgen/src/block_registry.rs'
CONSUMER_NEEDLE = 'registry_cell::'

# `Box::into_raw` is also how CString/FFI boundaries hand ownership to C;
# those files are named one by one so a new leak site cannot hide among them.
INTO_RAW_ALLOWED = frozenset({
    CELL,
    'client-kernel/src/ffi.rs',
    'mod-offload/src/ffi.rs',
})
ATOMIC_PTR_ALLOWED = frozenset({CELL})

INTO_RAW_RE = re.compile(r'\binto_raw\s*\(')
ATOMIC_PTR_RE = re.compile(r'\bAtomicPtr\b')


def production_code(text):
    """Comment-, literal- and test-masked source with offsets preserved."""
    visible, literals = hg.production(text)
    chars = list(visible)
    for start, end, _ in literals:
        chars[start:end] = hg.blank(visible[start:end])
    return ''.join(chars)


def audit(root):
    findings = []
    cell_seen = False
    consumer_seen = False
    scanned = 0
    for file, rel in cf.rust_files(root):
        scanned += 1
        try:
            text = file.read_text(encoding='utf-8')
        except OSError as exc:
            return None, [f'{rel}: unreadable source: {exc}']
        code = production_code(text)
        if rel == CELL:
            cell_seen = True
        if INTO_RAW_RE.search(code) and rel not in INTO_RAW_ALLOWED:
            line = code.count('\n', 0, INTO_RAW_RE.search(code).start()) + 1
            findings.append(
                f'{rel}:{line}: into_raw outside the registry cell — leaked-generation '
                'publication belongs in worldgen/src/registry_cell.rs (FFI boundaries must be '
                'named in INTO_RAW_ALLOWED)')
        if ATOMIC_PTR_RE.search(code) and rel not in ATOMIC_PTR_ALLOWED:
            line = code.count('\n', 0, ATOMIC_PTR_RE.search(code).start()) + 1
            findings.append(
                f'{rel}:{line}: AtomicPtr outside worldgen/src/registry_cell.rs — atomic '
                'publication of a raw address is the registry-cell pattern')
        if rel == CONSUMER:
            consumer_seen = True
            if CONSUMER_NEEDLE not in code:
                findings.append(
                    f'{CONSUMER}: no {CONSUMER_NEEDLE} reference — the dense '
                    'registries must consume worldgen/src/registry_cell.rs')
    if not cell_seen:
        findings.append(f'{CELL}: missing — the leaked-generation cell module is gone')
    if not consumer_seen:
        findings.append(f'{CONSUMER}: missing — cannot verify the cell is consumed')
    return scanned, findings


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, default=ROOT)
    args = parser.parse_args(argv)
    scanned, findings = audit(args.root)
    if scanned is None:
        print(f'registry-cell guard: {findings[0]}', file=sys.stderr)
        return 2
    print(f"registry-cell guard: {'FAIL' if findings else 'PASS'} "
          f"({scanned} files, {len(findings)} findings)")
    for finding in findings:
        print('  ' + finding)
    return 1 if findings else 0


if __name__ == '__main__':
    sys.exit(main())
