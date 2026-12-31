#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""CLI runner for the 3D Render & 2D Texture/Model Differential Parity Engine.

Usage:
  ./tools/megu render-parity [--strict] [--json] [--out /data/tmp/megu-render-parity-report.json]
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

from tools.render_parity.diff_engine import VERDICT_MATCH, compare_render_traces
from tools.render_parity.mutations import run_render_mutation_suite
from tools.render_parity.vanilla_jar_oracle import (
    extract_vanilla_render_truth,
    find_vanilla_1211_jar_and_assets,
)

TARGET_DIR = Path(os.environ.get("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target"))
BIN_PATH = TARGET_DIR / "dev-iter" / "megu_render_probe"
DEFAULT_OUT = Path("/data/tmp/megu-render-parity-report.json")


def _newest_src_mtime() -> float:
    newest = 0.0
    for d in (REPO_ROOT / "client-gpu/src", REPO_ROOT / "client-port/src", REPO_ROOT / "client-kernel/src", REPO_ROOT / "client-app/src"):
        if d.is_dir():
            for p in d.rglob("*.rs"):
                newest = max(newest, p.stat().st_mtime)
    return newest


def ensure_render_probe_built() -> Path:
    if not BIN_PATH.is_file() or BIN_PATH.stat().st_mtime < _newest_src_mtime():
        env = dict(os.environ)
        env["CARGO_TARGET_DIR"] = str(TARGET_DIR)
        proc = subprocess.run(
            ["cargo", "build", "--profile", "dev-iter", "-p", "megu-client-gpu", "--bin", "megu_render_probe"],
            cwd=REPO_ROOT,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"Failed to build megu_render_probe:\n{proc.stderr[-2000:]}")
    return BIN_PATH


def run_megu_render_probe(jar_path: Path, assets_dir: Path, blockstates: list[dict[str, Any]]) -> dict[str, Any]:
    bin_path = ensure_render_probe_built()
    spec_file = Path("/data/tmp/megu-render-parity-states.tsv")
    spec_file.parent.mkdir(parents=True, exist_ok=True)
    spec_file.write_text(
        "\n".join(f"{b['block']}\t{b['state']}" for b in blockstates) + "\n",
        encoding="utf-8",
    )
    out_file = Path("/data/tmp/megu-render-parity-megu.json")
    proc = subprocess.run(
        [str(bin_path), str(jar_path), str(assets_dir), str(spec_file), str(out_file)],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
        timeout=120,
    )
    if proc.returncode != 0 or not out_file.is_file():
        raise RuntimeError(f"megu_render_probe failed (rc={proc.returncode}):\n{proc.stderr[-1500:]}\n{proc.stdout[-800:]}")
    return json.loads(out_file.read_text(encoding="utf-8"))


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--strict", action="store_true")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--no-mutate", action="store_true")
    ap.add_argument("--out", default=str(DEFAULT_OUT))
    args = ap.parse_args(argv)

    t0 = time.perf_counter()
    jar_path, assets_dir = find_vanilla_1211_jar_and_assets()
    t_jar0 = time.perf_counter()
    vanilla = extract_vanilla_render_truth(jar_path)
    t_jar = round(time.perf_counter() - t_jar0, 3)

    t_probe0 = time.perf_counter()
    megu = run_megu_render_probe(jar_path, assets_dir, vanilla["all_variant_states"])
    t_probe = round(time.perf_counter() - t_probe0, 3)

    report = compare_render_traces(vanilla, megu)
    mut = None if args.no_mutate else run_render_mutation_suite(vanilla)
    report["mutations"] = mut
    report["timings_s"] = {"jar_extract": t_jar, "megu_probe": t_probe, "total": round(time.perf_counter() - t0, 3)}
    report["vanilla_counts"] = vanilla["counts"]

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")

    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        led = report["ledger"]
        print(
            f"=== MEGU vs VANILLA 1.21.1 3D RENDER & 2D TEXTURE PARITY "
            f"| jar={t_jar}s probe={t_probe}s total={report['timings_s']['total']}s ==="
        )
        print(
            f"RENDER LEDGER: MATCH={led['match']}/{led['total']} ({led['match_pct']}%) "
            f"DIFF={led['diff']} UNKNOWN={led['unknown']} | verdict={report['verdict']}"
        )
        for dim, d in led["by_dimension"].items():
            print(f"  {dim:<14} total={d['total']:4d} match={d['match']:4d} diff={d['diff']:4d} unknown={d['unknown']:4d} ({d['match_pct']}%)")
        if report["clusters"]:
            print(f"ROOT-CAUSE DIFF CLUSTERS ({len(report['clusters'])} clusters across {report['findings_count']} findings):")
            for cl in report["clusters"][:15]:
                print(
                    f"  - [{cl['category']}] {cl['cluster_id']} (x{cl['occurrences']}): "
                    f"{cl['sample_detail']} | samples={cl['sample_items'][:3]}"
                )
        if mut:
            print(f"MUTATION: baselines_clean={mut['baselines_clean']} killed={mut['killed']}/{mut['total']} ({mut['kill_rate_pct']}%)")
            for r in mut["results"]:
                tag = "KILL" if r["killed"] else "SURVIVED"
                print(f"  - [{tag}] {r['mutant']:<28s} detected={r['detected']}")
        print(f"REPORT: {out_path}")

    mut_ok = True if mut is None else (mut["baselines_clean"] and mut["killed"] == mut["total"])
    if args.strict:
        return 0 if (report["verdict"] == VERDICT_MATCH and mut_ok) else 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
