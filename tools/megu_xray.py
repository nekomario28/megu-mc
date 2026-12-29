#!/usr/bin/env python3
"""
tools/megu_xray.py — Ultra-compact (~15-line) architecture, debt & hotspot dashboard.
Zero LLM token waste: prints exact structural counts across all 24 crates in <1.5s.
"""
from __future__ import annotations

import re
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def main() -> int:
    rs_files = [
        p for p in ROOT.rglob("*.rs")
        if "/target/" not in p.as_posix() and "/.git/" not in p.as_posix() and "/evidence/" not in p.as_posix()
    ]
    total_loc = 0
    src_loc = 0
    main_loc = 0
    include_direct = 0
    include_total = 0
    mut_oncelocks = 0
    allow_dead = 0
    top_files: list[tuple[int, str]] = []

    for p in rs_files:
        rel = p.relative_to(ROOT).as_posix()
        txt = p.read_text(encoding="utf-8", errors="ignore")
        lines = txt.splitlines()
        n = len(lines)
        total_loc += n
        if rel.startswith("src/"):
            src_loc += n
            top_files.append((n, rel))
            if rel == "src/main.rs":
                main_loc = n
                include_direct = sum(1 for l in lines if 'include!("' in l and not l.strip().startswith("//"))
            include_total += sum(1 for l in lines if 'include!("' in l and not l.strip().startswith("//"))
            if "test" not in rel:
                mut_oncelocks += sum(
                    1 for l in lines
                    if "OnceLock<" in l and ("Mutex<" in l or "RwLock<" in l) and not l.strip().startswith("//")
                )
        allow_dead += sum(1 for l in lines if "allow(dead_code)" in l and not l.strip().startswith("//"))

    top_files.sort(reverse=True)
    print(f"=== MEGU XRAY ({len(rs_files)} .rs files, {total_loc:,} total LOC, src/={src_loc:,} LOC) ===")
    print(f"  src/main.rs:       {main_loc:,} LOC (direct include!()={include_direct}, total src include!()={include_total})")
    print(f"  mut OnceLocks:     {mut_oncelocks} in non-test src/")
    print(f"  allow(dead_code):  {allow_dead} workspace-wide")
    print("  Top 6 src/ files:  " + ", ".join(f"{rel.removeprefix('src/')}({n:,})" for n, rel in top_files[:6]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
