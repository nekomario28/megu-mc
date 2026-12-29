"""2-core low-spec performance regression ratchet (client + server + worldgen)."""
from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path
from typing import Any

from .gate import verify_parity
from .index import ROOT

BASELINES_PATH = ROOT / "tools" / "perf_baselines.json"


def _load_baselines() -> dict[str, Any]:
    return json.loads(BASELINES_PATH.read_text(encoding="utf-8"))


def run_client_perf(check: bool, profile: str) -> tuple[bool, list[str]]:
    base = _load_baselines()["client_2core_dev_fast"]
    env = os.environ.copy()
    env.setdefault("TMPDIR", "/data/tmp")
    env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
    p = subprocess.run(
        ["python3", "tools/client_lowspec_bench.py", profile],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if p.returncode != 0:
        return False, ["FAIL client_lowspec_bench:"] + p.stdout.splitlines()[-15:]

    patterns = {
        "section_vis_scan_us": r"SectionVis::scan sealed section \(mask only\):\s+([0-9.]+)\s+us",
        "lod_4x4_us": r"lod 4x4:\s+([0-9.]+)\s+us/column",
        "lod_16x16_us": r"lod 16x16:\s+([0-9.]+)\s+us/column",
        "s4_upload_evict_us": r"s4 upload\+evict:\s+([0-9.]+)\s+us/iter",
    }
    ok = True
    lines = [f"=== PERF CLIENT 2-CORE ({profile}) ==="]
    for key, pat in patterns.items():
        m = re.search(pat, p.stdout)
        if not m:
            lines.append(f"  MISS {key}")
            if check:
                ok = False
            continue
        val = float(m.group(1))
        ceil = float(base[key]["max"])
        ref = float(base[key]["ref"])
        status = "OK" if val <= ceil else "REGR"
        if status == "REGR" and check:
            ok = False
        lines.append(f"  {status:4s} {key:22s}: {val:8.2f} us  (ref={ref:.2f}, max={ceil:.2f})")
    return ok, lines


def run_server_perf(check: bool, bin_path: str | None) -> tuple[bool, list[str]]:
    base = _load_baselines()["server_2core_dev_fast"]
    env = os.environ.copy()
    env.setdefault("TMPDIR", "/data/tmp")
    env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
    target_bin = bin_path or str(Path(env["CARGO_TARGET_DIR"]) / "dev-fast" / "megu")
    if not Path(target_bin).exists():
        rc = subprocess.run(["cargo", "build", "--profile", "dev-fast", "--bin", "megu"], cwd=ROOT, env=env).returncode
        if rc != 0:
            return False, ["FAIL cargo build megu for server perf"]

    p = subprocess.run(
        ["timeout", "-k", "3", "60", "python3", "tools/lowspec_bench.py", target_bin],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if p.returncode != 0:
        return False, ["FAIL lowspec_bench:"] + p.stdout.splitlines()[-15:]

    m = re.search(r"observed_tps=([0-9.]+)\s+avg_work_ms=([0-9.]+)\s+max_work_ms=([0-9.]+)\s+over_budget=(\d+)/(\d+)", p.stdout)
    if not m:
        return False, ["FAIL parse lowspec_bench output"] + p.stdout.splitlines()[-10:]
    tps, avg_ms, max_ms, over = float(m.group(1)), float(m.group(2)), float(m.group(3)), int(m.group(4))
    ok = True
    lines = ["=== PERF SERVER 2-CORE (dev-fast, MEGU_DF4=portable, 60 mobs) ==="]
    checks = [
        ("observed_tps", tps, base["min_tps"], ">="),
        ("avg_work_ms", avg_ms, base["max_avg_work_ms"], "<="),
        ("over_budget", float(over), float(base["max_over_budget"]), "<="),
    ]
    for name, val, lim, op in checks:
        passed = (val >= lim) if op == ">=" else (val <= lim)
        if not passed and check:
            ok = False
        lines.append(f"  {'OK' if passed else 'REGR':4s} {name:16s}: {val:6.2f}  ({op} {lim})")
    lines.append(f"  INFO {'max_work_ms':16s}: {max_ms:6.2f}")
    return ok, lines


def run_perf(args: Any) -> int:
    all_ok = True
    if args.client or args.all:
        ok, lines = run_client_perf(args.check, args.profile)
        for l in lines:
            print(l)
        all_ok &= ok
    if args.server or args.all:
        ok, lines = run_server_perf(args.check, args.bin)
        for l in lines:
            print(l)
        all_ok &= ok
    if args.worldgen or args.all:
        env = os.environ.copy()
        env.setdefault("TMPDIR", "/data/tmp")
        env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
        target_bin = args.bin or str(Path(env["CARGO_TARGET_DIR"]) / "dev-fast" / "megu")
        ok, lines = verify_parity(target_bin, env, [8, 16])
        for l in lines:
            print(l)
        all_ok &= ok
    return 0 if all_ok else 1
