"""Unified lld-preserving Cargo check/test helpers and client QA runner."""
from __future__ import annotations

import json
import os
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Any

from .index import ROOT
from .playability_xray import format_playability_report, scan_playability

DEFAULT_TMPDIR = "/data/tmp"
DEFAULT_TARGET_DIR = "/data/tmp/megu-stepD-target"
CLIENT_CRATES = (
    "megu-kernel",
    "megu-client-mesh",
    "megu-client-ui",
    "megu-client",
    "megu-client-gpu",
)
OFFLINE_MISSING_MARKERS = (
    "cannot resolve",
    "no matching package",
    "failed to get",
    "not available offline",
    "attempting to download",
)


def cargo_env(base_env: dict[str, str] | None = None) -> dict[str, str]:
    """Return a clean Cargo env that preserves `.cargo/config.toml` `lld` settings.

    Never sets or passes through `RUSTFLAGS`, because setting `RUSTFLAGS` in the
    env overrides `.cargo/config.toml`'s `-C link-arg=-fuse-ld=lld`, silently
    falling back to slow GNU `ld` and splitting Cargo's fingerprint cache.
    """
    env = dict(os.environ if base_env is None else base_env)
    env.setdefault("TMPDIR", DEFAULT_TMPDIR)
    env.setdefault("CARGO_TARGET_DIR", DEFAULT_TARGET_DIR)
    env.pop("MEGU_WG_PROFILE", None)
    env.pop("RUSTFLAGS", None)
    return env


def count_json_warnings(raw: str) -> int:
    """Count rustc warning messages in `cargo --message-format=json` stdout."""
    n = 0
    for line in raw.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") == "compiler-message" and obj.get("message", {}).get("level") == "warning":
            n += 1
    return n


def count_json_errors(raw: str) -> int:
    """Count rustc error messages in `cargo --message-format=json` stdout."""
    n = 0
    for line in raw.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") == "compiler-message" and obj.get("message", {}).get("level") == "error":
            n += 1
    return n


def extract_json_diagnostics(raw: str, limit: int = 4) -> list[str]:
    """Return up to `limit` rendered error diagnostics (or warnings if no errors)."""
    errs: list[str] = []
    warns: list[str] = []
    for line in raw.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") != "compiler-message":
            continue
        msg = obj.get("message", {})
        lvl = msg.get("level")
        rendered = str(msg.get("rendered", "")).strip()
        if not rendered:
            continue
        if lvl == "error" and len(errs) < limit:
            errs.append(rendered)
        elif lvl == "warning" and len(warns) < limit:
            warns.append(rendered)
    return errs if errs else warns


def run_cmd_timed(
    cmd: list[str],
    timeout_s: int = 240,
    env: dict[str, str] | None = None,
) -> tuple[int, str, float]:
    """Run a command with `timeout` and capture merged stdout/stderr + elapsed seconds."""
    t0 = time.monotonic()
    proc = subprocess.run(
        ["timeout", "-k", "3", str(timeout_s)] + cmd,
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    return proc.returncode, proc.stdout, time.monotonic() - t0


def run_cargo_offline(
    cmd: list[str],
    timeout_s: int = 240,
    env: dict[str, str] | None = None,
) -> tuple[int, str, float]:
    """Run a Cargo command with `--offline`, retrying once online only if a crate is missing."""
    eff_env = cargo_env() if env is None else env
    rc, out, dt = run_cmd_timed(cmd, timeout_s, eff_env)
    if rc != 0 and "--offline" in cmd:
        low = out.lower()
        if any(tok in low for tok in OFFLINE_MISSING_MARKERS):
            retry_cmd = [a for a in cmd if a != "--offline"]
            rc2, out2, dt2 = run_cmd_timed(retry_cmd, timeout_s, eff_env)
            return rc2, out2, dt + dt2
    return rc, out, dt


def run_cargo_check(
    crates: list[str] | None = None,
    bin_megu: bool = False,
    mod_suite: bool = False,
    client: bool = False,
    profile: str = "dev-iter",
    tests: bool = True,
) -> int:
    """Run fail-fast 0-warning `cargo check --message-format=json` without setting `RUSTFLAGS`."""
    env = cargo_env()
    targets: list[tuple[str, list[str]]] = []

    if crates:
        for crate in crates:
            args = ["cargo", "check", "--profile", profile, "--offline", "-p", crate]
            if tests:
                args.append("--tests")
            args.append("--message-format=json")
            targets.append((crate, args))
    if client:
        for crate in CLIENT_CRATES:
            args = ["cargo", "check", "--profile", profile, "--offline", "-p", crate]
            if tests:
                args.append("--tests")
            args.append("--message-format=json")
            targets.append((crate, args))
    if bin_megu or (not targets and not mod_suite):
        args = ["cargo", "check", "--profile", profile, "--offline", "--bin", "megu"]
        if tests:
            args.append("--tests")
        args.append("--message-format=json")
        targets.append(("megu", args))
    if mod_suite:
        targets.append((
            "megu[mod-suite]",
            ["cargo", "check", "--profile", profile, "--offline", "--bin", "megu", "--features", "mod-suite", "--message-format=json"],
        ))

    failed = 0
    for label, cmd in targets:
        rc, out, dt = run_cargo_offline(cmd, 240, env)
        warns = count_json_warnings(out)
        errs = count_json_errors(out)
        if rc != 0 or warns > 0 or errs > 0:
            failed += 1
            print(f"CHECK [{label}] ({profile}): FAIL rc={rc} errs={errs} warns={warns} ({dt:.1f}s)")
            for diag in extract_json_diagnostics(out, limit=4):
                print(diag)
        else:
            print(f"CHECK [{label}] ({profile}): OK 0 warn ({dt:.1f}s)")
    return 0 if failed == 0 else 1


def _find_test_executable(raw_json: str, target_name: str | None) -> str:
    exe = ""
    for line in raw_json.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") != "compiler-artifact":
            continue
        if not obj.get("profile", {}).get("test"):
            continue
        tname = obj.get("target", {}).get("name")
        if target_name is None or tname == target_name:
            exe = obj.get("executable") or exe
    return exe


def run_cargo_test(
    crates: list[str] | None = None,
    filt: str | None = None,
    features: str | None = None,
    profile: str = "dev-iter",
    threads: int | None = None,
) -> int:
    """Compile tests with 0-warning JSON check (`--no-run`), then execute test binary cleanly."""
    env = cargo_env()
    targets = crates if crates else ["megu"]
    failed = 0

    for crate in targets:
        if crate == "megu":
            scope_args = ["--bin", "megu"]
            expected_target = "megu"
        else:
            scope_args = ["-p", crate, "--lib"]
            expected_target = None

        feat_args = ["--features", features] if features else []
        build_cmd = [
            "cargo", "test", "--profile", profile, "--offline",
            *scope_args, *feat_args, "--no-run", "--message-format=json",
        ]
        rc, out, dt_build = run_cargo_offline(build_cmd, 300, env)
        warns = count_json_warnings(out)
        errs = count_json_errors(out)
        if rc != 0 or warns > 0 or errs > 0:
            failed += 1
            print(f"TEST [{crate}] ({profile}): FAIL build rc={rc} errs={errs} warns={warns} ({dt_build:.1f}s)")
            for diag in extract_json_diagnostics(out, limit=4):
                print(diag)
            continue

        test_exe = _find_test_executable(out, expected_target)
        test_args: list[str] = []
        if filt:
            test_args.append(filt)
        if threads is not None:
            test_args.extend([f"--test-threads={threads}"])

        if test_exe:
            rc_run, out_run, dt_run = run_cmd_timed([test_exe, *test_args], 180, env)
        else:
            run_cmd = [
                "cargo", "test", "--profile", profile, "--offline",
                *scope_args, *feat_args, "--quiet", "--", *test_args,
            ]
            rc_run, out_run, dt_run = run_cargo_offline(run_cmd, 180, env)

        summary = next((l.strip() for l in reversed(out_run.splitlines()) if "test result:" in l), f"rc={rc_run}")
        total_dt = dt_build + dt_run
        if rc_run != 0:
            failed += 1
            print(f"TEST [{crate}] ({profile}): FAIL {summary} warn=0 ({total_dt:.1f}s)")
            for line in out_run.splitlines()[-20:]:
                print(line)
        else:
            print(f"TEST [{crate}] ({profile}): {summary} warn=0 ({total_dt:.1f}s)")

    return 0 if failed == 0 else 1


def run_client_qa(live: bool = False) -> int:
    """Run static client playability audits (plus optional live visual smoke check)."""
    all_ok = True

    rep = scan_playability(ROOT)
    for line in format_playability_report(rep, limit=6):
        print(line)

    checks: list[tuple[str, list[str], int]] = []
    for name, rel in (
        ("client_wiring", "tools/client_wiring_audit.py"),
        ("client_vertical_wiring", "tools/client_vertical_wiring_audit.py"),
    ):
        if (ROOT / rel).is_file():
            checks.append((name, ["python3", rel], 60))

    if checks:
        with ThreadPoolExecutor(max_workers=len(checks)) as ex:
            futs = {ex.submit(run_cmd_timed, cmd, tmo, None): name for name, cmd, tmo in checks}
            for fut in as_completed(futs):
                name = futs[fut]
                rc, out, dt = fut.result()
                tail = [l.strip() for l in out.splitlines() if l.strip()]
                last = tail[-1] if tail else f"rc={rc}"
                if rc == 0:
                    print(f"CLIENT_QA [{name}]: PASS ({dt:.1f}s) — {last[:100]}")
                else:
                    all_ok = False
                    print(f"CLIENT_QA [{name}]: FAIL rc={rc} ({dt:.1f}s)")
                    for line in out.splitlines()[-10:]:
                        print(line)

    if live:
        smoke = ROOT / "tools" / "client_visual_smoke.py"
        if smoke.is_file():
            rc, out, dt = run_cmd_timed(["python3", str(smoke), "--run"], 180, cargo_env())
            if rc == 0:
                print(f"CLIENT_QA [client_visual_smoke]: PASS ({dt:.1f}s)")
            else:
                all_ok = False
                print(f"CLIENT_QA [client_visual_smoke]: FAIL rc={rc} ({dt:.1f}s)")
                for line in out.splitlines()[-15:]:
                    print(line)
        else:
            all_ok = False
            print("CLIENT_QA [client_visual_smoke]: MISSING tools/client_visual_smoke.py")

    return 0 if all_ok else 1
