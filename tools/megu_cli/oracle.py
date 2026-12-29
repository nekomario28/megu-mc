"""Vanilla 1.21.1 oracle hub, tools/ 285-script catalog, and 1-second repo health doctor."""
from __future__ import annotations

import os
import re
import subprocess
from collections import defaultdict
from pathlib import Path
from typing import Any

from .gate import audit_world_tx, verify_parity
from .index import ROOT, load_or_update_index
from .refactor import classify_oncelock


def _first_doc_line(path: Path) -> str:
    try:
        lines = path.read_text(encoding="utf-8", errors="ignore").splitlines()[:20]
    except Exception:
        return ""
    for l in lines:
        s = l.strip()
        if not s or s.startswith("#!") or s.startswith("from __future__"):
            continue
        if s.startswith('"""') or s.startswith("'''"):
            s = s.strip("\"' ")
            if s:
                return s[:90]
            continue
        if s.startswith("#") and not s.startswith("# SPDX"):
            return s.lstrip("# ").strip()[:90]
        if s.startswith("import ") or s.startswith("def "):
            break
    return ""


def _tool_category(name: str) -> str:
    n = name.lower()
    if "oracle" in n:
        return "oracle"
    if "facts" in n or "extract" in n or "from_jar" in n:
        return "extractor"
    if "audit" in n or "ratchet" in n or "guard" in n or "check_" in n or "provenance" in n:
        return "audit"
    if "bench" in n or "prof" in n:
        return "bench"
    if "qa" in n or "gate" in n or "parity" in n or "verify" in n or "capture" in n or "pixel" in n:
        return "qa/parity"
    return "utility"


def run_catalog(query: str | None = None, category: str | None = None) -> int:
    tools_dir = ROOT / "tools"
    grouped: dict[str, list[tuple[str, str]]] = defaultdict(list)
    for p in sorted(tools_dir.iterdir()):
        if not p.is_file() or p.suffix not in (".py", ".sh") and p.name != "megu":
            continue
        cat = _tool_category(p.name)
        if category and cat != category:
            continue
        doc = _first_doc_line(p)
        if query and query.lower() not in p.name.lower() and query.lower() not in doc.lower():
            continue
        grouped[cat].append((p.name, doc))

    total = sum(len(v) for v in grouped.values())
    print(f"=== TOOLS CATALOG ({total} scripts) ===")
    for cat in ("oracle", "extractor", "audit", "qa/parity", "bench", "utility"):
        items = grouped.get(cat, [])
        if not items:
            continue
        print(f"  [{cat}] ({len(items)})")
        show = items if (query or category) else items[:10]
        for name, doc in show:
            suffix = f" — {doc}" if doc else ""
            print(f"    {name:42s}{suffix}")
        if len(items) > len(show):
            print(f"    ... +{len(items) - len(show)} more (use `tools/megu catalog --cat {cat}`)")
    return 0


def run_oracle(args: Any) -> int:
    if args.action == "list":
        return run_catalog(query=args.filter, category="oracle")
    env = os.environ.copy()
    env.setdefault("TMPDIR", "/data/tmp")
    env.setdefault("CARGO_TARGET_DIR", "/data/tmp/megu-stepD-target")
    target_bin = args.bin or str(Path(env["CARGO_TARGET_DIR"]) / "dev-fast" / "megu")
    if args.action == "parity":
        ok, lines = verify_parity(target_bin, env, args.sizes)
        for l in lines:
            print(l)
        return 0 if ok else 1
    if args.action == "live-qa":
        p = subprocess.run(["timeout", "-k", "3", "60", "python3", "tools/live_invariants_qa.py", "--server-bin", target_bin], cwd=ROOT, env=env)
        return p.returncode
    return 1


def run_doctor() -> int:
    idx, stats = load_or_update_index()
    files = idx["files"]
    total_loc = sum(m["loc"] for m in files.values())
    src_files = {r: m for r, m in files.items() if r.startswith("src/")}
    src_loc = sum(m["loc"] for m in src_files.values())
    main_loc = src_files.get("src/main.rs", {}).get("loc", 0)
    direct_inc = len(src_files.get("src/main.rs", {}).get("includes", []))
    total_inc = sum(len(m["includes"]) for m in src_files.values())

    roots = leaves = caches = 0
    for r, m in src_files.items():
        if m["is_test_file"]:
            continue
        for o in m.get("mut_oncelocks", []):
            cat = classify_oncelock(r, o)
            if cat == "domain-root":
                roots += 1
            elif cat == "leaf-mutex":
                leaves += 1
            else:
                caches += 1

    _, _, bypasses = audit_world_tx(idx)

    # Check debt_ratchet ceiling quickly
    debt_txt = (ROOT / "tools" / "debt_ratchet.sh").read_text(encoding="utf-8", errors="ignore")
    m_unw = re.search(r'"\$\(count_prod_unwraps\)"\s+(\d+)', debt_txt)
    unwrap_lim = m_unw.group(1) if m_unw else "?"

    # Check /data/tmp/megu-* and git status
    stale_tmp = list(Path("/data/tmp").glob("megu-*")) if Path("/data/tmp").exists() else []
    git_dirty = subprocess.run(["git", "status", "-s"], cwd=ROOT, capture_output=True, text=True).stdout.splitlines()

    print(f"=== MEGU DOCTOR (index {stats['total']} files, {stats['scanned']} rescanned in {stats['elapsed_s']}s) ===")
    print(f"  Workspace LOC:     {total_loc:,} total | src/={src_loc:,} | src/main.rs={main_loc:,} (inc={direct_inc}/{total_inc})")
    print(f"  Mutable OnceLocks: {roots + leaves + caches} total (roots={roots}, leaf-mutex={leaves}, cache/atomic={caches})")
    print(f"  WorldTx bypasses:  {len(bypasses)} in non-test src/  | prod unwrap ceiling={unwrap_lim}")
    print(f"  Hygiene:           git_dirty={len(git_dirty)} | /data/tmp/megu-*={len(stale_tmp)}")
    return 0
