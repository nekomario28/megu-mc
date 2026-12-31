#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Unified CLI entrypoint for the 3-Tier Warm Vanilla 1.21.1 GUI Differential Parity Engine.

Usage:
  ./tools/megu gui-parity ledger
  ./tools/megu gui-parity diff [--suite required|pairwise|boundary|all]
  ./tools/megu gui-parity mutate
  ./tools/megu gui-parity fuzz [--fuzz-iters 60]
  ./tools/megu gui-parity all [--suite all] [--fuzz-iters 60] [--out report.json] [--strict]
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from tools.gui_parity.diff_engine import DiffFinding, cluster_findings, compare_traces
from tools.gui_parity.ledger import (
    build_initial_ledger,
    format_ledger_compact,
    record_observation,
    summarize_ledger,
)
from tools.gui_parity.megu_daemon import WarmMeguDaemon
from tools.gui_parity.mutations import run_mutation_suite
from tools.gui_parity.scenarios import (
    all_menus_scenarios,
    boundary_scenarios,
    non_container_scenarios,
    pairwise_scenarios,
    required_scenarios,
    run_coverage_guided_fuzz,
)
from tools.gui_parity.tier2_pixel import run_tier2_multi_scene_pixel_diff, run_tier2_title_pixel_diff
from tools.gui_parity.triage import (
    build_bug_bundle,
    build_triage_plan,
    compare_reports,
    format_compare_compact,
    format_triage_compact,
    load_json,
    probe_case_pixels,
)
from tools.gui_parity.schema import VERDICT_DIFF, VERDICT_MATCH, VERDICT_UNKNOWN
from tools.gui_parity.vanilla_oracle.vanilla_daemon import WarmVanillaDaemon


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("action", choices=["ledger", "diff", "mutate", "fuzz", "all", "triage", "compare", "pixel", "bug-bundle", "probe-pixel"])
    ap.add_argument("--suite", choices=["required", "pairwise", "boundary", "menus", "screens", "all"], default="all")
    ap.add_argument("--refresh-vanilla", action="store_true")
    ap.add_argument("--scene", choices=["title", "multi"], default="title")
    ap.add_argument("--megu-png", default=None)
    ap.add_argument("--target", default=None, help="Cluster or case substring for bug-bundle")
    ap.add_argument("--case", default=None, help="Scenario case_id for probe-pixel")
    ap.add_argument("--slot", type=int, default=None, help="Slot index for probe-pixel")
    ap.add_argument("--rect", default=None, help="Logical x,y,w,h ROI for probe-pixel")
    ap.add_argument("--max-lines", type=int, default=110)
    ap.add_argument("--report", default="/data/tmp/megu-gui-parity-report.json")
    ap.add_argument("--baseline", default=None)
    ap.add_argument("--fuzz-iters", type=int, default=60)
    ap.add_argument("--seed", type=int, default=20261231)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--strict", action="store_true")
    ap.add_argument("--out", default=None)
    args = ap.parse_args(argv)

    t0 = time.perf_counter()
    ledger = build_initial_ledger()

    if args.action == "ledger":
        summ = summarize_ledger(ledger)
        if args.json:
            print(json.dumps(summ, indent=2, ensure_ascii=False))
        else:
            print(format_ledger_compact(summ))
        return 0 if (not args.strict or summ["gate_pass"]) else 1
    if args.action == "triage":
        rep = load_json(args.report)
        plan = build_triage_plan(rep)
        print(json.dumps(plan, indent=2, ensure_ascii=False) if args.json else format_triage_compact(plan))
        return 0
    if args.action == "bug-bundle":
        rep = load_json(args.report)
        lines = build_bug_bundle(rep, args.target, max_lines=args.max_lines)
        for l in lines:
            print(l)
        return 0
    if args.action == "probe-pixel":
        cid = args.case or "req_inv_slot_empty_hovered"
        res = probe_case_pixels(cid, slot=args.slot, rect_str=args.rect, out_png=args.out)
        if args.json:
            print(json.dumps(res, indent=2, ensure_ascii=False))
        else:
            r = res["roi"]
            s = res["samples"]
            print(f"=== PROBE-PIXEL {res['case_id']} ({res['image_size'][0]}x{res['image_size'][1]}) roi=({r['x']},{r['y']},{r['w']},{r['h']}) ===")
            print(f"  outside={s['outside_tl']} tl={s['corner_tl']} top={s['edge_top']} center={s['center']} br={s['corner_br']}")
            print(f"  unique_colors_in_roi={res['unique_colors_in_roi']} sample={res['sample_colors'][:4]}")
            for op in res["semantic_ops"]:
                print(f"  op[{op['order']}] {op['role']} {op['kind']} rect={op['rect']} color={op['color']} layer={op['layer']}")
            print(f"  png={res['png']}")
        return 0
    if args.action == "pixel":
        if args.scene == "multi":
            mrep = run_tier2_multi_scene_pixel_diff(640, 360, 2, refresh_vanilla=args.refresh_vanilla)
            if args.out:
                Path(args.out).write_text(json.dumps(mrep, indent=2, ensure_ascii=False), encoding="utf-8")
            if args.json:
                print(json.dumps(mrep, indent=2, ensure_ascii=False))
            else:
                print(
                    f"=== TIER 2 MULTI-SCENE PIXEL + SEMANTIC-ROI ({mrep['total_scenes']} scenes, in_game={mrep['in_game_match']}/{mrep['in_game_total']}) "
                    f"| elapsed={mrep['elapsed_s']}s verdict={mrep['verdict']} ==="
                )
                for sc in mrep["scenes"]:
                    print(
                        f"  [{sc['verdict']:7s}] {sc['scene']:<28s} ({sc['mode']}) "
                        f"changed_px={sc.get('changed_pixels', '?')} ({sc.get('changed_pct', '?')}%) rois={sc.get('roi_count', '?')}"
                    )
            return 1 if (args.strict and mrep["verdict"] != "MATCH") else 0
        px_rep = run_tier2_title_pixel_diff(
            640,
            360,
            2,
            refresh_vanilla=args.refresh_vanilla,
            megu_png_override=args.megu_png,
        )
        if args.out:
            Path(args.out).write_text(json.dumps(px_rep, indent=2, ensure_ascii=False), encoding="utf-8")
        if args.json:
            print(json.dumps(px_rep, indent=2, ensure_ascii=False))
        else:
            pd = px_rep["pixel_diff"]
            vc = px_rep["vanilla_capture"]
            print(
                f"=== TIER 2 PIXEL + SEMANTIC-ROI ({px_rep['scene']} {px_rep['width']}x{px_rep['height']} s={px_rep['gui_scale']}) "
                f"| cached={vc['cached']} elapsed={px_rep['elapsed_s']}s verdict={px_rep['verdict']} ==="
            )
            print(
                f"  changed_px={pd['changed_pixels']} ({pd['changed_pct']}%) "
                f"max_delta={pd['max_channel_delta']} mean_delta={pd['mean_channel_delta']} rois={pd['roi_count']}"
            )
            print(f"  vanilla_png={vc['png']} (gl={vc['gl_renderer']})")
            print(f"  megu_png   ={px_rep['megu_capture']['png']}")
            print(f"  overlay_png={px_rep['diff_overlay_png']}")
            for i, roi in enumerate(pd.get("rois", [])[:5], 1):
                v_roles = sorted({o['role'] for o in roi.get('vanilla_ops', []) if o.get('role')})
                m_roles = sorted({o['role'] for o in roi.get('megu_ops', []) if o.get('role')})
                print(f"  ROI#{i} bbox={roi['bbox']} px={roi['changed_pixels']} max_d={roi['max_channel_delta']} v={v_roles[:3]} m={m_roles[:3]}")
        return 1 if (args.strict and px_rep["verdict"] != "MATCH") else 0
    if args.action == "compare":
        if not args.baseline:
            print("compare requires --baseline <path>", file=sys.stderr)
            return 2
        delta = compare_reports(load_json(args.baseline), load_json(args.report))
        print(json.dumps(delta, indent=2, ensure_ascii=False) if args.json else format_compare_compact(delta))
        return 1 if (args.strict and delta["regressions"]) else 0

    all_findings: list[DiffFinding] = []
    case_results: list[dict[str, Any]] = []
    fuzz_report: dict[str, Any] | None = None
    mutation_report: dict[str, Any] | None = None
    timings: dict[str, float] = {}

    t_boot0 = time.perf_counter()
    with WarmVanillaDaemon() as vd, WarmMeguDaemon() as md:
        timings["daemon_boot_s"] = round(time.perf_counter() - t_boot0, 3)

        def eval_request(req: dict[str, Any]) -> tuple[str, list[DiffFinding]]:
            vt = vd.query(req)
            mt = md.query(req)
            return compare_traces(vt, mt)

        if args.action in ("diff", "all"):
            scenarios = []
            if args.suite in ("required", "all"):
                scenarios.extend(required_scenarios())
            if args.suite in ("pairwise", "all"):
                scenarios.extend(pairwise_scenarios())
            if args.suite in ("boundary", "all"):
                scenarios.extend(boundary_scenarios())
            if args.suite in ("menus", "all"):
                scenarios.extend(all_menus_scenarios())
            if args.suite in ("screens", "all"):
                scenarios.extend(non_container_scenarios())

            t_diff0 = time.perf_counter()
            for sc in scenarios:
                verdict, findings = eval_request(sc.request)
                all_findings.extend(findings)
                cids = sorted({f.cluster_id for f in findings})
                record_observation(
                    ledger,
                    sc.ledger_ids,
                    case_id=sc.case_id,
                    verdict=verdict,
                    tier="tier1_semantic",
                    cluster_ids=cids,
                    reason=", ".join(cids[:3]) if cids else "",
                )
                case_results.append(
                    {
                        "case_id": sc.case_id,
                        "suite": sc.suite,
                        "verdict": verdict,
                        "diff_count": len(findings),
                        "clusters": cids,
                    }
                )
            dt_diff = time.perf_counter() - t_diff0
            timings["diff_cases"] = len(scenarios)
            timings["diff_total_s"] = round(dt_diff, 3)
            timings["diff_ms_per_case"] = round((dt_diff / max(1, len(scenarios))) * 1000.0, 2)

        if args.action in ("fuzz", "all"):
            t_fz0 = time.perf_counter()
            fuzz_report = run_coverage_guided_fuzz(eval_request, iters=args.fuzz_iters, seed=args.seed)
            timings["fuzz_total_s"] = round(time.perf_counter() - t_fz0, 3)

        if args.action in ("mutate", "all"):
            t_mu0 = time.perf_counter()
            mutation_report = run_mutation_suite(vd)
            timings["mutate_total_s"] = round(time.perf_counter() - t_mu0, 3)

    timings["total_s"] = round(time.perf_counter() - t0, 3)
    ledger_summary = summarize_ledger(ledger)
    clusters = cluster_findings(all_findings)

    # Explicit list of still-unverified / UNKNOWN scopes (never hidden!)
    unknown_required = [e["id"] for e in ledger_summary["entries"] if e["required"] and e["status"] == VERDICT_UNKNOWN]
    unverified_tiers = [
        "tier2_pixel_gpu_cross_engine (Warm Xvfb Vanilla glReadPixels vs Megu Offscreen GpuRenderer — Phase 4)",
        "3d_in_gui_item_models_and_player_doll (requires Tier 2 pixel oracle)",
        "screen_blur_and_underwater_shader_composite (requires Tier 2 pixel oracle)",
        "non_inventory_screens (remaining Vanilla Screen subclasses marked UNKNOWN in full ledger)",
    ]

    report: dict[str, Any] = {
        "schema": "megu-gui-parity-report/1",
        "action": args.action,
        "suite": args.suite,
        "timings": timings,
        "ledger": ledger_summary,
        "cases": {
            "total": len(case_results),
            "match": sum(1 for c in case_results if c["verdict"] == VERDICT_MATCH),
            "diff": sum(1 for c in case_results if c["verdict"] == VERDICT_DIFF),
            "unknown": sum(1 for c in case_results if c["verdict"] == VERDICT_UNKNOWN),
            "rows": case_results,
        },
        "diff_clusters": clusters,
        "mutation_testing": mutation_report,
        "fuzzing": fuzz_report,
        "unverified_scope": {
            "unknown_required_entries": unknown_required,
            "not_yet_covered_tiers": unverified_tiers,
        },
        "gate_pass": (
            ledger_summary["gate_pass"]
            and (mutation_report is None or (mutation_report["baselines_clean"] and mutation_report["survived"] == 0))
        ),
    }

    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")

    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        print(
            f"=== MEGU vs VANILLA 1.21.1 GUI DIFFERENTIAL PARITY ({args.action}/{args.suite}) "
            f"| boot={timings.get('daemon_boot_s', 0)}s total={timings['total_s']}s ==="
        )
        print(format_ledger_compact(ledger_summary))
        if case_results:
            cs = report["cases"]
            print(
                f"CASES: total={cs['total']} MATCH={cs['match']} DIFF={cs['diff']} UNKNOWN={cs['unknown']} "
                f"({timings.get('diff_ms_per_case', 0)} ms/case)"
            )
        if clusters:
            print(f"ROOT-CAUSE DIFF CLUSTERS ({len(clusters)} unique root causes across {len(all_findings)} findings):")
            for cl in clusters:
                s = cl["sample"]
                print(
                    f"  - [{cl['category']}] {cl['cluster_id']} (x{cl['occurrences']} in {cl['cases_count']} cases): "
                    f"vanilla={s['vanilla']} vs megu={s['megu']}"
                )
        if fuzz_report:
            print(
                f"FUZZ: iters={fuzz_report['iters']} matches={fuzz_report['matches']} diffs={fuzz_report['diffs']} "
                f"unique_sigs={fuzz_report['unique_signatures']} corpus={fuzz_report['corpus_size']}"
            )
            for d in fuzz_report["discoveries"][:6]:
                if d["signature"]:
                    print(
                        f"  - {d['case_id']} ({d['orig_steps']}->{d['minimized_steps']} steps): {', '.join(d['signature'])}"
                    )
        if mutation_report:
            print(
                f"MUTATION: baselines_clean={mutation_report['baselines_clean']} "
                f"killed={mutation_report['killed']}/{mutation_report['total']} ({mutation_report['kill_rate_pct']}%)"
            )
            for mr in mutation_report["results"]:
                tag = "KILL" if mr["killed"] else "SURVIVED"
                print(f"  - [{tag}] {mr['mutant']:<20} detected={mr['detected_categories']}")
        if unknown_required:
            print(f"UNKNOWN REQUIRED ({len(unknown_required)}): {', '.join(unknown_required)}")
        print(f"FINAL GATE: {'PASS' if report['gate_pass'] else 'FAIL'}")

    return 0 if (not args.strict or report["gate_pass"]) else 1


if __name__ == "__main__":
    raise SystemExit(main())
