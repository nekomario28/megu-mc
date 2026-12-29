#!/usr/bin/env python3
"""
lock_nest_audit.py — Brace-accurate full transitive N-hop StoreGuard self-deadlock
detector across all `store_accessors! { StoreTy, lock_fn; ... }` groups in `src/`.

Catches the exact bug class that deadlocked `live_panda_eat_snack`, `thunder_hit_convert`,
`sync_mob_main_hand`, `live_mob_interact`, `ac_check_attack`, `run_advancement_query`,
and `pressure_plate_tick` (`active_tripwires()` -> `set_block_dim()` -> ... -> `world_runtime()`):
holding any `StoreGuard` (or raw root lock) across any direct or transitive call into the
same mutex group.
"""
from __future__ import annotations

import argparse
from collections import deque
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FREE_CALL_RE = re.compile(r"(?<![.\w:])([a-zA-Z_][a-zA-Z0-9_]*)\s*\(")
GUARD_BIND_RE = re.compile(
    r"\blet\s+(?:mut\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*(?::[^=]+)?=\s*"
    r"([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)(?:\.lock_unpoison\(\s*\))?\s*;"
)
IF_LET_LOCK_RE = re.compile(
    r"\b(?:if|while)\s+let\b[^={]*=\s*\*?([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\.lock_unpoison\(\s*\)"
)
STANDALONE_MUTEX_FN_RE = re.compile(
    r"\bfn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\s*->\s*&'static\s+(?:std::sync::)?Mutex<"
)
DROP_RE = re.compile(r"\bdrop\s*\(\s*([a-zA-Z0-9_]+)\s*\)")
FN_HEADER_RE = re.compile(
    r"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([a-zA-Z0-9_]+)\b"
)
# Exclude trait/std/common method names that collide with free-fn names.
IGNORE_CALLEES = {
    "drop", "new", "default", "clone", "clear", "len", "is_empty", "get",
    "insert", "remove", "push", "pop", "iter", "next", "from", "into",
    "read", "write", "flush", "sync", "run", "test", "assert", "format",
    "Some", "None", "Ok", "Err", "Box", "Arc", "Vec", "String",
}


def strip_line_comment_and_strings(line: str) -> str:
    out = []
    i = 0
    n = len(line)
    in_str = False
    while i < n:
        ch = line[i]
        if not in_str:
            if ch == "/" and i + 1 < n and line[i + 1] == "/":
                break
            if ch == '"':
                in_str = True
                out.append('"')
                i += 1
                continue
            out.append(ch)
            i += 1
        else:
            if ch == "\\" and i + 1 < n:
                i += 2
                continue
            if ch == '"':
                in_str = False
                out.append('"')
            i += 1
    return "".join(out)


CORE_STANDALONE_MUTEXES = ("mobs", "clients", "drops")


def parse_store_groups(all_mutexes: bool = False) -> dict[str, set[str]]:
    groups: dict[str, set[str]] = {}
    for p in sorted((ROOT / "src" / "stores").glob("*.rs")):
        txt = p.read_text(encoding="utf-8", errors="ignore")
        for m in re.finditer(
            r"store_accessors!\s*\{\s*([^,;]+),\s*([a-zA-Z0-9_]+)\s*;(.*?)\}",
            txt,
            re.S,
        ):
            lock_fn = m.group(2).strip()
            s = groups.setdefault(lock_fn, {lock_fn})
            for fm in re.finditer(r"\bfn\s+([a-zA-Z0-9_]+)\s*->", m.group(3)):
                s.add(fm.group(1))
    if all_mutexes:
        for p in sorted((ROOT / "src").rglob("*.rs")):
            if is_test_file(p.relative_to(ROOT).as_posix()):
                continue
            txt = p.read_text(encoding="utf-8", errors="ignore")
            for m in STANDALONE_MUTEX_FN_RE.finditer(txt):
                fn_name = m.group(1)
                if fn_name not in groups and not any(fn_name in s for s in groups.values()):
                    groups[fn_name] = {fn_name}
    else:
        for fn_name in CORE_STANDALONE_MUTEXES:
            if fn_name not in groups and not any(fn_name in s for s in groups.values()):
                groups[fn_name] = {fn_name}
    return groups


def is_test_file(rel: str) -> bool:
    return (
        rel.startswith("src/tests/")
        or rel.endswith("_tests.rs")
        or "/tests/" in rel
    )


def extract_functions() -> list[tuple[str, int, str, list[str], bool]]:
    fns = []
    for p in sorted((ROOT / "src").rglob("*.rs")):
        rel = p.relative_to(ROOT).as_posix()
        file_is_test = is_test_file(rel)
        lines = p.read_text(encoding="utf-8", errors="ignore").splitlines()
        i = 0
        test_mod_depth: int | None = None
        cur_depth = 0
        pending_cfg_test = False
        while i < len(lines):
            raw = lines[i]
            stripped = raw.strip()
            if "#[cfg(test)]" in stripped or "#[test]" in stripped:
                pending_cfg_test = True
            m = FN_HEADER_RE.match(raw)
            if not m:
                code = strip_line_comment_and_strings(raw)
                if pending_cfg_test and re.search(r"\bmod\s+[a-zA-Z0-9_]+\s*\{", code):
                    test_mod_depth = cur_depth + 1
                    pending_cfg_test = False
                for ch in code:
                    if ch == "{":
                        cur_depth += 1
                    elif ch == "}":
                        cur_depth -= 1
                        if test_mod_depth is not None and cur_depth < test_mod_depth:
                            test_mod_depth = None
                i += 1
                continue
            fname = m.group(2)
            fn_is_test = file_is_test or pending_cfg_test or (test_mod_depth is not None)
            pending_cfg_test = False
            depth = 0
            seen_open = False
            start = i
            j = i
            while j < len(lines):
                code = strip_line_comment_and_strings(lines[j])
                for ch in code:
                    if ch == "{":
                        depth += 1
                        cur_depth += 1
                        seen_open = True
                    elif ch == "}":
                        depth -= 1
                        cur_depth -= 1
                        if test_mod_depth is not None and cur_depth < test_mod_depth:
                            test_mod_depth = None
                if seen_open and depth == 0:
                    break
                j += 1
            if seen_open:
                fns.append((rel, start + 1, fname, lines[start : j + 1], fn_is_test))
                i = j + 1
            else:
                i += 1
    return fns


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--max-hops", type=int, default=16, help="Max transitive call depth (default 16)")
    ap.add_argument("--include-tests", action="store_true", help="Also report holds inside #[cfg(test)] functions")
    ap.add_argument("--all-mutexes", action="store_true", help="Also scan all standalone &'static Mutex<_> accessors")
    args = ap.parse_args()

    groups = parse_store_groups(all_mutexes=args.all_mutexes)
    fns = extract_functions()

    # Build production reverse call graph once (callee -> set of callers)
    defined_prod_fns: set[str] = {fname for _, _, fname, _, is_t in fns if not is_t}
    all_accs: set[str] = set().union(*groups.values()) if groups else set()
    known_targets = defined_prod_fns | all_accs

    rev_edges: dict[str, set[str]] = {}
    fn_calls: dict[str, set[str]] = {}
    for _, _, fname, bl, is_t in fns:
        if is_t or fname in IGNORE_CALLEES:
            continue
        txt = "\n".join(strip_line_comment_and_strings(l) for l in bl)
        callees = {
            c.group(1)
            for c in FREE_CALL_RE.finditer(txt)
            if c.group(1) in known_targets and c.group(1) != fname and c.group(1) not in IGNORE_CALLEES
        }
        fn_calls.setdefault(fname, set()).update(callees)
        for callee in callees:
            rev_edges.setdefault(callee, set()).add(fname)

    total_hits = 0
    for lock_fn, accs in sorted(groups.items()):
        # Backward BFS from every accessor in `accs` to find exact shortest call chain
        # chain[fn] = (hops, witness_path_str)
        chain: dict[str, tuple[int, str]] = {}
        q: deque[tuple[str, int, str]] = deque()
        for a in sorted(accs):
            chain[a] = (0, a)
            q.append((a, 0, a))
        while q:
            cur, hops, path = q.popleft()
            if hops >= args.max_hops:
                continue
            for caller in sorted(rev_edges.get(cur, ())):
                if caller in accs or caller in chain:
                    continue
                npath = f"{caller}->{path}"
                chain[caller] = (hops + 1, npath)
                q.append((caller, hops + 1, npath))

        hits = []
        for rel, ln, fname, bl, is_t in fns:
            if is_t and not args.include_tests:
                continue
            depth = 0
            guards: list[tuple[int, str, str, int]] = []
            for offset, raw in enumerate(bl):
                code = strip_line_comment_and_strings(raw)
                leading_closes = 0
                for ch in code.lstrip():
                    if ch == "}":
                        leading_closes += 1
                    else:
                        break
                if leading_closes:
                    depth -= leading_closes
                    guards = [g for g in guards if g[0] <= depth]

                is_single_line_block = (
                    leading_closes == 0
                    and "{" in code
                    and "}" in code
                    and code.count("{") == code.count("}")
                )

                for dm in DROP_RE.finditer(code):
                    guards = [g for g in guards if g[1] != dm.group(1)]

                if guards and not is_single_line_block:
                    for cm in FREE_CALL_RE.finditer(code):
                        callee = cm.group(1)
                        if callee in IGNORE_CALLEES or callee == fname:
                            continue
                        if any(g[3] == ln + offset for g in guards):
                            continue
                        if callee in accs:
                            g = guards[-1]
                            hits.append(
                                f"DIRECT {rel}:{ln+offset} in {fname}: holds {g[1]}({g[2]} @L{g[3]}) -> {callee}()"
                            )
                        elif callee in chain:
                            hops, path = chain[callee]
                            g = guards[-1]
                            hits.append(
                                f"HOP-{hops:<2d} {rel}:{ln+offset} in {fname}: holds {g[1]}({g[2]} @L{g[3]}) -> {path}"
                            )

                if not is_single_line_block:
                    gm = GUARD_BIND_RE.search(code)
                    if gm and gm.group(2) in accs:
                        guards.append((depth, gm.group(1), gm.group(2), ln + offset))
                    else:
                        im = IF_LET_LOCK_RE.search(code)
                        if im and im.group(1) in accs and "{" in code:
                            guards.append((depth + 1, "<if-let-tmp>", im.group(1), ln + offset))

                rest = code.lstrip()[leading_closes:]
                for ch in rest:
                    if ch == "{":
                        depth += 1
                    elif ch == "}":
                        depth -= 1
                        guards = [g for g in guards if g[0] <= depth]

        total_hits += len(hits)
        status = "PASS" if not hits else f"FAIL ({len(hits)})"
        print(f"  {lock_fn:<28s} ({len(accs):2d} accessors): {status}")
        for h in hits:
            print(f"    {h}")

    print(f"lock_nest_audit: {'PASS' if total_hits == 0 else 'FAIL'} ({total_hits} self-deadlock risk(s))")
    return 1 if total_hits else 0


if __name__ == "__main__":
    sys.exit(main())
