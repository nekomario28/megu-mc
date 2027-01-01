"""Unified CLI entrypoint for `tools/megu`."""
from __future__ import annotations

import argparse
from typing import Sequence

from .autofix import compute_test_map, run_fix, run_ship
from .cargo_ops import run_cargo_check, run_cargo_test, run_client_qa, run_survival_qa
from .edit_ops import run_bundle_cli, run_ctx_cli, run_patch_cli, run_sig_cli, run_status_cli
from .quota_ops import (
    run_budget_cli,
    run_checkpoint_cli,
    run_commit_buckets_cli,
    run_resume_cli,
    run_rust_fill_cli,
    run_verify_cli,
)
from .extract_v2 import format_preflight_report, preflight_extract
from .gate import detect_changed_files, run_gate, run_preflight
from .index import compute_extract_plan, load_or_update_index, locate_symbols, slice_target
from .oracle import run_catalog, run_doctor, run_oracle
from .ledger import DOMAINS as LEDGER_DOMAINS, run_ledger_cli
from .hygiene import run_hygiene_cli
from .gate_p3_quad8b import run_gate_p3_cli
from .gates_proof import run_gates_cli
from .schema_gen import run_schema_gen_cli
from .perf import run_perf
from .perf_lab import run_perf_lab_cli
from .task_pack import run_task_pack_cli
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

    p_perf = sub.add_parser("perf", help="Benchmarks, live client+server telemetry, and perf/heaptrack profiling")
    p_perf.add_argument("--client", action="store_true")
    p_perf.add_argument("--server", action="store_true")
    p_perf.add_argument("--worldgen", action="store_true")
    p_perf.add_argument("--live", action="store_true", help="Run live client+server capture via MEGU_PERF_CSV")
    p_perf.add_argument("--perf", action="store_true", help="With --live: attach Linux perf record and print top hotspots")
    p_perf.add_argument("--heaptrack", action="store_true", help="With --live: run client under heaptrack and print top allocators")
    p_perf.add_argument("--duration", type=int, default=22, help="With --live: capture duration in seconds (default: 22)")
    p_perf.add_argument("--build", action="store_true", help="With --live: rebuild megu + megu-client-gpu before running")
    p_perf.add_argument("--save-baseline", default=None, help="With --live: save JSON summary to path")
    p_perf.add_argument("--compare", default=None, help="With --live: compare against saved JSON summary")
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

    p_pat = sub.add_parser("patch", help="Atomic multi-file / symbol-scoped low-quota editor with hints, stash/resume & --check")
    p_pat.add_argument("--spec", default=None, help="JSON patch spec file (else reads stdin)")
    p_pat.add_argument("--file", default=None, help="Single-file quick replace target")
    p_pat.add_argument("--find", default=None, help="Exact string to find (with --file)")
    p_pat.add_argument("--replace", default="", help="Replacement string (with --file)")
    p_pat.add_argument("--all", dest="all_matches", action="store_true", help="Replace all occurrences")
    p_pat.add_argument("--fix-op", type=int, default=None, help="Replace only op[IDX] in stashed failed batch and re-apply")
    p_pat.add_argument("--resume", action="store_true", help="Re-apply stashed batch from /data/tmp/megu-patch-stash.json")
    p_pat.add_argument("--check", nargs="*", default=None, help="Run cargo check JSON on crate(s) right after patch + attach def spans on error")
    p_pat.add_argument("--loop", action="store_true", help="Closed 1-turn loop: patch -> auto-mapped dev-iter check -> optional --auto-fix -> optional --test (<=25 lines)")
    p_pat.add_argument("--auto-fix", action="store_true", help="With --loop: apply MachineApplicable rustc fixes automatically and recheck once")
    p_pat.add_argument("--test", action="store_true", help="With --loop: run test-map targeted tests after clean check")
    p_pat.add_argument("--profile", choices=["dev-iter", "dev-fast"], default="dev-iter", help="Cargo profile for --loop")
    p_pat.add_argument("--dry-run", action="store_true")
    p_pat.add_argument("--no-check", action="store_true", help="Skip syntax check")
    p_pat.add_argument("--diff", action="store_true", help="Print compact unified diff")

    p_sig = sub.add_parser("sig", help="1-line-per-symbol signature & JSON schema introspector (.rs/.py/.java/.json)")
    p_sig.add_argument("target", help="File, directory, or dotted Python module path")
    p_sig.add_argument("--grep", default=None, help="Filter output lines by regex")
    p_sig.add_argument("--max-lines", type=int, default=80)

    p_bnd = sub.add_parser("bundle", help="Fair-budgeted multi-item context packer (never truncates)")
    p_bnd.add_argument("items", nargs="*", help="file:s-e | file:sym | sig:path | vanilla:Cls.m | grep:pat@dir")
    p_bnd.add_argument("--max-lines", type=int, default=140)

    p_rf = sub.add_parser("rust-fill", help="rustc-JSON driven mechanical filler for E0004 (match arms) and E0063 (struct fields)")
    p_rf.add_argument("--crates", nargs="*", help="Crate(s) to check")
    p_rf.add_argument("--profile", choices=["dev-iter", "dev-fast"], default="dev-iter")
    p_rf.add_argument("--all-targets", action="store_true")
    p_rf.add_argument("--match-arm", default=None, help="Arm to insert for E0004, e.g. 'UiCommand::FillGradient { .. } => {}'")
    p_rf.add_argument("--missing-field", default=None, help="Field init to insert for E0063, e.g. 'layer: UiRenderLayer::Gui'")
    p_rf.add_argument("--rustc-json", default=None, help="Read rustc JSON diagnostics from file instead of invoking cargo")
    p_rf.add_argument("--apply", action="store_true", help="Write edits (default is dry-run)")
    p_rf.add_argument("--recheck", action="store_true", help="Re-run cargo check after --apply")

    p_ver = sub.add_parser("verify", help="One-shot sequential area verification (PASS = <=8 lines)")
    p_ver.add_argument("--area", choices=["gui", "ui", "gpu", "mod", "playability", "all"], default="gui")
    p_ver.add_argument("--profile", choices=["dev-iter", "dev-fast"], default="dev-iter")
    p_ver.add_argument("--fuzz-iters", type=int, default=60)

    p_ck = sub.add_parser("checkpoint", help="Save compact compaction-proof session state to .megu-index/checkpoint.json")
    p_ck.add_argument("--goal", default=None)
    p_ck.add_argument("--note", action="append", default=None)
    p_ck.add_argument("--next", dest="next_steps", nargs="*", default=None)
    p_ck.add_argument("--pin", action="append", default=None, help="Pin compact signatures of file/module")
    p_ck.add_argument("--clear", action="store_true")

    p_res = sub.add_parser("resume", help="Print <=35-line (<500 token) session restoration briefing")
    p_res.add_argument("--json", action="store_true")

    p_cb = sub.add_parser("commit-buckets", help="Plan or locally DCO-commit dirty files in clean logical buckets (never pushes)")
    p_cb.add_argument("--apply", action="store_true", help="Create local DCO commits (default is dry-run plan)")
    p_cb.add_argument("--only", nargs="*", default=None, help="Limit to specific bucket name(s)")

    p_ctx = sub.add_parser("ctx", help="One-shot budgeted context bundle (Rust slices, Vanilla refs, grep)")
    p_ctx.add_argument("targets", nargs="*", help="<file>:<symbol> or <file>:<start>-<end>")
    p_ctx.add_argument("--vanilla", action="append", help="Vanilla 1.21.1 ref (<Class> or <Class>.<Method>)")
    p_ctx.add_argument("--grep", default=None, help="Regex pattern via git grep")
    p_ctx.add_argument("--in", dest="grep_in", default=None, help="Directory scope for --grep")
    p_ctx.add_argument("--max-lines", type=int, default=120)

    p_st = sub.add_parser("status", help="Compact <=15-line git status summary grouped by crate/area")
    p_st.add_argument("--area", default=None, help="Filter to one directory/crate prefix")
    p_st.add_argument("--groups", action="store_true", help="Bucket uncommitted files into logical commit groups")

    p_led = sub.add_parser("ledger", help="Unified 8-domain x T0-T3 3-valued Coverage Ledger + Differences Registry (<=25 lines)")
    p_led.add_argument("--domain", choices=["all", *LEDGER_DOMAINS], default="all")
    p_led.add_argument("--save-baseline", action="store_true", help="Pin snapshot to .megu-index/baselines/ledger_baseline.json")
    p_led.add_argument("--baseline", default=None, help="Compare delta against an explicit baseline JSON path")
    p_led.add_argument("--check-registry", action="store_true", help="Validate specs/differences_registry.json only")
    p_led.add_argument("--strict", action="store_true", help="Exit non-zero on any DIFF or unregistered diff")
    p_led.add_argument("--json", action="store_true")

    p_pl = sub.add_parser("perf-lab", help="Low-spec-first stage-separated perf telemetry, A/B 4%% noise-floor diff & baseline locking (<=25 lines)")
    p_pl.add_argument("--snapshot", action="store_true", help="Capture Tier L 2-core server + GPU structural baseline (default)")
    p_pl.add_argument("--chunk-stages", action="store_true", help="Show canonical C0-C6 chunk pipeline matrix")
    p_pl.add_argument("--dump-n", type=int, default=8, help="With --chunk-stages: NxN chunk dump window (default 8 = 64ch, 16 = 256ch)")
    p_pl.add_argument("--gpu-frame", action="store_true", help="Audit GPU frame path submit/poll/cull/patch blockers")
    p_pl.add_argument("--live-gpu", action="store_true", help="Run real Vulkan live-GPU T2 pixel + 1280x720 p50/p95/p99 benchmark suite")
    p_pl.add_argument("--create", action="store_true", help="Report Create factory benchmark status")
    p_pl.add_argument("--hotspot", choices=["tier-l", "tier-h"], default=None, help="Run Linux perf --sort=symbol Top-16 CPU hotspot profiler on profiling binary (<=25 lines)")
    p_pl.add_argument("--ab", nargs=2, metavar=("A_JSON", "B_JSON"), default=None, help="Compare two saved perf JSON snapshots with 4%% noise floor")
    p_pl.add_argument("--bin", default=None, help="Explicit server binary path")
    p_pl.add_argument("--baseline", default=None, help="Explicit baseline JSON path for delta")
    p_pl.add_argument("--save-baseline", action="store_true", help="Pin snapshot to .megu-index/baselines/perf_baseline.json")
    p_pl.add_argument("--strict", action="store_true", help="Exit non-zero on failure or >4%% regression")
    p_pl.add_argument("--json", action="store_true")

    p_tp = sub.add_parser("task-pack", help="1-call semantic context compiler (<=25 lines compact, <=120 lines --full)")
    p_tp.add_argument("target", help="Symbol name, file:line, file:symbol, or ledger item ID")
    p_tp.add_argument("--vanilla", default=None, help="Optional Vanilla 1.21.1 reference (<Class.Method>)")
    p_tp.add_argument("--full", action="store_true", help="Print budgeted source slice (up to --max-lines)")
    p_tp.add_argument("--max-lines", type=int, default=120)
    p_tp.add_argument("--json", action="store_true")

    p_hy = sub.add_parser("hygiene", help="Read-only tools/ manifest inventory + /data/tmp/megu-* age/content audit (0 deletions, <=25 lines)")
    p_hy.add_argument("--write-manifest", action="store_true", help="Write tools/tool_manifest.json inventory")
    p_hy.add_argument("--json", action="store_true")

    p_g3 = sub.add_parser("gate-p3", help="Gate P3: 8B/quad expressiveness prototype against all Vanilla 1.21.1 blockstates & models (<=25 lines)")
    p_g3.add_argument("--jar", default=None, help="Explicit Vanilla 1.21.1 JAR path (auto-detected by default)")
    p_g3.add_argument("--save-baseline", action="store_true", help="Pin Gate P3 proof receipt to .megu-index/baselines/gate_p3_baseline.json")
    p_g3.add_argument("--json", action="store_true")

    p_sg = sub.add_parser("schema-gen", help="Single-source deterministic Rust + WGSL GPU bit-layout & SSBO generator (gated by Gate P3, <=25 lines)")
    p_sg.add_argument("--schema", default=None, help="Schema JSON path (default: specs/gpu_wire_schema.json)")
    p_sg.add_argument("--apply", action="store_true", help="Write generated Rust & WGSL outputs (default is --check dry-run)")
    p_sg.add_argument("--check", action="store_true", help="Verify generated outputs match schema with zero drift")
    p_sg.add_argument("--json", action="store_true")

    p_gt = sub.add_parser("gates", help="Run all 4 pre-implementation proof gates (P1 interval prune, P2 MDW1, P3 8B/quad, P4 MGP2, <=25 lines)")
    p_gt.add_argument("--all", action="store_true", help="Run P1 + P2 + P3 + P4 (default)")
    p_gt.add_argument("--p1", action="store_true", help="Run Gate P1 (interval-arithmetic pruning soundness proof)")
    p_gt.add_argument("--p2", action="store_true", help="Run Gate P2 (MDW1 0B unmodified chunk safety proof)")
    p_gt.add_argument("--p3", action="store_true", help="Run Gate P3 (8B/quad Vanilla 1.21.1 expressiveness proof)")
    p_gt.add_argument("--p4", action="store_true", help="Run Gate P4 (MGP2 negotiation / Vanilla fallback / fuzz proof)")
    p_gt.add_argument("--save-baseline", action="store_true", help="Pin proof receipt to .megu-index/baselines/gates_baseline.json")
    p_gt.add_argument("--json", action="store_true")

    p_bg = sub.add_parser("budget", help="Check file_size_ratchet line headroom for files or git-modified .rs files (<=25 lines)")
    p_bg.add_argument("files", nargs="*", help="Rust file paths (defaults to git-modified .rs files)")

    p_gp = sub.add_parser("gui-parity", help="3-Tier Warm Vanilla 1.21.1 GUI differential parity engine (ledger, diff, mutate, fuzz, triage, compare, pixel, bug-bundle, probe-pixel)")
    p_rp = sub.add_parser("render-parity", help="3D Render & 2D Texture/Model differential parity engine (blocks/items/9-slice/models/culling/lighting + mutations)")
    p_rp.add_argument("--strict", action="store_true")
    p_rp.add_argument("--json", action="store_true")
    p_rp.add_argument("--no-mutate", action="store_true")
    p_rp.add_argument("--out", default="/data/tmp/megu-render-parity-report.json")
    p_mp = sub.add_parser("mod-parity", help="Generic unknown-mod 9-dimension differential parity engine (Fabric/NeoForge/Forge/JiJ/MRS1v3/Substrate/Hybrid + 18 mutants)")
    p_mp.add_argument("--strict", action="store_true")
    p_mp.add_argument("--python-only", action="store_true")
    p_mp.add_argument("--rebuild", action="store_true")
    p_mp.add_argument("--out", default="/data/tmp/megu-mod-parity-report.json")
    p_gp.add_argument("action", choices=["ledger", "diff", "mutate", "fuzz", "all", "triage", "compare", "pixel", "bug-bundle", "probe-pixel"])
    p_gp.add_argument("--suite", default="all", help="Scenario suite: required | pairwise | boundary | menus | screens | all")
    p_gp.add_argument("--refresh-vanilla", action="store_true")
    p_gp.add_argument("--scene", choices=["title", "multi"], default="title")
    p_gp.add_argument("--megu-png", default=None)
    p_gp.add_argument("--target", default=None)
    p_gp.add_argument("--case", default=None)
    p_gp.add_argument("--slot", type=int, default=None)
    p_gp.add_argument("--rect", default=None)
    p_gp.add_argument("--max-lines", type=int, default=110)
    p_gp.add_argument("--fuzz-iters", type=int, default=60)
    p_gp.add_argument("--seed", type=int, default=20261231)
    p_gp.add_argument("--report", default="/data/tmp/megu-gui-parity-report.json")
    p_gp.add_argument("--baseline", default=None)
    p_gp.add_argument("--json", action="store_true")
    p_gp.add_argument("--strict", action="store_true")
    p_gp.add_argument("--out", default=None, help="Write full JSON report & Coverage Ledger to path")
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
        if not (args.client or args.server or args.worldgen or args.live or args.all):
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
    if sc == "patch":
        return run_patch_cli(args)
    if sc == "sig":
        return run_sig_cli(args)
    if sc == "bundle":
        return run_bundle_cli(args)
    if sc == "rust-fill":
        return run_rust_fill_cli(args)
    if sc == "verify":
        return run_verify_cli(args)
    if sc == "checkpoint":
        return run_checkpoint_cli(args)
    if sc == "resume":
        return run_resume_cli(args)
    if sc == "commit-buckets":
        return run_commit_buckets_cli(args)
    if sc == "ctx":
        return run_ctx_cli(args)
    if sc == "status":
        return run_status_cli(args)
    if sc == "ledger":
        return run_ledger_cli(args)
    if sc == "perf-lab":
        return run_perf_lab_cli(args)
    if sc == "task-pack":
        return run_task_pack_cli(args)
    if sc == "hygiene":
        return run_hygiene_cli(args)
    if sc == "gate-p3":
        return run_gate_p3_cli(args)
    if sc == "schema-gen":
        return run_schema_gen_cli(args)
    if sc == "gates":
        return run_gates_cli(args)
    if sc == "budget":
        return run_budget_cli(args)
    if sc == "render-parity":
        import subprocess
        import sys
        from pathlib import Path
        script = Path(__file__).resolve().parent.parent / "render_parity" / "runner.py"
        cmd = [sys.executable, str(script), "--out", args.out]
        if args.strict:
            cmd.append("--strict")
        if args.json:
            cmd.append("--json")
        if args.no_mutate:
            cmd.append("--no-mutate")
        return subprocess.run(cmd, check=False).returncode
    if sc == "mod-parity":
        import subprocess
        import sys
        from pathlib import Path
        script = Path(__file__).resolve().parent.parent / "mod_parity" / "runner.py"
        cmd = [sys.executable, str(script), "--out", args.out]
        if args.strict:
            cmd.append("--strict")
        if args.python_only:
            cmd.append("--python-only")
        if args.rebuild:
            cmd.append("--rebuild")
        return subprocess.run(cmd, check=False).returncode
    if sc == "gui-parity":
        import subprocess
        import sys
        from pathlib import Path
        script = Path(__file__).resolve().parent.parent / "gui_parity" / "runner.py"
        cmd = [sys.executable, str(script), args.action, "--suite", args.suite, "--fuzz-iters", str(args.fuzz_iters), "--seed", str(args.seed), "--report", args.report, "--max-lines", str(args.max_lines)]
        if args.baseline:
            cmd.extend(["--baseline", args.baseline])
        if args.json:
            cmd.append("--json")
        if args.strict:
            cmd.append("--strict")
        if getattr(args, "refresh_vanilla", False):
            cmd.append("--refresh-vanilla")
        if getattr(args, "scene", "title") != "title":
            cmd.extend(["--scene", args.scene])
        if getattr(args, "megu_png", None):
            cmd.extend(["--megu-png", args.megu_png])
        if getattr(args, "target", None):
            cmd.extend(["--target", args.target])
        if getattr(args, "case", None):
            cmd.extend(["--case", args.case])
        if getattr(args, "slot", None) is not None:
            cmd.extend(["--slot", str(args.slot)])
        if getattr(args, "rect", None):
            cmd.extend(["--rect", args.rect])
        if args.out:
            cmd.extend(["--out", args.out])
        return subprocess.run(cmd, check=False).returncode
    return 1
