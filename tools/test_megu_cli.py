#!/usr/bin/env python3
"""Self-tests for tools/megu_cli (index, locate, slice, extract-plan, world_tx_audit, doctor)."""
from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from megu_cli.gate import audit_world_tx
from megu_cli.index import compute_extract_plan, load_or_update_index, locate_symbols, slice_target


class MeguCliTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.idx, cls.stats = load_or_update_index(rebuild=False)

    def test_index_covers_workspace(self) -> None:
        self.assertGreater(len(self.idx["files"]), 1200)
        self.assertIn("src/main.rs", self.idx["files"])
        self.assertIn("src/world/world_write_funnel.rs", self.idx["files"])

    def test_locate_and_slice_exact_symbol(self) -> None:
        hits = locate_symbols(self.idx, "write_world_cell_mirrored", kind="fn", prod_only=True)
        self.assertTrue(any("world_write_funnel.rs" in l for l in hits), hits)
        rc, body = slice_target(self.idx, "src/world/world_write_funnel.rs:write_world_cell_mirrored")
        self.assertEqual(rc, 0)
        self.assertIn("fn write_world_cell_mirrored", body)
        self.assertIn("WorldTx::for_dim", body)

    def test_extract_plan_ranks_candidates(self) -> None:
        lines = compute_extract_plan(self.idx, top_n=5)
        self.assertGreaterEqual(len(lines), 6)
        self.assertIn("CRATE-EXTRACTION CANDIDATES", lines[0])

    def test_world_tx_audit_classifies_funnel(self) -> None:
        _, lines, _ = audit_world_tx(self.idx)
        self.assertIn("world_tx_audit:", lines[0])

    def test_cli_doctor_runs_cleanly(self) -> None:
        p = subprocess.run(["python3", "tools/megu", "doctor"], cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("MEGU DOCTOR", p.stdout)


if __name__ == "__main__":
    unittest.main()
