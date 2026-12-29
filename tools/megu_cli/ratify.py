"""Automatic downward-only ratchet tightener for Megu."""
from __future__ import annotations

import importlib.util
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

from .index import ROOT

RE_DEBT_DOWN = re.compile(
    r"^DOWN\s+(.+?):\s+(\d+),\s+limit\s+(\d+)\b"
)
PROD_UNWRAP_LABEL = "production .unwrap()/.expect() calls in src/"
RE_PROD_UNWRAP_CALL = re.compile(
    r'("\$\(count_prod_unwraps\)"\s+)(\d+)(\b)'
)
MAX_SUMMARY_LINES = 15


def _load_file_size_module(root: Path) -> Any:
    """Load tools/file_size_ratchet.py directly to share its exact scanning contract."""
    script = root / "tools" / "file_size_ratchet.py"
    if not script.is_file():
        script = ROOT / "tools" / "file_size_ratchet.py"
    spec = importlib.util.spec_from_file_location("_megu_file_size_ratchet", script)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {script}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def parse_debt_ratchet_downs(output: str) -> list[tuple[str, int, int]]:
    """Parse `DOWN  <label>: <now>, limit <lim>` lines from debt_ratchet.sh output."""
    downs: list[tuple[str, int, int]] = []
    for line in output.splitlines():
        m = RE_DEBT_DOWN.match(line.strip())
        if not m:
            continue
        label, now_s, lim_s = m.group(1), m.group(2), m.group(3)
        now, lim = int(now_s), int(lim_s)
        if 0 <= now < lim:
            downs.append((label, now, lim))
    return downs


def ratify_debt_ratchet(
    root: Path = ROOT,
    apply: bool = False,
    output: str | None = None,
) -> tuple[int, list[str]]:
    """Lower production unwrap/expect ceiling in tools/debt_ratchet.sh when shrunk.

    Never raises or loosens any limit.
    """
    script = root / "tools" / "debt_ratchet.sh"
    if not script.is_file():
        return 1, [f"debt_ratchet: missing {script}"]

    rc = 0
    if output is None:
        proc = subprocess.run(
            ["bash", str(script)],
            cwd=root,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        rc = proc.returncode
        output = proc.stdout

    changes: list[str] = []
    downs = parse_debt_ratchet_downs(output)
    prod_down = next((d for d in downs if d[0] == PROD_UNWRAP_LABEL), None)

    if prod_down is not None:
        _, now, lim = prod_down
        text = script.read_text(encoding="utf-8")
        m = RE_PROD_UNWRAP_CALL.search(text)
        if m:
            file_lim = int(m.group(2))
            if now < file_lim:
                changes.append(f"debt_ratchet: prod_unwraps {file_lim} -> {now}")
                if apply:
                    updated = (
                        text[: m.start()]
                        + f"{m.group(1)}{now}{m.group(3)}"
                        + text[m.end() :]
                    )
                    script.write_text(updated, encoding="utf-8")
        else:
            changes.append(f"debt_ratchet: prod_unwraps pattern not found (saw {now} < {lim})")

    for label, now, lim in downs:
        if label != PROD_UNWRAP_LABEL:
            changes.append(f"debt_ratchet (manual): {label} {lim} -> {now}")

    if rc != 0:
        changes.append(f"debt_ratchet: FAILED (rc={rc}); fix regressions before tightening")
    return rc, changes


def ratify_file_size(root: Path = ROOT, apply: bool = False) -> tuple[int, list[str]]:
    """Lower grandfathered ceilings in tools/file_size_ratchet_baseline.json monotonically."""
    fs = _load_file_size_module(root)
    bp = root / fs.BASELINE_REL
    if not bp.is_file():
        return 1, [f"file_size_ratchet: missing {fs.BASELINE_REL}"]

    data = json.loads(bp.read_text(encoding="utf-8"))
    max_new = int(data.get("max_new_file_lines", fs.MAX_NEW_FILE_LINES))
    existing: dict[str, int] = {
        k: int(v) for k, v in data.get("grandfathered", {}).items()
    }
    sizes: dict[str, int] = fs.scan_sizes(root)

    new_grandfathered: dict[str, int] = {}
    changes: list[str] = []
    violations = 0

    for rel, cap in sorted(existing.items()):
        actual = sizes.get(rel)
        if actual is None:
            changes.append(f"file_size: {rel} {cap} -> removed (missing)")
            continue
        if actual <= max_new:
            changes.append(f"file_size: {rel} {cap} -> removed ({actual} <= {max_new})")
            continue
        if actual < cap:
            new_grandfathered[rel] = actual
            changes.append(f"file_size: {rel} {cap} -> {actual}")
        elif actual > cap:
            # Never raise a ceiling.
            new_grandfathered[rel] = cap
            violations += 1
        else:
            new_grandfathered[rel] = cap

    for rel, actual in sorted(sizes.items()):
        if rel not in existing and actual > max_new:
            violations += 1

    if apply and changes and violations == 0:
        payload = {
            "max_new_file_lines": max_new,
            "grandfathered": new_grandfathered,
        }
        bp.write_text(json.dumps(payload, indent=2, sort_keys=False) + "\n", encoding="utf-8")

    rc = 1 if violations else 0
    if violations:
        changes.append(f"file_size: {violations} violation(s) above ceiling; baseline not modified")
    return rc, changes


def ratify_cfg_fork(root: Path = ROOT, apply: bool = False) -> tuple[int, list[str]]:
    """Lower per-file ceilings in audit/cfg_fork_baseline.json when counts drop."""
    script = root / "tools" / "cfg_fork_audit.py"
    if not script.is_file():
        script = ROOT / "tools" / "cfg_fork_audit.py"
    baseline_path = root / "audit" / "cfg_fork_baseline.json"
    if not baseline_path.is_file():
        return 1, ["cfg_fork: missing audit/cfg_fork_baseline.json"]

    proc = subprocess.run(
        [sys.executable, str(script), "--root", str(root), "--json"],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        report = json.loads(proc.stdout)
    except json.JSONDecodeError:
        err = (proc.stderr or proc.stdout).strip().splitlines()[-1:] or ["invalid json"]
        return 1, [f"cfg_fork: failed (rc={proc.returncode}): {err[0]}"]

    data = json.loads(baseline_path.read_text(encoding="utf-8"))
    baseline: dict[str, int] = {k: int(v) for k, v in data.get("counts", {}).items()}
    counts: dict[str, int] = {k: int(v) for k, v in report.get("counts", {}).items()}

    new_counts: dict[str, int] = {}
    changes: list[str] = []
    for path, lim in sorted(baseline.items()):
        now = counts.get(path, 0)
        if now < lim:
            if now == 0:
                changes.append(f"cfg_fork: {path} {lim} -> 0 (removed)")
            else:
                new_counts[path] = now
                changes.append(f"cfg_fork: {path} {lim} -> {now}")
        else:
            # Never raise above baseline.
            new_counts[path] = lim

    ok = bool(report.get("ok", proc.returncode == 0))
    if apply and changes and ok:
        baseline_path.write_text(
            json.dumps({"counts": new_counts}, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
    if not ok:
        n_find = len(report.get("findings", []))
        changes.append(f"cfg_fork: FAILED ({n_find} finding(s) above baseline); baseline not modified")
        return 1, changes
    return 0, changes


def _compact_lines(header: str, changes: list[str], max_lines: int = MAX_SUMMARY_LINES) -> list[str]:
    lines = [header]
    budget = max(0, max_lines - 1)
    if len(changes) <= budget:
        lines.extend(f"  {c}" for c in changes)
    else:
        shown = max(0, budget - 1)
        lines.extend(f"  {c}" for c in changes[:shown])
        lines.append(f"  ... and {len(changes) - shown} more")
    return lines[:max_lines]


def run_ratify(apply: bool = False) -> tuple[int, list[str]]:
    """Tighten all downward ratchets (debt_ratchet, file_size, cfg_fork).

    Returns (exit_code, summary_lines) with len(summary_lines) <= 15.
    """
    rc_debt, ch_debt = ratify_debt_ratchet(ROOT, apply=apply)
    rc_size, ch_size = ratify_file_size(ROOT, apply=apply)
    rc_cfg, ch_cfg = ratify_cfg_fork(ROOT, apply=apply)

    all_changes = ch_debt + ch_size + ch_cfg
    worst_rc = 0 if (rc_debt == 0 and rc_size == 0 and rc_cfg == 0) else 1
    mode = "APPLIED" if apply else "DRY-RUN"

    if not all_changes:
        return worst_rc, [f"ratify ({mode}): all ratchets already tight (0 changes)"]

    header = f"ratify ({mode}): {len(all_changes)} ratchet update(s)"
    return worst_rc, _compact_lines(header, all_changes, MAX_SUMMARY_LINES)
