#!/usr/bin/env python3
"""
lock_nest_audit.py — Fast single-pass, brace-accurate full transitive N-hop
self-deadlock detector across all `store_accessors!` groups and standalone
`&'static Mutex<_>` / `MutexGuard<'static, _>` accessors in `src/`.

Catches both explicit guard bindings (`let g = foo().lock_unpoison();`) and
Rust temporary-lifetime lock-holds (`if let`, `while let`, `match`, `for ... in`,
including multi-line headers and `else` branches) across direct or transitive
re-entrant calls into the same mutex group.
"""
from __future__ import annotations

import argparse
from collections import deque
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FREE_CALL_RE = re.compile(r"(?<![.\w:])([a-zA-Z_][a-zA-Z0-9_]*)\s*\(")
LET_DIRECT_GUARD_RE = re.compile(
    r"\blet\s+(?:mut\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*(?::[^=]+)?=\s*"
    r"([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\s*;"
)
LET_MUTEX_GUARD_RE = re.compile(
    r"\blet\s+(?:mut\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*(?::[^=]+)?=\s*"
    r"(?:crate::)?([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\s*\.\s*(?:lock_unpoison\(\s*\)|lock\(\s*\)(?:\.(?:unwrap|expect)\([^)]*\))?|(?:read|write)\(\s*\)(?:\.(?:unwrap|expect)\([^)]*\))?)\s*;"
)
TEMP_HEADER_RE = re.compile(
    r"\b(?:(if\s+let|while\s+let)\b[^;{}]*?=|(match)\b|(for)\b[^;{}]*?\bin\b)"
)
MUTEX_LOCK_CALL_RE = re.compile(
    r"(?<![.\w:])([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\s*\.\s*(?:lock_unpoison|lock|read|write)\s*\("
)
STANDALONE_MUTEX_FN_RE = re.compile(
    r"\bfn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\s*->\s*&'static\s+(?:std::sync::)?(?:Mutex|RwLock)<"
)
STANDALONE_GUARD_FN_RE = re.compile(
    r"\bfn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(\s*\)\s*->\s*(?:std::sync::)?(?:MutexGuard|StoreGuard)<"
)
LOCAL_CLOSURE_RE = re.compile(
    r"\blet\s+(?:mut\s+)?([a-zA-Z_][a-zA-Z0-9_]*)\s*(?::[^=]+)?=\s*(?:move\s+)?\|"
)
DROP_RE = re.compile(r"\bdrop\s*\(\s*([a-zA-Z0-9_]+)\s*\)")
FN_HEADER_RE = re.compile(
    r"^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([a-zA-Z0-9_]+)\b"
)
METHOD_SELF_RE = re.compile(
    r"\(\s*(?:&\s*(?:'[a-zA-Z_][a-zA-Z0-9_]*\s+)?(?:mut\s+)?|mut\s+)?self\b"
)
ELSE_CONT_RE = re.compile(r"^\s*\}\s*else\b")

# Exclude trait/std/common method names that collide with free-fn names.
IGNORE_CALLEES = {
    "drop", "new", "default", "clone", "clear", "len", "is_empty", "get",
    "insert", "remove", "push", "pop", "iter", "next", "from", "into",
    "read", "write", "flush", "sync", "run", "test", "assert", "format",
    "Some", "None", "Ok", "Err", "Box", "Arc", "Vec", "String",
}

CORE_STANDALONE_MUTEXES = ("mobs", "clients", "drops")


def strip_line_comment_and_strings(line: str) -> str:
    if "//" not in line and '"' not in line:
        return line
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


def is_test_file(rel: str) -> bool:
    return (
        rel.startswith("src/tests/")
        or rel.endswith("_tests.rs")
        or "/tests/" in rel
    )


def parse_store_groups(
    all_mutexes: bool = True,
    root: Path = ROOT,
) -> tuple[dict[str, set[str]], set[str], set[str]]:
    """Return (groups, direct_guard_accs, mutex_ref_accs)."""
    groups: dict[str, set[str]] = {}
    direct_accs: set[str] = set()
    mutex_ref_accs: set[str] = set()

    stores_dir = root / "src" / "stores"
    if stores_dir.exists():
        for p in sorted(stores_dir.glob("*.rs")):
            txt = p.read_text(encoding="utf-8", errors="ignore")
            for m in re.finditer(
                r"store_accessors!\s*\{\s*([^,;]+),\s*([a-zA-Z0-9_]+)\s*;(.*?)\}",
                txt,
                re.S,
            ):
                lock_fn = m.group(2).strip()
                s = groups.setdefault(lock_fn, {lock_fn})
                direct_accs.add(lock_fn)
                for fm in re.finditer(r"\bfn\s+([a-zA-Z0-9_]+)\s*->", m.group(3)):
                    acc = fm.group(1)
                    s.add(acc)
                    direct_accs.add(acc)

    if all_mutexes:
        for p in sorted((root / "src").rglob("*.rs")):
            if is_test_file(p.relative_to(root).as_posix()):
                continue
            txt = p.read_text(encoding="utf-8", errors="ignore")
            for m in STANDALONE_MUTEX_FN_RE.finditer(txt):
                fn_name = m.group(1)
                mutex_ref_accs.add(fn_name)
                if fn_name not in groups and not any(fn_name in s for s in groups.values()):
                    groups[fn_name] = {fn_name}
            for m in STANDALONE_GUARD_FN_RE.finditer(txt):
                fn_name = m.group(1)
                direct_accs.add(fn_name)
                if fn_name not in groups and not any(fn_name in s for s in groups.values()):
                    groups[fn_name] = {fn_name}
    else:
        for fn_name in CORE_STANDALONE_MUTEXES:
            mutex_ref_accs.add(fn_name)
            if fn_name not in groups and not any(fn_name in s for s in groups.values()):
                groups[fn_name] = {fn_name}

    return groups, direct_accs, mutex_ref_accs


def extract_functions(root: Path = ROOT) -> list[tuple[str, int, str, list[str], bool, bool]]:
    """Return list of (rel, start_line, fname, stripped_lines, is_test, is_method)."""
    fns = []
    for p in sorted((root / "src").rglob("*.rs")):
        rel = p.relative_to(root).as_posix()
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
            body_code: list[str] = []
            sig_parts: list[str] = []
            while j < len(lines):
                code = strip_line_comment_and_strings(lines[j])
                body_code.append(code)
                if not seen_open:
                    sig_parts.append(code.split("{", 1)[0])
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
                sig = " ".join(sig_parts)
                is_method = bool(METHOD_SELF_RE.search(sig))
                fns.append((rel, start + 1, fname, body_code, fn_is_test, is_method))
                i = j + 1
            else:
                i += 1
    return fns


def find_temp_locks_in_header(
    code: str,
    acc_to_group: dict[str, str],
    direct_accs: set[str],
    mutex_ref_accs: set[str],
) -> tuple[list[tuple[str, str, str]], bool]:
    """
    Detect temporary lock guards created inside `if let` / `while let` / `match` / `for ... in`
    headers. Returns ([(kind, grp, acc), ...], has_open_brace_after_lock).
    """
    hm = TEMP_HEADER_RE.search(code)
    if not hm:
        return [], False
    kind = (hm.group(1) or hm.group(2) or hm.group(3) or "tmp").replace(" ", "-")
    tail = code[hm.end() :]
    # Stop at the first `{` (start of body or an inner block `{ ... }` that drops temporaries).
    brace_pos = tail.find("{")
    expr_part = tail[:brace_pos] if brace_pos >= 0 else tail
    semi_pos = expr_part.find(";")
    if semi_pos >= 0:
        expr_part = expr_part[:semi_pos]
        has_brace = False
    else:
        has_brace = brace_pos >= 0

    found: list[tuple[str, str, str]] = []
    seen_groups: set[str] = set()
    for mm in MUTEX_LOCK_CALL_RE.finditer(expr_part):
        acc = mm.group(1)
        if acc in mutex_ref_accs and acc in acc_to_group:
            grp = acc_to_group[acc]
            if grp not in seen_groups:
                seen_groups.add(grp)
                found.append((f"<{kind}-tmp>", grp, acc))
    for cm in FREE_CALL_RE.finditer(expr_part):
        acc = cm.group(1)
        if acc in direct_accs and acc in acc_to_group:
            grp = acc_to_group[acc]
            if grp not in seen_groups:
                seen_groups.add(grp)
                found.append((f"<{kind}-tmp>", grp, acc))
    return found, has_brace


def run_audit(
    root: Path = ROOT,
    all_mutexes: bool = True,
    max_hops: int = 16,
    include_tests: bool = False,
) -> tuple[dict[str, set[str]], dict[str, list[str]]]:
    groups, direct_accs, mutex_ref_accs = parse_store_groups(all_mutexes=all_mutexes, root=root)
    acc_to_group: dict[str, str] = {}
    for grp, accs in groups.items():
        for a in accs:
            acc_to_group[a] = grp

    fns = extract_functions(root=root)

    # Build production reverse call graph (free functions only; instance methods excluded
    # so `let matches = |..|; matches(x)` does not collide with `TemptSource::matches`).
    defined_prod_fns: set[str] = {
        fname for _, _, fname, _, is_t, is_m in fns if not is_t and not is_m
    }
    all_accs: set[str] = set(acc_to_group.keys())
    known_targets = defined_prod_fns | all_accs

    rev_edges: dict[str, set[str]] = {}
    for _, _, fname, bl, is_t, is_m in fns:
        if is_t or is_m or fname in IGNORE_CALLEES:
            continue
        local_closures = {
            cm.group(1)
            for l in bl
            for cm in LOCAL_CLOSURE_RE.finditer(l)
        }
        txt = "\n".join(bl)
        callees = {
            c.group(1)
            for c in FREE_CALL_RE.finditer(txt)
            if c.group(1) in known_targets
            and c.group(1) != fname
            and c.group(1) not in IGNORE_CALLEES
            and c.group(1) not in local_closures
        }
        for callee in callees:
            rev_edges.setdefault(callee, set()).add(fname)

    # Precompute backward BFS reachability per mutex group (fast: operates only on ~4k fn graph)
    chains_by_group: dict[str, dict[str, tuple[int, str]]] = {}
    for grp, accs in groups.items():
        chain: dict[str, tuple[int, str]] = {}
        q: deque[tuple[str, int, str]] = deque()
        for a in sorted(accs):
            chain[a] = (0, a)
            q.append((a, 0, a))
        while q:
            cur, hops, path = q.popleft()
            if hops >= max_hops:
                continue
            for caller in sorted(rev_edges.get(cur, ())):
                if caller in accs or caller in chain:
                    continue
                npath = f"{caller}->{path}"
                chain[caller] = (hops + 1, npath)
                q.append((caller, hops + 1, npath))
        chains_by_group[grp] = chain

    # Single-pass scan across all functions, tracking active guards for ALL groups at once
    hits_by_group: dict[str, list[str]] = {grp: [] for grp in groups}

    for rel, ln, fname, bl, is_t, _is_m in fns:
        if is_t and not include_tests:
            continue
        local_closures = {
            cm.group(1)
            for l in bl
            for cm in LOCAL_CLOSURE_RE.finditer(l)
        }
        depth = 0
        # Each guard: (scope_depth, var_name, group_name, acc_name, line_no, keep_across_else)
        guards: list[tuple[int, str, str, str, int, bool]] = []
        # Pending multi-line header temp guards waiting for `{`: (var_name, group_name, acc_name, line_no, keep_across_else)
        pending_tmp: list[tuple[str, str, str, int, bool]] = []

        for offset, code in enumerate(bl):
            cur_line = ln + offset
            stripped = code.lstrip()
            leading_closes = 0
            for ch in stripped:
                if ch == "}":
                    leading_closes += 1
                else:
                    break
            is_else_cont = bool(leading_closes == 1 and ELSE_CONT_RE.match(code))
            if leading_closes:
                depth -= leading_closes
                if is_else_cont:
                    # In Rust 2021, `if let` scrutinee temporaries survive into `else`.
                    guards = [
                        g for g in guards
                        if g[0] <= depth or (g[5] and g[0] == depth + 1)
                    ]
                else:
                    guards = [g for g in guards if g[0] <= depth]

            is_single_line_block = (
                leading_closes == 0
                and "{" in code
                and "}" in code
                and code.count("{") == code.count("}")
            )

            if guards and "drop(" in code:
                for dm in DROP_RE.finditer(code):
                    v = dm.group(1)
                    guards = [g for g in guards if g[1] != v]

            # Check calls while holding active or pending temporary guards
            active_for_check = guards + [
                (depth, v, grp, acc, gln, keep)
                for (v, grp, acc, gln, keep) in pending_tmp
            ]
            if active_for_check and "(" in code:
                # Most recent guard per group
                latest_by_grp: dict[str, tuple[int, str, str, str, int, bool]] = {}
                for g in active_for_check:
                    latest_by_grp[g[2]] = g
                for cm in FREE_CALL_RE.finditer(code):
                    callee = cm.group(1)
                    if callee in IGNORE_CALLEES or callee == fname or callee in local_closures:
                        continue
                    for grp, g in latest_by_grp.items():
                        if cur_line <= g[4]:
                            continue
                        if callee in groups[grp]:
                            hits_by_group[grp].append(
                                f"DIRECT {rel}:{cur_line} in {fname}: holds {g[1]}({g[3]} @L{g[4]}) -> {callee}()"
                            )
                        else:
                            hit = chains_by_group[grp].get(callee)
                            if hit is not None:
                                hops, path = hit
                                hits_by_group[grp].append(
                                    f"HOP-{hops:<2d} {rel}:{cur_line} in {fname}: holds {g[1]}({g[3]} @L{g[4]}) -> {path}"
                                )

            # Promote pending multi-line temp guards on `{` or discard on `;`
            if pending_tmp:
                if "{" in stripped[leading_closes:]:
                    for v, grp, acc, gln, keep in pending_tmp:
                        guards.append((depth + 1, v, grp, acc, gln, keep))
                    pending_tmp.clear()
                elif ";" in stripped[leading_closes:]:
                    pending_tmp.clear()

            # Detect new guard bindings / temporary lock headers (supports multi-line headers)
            if not is_single_line_block:
                bound = False
                if "let " in code and "=" in code:
                    let_expr = code
                    let_end_line = cur_line
                    if ";" not in code and "{" not in code:
                        k = offset + 1
                        while k < len(bl) and k <= offset + 3:
                            let_expr = f"{let_expr} {bl[k].strip()}"
                            let_end_line = ln + k
                            if ";" in bl[k] or "{" in bl[k]:
                                break
                            k += 1
                    gm = LET_MUTEX_GUARD_RE.search(let_expr)
                    if gm and gm.group(2) in mutex_ref_accs and gm.group(2) in acc_to_group:
                        acc = gm.group(2)
                        guards.append((depth, gm.group(1), acc_to_group[acc], acc, let_end_line, False))
                        bound = True
                    else:
                        gm = LET_DIRECT_GUARD_RE.search(let_expr)
                        if gm and gm.group(2) in direct_accs and gm.group(2) in acc_to_group:
                            acc = gm.group(2)
                            guards.append((depth, gm.group(1), acc_to_group[acc], acc, let_end_line, False))
                            bound = True
                if not bound and ("let" in code or "match" in code or "for " in code):
                    hdr_expr = code
                    hdr_end_line = cur_line
                    if "{" not in code and ";" not in code and TEMP_HEADER_RE.search(code):
                        k = offset + 1
                        while k < len(bl) and k <= offset + 4:
                            hdr_expr = f"{hdr_expr} {bl[k].strip()}"
                            hdr_end_line = ln + k
                            if "{" in bl[k] or ";" in bl[k]:
                                break
                            k += 1
                    tlocks, has_brace = find_temp_locks_in_header(
                        hdr_expr, acc_to_group, direct_accs, mutex_ref_accs
                    )
                    if tlocks:
                        same_line_brace = "{" in code and ";" not in code.split("{", 1)[0]
                        for v, grp, acc in tlocks:
                            keep_else = v == "<if-let-tmp>"
                            if same_line_brace:
                                guards.append((depth + 1, v, grp, acc, hdr_end_line, keep_else))
                            elif has_brace:
                                pending_tmp.append((v, grp, acc, hdr_end_line, keep_else))

            rest = stripped[leading_closes:]
            for ch in rest:
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                    guards = [g for g in guards if g[0] <= depth]

    return groups, hits_by_group


def run_self_test() -> int:
    import tempfile

    with tempfile.TemporaryDirectory(prefix="megu-lock-nest-selftest-") as tmp:
        root = Path(tmp)
        (root / "src" / "stores").mkdir(parents=True)
        (root / "src" / "stores" / "s.rs").write_text(
            "store_accessors! { Sides, sides_lock;\n"
            "  fn side_a -> a: u32;\n"
            "  fn side_b -> b: u32;\n"
            "}\n",
            encoding="utf-8",
        )
        (root / "src" / "main.rs").write_text(
            "fn bag() -> &'static Mutex<Vec<u32>> { todo!() }\n"
            "fn touch_bag() { let _ = bag().lock_unpoison(); }\n"
            "fn touch_side_b() { let _ = side_b(); }\n"
            "fn bad_let() {\n"
            "  let g = bag().lock_unpoison();\n"
            "  touch_bag();\n"
            "}\n"
            "fn bad_multiline_let() {\n"
            "  let g = bag()\n"
            "    .lock_unpoison();\n"
            "  touch_bag();\n"
            "}\n"
            "fn bad_for() {\n"
            "  for _ in bag().lock_unpoison().iter() {\n"
            "    touch_bag();\n"
            "  }\n"
            "}\n"
            "fn bad_if_let_else() {\n"
            "  if let Some(_) = bag().lock_unpoison().first() {\n"
            "  } else {\n"
            "    touch_bag();\n"
            "  }\n"
            "}\n"
            "fn bad_match() {\n"
            "  match bag().lock_unpoison().first().copied() {\n"
            "    Some(_) => { touch_bag(); }\n"
            "    None => {}\n"
            "  }\n"
            "}\n"
            "fn bad_store_if_let() {\n"
            "  if let Some(_) = side_a()\n"
            "    .copied()\n"
            "  {\n"
            "    touch_side_b();\n"
            "  }\n"
            "}\n"
            "struct Matcher;\n"
            "impl Matcher {\n"
            "  fn matches(self) { touch_bag(); }\n"
            "}\n"
            "fn ok_closure_not_method() {\n"
            "  let _g = bag().lock_unpoison();\n"
            "  let matches = || true;\n"
            "  let _ = matches();\n"
            "}\n"
            "fn ok_bound_before_if_let() {\n"
            "  let v = bag().lock_unpoison().first().copied();\n"
            "  if let Some(_) = v {\n"
            "    touch_bag();\n"
            "  }\n"
            "}\n",
            encoding="utf-8",
        )
        _groups, hits = run_audit(root=root, all_mutexes=True)
        bag_fns = {h.split(" in ")[1].split(":")[0] for h in hits.get("bag", [])}
        side_fns = {h.split(" in ")[1].split(":")[0] for h in hits.get("sides_lock", [])}
        expected_bag = {"bad_let", "bad_multiline_let", "bad_for", "bad_if_let_else", "bad_match"}
        expected_side = {"bad_store_if_let"}
        if bag_fns != expected_bag or side_fns != expected_side:
            print(
                f"lock_nest_audit: self-test FAILED: bag={sorted(bag_fns)} expected={sorted(expected_bag)}; "
                f"sides={sorted(side_fns)} expected={sorted(expected_side)}",
                file=sys.stderr,
            )
            return 1
        print("lock_nest_audit: self-test passed (6 bad shapes caught, 2 clean shapes accepted)")
        return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--max-hops", type=int, default=16, help="Max transitive call depth (default 16)")
    ap.add_argument("--include-tests", action="store_true", help="Also report holds inside #[cfg(test)] functions")
    ap.add_argument("--all-mutexes", action="store_true", help="Scan all standalone &'static Mutex<_> accessors (now default)")
    ap.add_argument("--core-only", action="store_true", help="Scan only store_accessors! + core mutexes (mobs, clients, drops)")
    ap.add_argument("--verbose", action="store_true", help="Print PASS lines for every mutex group")
    ap.add_argument("--self-test", action="store_true", help="Run built-in detector self-tests and exit")
    args = ap.parse_args()

    if args.self_test:
        return run_self_test()

    groups, hits_by_group = run_audit(
        root=ROOT,
        all_mutexes=not args.core_only,
        max_hops=args.max_hops,
        include_tests=args.include_tests,
    )

    total_hits = 0
    total_accs = sum(len(accs) for accs in groups.values())
    for grp in sorted(groups):
        hits = hits_by_group[grp]
        total_hits += len(hits)
        if hits or args.verbose:
            status = "PASS" if not hits else f"FAIL ({len(hits)})"
            print(f"  {grp:<32s} ({len(groups[grp]):2d} accessors): {status}")
            for h in hits:
                print(f"    {h}")

    print(
        f"lock_nest_audit: {'PASS' if total_hits == 0 else 'FAIL'} "
        f"({total_hits} self-deadlock risk(s) across {len(groups)} mutex groups / {total_accs} accessors)"
    )
    return 1 if total_hits else 0


if __name__ == "__main__":
    sys.exit(main())
