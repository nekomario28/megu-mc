#!/usr/bin/env python3
"""Data-driven CI & local structural gate runner for Megu.

Single source of truth shared between local dev and GitHub Actions:
  - Discovers workspace / standalone crate manifests dynamically from
    `Cargo.toml` (no hardcoded crate lists to drift out of sync).
  - Runs the declarative `STATIC_GATES` table covering all structural,
    wiring, parity, documentation, website, and debt ratchet gates.

Usage:
    python3 tools/run_ci_gates.py --phase static
    python3 tools/run_ci_gates.py --phase static --skip-shell --json
    python3 tools/run_ci_gates.py --phase list-crates
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import tomllib

DEFAULT_ROOT = Path(__file__).resolve().parents[1]
PYTHON = sys.executable if Path(sys.executable).name.lower().startswith("python") else "python3"

# Declarative static structural/audit gates shared by local dev and CI.
# Each entry: (gate_name, runner_kind ["python" | "bash"], script_path, extra_args)
STATIC_GATES: tuple[tuple[str, str, str, tuple[str, ...]], ...] = (
    ("opt_wiring_audit", "python", "tools/opt_wiring_audit.py", ()),
    ("docs_sync_audit", "python", "tools/docs_sync_audit.py", ()),
    ("website_check_site", "python", "website/check_site.py", ()),
    ("client_wiring_audit", "python", "tools/client_wiring_audit.py", ()),
    ("client_wiring_audit_test", "python", "tests/client_wiring_audit_test.py", ()),
    ("server_parity_audit", "python", "tools/server_parity_audit.py", ()),
    ("server_parity_audit_test", "python", "tests/server_parity_audit_test.py", ()),
    ("wiring_connectivity_audit", "python", "tools/wiring_connectivity_audit.py", ()),
    ("general_defect_audit", "python", "tools/general_defect_audit.py", ()),
    ("live_runtime_seam_audit", "python", "tools/live_runtime_seam_audit.py", ()),
    ("lock_order_audit", "python", "tools/lock_order_audit.py", ()),
    (
        "vanilla_block_hook_completeness_audit",
        "python",
        "tools/vanilla_block_hook_completeness_audit.py",
        (),
    ),
    ("cfg_fork_audit", "python", "tools/cfg_fork_audit.py", ()),
    ("debt_ratchet", "bash", "tools/debt_ratchet.sh", ()),
    # Offline self-tests of the gate scripts themselves. Each one is clean-room
    # safe (no JAR, no generated `assets/*_1211.json`, no `datapacks/vanilla`, no
    # built binary) and cross-OS safe, so a failure here is a real regression on
    # all three `cross-platform.yml` runners rather than a missing local
    # artifact. They also run in `tools/run_fast_gates.py`; `--phase static`
    # carries them so setup-less callers (cross-platform.yml, and
    # `wave_preflight.py --static-gates`) prove the same contracts.
    ("native_launcher_qa_test", "python", "tests/native_launcher_qa_test.py", ()),
    ("visual_parity_ci_gate_test", "python", "tests/visual_parity_ci_gate_test.py", ()),
    ("mod_compat_live_e2e_self_test", "python", "tests/mod_compat_live_e2e.py", ("--self-test",)),
    ("modpack_soak_e2e_self_test", "python", "tests/modpack_soak_e2e.py", ("--self-test",)),
    (
        "survival_creative_100_e2e_self_test",
        "python",
        "tests/survival_creative_100_e2e.py",
        ("--self-test",),
    ),
    (
        "zero_setup_singleplayer_self_test",
        "python",
        "tests/zero_setup_singleplayer_test.py",
        ("--self-test",),
    ),
    ("entity_physics_oracle_test", "python", "tests/entity_physics_oracle_test.py", ()),
)


def discover_crates(root: Path) -> list[str]:
    """Discover member / standalone crate directories dynamically from Cargo.toml.

    Reads `[workspace].members` from root `Cargo.toml` when present; otherwise
    collects every path dependency declared in root `Cargo.toml` plus any
    top-level sibling crate directory containing a `Cargo.toml`.
    """
    manifest = root / "Cargo.toml"
    crates: list[str] = []
    seen: set[str] = set()

    def _add(rel: str) -> None:
        norm = rel.strip().rstrip("/")
        if norm and norm not in seen and (root / norm / "Cargo.toml").is_file():
            seen.add(norm)
            crates.append(norm)

    if manifest.is_file():
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        ws = data.get("workspace")
        if isinstance(ws, dict):
            for member in ws.get("members", []):
                if isinstance(member, str):
                    if "*" in member:
                        for match in sorted(root.glob(member)):
                            if match.is_dir():
                                _add(match.relative_to(root).as_posix())
                    else:
                        _add(member)
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            deps = data.get(section)
            if isinstance(deps, dict):
                for spec in deps.values():
                    if isinstance(spec, dict) and isinstance(spec.get("path"), str):
                        _add(spec["path"])

    for child in sorted(root.iterdir()):
        if not child.is_dir() or child.name.startswith(".") or child.name in ("target", "tools"):
            continue
        if (child / "Cargo.toml").is_file():
            _add(child.name)

    return crates


def run_static_gates(root: Path, skip_shell: bool = False) -> dict:
    results: list[dict] = []
    all_ok = True
    for name, kind, rel_script, extra_args in STATIC_GATES:
        if skip_shell and kind == "bash":
            results.append({"name": name, "script": rel_script, "status": "SKIPPED"})
            continue
        if (
            name == "vanilla_block_hook_completeness_audit"
            and not (root / "assets/vanilla_block_hook_inventory_1211.json").is_file()
        ):
            results.append({"name": name, "script": rel_script, "status": "SKIPPED"})
            continue
        script_path = root / rel_script
        if not script_path.is_file():
            all_ok = False
            results.append(
                {
                    "name": name,
                    "script": rel_script,
                    "status": "FAIL",
                    "error": f"missing gate script: {rel_script}",
                }
            )
            continue
        cmd = [PYTHON if kind == "python" else "bash", rel_script, *extra_args]
        env = os.environ.copy()
        env.setdefault("PYTHONUTF8", "1")
        env.setdefault("PYTHONIOENCODING", "utf-8")
        t0 = time.monotonic()
        proc = subprocess.run(
            cmd,
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        elapsed = round(time.monotonic() - t0, 3)
        ok = proc.returncode == 0
        if not ok:
            all_ok = False
        entry: dict = {
            "name": name,
            "script": rel_script,
            "status": "PASS" if ok else "FAIL",
            "returncode": proc.returncode,
            "elapsed_s": elapsed,
        }
        if not ok:
            tail = ((proc.stdout or "") + "\n" + (proc.stderr or "")).strip().splitlines()[-15:]
            entry["output_tail"] = "\n".join(tail)
        results.append(entry)

    return {
        "phase": "static",
        "root": str(root),
        "crates": discover_crates(root),
        "ok": all_ok,
        "gates": results,
    }


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="Repository root")
    parser.add_argument(
        "--phase",
        default="static",
        choices=("static", "list-crates"),
        help="Execution phase",
    )
    parser.add_argument(
        "--skip-shell",
        action="store_true",
        help="Skip bash gates (useful on Windows runners)",
    )
    parser.add_argument("--json", action="store_true", help="Emit structured JSON report")
    args = parser.parse_args(argv)
    root = args.root.resolve()

    if args.phase == "list-crates":
        crates = discover_crates(root)
        if args.json:
            print(json.dumps({"root": str(root), "crates": crates}, indent=2))
        else:
            for crate in crates:
                print(crate)
        return 0

    report = run_static_gates(root, skip_shell=args.skip_shell)
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        for gate in report["gates"]:
            elapsed = f" ({gate['elapsed_s']:.2f}s)" if "elapsed_s" in gate else ""
            print(f"[{gate['status']}] {gate['name']} ({gate['script']}){elapsed}")
            if gate["status"] == "FAIL":
                if "error" in gate:
                    print(f"  {gate['error']}")
                if gate.get("output_tail"):
                    for line in gate["output_tail"].splitlines():
                        print(f"  {line}")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
