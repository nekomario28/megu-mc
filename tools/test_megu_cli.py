#!/usr/bin/env python3
"""Self-tests for tools/megu_cli (index, locate, slice, extract-plan, world_tx_audit, doctor)."""
from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

from megu_cli.autofix import check_forbidden_files
from megu_cli.cargo_ops import (
    cargo_env,
    count_json_errors,
    count_json_warnings,
    extract_json_diagnostics,
)
from megu_cli.gate import audit_world_tx
from megu_cli.index import compute_extract_plan, load_or_update_index, locate_symbols, slice_target
from megu_cli.main import build_parser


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

    def test_parser_wiring_and_forbidden_audit(self) -> None:
        ap = build_parser()
        g = ap.parse_args(["gate", "--changed", "--profile", "dev-iter", "--skip-tests-build"])
        self.assertEqual(g.profile, "dev-iter")
        self.assertTrue(g.skip_tests_build)
        g_def = ap.parse_args(["gate", "--changed"])
        self.assertIsNone(g_def.profile)
        f = ap.parse_args(["fix", "--dry-run", "--max-passes", "1"])
        self.assertTrue(f.dry_run)
        self.assertEqual(f.profile, "dev-iter")
        s = ap.parse_args(["ship", "feat: test", "--dry-run", "--clean-tmp"])
        self.assertTrue(s.dry_run)
        self.assertTrue(s.clean_tmp)
        r = ap.parse_args(["ratify", "--apply"])
        self.assertTrue(r.apply)
        self.assertEqual(check_forbidden_files(["world/level.dat", "src/main.rs"]), ["world/level.dat"])
        gf = ap.parse_args(["gate", "--fast"])
        self.assertTrue(gf.fast)
        ss = ap.parse_args(["ship", "feat: x", "--skip-gate"])
        self.assertTrue(ss.skip_gate)
        ck = ap.parse_args(["check", "--client", "--mod-suite", "--profile", "dev-fast"])
        self.assertTrue(ck.client)
        self.assertTrue(ck.mod_suite)
        self.assertEqual(ck.profile, "dev-fast")
        ts = ap.parse_args(["test", "--crates", "megu-core", "--filter", "foo", "--threads", "2"])
        self.assertEqual(ts.crates, ["megu-core"])
        self.assertEqual(ts.filt, "foo")
        self.assertEqual(ts.threads, 2)
        cq = ap.parse_args(["client-qa", "--live"])
        self.assertTrue(cq.live)
        self.assertFalse(cq.e2e)
        self.assertEqual(cq.profile, "dev-fast")
        cq_e2e = ap.parse_args(["client-qa", "--live", "--e2e", "--profile", "dev-iter"])
        self.assertTrue(cq_e2e.live)
        self.assertTrue(cq_e2e.e2e)
        self.assertEqual(cq_e2e.profile, "dev-iter")
        sqa = ap.parse_args(["survival-qa"])
        self.assertEqual(sqa.profile, "dev-fast")
        self.assertIsNone(sqa.acts)
        self.assertFalse(sqa.json)
        self.assertIsNone(sqa.timeout)
        sqa_opts = ap.parse_args(["survival-qa", "--profile", "dev-iter", "--acts", "act1,act2", "--json", "--timeout", "15"])
        self.assertEqual(sqa_opts.profile, "dev-iter")
        self.assertEqual(sqa_opts.acts, "act1,act2")
        self.assertTrue(sqa_opts.json)
        self.assertEqual(sqa_opts.timeout, 15.0)
        gx = ap.parse_args(["gui-xray", "--strict", "--json"])
        self.assertTrue(gx.strict)
        self.assertTrue(gx.json)
        fx = ap.parse_args(["feel-xray", "--strict"])
        self.assertTrue(fx.strict)
        self.assertFalse(fx.json)

    def test_cargo_env_and_json_diagnostics(self) -> None:
        env = cargo_env({"RUSTFLAGS": "-D warnings", "MEGU_WG_PROFILE": "1", "KEEP": "yes"})
        self.assertNotIn("RUSTFLAGS", env)
        self.assertNotIn("MEGU_WG_PROFILE", env)
        self.assertEqual(env["TMPDIR"], "/data/tmp")
        self.assertEqual(env["CARGO_TARGET_DIR"], "/data/tmp/megu-stepD-target")
        self.assertEqual(env["KEEP"], "yes")

        sample = "\n".join(
            [
                '{"reason":"compiler-message","message":{"level":"warning","rendered":"warn: unused x"}}',
                '{"reason":"compiler-message","message":{"level":"error","rendered":"err: bad type"}}',
                '{"reason":"compiler-artifact","target":{"name":"megu"}}',
            ]
        )
        self.assertEqual(count_json_warnings(sample), 1)
        self.assertEqual(count_json_errors(sample), 1)
        self.assertEqual(extract_json_diagnostics(sample), ["err: bad type"])
        warn_only = '{"reason":"compiler-message","message":{"level":"warning","rendered":"warn: only"}}'
        self.assertEqual(extract_json_diagnostics(warn_only), ["warn: only"])

    def test_cli_ratify_dry_run(self) -> None:
        p = subprocess.run(["python3", "tools/megu", "ratify"], cwd=ROOT, capture_output=True, text=True)
        self.assertIn(p.returncode, (0, 1), p.stderr)
        self.assertIn("ratify (DRY-RUN):", p.stdout)

    def test_cli_test_map(self) -> None:
        p = subprocess.run(
            ["python3", "tools/megu", "test-map", "src/stores/server_world.rs"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("crates:", p.stdout)
        self.assertIn("skip_megu: False", p.stdout)
        self.assertIn("megu_filters:", p.stdout)

    def test_cli_preflight_extract(self) -> None:
        p = subprocess.run(
            ["python3", "tools/megu", "refactor", "preflight-extract", "--path", "src/effects.rs", "--dst", "sim"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("preflight: src/effects.rs -> sim", p.stdout)
        self.assertLessEqual(len(p.stdout.strip().splitlines()), 25)


if __name__ == "__main__":
    unittest.main()
