#!/usr/bin/env python3
"""
tools/megu_gate.py — Fast, diff-aware, SIGKILL-safe, low-context verification gate.

1. Runs all 8 static audits in PARALLEL (~1.5-2s instead of ~15s serial).
2. Obtains the EXACT test binary from `cargo test --no-run --message-format=json`
   (never guesses by mtime in `deps/`).
3. Enforces `timeout -k 3` (SIGKILL fallback) on every test/QA/parity step.
4. Redirects verbose compiler/test output to `/data/tmp/megu-gate.log`, printing
   only a compact <=15-line summary (keeping agent/CI context minimal).
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LOG_PATH = Path("/data/tmp/megu-gate.log")
SHA256_8X8 = "428cfa4f5da7cfe029855552c81643f7a541d788aca4231beb4632bceb79ba0d"


def run_cmd(cmd: list[str], timeout_s: int = 120, env: dict[str, str] | None = None) -> tuple[int, str, float]:
    t0 = time.monotonic()
    full_cmd = ["timeout", "-k", "3", str(timeout_s)] + cmd
    proc = subprocess.run(
        full_cmd, cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    )
    return proc.returncode, proc.stdout, time.monotonic() - t0


def run_parallel_audits() -> tuple[bool, list[str]]:
    audits = [
        ("file_size", ["python3", "tools/file_size_ratchet.py"]),
        ("debt", ["bash", "tools/debt_ratchet.sh"]),
        ("defect", ["python3", "tools/general_defect_audit.py", "--strict"]),
        ("hardcode", ["python3", "tools/hardcode_guard_audit.py"]),
        ("payload", ["python3", "tools/payload_wiring_audit.py", "--strict"]),
        ("cfg_fork", ["python3", "tools/cfg_fork_audit.py"]),
        ("layers", ["python3", "tools/check_layers.py", "tiers"]),
        ("lock_nest", ["python3", "tools/lock_nest_audit.py"]),
    ]
    t0 = time.monotonic()
    ok = True
    failed_lines = []
    with ThreadPoolExecutor(max_workers=8) as ex:
        futs = {ex.submit(run_cmd, cmd, 60): name for name, cmd in audits}
        for fut in as_completed(futs):
            name = futs[fut]
            rc, out, _ = fut.result()
            if rc != 0:
                ok = False
                tail = "\n".join(out.strip().splitlines()[-8:])
                failed_lines.append(f"FAIL [{name}]:\n{tail}")
    dt = time.monotonic() - t0
    if ok:
        return True, [f"AUDITS 8/8 PASS ({dt:.1f}s parallel)"]
    return False, failed_lines


def build_and_get_test_bin(env: dict[str, str], check_mod_suite: bool) -> tuple[bool, str, str, list[str]]:
    logs = []
    # 1. Server binary (0 warnings)
    rc, out, dt = run_cmd(["cargo", "build", "--profile", "dev-fast", "--bin", "megu", "--message-format=json"], 240, env)
    bin_exe = ""
    bin_warns = 0
    for line in out.splitlines():
        if not line.startswith("{"):
            continue
        o = json.loads(line)
        if o.get("reason") == "compiler-artifact" and o.get("target", {}).get("name") == "megu" and not o.get("profile", {}).get("test"):
            bin_exe = o.get("executable") or bin_exe
        elif o.get("reason") == "compiler-message" and o["message"]["level"] == "warning":
            bin_warns += 1
    if rc != 0 or bin_warns > 0 or not bin_exe:
        LOG_PATH.write_text(out, encoding="utf-8")
        errs = [
            json.loads(l)["message"]["rendered"].strip()
            for l in out.splitlines()
            if l.startswith("{") and json.loads(l).get("reason") == "compiler-message"
            and json.loads(l)["message"]["level"] == "error"
        ][:3]
        return False, "", "", [f"FAIL build bin rc={rc} warns={bin_warns} (see {LOG_PATH})"] + errs
    logs.append(f"BUILD bin: OK 0 warn ({dt:.1f}s)")

    # 2. Optional mod-suite feature check (0 warnings)
    if check_mod_suite:
        rc2, out2, dt2 = run_cmd(["cargo", "check", "--profile", "dev-fast", "--bin", "megu", "--features", "mod-suite", "--message-format=json"], 180, env)
        ms_warns = sum(
            1 for l in out2.splitlines()
            if l.startswith("{") and json.loads(l).get("reason") == "compiler-message" and json.loads(l)["message"]["level"] == "warning"
        )
        if rc2 != 0 or ms_warns > 0:
            LOG_PATH.write_text(out2, encoding="utf-8")
            return False, "", "", [f"FAIL mod-suite rc={rc2} warns={ms_warns} (see {LOG_PATH})"]
        logs.append(f"CHECK mod-suite: OK 0 warn ({dt2:.1f}s)")

    # 3. Exact test executable via JSON (NEVER guesses by mtime!)
    rc3, out3, dt3 = run_cmd(["cargo", "test", "--profile", "dev-fast", "--bin", "megu", "--no-run", "--message-format=json"], 240, env)
    test_exe = ""
    test_warns = 0
    for line in out3.splitlines():
        if not line.startswith("{"):
            continue
        o = json.loads(line)
        if o.get("reason") == "compiler-artifact" and o.get("target", {}).get("name") == "megu" and o.get("profile", {}).get("test"):
            test_exe = o.get("executable") or test_exe
        elif o.get("reason") == "compiler-message" and o["message"]["level"] == "warning":
            test_warns += 1
    if rc3 != 0 or test_warns > 0 or not test_exe:
        LOG_PATH.write_text(out3, encoding="utf-8")
        return False, "", "", [f"FAIL build tests rc={rc3} warns={test_warns} (see {LOG_PATH})"]
    logs.append(f"BUILD tests: OK 0 warn ({dt3:.1f}s)")
    return True, bin_exe, test_exe, logs


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--filters", nargs="*", default=["persistence_tests", "main_tail_tests", "mineshaft_runtime_tests"])
    ap.add_argument("--crates", nargs="*", default=[])
    ap.add_argument("--skip-mod-suite", action="store_true")
    ap.add_argument("--skip-parity", action="store_true")
    ap.add_argument("--skip-qa", action="store_true")
    ap.add_argument("--audits-only", action="store_true")
    args = ap.parse_args()

    env = os.environ.copy()
    env.setdefault("TMPDIR", "/data/tmp")
    env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
    env.pop("MEGU_WG_PROFILE", None)

    ok, msgs = run_parallel_audits()
    for m in msgs:
        print(m)
    if not ok or args.audits_only:
        return 0 if ok else 1

    ok, bin_exe, test_exe, msgs = build_and_get_test_bin(env, not args.skip_mod_suite)
    for m in msgs:
        print(m)
    if not ok:
        return 1

    # Run server test filters serially (in-process global state) with strict SIGKILL timeout
    for pat in args.filters:
        rc, out, dt = run_cmd([test_exe, pat, "--test-threads=1"], 90, env)
        summary = next((l for l in reversed(out.splitlines()) if "test result:" in l), f"rc={rc}")
        print(f"TEST [{pat}]: {summary} ({dt:.1f}s)")
        if rc != 0:
            LOG_PATH.write_text(out, encoding="utf-8")
            print("\n".join(out.splitlines()[-20:]))
            return 1

    # Clean up any world scratch dropped by direct test runs
    for junk in ("level.dat", "level.dat_old", "level.dat_new", "world_session.lock"):
        p = ROOT / junk
        if p.exists():
            p.unlink()

    # Optional extra workspace crate lib tests
    for crate in args.crates:
        rc, out, dt = run_cmd(["cargo", "test", "--profile", "dev-fast", "-p", crate, "--lib", "--", "--test-threads=4"], 120, env)
        summary = next((l for l in reversed(out.splitlines()) if "test result:" in l), f"rc={rc}")
        print(f"CRATE [{crate}]: {summary} ({dt:.1f}s)")
        if rc != 0:
            LOG_PATH.write_text(out, encoding="utf-8")
            print("\n".join(out.splitlines()[-20:]))
            return 1

    # 8x8 Vanilla bit-exact SHA-256 parity
    if not args.skip_parity:
        dump_path = Path("/data/tmp/megu-gate-8x8.bin")
        p_env = env.copy()
        p_env.update({"MEGU_SEED": "4242", "MEGU_M3_JOBS": "14", "MEGU_POP_JOBS": "14", "MEGU_WG_PROFILE": "0", "MEGU_WG_DUMP_N": "8", "MEGU_WG_DUMP": str(dump_path)})
        rc, out, dt = run_cmd([bin_exe], 60, p_env)
        if rc != 0 or not dump_path.exists():
            print(f"FAIL 8x8 parity rc={rc}")
            return 1
        import hashlib
        h = hashlib.sha256(dump_path.read_bytes()).hexdigest()
        dump_path.unlink(missing_ok=True)
        if h != SHA256_8X8:
            print(f"FAIL 8x8 SHA-256 mismatch: {h} != {SHA256_8X8}")
            return 1
        print(f"PARITY 8x8: EXACT ({dt:.1f}s)")

    # Live invariants QA
    if not args.skip_qa:
        rc, out, dt = run_cmd(["python3", "tools/live_invariants_qa.py", "--server-bin", bin_exe], 45, env)
        last = next((l for l in reversed(out.splitlines()) if "live_invariants_qa:" in l), f"rc={rc}")
        print(f"QA: {last} ({dt:.1f}s)")
        if rc != 0:
            print("\n".join(out.splitlines()[-15:]))
            return 1

    print("MEGU_GATE: ALL PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
