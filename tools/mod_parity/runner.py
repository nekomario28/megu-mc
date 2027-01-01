#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Generic Mod Parity & Structural Bug Detector Runner (`python3 tools/mod_parity/runner.py`).

Generates an unknown arbitrary-namespace synthetic Mod JAR corpus (Fabric,
NeoForge, Forge, Jar-in-Jar, 2-Mod namespace collisions, and malicious/corrupt
JARs), executes Megu's production Rust probe (`megu_mod_probe`), runs the
static genericness hardcode audit, evaluates the 7-dimension 3-valued Coverage
Ledger (T0..T3 compatible with `tools/megu_cli/ledger.py`), and proves
detection strength via 13-mutant Mutation Testing.
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from tools.mod_parity.diff_engine import VERDICT_MATCH, compare_mod_traces
from tools.mod_parity.hardcode_audit import run_mod_hardcode_audit
from tools.mod_parity.mutations import run_mod_mutation_suite
from tools.mod_parity.synth_corpus import build_synthetic_mod_corpus

DEFAULT_REPORT = Path("/data/tmp/megu-mod-parity-report.json")
DEFAULT_CORPUS_DIR = Path("/data/tmp/megu-mod-parity-corpus")


def _probe_binary_path() -> Path:
    tdir = Path(os.environ.get("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target"))
    return tdir / "dev-iter" / "megu_mod_probe"


def _newest_mtime(paths: list[Path]) -> float:
    newest = 0.0
    for root in paths:
        if root.is_file():
            newest = max(newest, root.stat().st_mtime)
        elif root.is_dir():
            for p in root.rglob("*.rs"):
                newest = max(newest, p.stat().st_mtime)
    return newest


def _ensure_probe_built(force_build: bool = False) -> Path:
    bin_path = _probe_binary_path()
    watch = [
        REPO_ROOT / "client-gpu/src/bin/megu_mod_probe.rs",
        REPO_ROOT / "client-gpu/src/vanilla_jar.rs",
        REPO_ROOT / "client-gpu/src/live_session/modsync.rs",
        REPO_ROOT / "proto/src/mod_wire.rs",
        REPO_ROOT / "client-app/src/world.rs",
        REPO_ROOT / "client-app/src/mod_assets_meta.rs",
        REPO_ROOT / "client-port/src/vanilla_block_models.rs",
        REPO_ROOT / "client-port/src/model_baker.rs",
        REPO_ROOT / "mod-adapter-core/src",
    ]
    needs_build = force_build or not bin_path.is_file() or bin_path.stat().st_mtime < _newest_mtime(watch)
    if needs_build:
        env = dict(os.environ)
        env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
        cmd = [
            "bash",
            str(REPO_ROOT / "tools/cargo_memsafe.sh"),
            "build",
            "--profile",
            "dev-iter",
            "-p",
            "megu-client-gpu",
            "--bin",
            "megu_mod_probe",
        ]
        res = subprocess.run(cmd, cwd=str(REPO_ROOT), env=env, text=True, capture_output=True)
        if res.returncode != 0:
            sys.stderr.write(res.stdout[-2000:] + "\n" + res.stderr[-2000:] + "\n")
            raise RuntimeError(f"failed to build megu_mod_probe (rc={res.returncode})")
    return bin_path


def _find_vanilla_jar() -> Path | None:
    try:
        from tools.gui_parity.vanilla_oracle.vanilla_daemon import discover_vanilla_runtime

        jar = Path(discover_vanilla_runtime()["client_jar"])
        return jar if jar.is_file() else None
    except Exception:
        return None


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Megu Generic Mod Parity Differential Engine")
    ap.add_argument("--strict", action="store_true", help="Exit 1 on any DIFF/UNKNOWN or missed mutant")
    ap.add_argument("--python-only", action="store_true", help="Run corpus + hardcode + 13-mutant self-test without cargo")
    ap.add_argument("--rebuild", action="store_true", help="Force rebuild of megu_mod_probe")
    ap.add_argument("--out", type=Path, default=DEFAULT_REPORT, help="Output JSON report path")
    args = ap.parse_args(argv)

    t0 = time.monotonic()
    corpus = build_synthetic_mod_corpus(DEFAULT_CORPUS_DIR)
    t_corpus = time.monotonic() - t0

    hardcode = run_mod_hardcode_audit()
    mut = run_mod_mutation_suite(corpus)

    if args.python_only:
        print(
            f"=== MEGU MOD-PARITY PYTHON SELF-TEST | corpus={t_corpus:.3f}s | "
            f"hardcode_strict_violations={len(hardcode['strict_violations'])} "
            f"tracked_debt={hardcode['tracked_debt_count']} ==="
        )
        for v in hardcode["strict_violations"][:10]:
            print(f"  [HARDCODE] {v['file']}:{v['line']} \"{v['mod_id']}\" -> {v['snippet']}")
        print(
            f"MUTATION: baselines_clean={mut['baselines_clean']} "
            f"killed={mut['killed']}/{mut['total']} ({mut['kill_rate_pct']}%)"
        )
        if not mut["baselines_clean"] or mut["killed"] != mut["total"]:
            for r in mut["results"]:
                if not r["killed"]:
                    print(f"  [MISS] {r['mutant']} expected={r['expected']} got={r['detected']}")
            return 1
        return 0

    t1 = time.monotonic()
    probe_bin = _ensure_probe_built(force_build=args.rebuild)
    corpus_json = DEFAULT_CORPUS_DIR / "corpus_spec.json"
    probe_out = DEFAULT_CORPUS_DIR / "probe_out.json"
    corpus_json.write_text(json.dumps(corpus, indent=2), encoding="utf-8")

    vanilla_jar = _find_vanilla_jar()
    cmd = [
        str(probe_bin),
        str(corpus_json),
        str(vanilla_jar) if vanilla_jar else "",
        str(probe_out),
    ]
    res = subprocess.run(cmd, cwd=str(REPO_ROOT), text=True, capture_output=True)
    if res.returncode != 0:
        sys.stderr.write(res.stdout[-2000:] + "\n" + res.stderr[-2000:] + "\n")
        return 2
    probe = json.loads(probe_out.read_text(encoding="utf-8"))
    t_probe = time.monotonic() - t1

    report = compare_mod_traces(corpus, probe, hardcode)
    report["mutations"] = mut
    report["timings_s"] = {
        "corpus": round(t_corpus, 3),
        "probe": round(t_probe, 3),
        "total": round(time.monotonic() - t0, 3),
    }

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(report, indent=2), encoding="utf-8")

    led = report["ledger"]
    tiers = report["tiers"]
    print(
        f"=== MEGU GENERIC MOD PARITY | corpus={t_corpus:.3f}s probe={t_probe:.3f}s "
        f"total={report['timings_s']['total']:.3f}s ==="
    )
    print(
        f"MOD LEDGER: MATCH={led['match']}/{led['total']} ({led['match_pct']}%) "
        f"DIFF={led['diff']} UNKNOWN={led['unknown']} | verdict={report['verdict']}"
    )
    print(
        f"TIERS: T0={tiers['T0_STATIC']} T1={tiers['T1_SEMANTIC']} "
        f"T2={tiers['T2_PIXEL_BYTE']} T3={tiers['T3_LIVE_E2E']} | "
        f"debt_hardcodes={hardcode['tracked_debt_count']} ({len(hardcode['tracked_debt_files'])} files)"
    )
    for dim, d in led["by_dimension"].items():
        print(
            f"  {dim:18s} total={d['total']:3d} match={d['match']:3d} "
            f"diff={d['diff']:3d} unknown={d['unknown']:3d} ({d['match_pct']}%)"
        )
    if report["clusters"]:
        print(f"ROOT-CAUSE DIFF CLUSTERS ({len(report['clusters'])} clusters across {report['findings_count']} findings):")
        for c in report["clusters"][:10]:
            print(f"  - [{c['category']}] {c['cluster_id']} (x{c['count']}): {c['summary']} | samples={c['sample_items'][:3]}")
    print(
        f"MUTATION: baselines_clean={mut['baselines_clean']} "
        f"killed={mut['killed']}/{mut['total']} ({mut['kill_rate_pct']}%)"
    )
    print(f"REPORT: {args.out}")

    if args.strict:
        if report["verdict"] != VERDICT_MATCH or not mut["baselines_clean"] or mut["killed"] != mut["total"]:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
