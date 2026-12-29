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
from megu_cli.gate import audit_world_tx, check_audit_self_health, run_parallel_audits, run_preflight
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
        self.assertFalse(gx.only_diffs)
        gx_od = ap.parse_args(["gui-xray", "--only-diffs"])
        self.assertTrue(gx_od.only_diffs)
        fx = ap.parse_args(["feel-xray", "--strict"])
        self.assertTrue(fx.strict)
        self.assertFalse(fx.json)
        self.assertFalse(fx.only_diffs)
        fx_od = ap.parse_args(["feel-xray", "--only-diffs"])
        self.assertTrue(fx_od.only_diffs)
        fxx = ap.parse_args(["fx-xray", "--strict", "--json", "--only-diffs", "--domain", "lighting"])
        self.assertTrue(fxx.strict)
        self.assertTrue(fxx.json)
        self.assertTrue(fxx.only_diffs)
        self.assertEqual(fxx.domain, "lighting")
        fxx_def = ap.parse_args(["fx-xray"])
        self.assertFalse(fxx_def.strict)
        self.assertFalse(fxx_def.json)
        self.assertFalse(fxx_def.only_diffs)
        self.assertIsNone(fxx_def.domain)
        pre = ap.parse_args(["preflight"])
        self.assertFalse(pre.strict_fx)
        self.assertFalse(pre.json)
        pre_opts = ap.parse_args(["preflight", "--strict-fx", "--json"])
        self.assertTrue(pre_opts.strict_fx)
        self.assertTrue(pre_opts.json)

    def test_audit_self_health_guard_and_gate_wiring(self) -> None:
        self.assertEqual(check_audit_self_health("PASS: all 12 checks ok"), [])
        self.assertIn(
            "No such file or directory",
            check_audit_self_health("grep: foo.rs: No such file or directory"),
        )
        self.assertIn(
            "missing src/",
            check_audit_self_health("WARN: missing src/foo.rs"),
        )
        self.assertIn(
            "INTEGRITY:",
            check_audit_self_health("INTEGRITY: zero files matched"),
        )
        self.assertIn(
            "scanned only 0",
            check_audit_self_health("ok: scanned only 0 files"),
        )

        # Verify run_parallel_audits wires security + docs_link (12/12) and fails on rc=0 self-health hit.
        from unittest.mock import patch

        seen_cmds: list[list[str]] = []

        def fake_run_cmd(cmd: list[str], timeout_s: int = 60, env: dict | None = None) -> tuple[int, str, float]:
            seen_cmds.append(cmd)
            if "security_invariants_audit.py" in cmd[-1]:
                return 0, "WARN: missing src/auth.rs", 0.01
            return 0, "PASS", 0.01

        with (
            patch("megu_cli.gate.run_cmd", side_effect=fake_run_cmd),
            patch("megu_cli.gate.audit_world_tx", return_value=(True, ["ok"], [])),
            patch("megu_cli.gate.check_forbidden_files", return_value=[]),
            patch("megu_cli.gate.detect_changed_files", return_value=[]),
        ):
            ok, msgs = run_parallel_audits(self.idx)

        joined = " ".join(" ".join(c) for c in seen_cmds)
        self.assertEqual(len(seen_cmds), 12)
        self.assertIn("security_invariants_audit.py", joined)
        self.assertIn("docs_link_audit.py", joined)
        self.assertIn("playability-xray", joined)
        self.assertIn("vanilla_world_facts.py", joined)
        self.assertFalse(ok)
        self.assertTrue(any("self-health: missing " in m and "[security]" in m for m in msgs), msgs)

        # Clean pass reports 14/14.
        def fake_clean_cmd(cmd: list[str], timeout_s: int = 60, env: dict | None = None) -> tuple[int, str, float]:
            return 0, "PASS", 0.01

        with (
            patch("megu_cli.gate.run_cmd", side_effect=fake_clean_cmd),
            patch("megu_cli.gate.audit_world_tx", return_value=(True, ["ok"], [])),
            patch("megu_cli.gate.check_forbidden_files", return_value=[]),
            patch("megu_cli.gate.detect_changed_files", return_value=[]),
        ):
            ok_clean, msgs_clean = run_parallel_audits(self.idx)
        self.assertTrue(ok_clean)
        self.assertTrue(any("AUDITS 14/14 PASS" in m for m in msgs_clean), msgs_clean)

    def test_preflight_parallel_and_self_health(self) -> None:
        import io
        import json
        from contextlib import redirect_stdout
        from unittest.mock import patch

        seen_cmds: list[list[str]] = []

        def fake_run_cmd(cmd: list[str], timeout_s: int = 60, env: dict | None = None) -> tuple[int, str, float]:
            seen_cmds.append(cmd)
            if "visual_fx_xray.py" in cmd[1]:
                return 0, "ok: scanned only 0 files", 0.02
            return 0, "PASS", 0.01

        buf = io.StringIO()
        with patch("megu_cli.gate.run_cmd", side_effect=fake_run_cmd), redirect_stdout(buf):
            rc = run_preflight(strict_fx=True, as_json=True)
        self.assertEqual(rc, 1)
        payload = json.loads(buf.getvalue())
        self.assertFalse(payload["ok"])
        self.assertEqual(payload["passed"], 10)
        self.assertEqual(payload["total"], 11)
        fx_cmd = next(c for c in seen_cmds if "visual_fx_xray.py" in c[1])
        self.assertIn("--strict", fx_cmd)
        fx_row = next(r for r in payload["checks"] if r["name"] == "fx_xray")
        self.assertFalse(fx_row["ok"])
        self.assertEqual(fx_row["self_health_hits"], ["scanned only 0"])

        seen_cmds.clear()
        buf_ok = io.StringIO()
        with (
            patch("megu_cli.gate.run_cmd", return_value=(0, "PASS", 0.01)) as mock_run,
            redirect_stdout(buf_ok),
        ):
            rc_ok = run_preflight(strict_fx=False, as_json=False)
        self.assertEqual(rc_ok, 0)
        self.assertIn("PREFLIGHT: 11/11 PASS", buf_ok.getvalue())
        fx_call = next(call.args[0] for call in mock_run.call_args_list if "visual_fx_xray.py" in call.args[0][1])
        self.assertNotIn("--strict", fx_call)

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

    def test_lock_nest_audit_self_test(self) -> None:
        p = subprocess.run(
            ["python3", "tools/lock_nest_audit.py", "--self-test"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("self-test passed", p.stdout)

    def test_playability_strict_debt_and_world_facts_pin(self) -> None:
        p1 = subprocess.run(
            ["python3", "tools/megu", "playability-xray", "--strict-debt"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(p1.returncode, 0, p1.stdout + p1.stderr)
        self.assertIn("debt=0", p1.stdout)
        p2 = subprocess.run(
            ["python3", "tools/vanilla_world_facts.py", "--verify-pin"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(p2.returncode, 0, p2.stdout + p2.stderr)
        self.assertIn("world_facts_pin: PASS", p2.stdout)


if __name__ == "__main__":
    unittest.main()
