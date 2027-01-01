"""Megu Task-Pack: 1-call semantic context compiler (<=25 lines compact, <=120 lines --full).

Resolves a symbol, file:line, file:symbol, or ledger ID into:
- Exact definition file:line + signature + brace-bounded slice
- Crate & tools/layers.json tier
- Direct callers across workspace (file:line)
- Targeted test/check command via compute_test_map
- Linked ledger DIFF/UNKNOWN items & perf bottlenecks
- Optional Vanilla 1.21.1 reference (--vanilla Class.Method)
- Delta vs previous task-pack run + Top failure/near-match causes with file:line
"""
from __future__ import annotations

import json
import re
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .autofix import compute_test_map
from .edit_ops import _find_symbol_span, _sig_python, _sig_rust
from .index import ROOT, crate_for_rel, load_or_update_index, locate_symbols
from .ledger import BASELINES_DIR, LEDGER_LATEST_PATH, RUNS_DIR

TASKPACK_LATEST_PATH = BASELINES_DIR / "taskpack_latest.json"


def _load_json(path: Path) -> dict[str, Any] | None:
    try:
        if path.exists():
            obj = json.loads(path.read_text(encoding="utf-8"))
            return obj if isinstance(obj, dict) else None
    except (OSError, json.JSONDecodeError):
        return None
    return None


def _layer_tier_for_crate(crate: str) -> str:
    data = _load_json(ROOT / "tools" / "layers.json")
    if not data:
        return "unknown"
    crates = data.get("crates")
    if isinstance(crates, dict):
        for path_key, info in crates.items():
            if not isinstance(info, dict):
                continue
            if path_key == crate or info.get("package") == crate or (crate == "megu" and path_key == "."):
                return str(info.get("tier", "unknown"))
    return "unlisted"


def _resolve_target(target: str, idx: dict[str, Any]) -> tuple[dict[str, Any] | None, list[str]]:
    """Resolve ledger ID, file:line, file:symbol, or bare symbol -> metadata dict or near-match hints."""
    # 1. Ledger ID lookup
    led = _load_json(LEDGER_LATEST_PATH)
    if led and isinstance(led.get("items"), list):
        for it in led["items"]:
            if isinstance(it, dict) and it.get("id") == target and it.get("file_line"):
                target = str(it["file_line"])
                break

    # 2. file:line or file:symbol
    if ":" in target:
        rel, rhs = target.rsplit(":", 1)
        rel_clean = rel.lstrip("./")
        p = ROOT / rel_clean
        if p.is_file():
            text = p.read_text(encoding="utf-8", errors="replace")
            lines = text.splitlines()
            if rhs.isdigit():
                ln = max(1, min(len(lines), int(rhs)))
                sym = _infer_enclosing_symbol(lines, ln)
                span = _find_symbol_span(p, text, sym) if sym else None
                s_lo, s_hi = span if span else (max(1, ln - 10), min(len(lines), ln + 25))
                return {
                    "rel": rel_clean,
                    "line": ln,
                    "symbol": sym or f"L{ln}",
                    "span": [s_lo, s_hi],
                    "sig": lines[ln - 1].strip()[:110] if lines else "",
                }, []
            span = _find_symbol_span(p, text, rhs)
            if span:
                s_lo, s_hi = span
                return {
                    "rel": rel_clean,
                    "line": s_lo,
                    "symbol": rhs,
                    "span": [s_lo, s_hi],
                    "sig": lines[s_lo - 1].strip()[:110] if s_lo <= len(lines) else "",
                }, []
            # Near-match symbols in that file
            sigs = _sig_rust(text) if p.suffix == ".rs" else (_sig_python(p, text) if p.suffix == ".py" else [])
            hints = [f"{rel_clean}:{s.strip()}" for s in sigs if rhs.lower() in s.lower()][:5]
            if not hints:
                hints = [f"{rel_clean}:{s.strip()}" for s in sigs[:5]]
            return None, hints

    # 3. Bare symbol via workspace index
    hits = locate_symbols(idx, target, kind=None, prod_only=True, limit=10)
    if not hits:
        hits = locate_symbols(idx, target, kind=None, prod_only=False, limit=10)
    parsed_hits: list[tuple[str, int, str]] = []
    for h in hits:
        m = re.search(r"([A-Za-z0-9_./-]+\.rs):(\d+)", h)
        if m:
            parsed_hits.append((m.group(1), int(m.group(2)), h.strip()))
    if parsed_hits:
        rel_clean, ln, _raw = parsed_hits[0]
        p = ROOT / rel_clean
        text = p.read_text(encoding="utf-8", errors="replace") if p.is_file() else ""
        lines = text.splitlines()
        span = _find_symbol_span(p, text, target) if p.is_file() else None
        s_lo, s_hi = span if span else (max(1, ln - 2), min(len(lines), ln + 35))
        return {
            "rel": rel_clean,
            "line": ln,
            "symbol": target,
            "span": [s_lo, s_hi],
            "sig": lines[ln - 1].strip()[:110] if 1 <= ln <= len(lines) else "",
            "alt_defs": [f"{r}:{l}" for r, l, _ in parsed_hits[1:4]],
        }, []

    # 4. Fallback fast git grep for Rust impl methods and Python defs not in top-level index
    for cmd in (
        ["git", "grep", "-n", "-E", rf"\b(fn|struct|enum|trait)\s+{re.escape(target)}\b", "--", "*.rs"],
        ["git", "grep", "-n", "-E", rf"\b(def|class)\s+{re.escape(target)}\b", "--", "tools/"],
    ):
        p = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        for line in p.stdout.splitlines():
            parts = line.split(":", 2)
            if len(parts) >= 2 and parts[1].isdigit():
                rel_clean, ln = parts[0], int(parts[1])
                fp = ROOT / rel_clean
                if not fp.is_file():
                    continue
                text = fp.read_text(encoding="utf-8", errors="replace")
                flines = text.splitlines()
                span = _find_symbol_span(fp, text, target)
                s_lo, s_hi = span if span else (ln, min(len(flines), ln + 30))
                return {
                    "rel": rel_clean,
                    "line": ln,
                    "symbol": target,
                    "span": [s_lo, s_hi],
                    "sig": flines[ln - 1].strip()[:110],
                }, []

    return None, [f"symbol '{target}' not found in Rust index or tools/ (try file:line or tools/megu locate {target})"]


def _infer_enclosing_symbol(lines: list[str], line_1: int) -> str | None:
    rx_rs = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(?:const\s+)?(?:fn|struct|enum|trait|mod)\s+([A-Za-z_][A-Za-z0-9_]*)")
    rx_py = re.compile(r"^\s*(?:async\s+)?(?:def|class)\s+([A-Za-z_][A-Za-z0-9_]*)")
    for i in range(min(line_1, len(lines)) - 1, -1, -1):
        m = rx_rs.match(lines[i]) or rx_py.match(lines[i])
        if m:
            return m.group(1)
    return None


def _find_callers(symbol: str, def_rel: str, def_line: int, limit: int = 6) -> list[str]:
    if not symbol or symbol.startswith("L") and symbol[1:].isdigit():
        return []
    p = subprocess.run(
        ["git", "grep", "-n", "-w", symbol, "--", "*.rs", "*.py"],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    out: list[str] = []
    for line in p.stdout.splitlines():
        parts = line.split(":", 2)
        if len(parts) < 3 or not parts[1].isdigit():
            continue
        rel, ln, body = parts[0], int(parts[1]), parts[2].strip()
        if rel == def_rel and abs(ln - def_line) <= 1:
            continue
        if body.startswith("//") or body.startswith("#"):
            continue
        out.append(f"{rel}:{ln} | {body[:65]}")
        if len(out) >= limit:
            break
    return out


def _linked_issues(rel: str, crate: str) -> list[str]:
    led = _load_json(LEDGER_LATEST_PATH)
    if not led:
        return []
    hits: list[str] = []
    for it in led.get("items", []):
        if not isinstance(it, dict):
            continue
        fl = str(it.get("file_line", ""))
        if fl.startswith(rel) or (crate and fl.startswith(f"{crate}/")):
            tiers = it.get("tiers", {})
            st = "DIFF" if "DIFF" in tiers.values() else ("UNK" if "UNKNOWN" in tiers.values() else "OK")
            hits.append(f"[{st}] {fl} ({it['id']}): {str(it.get('cause', ''))[:65]}")
    return hits[:4]


def _fetch_vanilla_ref(spec: str) -> list[str]:
    parts = spec.split(".", 1)
    cmd = ["python3", "tools/vanilla_ref.py", "java", parts[0]] + ([parts[1]] if len(parts) == 2 else [])
    p = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=15)
    if p.returncode != 0:
        return [f"[vanilla_ref err] {spec}: {' '.join(p.stdout.splitlines()[:2])[:80]}"]
    return p.stdout.splitlines()[:25]


def build_task_pack(target: str, *, vanilla: str | None = None, max_lines: int = 120) -> tuple[bool, dict[str, Any]]:
    idx, _ = load_or_update_index(rebuild=False)
    resolved, hints = _resolve_target(target, idx)
    if resolved is None:
        return False, {
            "schema": "megu-task-pack/1",
            "ok": False,
            "target": target,
            "hints": hints,
            "file_line": "tools/megu_cli/task_pack.py:55",
        }

    rel = resolved["rel"]
    ln = int(resolved["line"])
    sym = resolved["symbol"]
    s_lo, s_hi = resolved["span"]
    crate = crate_for_rel(rel) if rel.endswith(".rs") else rel.split("/", 1)[0]
    layer = _layer_tier_for_crate(crate)
    callers = _find_callers(sym, rel, ln, limit=6)

    if rel.endswith(".rs"):
        tmap = compute_test_map(idx, [rel])
        test_cmd = f"./tools/megu check --crates {crate}"
        if isinstance(tmap, dict):
            crates = tmap.get("crates") or [crate]
            filts = tmap.get("filters") or []
            if filts:
                test_cmd = f"./tools/megu test --crates {crates[0]} --filter {filts[0]}"
            elif crates:
                test_cmd = f"./tools/megu check --crates {crates[0]}"
    elif rel.startswith("tools/megu_cli/"):
        test_cmd = "python3 -m tools.megu_cli.self_test"
    else:
        test_cmd = f"python3 -m py_compile {rel}"

    issues = _linked_issues(rel, crate)
    p = ROOT / rel
    flines = p.read_text(encoding="utf-8", errors="replace").splitlines() if p.is_file() else []
    slice_hi = min(len(flines), s_lo + max(10, min(s_hi - s_lo + 1, max_lines - 25)) - 1)
    code_slice = [f"{i:5d} | {flines[i - 1]}" for i in range(s_lo, slice_hi + 1)]
    vanilla_lines = _fetch_vanilla_ref(vanilla) if vanilla else []

    pack: dict[str, Any] = {
        "schema": "megu-task-pack/1",
        "ok": True,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "target": target,
        "file_line": f"{rel}:{ln}",
        "symbol": sym,
        "crate": crate,
        "layer": layer,
        "span": [s_lo, s_hi],
        "slice_lines": len(code_slice),
        "sig": resolved["sig"],
        "callers": callers,
        "test_cmd": test_cmd,
        "linked_issues": issues,
        "vanilla_ref": vanilla,
        "vanilla_lines": vanilla_lines,
        "code_slice": code_slice,
    }
    return True, pack


def format_task_pack_compact(
    pack: dict[str, Any],
    prev: dict[str, Any] | None,
    *,
    artifact_rel: str | None = None,
) -> list[str]:
    """Format strictly <=25 lines, ANSI-free, with delta and top causes/hints + file:line."""
    if not pack.get("ok"):
        lines = [
            f"MEGU TASK-PACK FAIL | target={pack.get('target')} | Δ=n/a",
            f"TOP CAUSES (file:line):",
            f"  [MISS] {pack.get('file_line', 'tools/megu_cli/task_pack.py:55')}: unresolved target '{pack.get('target')}'",
        ]
        for h in pack.get("hints", [])[:8]:
            lines.append(f"  [HINT] {h[:105]}")
        return lines[:25]

    if prev and prev.get("ok") and prev.get("file_line") == pack["file_line"]:
        dc = len(pack["callers"]) - len(prev.get("callers", []))
        dl = int(pack["slice_lines"]) - int(prev.get("slice_lines", 0))
        d_str = f"Δcallers={dc:+d} Δlines={dl:+d}"
    else:
        d_str = "Δ=new_target"

    lines = [
        f"MEGU TASK-PACK OK | {pack['file_line']} ({pack['symbol']}) | crate={pack['crate']} layer={pack['layer']} | {d_str}",
    ]
    if artifact_rel:
        lines.append(f"artifact: {artifact_rel} | slice=L{pack['span'][0]}-L{pack['span'][1]} ({pack['slice_lines']}L, use --full to print)")
    lines.append(f"SIG:   {pack['sig'][:105]}")
    lines.append(f"TEST:  {pack['test_cmd']}")
    if pack["callers"]:
        lines.append(f"CALLERS ({len(pack['callers'])}):")
        for c in pack["callers"][:6]:
            lines.append(f"  {c[:108]}")
    else:
        lines.append("CALLERS: (0 direct callers found)")
    if pack["linked_issues"]:
        lines.append("TOP LINKED ISSUES (file:line):")
        for iss in pack["linked_issues"][:4]:
            lines.append(f"  {iss[:108]}")
    if pack["vanilla_lines"]:
        lines.append(f"VANILLA ({pack['vanilla_ref']}): {len(pack['vanilla_lines'])}L cached in artifact")
    return lines[:25]


def run_task_pack_cli(args: Any) -> int:
    target = str(args.target)
    vanilla = getattr(args, "vanilla", None)
    max_lines = int(getattr(args, "max_lines", 120) or 120)
    full = bool(getattr(args, "full", False))
    as_json = bool(getattr(args, "json", False))

    prev = _load_json(TASKPACK_LATEST_PATH)
    ok, pack = build_task_pack(target, vanilla=vanilla, max_lines=max_lines)

    RUNS_DIR.mkdir(parents=True, exist_ok=True)
    BASELINES_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_file = RUNS_DIR / f"taskpack-{stamp}.json"
    run_file.write_text(json.dumps(pack, indent=2), encoding="utf-8")
    if ok:
        TASKPACK_LATEST_PATH.write_text(json.dumps(pack, indent=2), encoding="utf-8")

    if as_json:
        print(json.dumps(pack, indent=2))
        return 0 if ok else 1

    rel_art = str(run_file.relative_to(ROOT))
    if full and ok:
        hdr = format_task_pack_compact(pack, prev, artifact_rel=rel_art)[:10]
        body = ["--- SLICE ---"] + pack["code_slice"]
        if pack["vanilla_lines"]:
            body += ["--- VANILLA ---"] + pack["vanilla_lines"]
        for line in (hdr + body)[:max_lines]:
            print(line)
        return 0

    for line in format_task_pack_compact(pack, prev, artifact_rel=rel_art):
        print(line)
    return 0 if ok else 1
