#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""End-to-end self-test for Tier S + Tier A low-quota `tools/megu` tooling."""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tools.megu_cli.edit_ops import PATCH_STASH_PATH, apply_patch_ops, build_context_bundle, introspect_signatures, run_patch_loop
from tools.megu_cli.hygiene import audit_data_tmp_readonly, build_tools_inventory, format_hygiene_compact
from tools.megu_cli.gate_p3_quad8b import evaluate_gate_p3, format_gate_p3_compact, pack_quad_8b, run_bit_roundtrip_proof
from tools.megu_cli.gates_proof import format_gates_compact, run_gate_p1_interval_prune
from tools.megu_cli.schema_gen import (
    DEFAULT_SCHEMA_PATH,
    format_schema_gen_compact,
    render_rust,
    render_wgsl,
    run_schema_gen,
    validate_schema,
)
from tools.megu_cli.task_pack import build_task_pack, format_task_pack_compact
from tools.megu_cli.ledger import (
    DOMAINS as LEDGER_DOMAINS,
    collect_ledger_snapshot,
    compute_ledger_delta,
    format_ledger_compact,
    validate_differences_registry,
)
from tools.megu_cli.perf_lab import (
    classify_ab_metric,
    compare_perf_snapshots,
    format_perf_lab_compact,
    probe_gpu_frame_structure,
)
from tools.megu_cli.quota_ops import (
    _apply_rust_fill_from_json,
    _is_forbidden_commit_path,
    classify_commit_buckets,
)


def test_patch_v2_aliases_scoping_hints_and_stash() -> None:
    tmp = ROOT / ".megu-index" / "_self_test_patch.rs"
    tmp.parent.mkdir(parents=True, exist_ok=True)
    try:
        tmp.write_text(
            "fn alpha() -> i32 {\n    let x = 1;\n    x\n}\n\nfn beta() -> i32 {\n    let x = 1;\n    x\n}\n",
            encoding="utf-8",
        )
        rel = tmp.relative_to(ROOT).as_posix()

        # 1. Ambiguous match returns exact line numbers
        rc, lines = apply_patch_ops([{"file": rel, "target": "let x = 1;", "replacement": "let x = 2;"}], dry_run=True)
        assert rc == 1 and "L2" in "\n".join(lines) and "L7" in "\n".join(lines), lines

        # 2. Aliases (`path`/`target`/`replacement`) + `in_symbol` disambiguates cleanly
        rc, lines = apply_patch_ops(
            [{"path": rel, "target": "let x = 1;", "replacement": "let x = 9;", "in_symbol": "beta"}],
            dry_run=False,
        )
        assert rc == 0, lines
        txt = tmp.read_text(encoding="utf-8")
        assert "fn alpha() -> i32 {\n    let x = 1;" in txt
        assert "fn beta() -> i32 {\n    let x = 9;" in txt

        # 3. Failed multi-op returns closest-match hint AND stashes batch for --fix-op
        rc, lines = apply_patch_ops(
            [
                {"file": rel, "old": "let x = 1;", "new": "let x = 10;"},
                {"file": rel, "old": "let x = 999;", "new": "let x = 20;"},
            ],
            dry_run=False,
        )
        joined = "\n".join(lines)
        assert rc == 1, joined
        assert "closest match" in joined and "stashed 2 ops" in joined, joined
        assert PATCH_STASH_PATH.is_file()
    finally:
        tmp.unlink(missing_ok=True)
        PATCH_STASH_PATH.unlink(missing_ok=True)


def test_sig_and_bundle() -> None:
    rc, py_lines = introspect_signatures("tools.gui_parity.megu_daemon", max_lines=30)
    assert rc == 0 and any("WarmMeguDaemon" in l for l in py_lines) and any("def query" in l for l in py_lines), py_lines

    rc, rs_lines = introspect_signatures("client-ui/src/state/ui_state.rs", grep="UiSideEffects|UiCursorShape", max_lines=30)
    assert rc == 0 and any("UiSideEffects" in l for l in rs_lines), rs_lines

    rep = Path("/data/tmp/megu-gui-parity-report.json")
    if rep.is_file():
        rc, j_lines = introspect_signatures(str(rep), max_lines=30)
        assert rc == 0 and any(".ledger:" in l for l in j_lines), j_lines

    b = build_context_bundle(
        [
            "sig:tools.gui_parity.megu_daemon",
            "client-ui/src/state/ui_state.rs:22-55",
            "grep:UiSideEffects@client-ui/src/state",
        ],
        max_lines=60,
    )
    assert len(b) <= 60 and any("WarmMeguDaemon" in l for l in b) and any("UiSideEffects" in l for l in b), b


def test_rust_fill_real_rustc_e0004_and_e0063() -> None:
    with tempfile.TemporaryDirectory(prefix="megu-rust-fill-test-") as td:
        tdp = Path(td)
        rs = tdp / "sample.rs"
        rs.write_text(
            """
#[allow(dead_code)]
enum Cmd {
    Fill,
    Border,
    Gradient { top: u8 },
}

#[allow(dead_code)]
struct Info {
    id: u32,
    layer: u8,
}

fn handle(c: Cmd) -> u8 {
    match c {
        Cmd::Fill => 1,
        Cmd::Border => 2,
    }
}

fn mk() -> Info {
    Info {
        id: 7,
    }
}

fn main() {
    let _ = (handle(Cmd::Fill), mk().id);
}
""".lstrip(),
            encoding="utf-8",
        )
        # Run REAL rustc with JSON output to get authentic E0004 + E0063 diagnostics
        def run_rustc() -> subprocess.CompletedProcess[str]:
            return subprocess.run(
                ["rustc", "--edition", "2021", "--error-format=json", "--emit=metadata", "-o", str(tdp / "out.rmeta"), str(rs)],
                capture_output=True,
                text=True,
                check=False,
            )

        p1 = run_rustc()
        assert p1.returncode != 0
        # Wrap rustc lines as cargo compiler-message envelopes
        cargo_json = "\n".join(
            json.dumps({"reason": "compiler-message", "message": json.loads(l)})
            for l in p1.stderr.splitlines()
            if l.startswith("{")
        )

        # Fill E0004
        rc, out = _apply_rust_fill_from_json(
            cargo_json,
            match_arm="Cmd::Gradient { .. } => 3",
            apply=True,
            root=tdp,
        )
        assert rc == 0 and "1 site(s)" in out[0], out

        # Re-run rustc for E0063
        p2 = run_rustc()
        assert p2.returncode != 0
        cargo_json2 = "\n".join(
            json.dumps({"reason": "compiler-message", "message": json.loads(l)})
            for l in p2.stderr.splitlines()
            if l.startswith("{")
        )
        rc, out2 = _apply_rust_fill_from_json(
            cargo_json2,
            missing_field="layer: 0",
            apply=True,
            root=tdp,
        )
        assert rc == 0 and "1 site(s)" in out2[0], out2

        # Final rustc must compile with 0 errors!
        p3 = run_rustc()
        assert p3.returncode == 0, p3.stderr


def test_commit_buckets_and_forbidden_guard() -> None:
    assert _is_forbidden_commit_path("assets/blocks_1211.json") is not None
    assert _is_forbidden_commit_path("datapacks/vanilla/data/foo.json") is not None
    assert _is_forbidden_commit_path("1.21.1.jar") is not None
    assert _is_forbidden_commit_path("audit/notes.md") is not None
    assert _is_forbidden_commit_path("client-ui/src/draw.rs") is None

    plan = classify_commit_buckets(
        [
            "tools/gui_parity/runner.py",
            "client-ui/src/draw.rs",
            "client-gpu/src/world_env_pass.rs",
            "src/main.rs",
        ]
    )
    names = [b for b, _, _ in plan]
    assert names == [
        "gui_parity_and_low_quota_infra",
        "gui_and_underwater_fixes",
        "server_worldgen_gameplay",
    ], names


def test_unified_ledger_and_registry() -> None:
    ok, entries, errs = validate_differences_registry()
    assert ok and len(entries) >= 5 and not errs, (ok, errs)
    snap = collect_ledger_snapshot()
    assert set(snap["by_domain"].keys()) == set(LEDGER_DOMAINS)
    assert snap["totals"]["UNKNOWN"] > 0, "unobserved tiers must stay UNKNOWN"
    prev = json.loads(json.dumps(snap))
    prev["totals"]["MATCH"] = max(0, prev["totals"]["MATCH"] - 1)
    prev["totals"]["UNKNOWN"] += 1
    delta = compute_ledger_delta(snap, prev)
    assert delta["has_prev"] and delta["d_match"] == 1 and delta["d_unknown"] == -1, delta
    lines = format_ledger_compact(snap, delta, artifact_rel=".megu-index/runs/test.json")
    assert len(lines) <= 25, f"compact output exceeded 25 lines: {len(lines)}"
    joined = "\n".join(lines)
    assert "ΔM=+1" in joined and "TOP CAUSES" in joined and ":" in lines[-1], joined


def test_perf_lab_contract_and_ab_noise_floor() -> None:
    # 4% noise floor discipline: 2% is NOISE, -15% on lower-is-better is IMPROVED, +8% is REGRESS
    r_noise = classify_ab_metric("tier_l.avg_work_ms", 10.0, 10.2)
    r_imp = classify_ab_metric("tier_l.avg_work_ms", 10.0, 8.5)
    r_reg = classify_ab_metric("tier_l.avg_work_ms", 10.0, 10.8)
    r_unm = classify_ab_metric("tier_l.avg_work_ms", 10.0, None)
    assert r_noise["verdict"] == "NOISE", r_noise
    assert r_imp["verdict"] == "IMPROVED", r_imp
    assert r_reg["verdict"] == "REGRESS", r_reg
    assert r_unm["verdict"] == "UNMEASURED", r_unm

    g_metrics, g_hot = probe_gpu_frame_structure()
    assert "gpu.device_poll_sites" in g_metrics and len(g_hot) >= 1
    prev = {"metrics": {"tier_l.avg_work_ms": 3.0, "gpu.device_poll_sites": 2.0}}
    curr = {
        "host": {"cpu_cores": 2, "has_avx512": False, "has_avx2": True, "has_gpu_render_node": False},
        "server_bin": "target/fast/megu",
        "metrics": {"tier_l.avg_work_ms": 3.5, "gpu.device_poll_sites": 2.0, "gpu.live_gpu_frame_p95_ms": None},
        "bottlenecks": g_hot,
    }
    cmp = compare_perf_snapshots(prev, curr)
    assert cmp["counts"]["REGRESS"] == 1 and cmp["counts"]["NOISE"] == 1
    lines = format_perf_lab_compact(curr, cmp, mode="snapshot", artifact_rel=".megu-index/runs/perf-test.json")
    assert len(lines) <= 25, f"perf-lab exceeded 25 lines: {len(lines)}"
    joined = "\n".join(lines)
    assert "[REGR]" in joined and "sim/src/lib.rs:" in joined, joined

    # Hotspot compact formatting contract (<=25 lines)
    hs_snap = {
        "host": curr["host"],
        "server_bin": "profiling/megu",
        "metrics": {},
        "hotspots": [{"pct": 9.5, "sym": "megu_worldgen::BT::search_node"}],
        "bottlenecks": [],
    }
    hs_lines = format_perf_lab_compact(hs_snap, {"has_prev": False, "counts": {"IMPROVED": 0, "NOISE": 0, "REGRESS": 0, "UNMEASURED": 0}, "regressions": [], "rows": []}, mode="hotspot")
    assert len(hs_lines) <= 25 and "BT::search_node" in "\n".join(hs_lines), hs_lines


def test_task_pack_and_patch_loop() -> None:
    ok, pack = build_task_pack("client-gpu/src/renderer/gpu_culling.rs:825")
    assert ok and pack["crate"] == "client-gpu" and pack["slice_lines"] > 0, pack
    lines = format_task_pack_compact(pack, None, artifact_rel=".megu-index/runs/tp-test.json")
    assert len(lines) <= 25, f"task-pack compact exceeded 25 lines: {len(lines)}"
    joined = "\n".join(lines)
    assert "MEGU TASK-PACK OK" in joined and "client-gpu/src/renderer/gpu_culling.rs:825" in joined, joined

    # Missing target must report Top causes + file:line cleanly within <=25 lines
    ok_miss, miss_pack = build_task_pack("NonExistentSymbolXYZ_999")
    assert not ok_miss
    miss_lines = format_task_pack_compact(miss_pack, None)
    assert len(miss_lines) <= 25 and any("[MISS]" in l for l in miss_lines), miss_lines

    # Patch-loop on pure Python file verifies syntax without cargo, tracks delta, <=25 lines
    rc, llines = run_patch_loop(["tools/megu_cli/ledger.py"], run_tests=False)
    assert rc == 0 and len(llines) <= 25 and "MEGU PATCH-LOOP PASS" in llines[0], llines


def test_hygiene_inventory_readonly() -> None:
    inv = build_tools_inventory()
    assert inv["total_scripts"] > 50 and "core_cli" in inv["by_category"], inv["by_category"]
    # Verify read-only tmp audit on an isolated temp dir never deletes anything
    with tempfile.TemporaryDirectory() as td:
        p_tmp = Path(td)
        keep_dir = p_tmp / "megu-stepX-target"
        keep_dir.mkdir()
        (keep_dir / "marker.bin").write_bytes(b"ok")
        aud = audit_data_tmp_readonly(p_tmp)
        assert aud["total"] == 1 and aud["protected"] == 1 and (keep_dir / "marker.bin").exists(), aud
        lines = format_hygiene_compact(inv, aud, None, artifact_rel=".megu-index/runs/hyg-test.json")
        assert len(lines) <= 25 and "0 DELETED" in lines[0] and "[KEEP]" in "\n".join(lines), lines


def test_gate_p3_quad8b_expressiveness() -> None:
    rt = run_bit_roundtrip_proof(1200)
    assert rt["roundtrip_errors"] == 0 and rt["tested_cases"] >= 1000, rt
    assert rt["candidates"]["8B-FlatOnly"]["verdict"] == "FAIL_SMOOTH_LIGHT"
    assert rt["candidates"]["8B-GpuLight"]["verdict"] == "PASS"
    assert rt["candidates"]["12B-SelfContained"]["verdict"] == "PASS"
    # If Vanilla 1.21.1 JAR is present locally, verify full Vanilla blockstate audit & <=25-line output
    res = evaluate_gate_p3()
    if "error" not in res:
        assert res["pass"], res["checks"]
        assert res["vanilla_audit"]["blocks_total"] >= 1000
        lines = format_gate_p3_compact(res, None, artifact_rel=".megu-index/runs/gate-p3-test.json")
        assert len(lines) <= 25 and "GATE P3 [PASS" in lines[0], lines


def test_schema_gen_rust_wgsl_parity_and_mutation() -> None:
    doc = json.loads(DEFAULT_SCHEMA_PATH.read_text(encoding="utf-8"))
    assert validate_schema(doc) == []

    # Mutation 1: overlapping bitfield must be rejected
    bad_overlap = json.loads(json.dumps(doc))
    bad_overlap["bit_records"][0]["fields"][1]["shift"] = 0
    assert any("overlaps" in e["note"] for e in validate_schema(bad_overlap))

    # Mutation 2: declared size mismatch must be rejected
    bad_size = json.loads(json.dumps(doc))
    bad_size["ssbo_structs"][0]["size_bytes"] = 28
    assert any("size" in e["note"] for e in validate_schema(bad_size))

    # Real rustc compile + cross-language Python<->Rust bit-exact parity check
    rs_src = render_rust(doc, "selftest")
    wgsl_src = render_wgsl(doc, "selftest")
    assert wgsl_src.count("{") == wgsl_src.count("}") and "fn unpack_quad8b_gpu_light" in wgsl_src
    py_w0, py_w1 = pack_quad_8b(
        x=13, y=5, z=9, w=12, h=4, ao=(1, 2, 3, 0),
        uv_rot=3, flip_u=1, flag_aux=1, material_id=546, tint_idx=199, block_light=11, sky_light=14,
    )
    ao4 = 1 | (2 << 2) | (3 << 4) | (0 << 6)
    with tempfile.TemporaryDirectory() as td:
        p_rs = Path(td) / "schema_test.rs"
        p_bin = Path(td) / "schema_test_bin"
        harness = (
            "#![allow(dead_code)]\n"
            + rs_src
            + f"""
fn main() {{
    let q = Quad8bGpuLight::try_pack(Quad8bGpuLightFields {{
        x: 13, y: 5, z: 9, w_m1: 11, h_m1: 3, ao4: {ao4},
        uv_rot: 3, flip_u: 1, aux: 1, material_id: 546, tint_idx: 199, block_light: 11, sky_light: 14,
    }}).expect("pack");
    assert_eq!(q.word0, {py_w0}u32);
    assert_eq!(q.word1, {py_w1}u32);
    let u = q.unpack();
    assert_eq!((u.x, u.y, u.z, u.w_m1, u.h_m1, u.material_id, u.sky_light), (13, 5, 9, 11, 3, 546, 14));
    assert_eq!(quad_diagonal_flip({ao4}), true);
    assert_eq!(section_light_index(-1, -1, -1), 0);
    assert_eq!(section_light_index(16, 16, 16), SECTION_LIGHT_VOXELS - 1);
    assert!(Quad8bGpuLight::try_pack(Quad8bGpuLightFields {{ x: 16, ..Default::default() }}).is_none());
}}
"""
        )
        p_rs.write_text(harness, encoding="utf-8")
        c = subprocess.run(["rustc", "--edition=2021", "-D", "warnings", str(p_rs), "-o", str(p_bin)], capture_output=True, text=True)
        assert c.returncode == 0, c.stderr
        r = subprocess.run([str(p_bin)], capture_output=True, text=True)
        assert r.returncode == 0, r.stderr

    chk = run_schema_gen(DEFAULT_SCHEMA_PATH, apply=False, force_skip_gate=True)
    lines = format_schema_gen_compact(chk, None, artifact_rel=".megu-index/runs/sg-test.json")
    assert chk["ok"] and chk["drifted"] == 0 and len(lines) <= 25, (chk, lines)


def test_gates_p1_soundness_and_compact() -> None:
    p1 = run_gate_p1_interval_prune()
    assert p1["soundness_violations"] == 0 and p1["samples_checked"] >= 1000, p1
    assert p1["pass"], p1
    fake = {"all_pass": True, "pass_count": 1, "fail_count": 0, "gates": {"P1_interval_prune": p1}}
    lines = format_gates_compact(fake, None, artifact_rel=".megu-index/runs/gates-test.json")
    assert len(lines) <= 25 and "ALL PASS" in lines[0], lines


def main() -> int:
    tests = [
        ("patch_v2_aliases_scoping_hints_and_stash", test_patch_v2_aliases_scoping_hints_and_stash),
        ("sig_and_bundle", test_sig_and_bundle),
        ("rust_fill_real_rustc_e0004_and_e0063", test_rust_fill_real_rustc_e0004_and_e0063),
        ("commit_buckets_and_forbidden_guard", test_commit_buckets_and_forbidden_guard),
        ("unified_ledger_and_registry", test_unified_ledger_and_registry),
        ("perf_lab_contract_and_ab_noise_floor", test_perf_lab_contract_and_ab_noise_floor),
        ("task_pack_and_patch_loop", test_task_pack_and_patch_loop),
        ("hygiene_inventory_readonly", test_hygiene_inventory_readonly),
        ("gate_p3_quad8b_expressiveness", test_gate_p3_quad8b_expressiveness),
        ("schema_gen_rust_wgsl_parity_and_mutation", test_schema_gen_rust_wgsl_parity_and_mutation),
        ("gates_p1_soundness_and_compact", test_gates_p1_soundness_and_compact),
    ]
    for name, fn in tests:
        fn()
        print(f"  [PASS] {name}")
    print(f"MEGU LOW-QUOTA CLI SELF-TEST: {len(tests)}/{len(tests)} PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
