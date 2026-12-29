"""Unified CLI entrypoint for `tools/megu`."""
from __future__ import annotations

import argparse
from typing import Sequence

from .autofix import compute_test_map, run_fix, run_ship
from .cargo_ops import run_cargo_check, run_cargo_test, run_client_qa, run_survival_qa
from .extract_v2 import format_preflight_report, preflight_extract
from .gate import detect_changed_files, run_gate, run_preflight
from .index import compute_extract_plan, load_or_update_index, locate_symbols, slice_target
from .oracle import run_catalog, run_doctor, run_oracle
from .perf import run_perf
from .playability_xray import run_playability_xray
from .ratify import run_ratify
from .refactor import run_refactor


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="tools/megu",
        description="Megu unified engineering control plane (index, locate, slice, extract-plan, test-map, gate, fix, ratify, ship, refactor, perf, oracle, catalog, doctor).",
    )
    sub = ap.add_subparsers(dest="subcmd", required=True)

    p_idx = sub.add_parser("index", help="Build or incrementally update the workspace code index (.megu-index/)")
    p_idx.add_argument("--rebuild", action="store_true")

    p_loc = sub.add_parser("locate", help="Find symbol/test definitions and prod src/ callers in <100ms")
    p_loc.add_argument("query")
    p_loc.add_argument("--kind", choices=["fn", "struct", "enum", "trait", "type", "const", "static", "test"])
    p_loc.add_argument("--prod-only", action="store_true")
    p_loc.add_argument("--limit", type=int, default=25)

    p_sl = sub.add_parser("slice", help="Print exact brace-bounded item at <file>:<symbol_or_line>")
    p_sl.add_argument("spec")
    p_sl.add_argument("--max-lines", type=int, default=120)

    p_ep = sub.add_parser("extract-plan", help="Rank src/ crate-extraction candidates or inspect one module's exact boundary")
    p_ep.add_argument("target", nargs="?")
    p_ep.add_argument("--top", type=int, default=15)

    p_tm = sub.add_parser("test-map", help="Map changed or given .rs files to targeted crates and megu test filters")
    p_tm.add_argument("files", nargs="*")

    p_rat = sub.add_parser("ratify", help="Tighten downward ratchets (debt_ratchet, file_size, cfg_fork)")
    p_rat.add_argument("--apply", action="store_true")

    p_fix = sub.add_parser("fix", help="Run cargo check JSON and apply MachineApplicable rustc fixes")
    p_fix.add_argument("--crates", nargs="*")
    p_fix.add_argument("--profile", default="dev-iter")
    p_fix.add_argument("--dry-run", action="store_true")
    p_fix.add_argument("--max-passes", type=int, default=2)

    p_ship = sub.add_parser("ship", help="Guard forbidden files, DCO commit, and push origin main")
    p_ship.add_argument("message")
    p_ship.add_argument("--dry-run", action="store_true")
    p_ship.add_argument("--clean-tmp", action="store_true")
    p_ship.add_argument("--skip-gate", action="store_true", help="Skip re-running gate --changed when it already just passed")

    p_chk = sub.add_parser("check", help="Fast 0-warning cargo check (lld-preserving, no RUSTFLAGS)")
    p_chk.add_argument("--crates", nargs="*")
    p_chk.add_argument("--bin", dest="bin_megu", action="store_true")
    p_chk.add_argument("--mod-suite", action="store_true")
    p_chk.add_argument("--client", action="store_true")
    p_chk.add_argument("--profile", choices=["dev-iter", "dev-fast"], default="dev-iter")

    p_tst = sub.add_parser("test", help="0-warning cargo test (--no-run JSON check + test runner)")
    p_tst.add_argument("--crates", nargs="*")
    p_tst.add_argument("--filter", dest="filt", default=None)
    p_tst.add_argument("--features", default=None)
    p_tst.add_argument("--profile", choices=["dev-iter", "dev-fast"], default="dev-iter")
    p_tst.add_argument("--threads", type=int, default=None)

    p_cqa = sub.add_parser("client-qa", help="Fast static client playability QA (plus optional --live visual QA and --e2e)")
    p_cqa.add_argument("--live", action="store_true")
    p_cqa.add_argument("--e2e", action="store_true")
    p_cqa.add_argument("--profile", choices=["dev-fast", "dev-iter"], default="dev-fast")

    p_sqa = sub.add_parser("survival-qa", help="End-to-end 14-act Survival playthrough detector (mining, stations, villager, combat, portals, dragon, raid, wither/beacon, redstone, audio)")
    p_sqa.add_argument("--profile", choices=["dev-fast", "dev-iter"], default="dev-fast")
    p_sqa.add_argument("--acts", default=None)
    p_sqa.add_argument("--json", action="store_true")
    p_sqa.add_argument("--timeout", type=float, default=None)

    p_gx = sub.add_parser("gui-xray", help="Zero-quota Vanilla 1.21.1 .java vs Megu GUI geometry, slot, texture, and click parity detector")
    p_gx.add_argument("--strict", action="store_true")
    p_gx.add_argument("--json", action="store_true")
    p_gx.add_argument("--only-diffs", action="store_true")

    p_fx = sub.add_parser("feel-xray", help="Zero-quota Vanilla 1.21.1 .java vs Megu physics, mouse, FOV, cooldown, and anticheat parity detector")
    p_fx.add_argument("--strict", action="store_true")
    p_fx.add_argument("--json", action="store_true")
    p_fx.add_argument("--only-diffs", action="store_true")

    p_fxx = sub.add_parser("fx-xray", help="Zero-quota Vanilla 1.21.1 .java vs Megu visual FX parity detector")
    p_fxx.add_argument("--strict", action="store_true")
    p_fxx.add_argument("--json", action="store_true")
    p_fxx.add_argument("--only-diffs", action="store_true")
    p_fxx.add_argument("--domain", default=None)

    p_pre = sub.add_parser("preflight", help="Fast (<3s, zero-cargo) parallel workspace checks with Audit Self-Health Guard")
    p_pre.add_argument("--strict-fx", action="store_true")
    p_pre.add_argument("--json", action="store_true")

    p_gate = sub.add_parser("gate", help="Diff-aware or full verification gate (12 parallel audits + 2-phase 0-warn builds + tests + parity + QA)")
    p_gate.add_argument("--changed", action="store_true", help="Auto-detect affected crates & test filters from git diff")
    p_gate.add_argument("--fast", action="store_true", help="Ultra-fast mid-task gate: 12 audits + changed lib tests + megu Phase-1 check only (dev-iter)")
    p_gate.add_argument("--full", action="store_true", help="Full 20-crate + 8/16/32 parity + live QA gate")
    p_gate.add_argument("--audits-only", action="store_true")
    p_gate.add_argument("--filters", nargs="*")
    p_gate.add_argument("--crates", nargs="*")
    p_gate.add_argument("--profile", choices=["dev-iter", "dev-fast"], default=None)
    p_gate.add_argument("--skip-tests-build", action="store_true")
    p_gate.add_argument("--skip-mod-suite", action="store_true")
    p_gate.add_argument("--skip-parity", action="store_true")
    p_gate.add_argument("--skip-qa", action="store_true")

    p_ref = sub.add_parser("refactor", help="Architectural audits & compiler-guided mechanical refactors")
    p_ref.add_argument("op", choices=["audit-world-writes", "audit-oncelocks", "check-extract", "prep-extract", "preflight-extract", "rustc-fix"])
    p_ref.add_argument("--strict", action="store_true")
    p_ref.add_argument("--path", default=None)
    p_ref.add_argument("--dst", default=None)
    p_ref.add_argument("--split-tests-over", type=int, default=2200)
    p_ref.add_argument("--strip-world-guard", action="store_true")
    p_ref.add_argument("--cargo-cmd", default="cargo check --profile dev-fast --bin megu")
    p_ref.add_argument("--apply", action="store_true")

    p_perf = sub.add_parser("perf", help="2-core low-spec benchmark & regression ratchet (client/server/worldgen)")
    p_perf.add_argument("--client", action="store_true")
    p_perf.add_argument("--server", action="store_true")
    p_perf.add_argument("--worldgen", action="store_true")
    p_perf.add_argument("--all", action="store_true")
    p_perf.add_argument("--check", action="store_true", help="Fail if any metric exceeds tools/perf_baselines.json")
    p_perf.add_argument("--profile", default="dev-fast")
    p_perf.add_argument("--bin", default=None)

    p_ora = sub.add_parser("oracle", help="Vanilla 1.21.1 parity & oracle runner")
    p_ora.add_argument("action", choices=["list", "parity", "live-qa"])
    p_ora.add_argument("--filter", default=None)
    p_ora.add_argument("--sizes", nargs="*", type=int, default=[8, 16, 32])
    p_ora.add_argument("--bin", default=None)

    p_cat = sub.add_parser("catalog", help="Search & categorize all scripts in tools/")
    p_cat.add_argument("query", nargs="?")
    p_cat.add_argument("--cat", choices=["oracle", "extractor", "audit", "qa/parity", "bench", "utility"])

    sub.add_parser("doctor", help="1-second workspace architecture, debt, and hygiene report")

    p_px = sub.add_parser("playability-xray", help="Sub-second scan for visual/gameplay debts, observable drops, and silent PlayEvent no-ops")
    p_px.add_argument("--crate", dest="crate_filter", default=None)
    p_px.add_argument("--limit", type=int, default=8)
    p_px.add_argument("--json", action="store_true")
    p_px.add_argument("--strict-debt", action="store_true", help="Exit non-zero if any debt_markers exist")
    return ap


def main(argv: Sequence[str] | None = None) -> int:
    ap = build_parser()
    args = ap.parse_args(argv)

    sc = args.subcmd
    if sc == "index":
        _, stats = load_or_update_index(rebuild=args.rebuild)
        print(f"index: {stats['total']} files ({stats['scanned']} scanned, {stats['reused']} cached) in {stats['elapsed_s']}s")
        return 0
    if sc == "locate":
        idx, _ = load_or_update_index()
        for l in locate_symbols(idx, args.query, kind=args.kind, prod_only=args.prod_only, limit=args.limit):
            print(l)
        return 0
    if sc == "slice":
        idx, _ = load_or_update_index()
        rc, text = slice_target(idx, args.spec, max_lines=args.max_lines)
        print(text)
        return rc
    if sc == "extract-plan":
        idx, _ = load_or_update_index()
        for l in compute_extract_plan(idx, target=args.target, top_n=args.top):
            print(l)
        return 0
    if sc == "test-map":
        idx, _ = load_or_update_index()
        files = args.files if args.files else detect_changed_files()
        tmap = compute_test_map(idx, files)
        print(f"crates: {', '.join(tmap['crates']) if tmap['crates'] else '(none)'}")
        print(f"skip_megu: {tmap['skip_megu']}")
        print(f"megu_filters: {', '.join(tmap['megu_filters']) if tmap['megu_filters'] else '(none)'}")
        return 0
    if sc == "ratify":
        rc, lines = run_ratify(apply=args.apply)
        for l in lines:
            print(l)
        return rc
    if sc == "fix":
        return run_fix(
            crates=args.crates,
            profile=args.profile,
            apply=not args.dry_run,
            max_passes=args.max_passes,
        )
    if sc == "ship":
        return run_ship(
            message=args.message,
            dry_run=args.dry_run,
            clean_tmp=args.clean_tmp,
            skip_gate=args.skip_gate,
        )
    if sc == "check":
        return run_cargo_check(
            crates=args.crates,
            bin_megu=args.bin_megu,
            mod_suite=args.mod_suite,
            client=args.client,
            profile=args.profile,
        )
    if sc == "test":
        return run_cargo_test(
            crates=args.crates,
            filt=args.filt,
            features=args.features,
            profile=args.profile,
            threads=args.threads,
        )
    if sc == "client-qa":
        return run_client_qa(live=args.live, e2e=args.e2e, profile=args.profile)
    if sc == "survival-qa":
        return run_survival_qa(
            profile=args.profile,
            acts=args.acts,
            as_json=args.json,
            timeout_s=args.timeout,
        )
    if sc in ("gui-xray", "feel-xray", "fx-xray"):
        import re
        import subprocess
        import sys
        from pathlib import Path
        script_map = {
            "gui-xray": "gui_parity_xray.py",
            "feel-xray": "feel_parity_xray.py",
            "fx-xray": "visual_fx_xray.py",
        }
        script = Path(__file__).resolve().parent.parent / script_map[sc]
        if not script.is_file():
            print(f"{sc}: missing script {script}", file=sys.stderr)
            return 1
        cmd = [sys.executable, str(script)]
        if args.strict:
            cmd.append("--strict")
        if args.json:
            cmd.append("--json")
        if sc == "fx-xray":
            if args.only_diffs:
                cmd.append("--only-diffs")
            if args.domain:
                cmd.extend(["--domain", args.domain])
        elif args.only_diffs:
            txt = script.read_text(encoding="utf-8", errors="replace")
            if re.search(r"""add_argument\([^)]*['"]--only-diffs['"]""", txt):
                cmd.append("--only-diffs")
            elif not args.json:
                print(
                    f"note: {script.name} does not define --only-diffs (already prints findings only)",
                    file=sys.stderr,
                )
        return subprocess.run(cmd, check=False).returncode
    if sc == "preflight":
        return run_preflight(strict_fx=args.strict_fx, as_json=args.json)
    if sc == "gate":
        return run_gate(
            changed=args.changed,
            fast=args.fast,
            full=args.full,
            audits_only=args.audits_only,
            filters=args.filters,
            crates=args.crates,
            profile=args.profile,
            skip_tests_build=args.skip_tests_build,
            skip_mod_suite=args.skip_mod_suite,
            skip_parity=args.skip_parity,
            skip_qa=args.skip_qa,
        )
    if sc == "refactor":
        if args.op == "preflight-extract":
            if not args.path or not args.dst:
                print("preflight-extract requires --path <src> --dst <dst_crate_dir>")
                return 2
            report = preflight_extract(
                args.path,
                args.dst,
                split_tests_over=args.split_tests_over,
            )
            for l in format_preflight_report(report):
                print(l)
            return 0 if report.get("exists") else 1
        return run_refactor(args)
    if sc == "perf":
        if not (args.client or args.server or args.worldgen or args.all):
            args.all = True
        return run_perf(args)
    if sc == "oracle":
        return run_oracle(args)
    if sc == "catalog":
        return run_catalog(query=args.query, category=args.cat)
    if sc == "doctor":
        return run_doctor()
    if sc == "playability-xray":
        return run_playability_xray(
            crate_filter=args.crate_filter,
            limit=args.limit,
            as_json=args.json,
            strict_debt=args.strict_debt,
        )
    return 1
