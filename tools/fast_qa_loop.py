#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fast 1-command developer QA orchestrator for Megu 1.21.1.

Stages:
  --static   Zero-build Python audits/ratchets:
             file_size_ratchet.py, general_defect_audit.py --strict,
             hardcode_guard_audit.py, perf_antipattern_audit.py,
             gpu_skip_audit.py, vanilla_ref.py --self-test
  --live     Real compiled-server live invariants (`live_invariants_qa.py`):
             protocol-767 stream, skylight, movement, door mutation + sound,
             Save & Quit, and reboot persistence.
  --gpu      Offscreen GPU visual QA (`offscreen_visual_qa.py --run ...`);
             invokes Cargo, so only run where a GPU/Cargo build is intended.
  --all      All stages (also the default when no stage flag is passed).

Usage:
    python3 tools/fast_qa_loop.py --static --live
    python3 tools/fast_qa_loop.py --gpu --profile fast --golden-dir /path/golden
    python3 tools/fast_qa_loop.py --all --json
    python3 tools/fast_qa_loop.py --self-test
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import json
import os
import pathlib
import subprocess
import sys
import time

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
PYTHON = (
    sys.executable
    if pathlib.Path(sys.executable).name.lower().startswith("python")
    else "python3"
)

STATIC_GATES = (
    ("file_size_ratchet", ["tools/file_size_ratchet.py"]),
    ("general_defect_audit", ["tools/general_defect_audit.py", "--strict"]),
    ("hardcode_guard_audit", ["tools/hardcode_guard_audit.py"]),
    ("perf_antipattern_audit", ["tools/perf_antipattern_audit.py"]),
    ("gpu_skip_audit", ["tools/gpu_skip_audit.py"]),
    ("vanilla_ref_self_test", ["tools/vanilla_ref.py", "--self-test"]),
)


def find_default_server_bin() -> pathlib.Path:
    candidates = [
        REPO_ROOT / "target" / "fast" / "megu",
        REPO_ROOT / "target" / "release" / "megu",
        REPO_ROOT / "target" / "debug" / "megu",
        pathlib.Path.home() / ".minecraft" / "bin" / "megu",
    ]
    for cand in candidates:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand
    return candidates[0]


def resolve_stages(
    static: bool, gpu: bool, live: bool, all_flag: bool
) -> list[str]:
    if all_flag or not (static or gpu or live):
        return ["static", "live", "gpu"]
    return [
        name
        for name, enabled in (("static", static), ("live", live), ("gpu", gpu))
        if enabled
    ]


def build_stage_commands(
    profile: str,
    server_bin: pathlib.Path,
    out_dir: pathlib.Path,
    golden_dir: pathlib.Path | None,
) -> dict[str, list[dict]]:
    static = [
        {"stage": "static", "label": label, "args": list(args)}
        for label, args in STATIC_GATES
    ]
    live_args = ["tools/live_invariants_qa.py", "--server-bin", str(server_bin)]
    live = [
        {
            "stage": "live",
            "label": "live_invariants_qa",
            "args": live_args,
        }
    ]
    gpu_args = [
        "tools/offscreen_visual_qa.py",
        "--run",
        "--profile",
        str(profile),
        "--out-dir",
        str(out_dir),
    ]
    if golden_dir is not None:
        gpu_args += ["--golden-dir", str(golden_dir)]
    gpu_cmds = [
        {"stage": "gpu", "label": "offscreen_visual_qa", "args": gpu_args}
    ]
    return {"static": static, "live": live, "gpu": gpu_cmds}


def gate_environment() -> dict[str, str]:
    env = dict(os.environ)
    # A launcher-backed AppImage reports itself as sys.executable; every child
    # Python gate would then execute the launcher instead of CPython.
    env.pop("APPIMAGE", None)
    return env


def run_command(spec: dict) -> dict:
    args = [PYTHON, *spec["args"]]
    start = time.perf_counter()
    try:
        result = subprocess.run(
            args,
            cwd=str(REPO_ROOT),
            env=gate_environment(),
            text=True,
            capture_output=True,
            check=False,
        )
        rc, stdout, stderr = result.returncode, result.stdout, result.stderr
    except OSError as exc:
        rc, stdout, stderr = 1, "", str(exc)
    elapsed_ms = (time.perf_counter() - start) * 1000.0
    return {
        "stage": spec["stage"],
        "label": spec["label"],
        "command": " ".join(spec["args"]),
        "returncode": rc,
        "elapsed_ms": round(elapsed_ms, 1),
        "status": "PASS" if rc == 0 else "FAIL",
        "stdout": stdout,
        "stderr": stderr,
    }


def execute_stage(specs: list[dict], parallel: bool) -> list[dict]:
    if not specs:
        return []
    if parallel and len(specs) > 1:
        with cf.ThreadPoolExecutor(max_workers=min(6, len(specs))) as pool:
            return list(pool.map(run_command, specs))
    return [run_command(spec) for spec in specs]


def build_report(
    stages: list[str],
    profile: str,
    server_bin: pathlib.Path,
    out_dir: pathlib.Path,
    golden_dir: pathlib.Path | None,
    results: list[dict],
    elapsed_ms: float,
) -> dict:
    rendered = []
    for result in results:
        entry = {
            "stage": result["stage"],
            "label": result["label"],
            "command": result["command"],
            "returncode": result["returncode"],
            "elapsed_ms": result["elapsed_ms"],
            "status": result["status"],
        }
        if result["returncode"] != 0:
            entry["stdout_tail"] = result["stdout"][-4000:]
            entry["stderr_tail"] = result["stderr"][-4000:]
        rendered.append(entry)
    return {
        "schema": "megu-fast-qa-loop/1",
        "stages": stages,
        "profile": profile,
        "server_bin": str(server_bin),
        "out_dir": str(out_dir),
        "golden_dir": str(golden_dir) if golden_dir is not None else None,
        "elapsed_ms": round(elapsed_ms, 1),
        "passed": all(entry["returncode"] == 0 for entry in rendered),
        "counts": {
            "total": len(rendered),
            "passed": sum(1 for entry in rendered if entry["returncode"] == 0),
            "failed": sum(1 for entry in rendered if entry["returncode"] != 0),
        },
        "results": rendered,
    }


def self_test() -> int:
    assert resolve_stages(False, False, False, False) == ["static", "live", "gpu"]
    assert resolve_stages(False, False, False, True) == ["static", "live", "gpu"]
    assert resolve_stages(True, False, False, False) == ["static"]
    assert resolve_stages(False, True, True, False) == ["live", "gpu"]
    assert resolve_stages(True, True, True, True) == ["static", "live", "gpu"]

    fake_bin = pathlib.Path("/tmp/fake-megu")
    out_dir = pathlib.Path("/tmp/fake-qa-out")
    cmds = build_stage_commands("dev-fast", fake_bin, out_dir, None)
    static_labels = [spec["label"] for spec in cmds["static"]]
    assert static_labels == [
        "file_size_ratchet",
        "general_defect_audit",
        "hardcode_guard_audit",
        "perf_antipattern_audit",
        "gpu_skip_audit",
        "vanilla_ref_self_test",
    ]
    assert ["tools/general_defect_audit.py", "--strict"] in [
        spec["args"] for spec in cmds["static"]
    ]
    assert ["tools/vanilla_ref.py", "--self-test"] in [
        spec["args"] for spec in cmds["static"]
    ]
    live_args = cmds["live"][0]["args"]
    assert live_args[:2] == ["tools/live_invariants_qa.py", "--server-bin"]
    assert live_args[2] == str(fake_bin)
    gpu_args = cmds["gpu"][0]["args"]
    assert gpu_args[:5] == [
        "tools/offscreen_visual_qa.py",
        "--run",
        "--profile",
        "dev-fast",
        "--out-dir",
    ]
    assert "--golden-dir" not in gpu_args
    with_golden = build_stage_commands(
        "fast", fake_bin, out_dir, pathlib.Path("/tmp/golden")
    )
    golden_args = with_golden["gpu"][0]["args"]
    assert golden_args[-2:] == ["--golden-dir", "/tmp/golden"]
    assert golden_args[3] == "fast"

    ok = run_command({"stage": "self", "label": "ok", "args": ["-c", "print('ok')"]})
    assert ok["returncode"] == 0 and ok["status"] == "PASS" and "ok" in ok["stdout"]
    bad_spec = {
        "stage": "self",
        "label": "bad",
        "args": ["-c", "import sys; sys.stderr.write('boom'); sys.exit(3)"],
    }
    bad = run_command(bad_spec)
    assert bad["returncode"] == 3 and bad["status"] == "FAIL"
    assert "boom" in bad["stderr"]

    report = build_report(
        ["static"],
        "dev-fast",
        fake_bin,
        out_dir,
        None,
        [ok, bad],
        12.3,
    )
    assert report["passed"] is False
    assert report["counts"] == {"total": 2, "passed": 1, "failed": 1}
    json.dumps(report)
    print("fast_qa_loop.py self-test OK")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--static", action="store_true", help="Run zero-build static audits")
    ap.add_argument("--gpu", action="store_true", help="Run offscreen GPU visual QA (invokes Cargo)")
    ap.add_argument("--live", action="store_true", help="Run live server invariant QA")
    ap.add_argument("--all", action="store_true", help="Run static + live + gpu")
    ap.add_argument("--profile", default="dev-fast", help="Cargo profile for --gpu (default: dev-fast)")
    ap.add_argument(
        "--server-bin",
        type=pathlib.Path,
        default=None,
        help="Compiled megu server binary for --live",
    )
    ap.add_argument(
        "--out-dir",
        type=pathlib.Path,
        default=pathlib.Path("/data/tmp/megu-offscreen-qa"),
        help="Capture directory for --gpu",
    )
    ap.add_argument(
        "--golden-dir",
        type=pathlib.Path,
        default=None,
        help="Optional golden PNG directory for --gpu comparison",
    )
    ap.add_argument(
        "--json",
        action="store_true",
        help="Emit a machine-readable JSON report instead of human output",
    )
    ap.add_argument(
        "--self-test",
        action="store_true",
        help="Run pure-Python offline self-tests (no Cargo/GPU/server)",
    )
    args = ap.parse_args(argv)

    if args.self_test:
        return self_test()

    server_bin = args.server_bin if args.server_bin is not None else find_default_server_bin()
    stages = resolve_stages(args.static, args.gpu, args.live, args.all)
    commands = build_stage_commands(
        args.profile, server_bin, args.out_dir, args.golden_dir
    )
    start = time.monotonic()
    results: list[dict] = []
    for stage in stages:
        results.extend(
            execute_stage(commands[stage], parallel=stage == "static")
        )
    elapsed_ms = (time.monotonic() - start) * 1000.0
    report = build_report(
        stages,
        args.profile,
        server_bin,
        args.out_dir,
        args.golden_dir,
        results,
        elapsed_ms,
    )

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(
            f"fast_qa_loop: stages={','.join(stages)} "
            f"server={server_bin} profile={args.profile} out-dir={args.out_dir}"
        )
        for entry in report["results"]:
            print(
                f"{entry['status']:4} {entry['elapsed_ms']:7.1f}ms "
                f"{entry['stage']}/{entry['label']} (exit {entry['returncode']})",
                flush=True,
            )
        for result in results:
            if result["returncode"] != 0:
                print(
                    f"\n--- {result['stage']}/{result['label']} stdout ---\n"
                    f"{result['stdout'][-4000:]}",
                    flush=True,
                )
                print(
                    f"--- {result['stage']}/{result['label']} stderr ---\n"
                    f"{result['stderr'][-4000:]}",
                    file=sys.stderr,
                    flush=True,
                )
        counts = report["counts"]
        print(
            f"fast_qa_loop: {'PASS' if report['passed'] else 'FAIL'} "
            f"({counts['passed']}/{counts['total']} commands, "
            f"{report['elapsed_ms']:.0f}ms)"
        )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
