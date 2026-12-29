"""Unified CLI entrypoint for `tools/megu`."""
from __future__ import annotations

import argparse
from typing import Sequence

from .gate import run_gate
from .index import compute_extract_plan, load_or_update_index, locate_symbols, slice_target
from .oracle import run_catalog, run_doctor, run_oracle
from .perf import run_perf
from .refactor import run_refactor


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="tools/megu",
        description="Megu unified engineering control plane (index, locate, slice, extract-plan, gate, refactor, perf, oracle, catalog, doctor).",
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

    p_gate = sub.add_parser("gate", help="Diff-aware or full verification gate (9 parallel audits + 0-warn builds + tests + parity + QA)")
    p_gate.add_argument("--changed", action="store_true", help="Auto-detect affected crates & test filters from git diff")
    p_gate.add_argument("--full", action="store_true", help="Full 20-crate + 8/16/32 parity + live QA gate")
    p_gate.add_argument("--audits-only", action="store_true")
    p_gate.add_argument("--filters", nargs="*")
    p_gate.add_argument("--crates", nargs="*")
    p_gate.add_argument("--skip-mod-suite", action="store_true")
    p_gate.add_argument("--skip-parity", action="store_true")
    p_gate.add_argument("--skip-qa", action="store_true")

    p_ref = sub.add_parser("refactor", help="Architectural audits & compiler-guided mechanical refactors")
    p_ref.add_argument("op", choices=["audit-world-writes", "audit-oncelocks", "check-extract", "prep-extract", "rustc-fix"])
    p_ref.add_argument("--strict", action="store_true")
    p_ref.add_argument("--path", default=None)
    p_ref.add_argument("--dst", default=None)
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
    if sc == "gate":
        return run_gate(
            changed=args.changed,
            full=args.full,
            audits_only=args.audits_only,
            filters=args.filters,
            crates=args.crates,
            skip_mod_suite=args.skip_mod_suite,
            skip_parity=args.skip_parity,
            skip_qa=args.skip_qa,
        )
    if sc == "refactor":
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
    return 1
