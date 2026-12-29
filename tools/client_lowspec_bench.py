#!/usr/bin/env python3
"""
tools/client_lowspec_bench.py — Repeatable 2-core (`taskset -c 0,1`) low-spec
client benchmark runner (`mesh_bench`, `cull_region_bench`, `lod_bench`).
Prints a compact ~15-line comparison summary.
"""
from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def main() -> int:
    env = os.environ.copy()
    env.setdefault("TMPDIR", "/data/tmp")
    target = Path(env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target"))
    profile = sys.argv[1] if len(sys.argv) > 1 else "dev-fast"
    b = subprocess.run(
        ["cargo", "build", "--profile", profile, "-p", "megu-client-mesh", "--bins"],
        cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    if b.returncode != 0:
        print(b.stdout[-2000:])
        return 1
    out_dir = target / ("release" if profile == "release" else profile)
    print(f"=== CLIENT LOW-SPEC 2-CORE BENCH (taskset -c 0,1, profile={profile}) ===")
    for name in ("mesh_bench", "cull_region_bench", "lod_bench"):
        p = subprocess.run(
            ["timeout", "-k", "3", "45", "taskset", "-c", "0,1", str(out_dir / name)],
            cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        print(f"--- {name} (rc={p.returncode}) ---")
        for line in p.stdout.splitlines():
            if any(k in line for k in ("us/", "us", "saves", "quad-count")):
                print("  " + line.strip())
    return 0


if __name__ == "__main__":
    sys.exit(main())
