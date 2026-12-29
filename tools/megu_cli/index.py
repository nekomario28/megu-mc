"""Sub-second incremental workspace indexer, symbol locator, slicer, and crate-extraction planner."""
from __future__ import annotations

import json
import os
import re
import time
from collections import defaultdict
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent.parent
INDEX_DIR = ROOT / ".megu-index"
INDEX_PATH = INDEX_DIR / "index.json"
INDEX_VERSION = 4

SKIP_DIRS = {"target", ".git", "evidence", ".megu-index", "node_modules", "__pycache__", ".cache", ".build"}

RE_DEF = re.compile(
    r"^\s*(?P<vis>pub(?:\([^)]*\))?\s+)?"
    r"(?:(?:async|unsafe|const|extern(?:\s+\"[^\"]*\")?)\s+)*"
    r"(?P<kind>fn|struct|enum|trait|type|const|static)\s+"
    r"(?P<name>[A-Za-z_][A-Za-z0-9_]*)\b"
)
RE_MOD = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*([;{])")
RE_INCLUDE = re.compile(r'include!\(\s*"([^"]+)"\s*\)')
RE_CRATE_REF = re.compile(r"\bcrate::([A-Za-z_][A-Za-z0-9_]*)")
RE_IDENT = re.compile(r"(?<!\.)\b([A-Za-z_][A-Za-z0-9_]*)\b")
RE_WORLD_WRITE = re.compile(r"\bworld\(\)\.(write\w*|insert\w*|remove\w*|clear\w*|entry)\s*\(")
RE_SET_BLOCK = re.compile(r"\bset_block(?:_dim)?\s*\(")
RE_CFG_TEST = re.compile(r"#\[cfg\((?:test|all\(test)\b")
RE_TEST_ATTR = re.compile(r"#\[(?:tokio::)?test\b")
RE_MUT_ONCELOCK_HINT = re.compile(
    r"\b(?:Mutex|RwLock|Shards|Locked|Store|Stores|StoresRoot|Cache|Caches|Registry|Atomic|RefCell|PortalStates|BandStore|SectionStore)\b"
)

RUST_KEYWORDS = {
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
    "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
    "trait", "true", "type", "unsafe", "use", "where", "while", "u8", "u16", "u32", "u64",
    "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64", "bool",
    "str", "String", "Vec", "Option", "Some", "None", "Result", "Ok", "Err", "Box", "Arc",
    "HashMap", "HashSet", "BTreeMap", "BTreeSet", "Mutex", "RwLock", "OnceLock", "Default",
    "Clone", "Copy", "Debug", "PartialEq", "Eq", "Hash", "Send", "Sync", "Ordering",
    "std", "core", "alloc", "format", "vec", "println", "eprintln", "assert", "assert_eq",
    "assert_ne", "matches", "cfg", "allow", "derive", "inline", "expect", "unwrap",
}


def strip_line_comment(line: str) -> str:
    """Strip // comments and string literal contents for lightweight brace/token scanning."""
    out: list[str] = []
    i, n = 0, len(line)
    in_str = False
    while i < n:
        ch = line[i]
        if in_str:
            if ch == "\\" and i + 1 < n:
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == "/" and i + 1 < n and line[i + 1] == "/":
            break
        if ch == '"':
            in_str = True
            out.append('""')
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def crate_for_rel(rel: str) -> str:
    parts = Path(rel).parts
    if not parts:
        return "megu"
    if parts[0] == "src":
        return "megu"
    if parts[0] == "sdk" and len(parts) > 1:
        return f"sdk/{parts[1]}"
    return parts[0]


def is_test_path(rel: str) -> bool:
    p = rel.replace("\\", "/")
    return (
        "/tests/" in p
        or p.startswith("tests/")
        or p.endswith("_tests.rs")
        or p.endswith("_test.rs")
        or "/test_" in p
        or "/tests_" in p
    )


def scan_rust_file(path: Path, rel: str) -> dict[str, Any]:
    raw = path.read_text(encoding="utf-8", errors="ignore")
    lines = raw.splitlines()
    file_is_test = is_test_path(rel)

    defs: list[dict[str, Any]] = []
    tests: list[dict[str, Any]] = []
    mut_oncelocks: list[dict[str, Any]] = []
    world_writes: list[dict[str, Any]] = []
    includes: list[str] = []
    mods: list[str] = []
    crate_refs: set[str] = set()
    prod_idents: set[str] = set()
    set_block_count = 0

    brace_depth = 0
    cfg_test_depths: list[int] = []
    pending_cfg_test = False
    pending_test_attr = False
    pending_test_fn = False
    mod_stack: list[tuple[str, int]] = []
    open_defs: list[tuple[int, int]] = []  # (defs_idx, target_depth_after_close)

    for lineno, orig in enumerate(lines, 1):
        code = strip_line_comment(orig)
        if not code.strip():
            continue

        # Includes (always scan raw line for string literal)
        for inc in RE_INCLUDE.findall(orig):
            includes.append(inc)

        # Pop closed scopes before processing new declarations if line starts with '}'
        in_cfg_test = file_is_test or bool(cfg_test_depths)

        if RE_CFG_TEST.search(code):
            pending_cfg_test = True
        if RE_TEST_ATTR.search(code):
            pending_test_attr = True
            pending_test_fn = True

        m_mod = RE_MOD.match(code)
        if m_mod:
            mname, delim = m_mod.group(1), m_mod.group(2)
            if delim == ";":
                mods.append(mname)
            else:
                mod_stack.append((mname, brace_depth))

        m_def = RE_DEF.match(code)
        if m_def:
            kind = m_def.group("kind")
            name = m_def.group("name")
            vis = (m_def.group("vis") or "").strip()
            item_is_test = in_cfg_test or pending_cfg_test or pending_test_attr
            entry = {
                "kind": kind,
                "name": name,
                "vis": vis,
                "line": lineno,
                "end_line": lineno,
                "is_test": item_is_test,
            }
            defs.append(entry)
            if "{" in code and code.count("{") > code.count("}"):
                open_defs.append((len(defs) - 1, brace_depth))
            elif ";" not in code and kind in ("fn", "struct", "enum", "trait"):
                open_defs.append((len(defs) - 1, brace_depth))

            if kind == "fn" and pending_test_attr:
                mod_prefix = "::".join(m[0] for m in mod_stack)
                full_test = f"{mod_prefix}::{name}" if mod_prefix else name
                tests.append({"name": full_test, "line": lineno})
            pending_test_attr = False

            if kind == "static" and not item_is_test and "OnceLock<" in orig:
                sig = orig.strip()
                if lineno < len(lines) and "=" not in sig:
                    sig = sig + " " + lines[lineno].strip()
                if RE_MUT_ONCELOCK_HINT.search(sig):
                    mut_oncelocks.append({"name": name, "line": lineno, "sig": sig[:160]})
        elif not (in_cfg_test or pending_cfg_test) and "OnceLock<" in orig and "static " in code:
            m_st = re.search(r"\bstatic\s+([A-Za-z_][A-Za-z0-9_]*)\s*:", code)
            if m_st:
                sig = orig.strip()
                if lineno < len(lines) and "=" not in sig:
                    sig = sig + " " + lines[lineno].strip()
                if RE_MUT_ONCELOCK_HINT.search(sig):
                    mut_oncelocks.append({"name": m_st.group(1), "line": lineno, "sig": sig[:160]})

        if not (in_cfg_test or pending_cfg_test):
            for cr in RE_CRATE_REF.findall(code):
                crate_refs.add(cr)
            for m_ww in RE_WORLD_WRITE.finditer(code):
                world_writes.append({
                    "line": lineno,
                    "method": m_ww.group(1),
                    "text": orig.strip()[:120],
                    "is_test": False,
                })
            set_block_count += len(RE_SET_BLOCK.findall(code))
            if rel.startswith("src/"):
                for ident in RE_IDENT.findall(code):
                    if ident not in RUST_KEYWORDS and len(ident) > 1:
                        prod_idents.add(ident)
        else:
            for m_ww in RE_WORLD_WRITE.finditer(code):
                world_writes.append({
                    "line": lineno,
                    "method": m_ww.group(1),
                    "text": orig.strip()[:120],
                    "is_test": True,
                })

        opens = code.count("{")
        closes = code.count("}")
        if pending_cfg_test:
            if opens > 0:
                if opens > closes:
                    cfg_test_depths.append(brace_depth)
                pending_cfg_test = False
            elif ";" in code and not code.lstrip().startswith("#["):
                pending_cfg_test = False
        if pending_test_fn:
            if opens > 0:
                if opens > closes:
                    cfg_test_depths.append(brace_depth)
                pending_test_fn = False
            elif ";" in code and not code.lstrip().startswith("#["):
                pending_test_fn = False

        brace_depth = max(0, brace_depth + opens - closes)

        while cfg_test_depths and brace_depth <= cfg_test_depths[-1]:
            cfg_test_depths.pop()
        while mod_stack and brace_depth <= mod_stack[-1][1]:
            mod_stack.pop()
        if closes > 0:
            still_open: list[tuple[int, int]] = []
            for d_idx, target_d in open_defs:
                if brace_depth <= target_d:
                    defs[d_idx]["end_line"] = lineno
                else:
                    still_open.append((d_idx, target_d))
            open_defs = still_open

    st = path.stat()
    return {
        "crate": crate_for_rel(rel),
        "loc": len(lines),
        "mtime_ns": st.st_mtime_ns,
        "size": st.st_size,
        "is_test_file": file_is_test,
        "includes": includes,
        "mods": mods,
        "crate_refs": sorted(crate_refs),
        "defs": defs,
        "tests": tests,
        "mut_oncelocks": mut_oncelocks,
        "world_writes": world_writes,
        "set_block_count": set_block_count,
        "prod_idents": sorted(prod_idents) if rel.startswith("src/") else [],
    }


def discover_rust_files() -> list[tuple[Path, str]]:
    found: list[tuple[Path, str]] = []
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        for fn in sorted(filenames):
            if fn.endswith(".rs"):
                full = Path(dirpath) / fn
                rel = full.relative_to(ROOT).as_posix()
                found.append((full, rel))
    return found


def load_or_update_index(rebuild: bool = False) -> tuple[dict[str, Any], dict[str, int | float]]:
    t0 = time.monotonic()
    prev_files: dict[str, Any] = {}
    if not rebuild and INDEX_PATH.exists():
        try:
            old = json.loads(INDEX_PATH.read_text(encoding="utf-8"))
            if old.get("version") == INDEX_VERSION:
                prev_files = old.get("files", {})
        except Exception:
            prev_files = {}

    disk_files = discover_rust_files()
    new_files: dict[str, Any] = {}
    reused = 0
    scanned = 0
    for full, rel in disk_files:
        st = full.stat()
        old = prev_files.get(rel)
        if old and old.get("mtime_ns") == st.st_mtime_ns and old.get("size") == st.st_size:
            new_files[rel] = old
            reused += 1
        else:
            new_files[rel] = scan_rust_file(full, rel)
            scanned += 1

    data = {"version": INDEX_VERSION, "files": new_files}
    if scanned > 0 or len(new_files) != len(prev_files) or not INDEX_PATH.exists():
        INDEX_DIR.mkdir(parents=True, exist_ok=True)
        tmp = INDEX_PATH.with_suffix(".tmp")
        tmp.write_text(json.dumps(data, separators=(",", ":")), encoding="utf-8")
        tmp.replace(INDEX_PATH)

    dt = time.monotonic() - t0
    stats = {"total": len(new_files), "scanned": scanned, "reused": reused, "elapsed_s": round(dt, 3)}
    return data, stats


def locate_symbols(idx: dict[str, Any], query: str, kind: str | None = None, prod_only: bool = False, limit: int = 25) -> list[str]:
    q_low = query.lower()
    exact: list[tuple[str, dict[str, Any]]] = []
    partial: list[tuple[str, dict[str, Any]]] = []
    for rel, meta in sorted(idx["files"].items()):
        if prod_only and meta["is_test_file"]:
            continue
        for d in meta["defs"]:
            if prod_only and d["is_test"]:
                continue
            if kind and d["kind"] != kind:
                continue
            n_low = d["name"].lower()
            if n_low == q_low:
                exact.append((rel, d))
            elif q_low in n_low:
                partial.append((rel, d))
        if kind in (None, "test") and not prod_only:
            for t in meta["tests"]:
                if q_low in t["name"].lower():
                    partial.append((rel, {"kind": "test", "name": t["name"], "line": t["line"], "end_line": t["line"], "is_test": True, "vis": ""}))

    hits = exact + [p for p in partial if p not in exact]
    lines = [f"locate '{query}': {len(hits)} hit(s) (showing <= {limit})"]
    for rel, d in hits[:limit]:
        tag = " [test]" if d["is_test"] else ""
        span = f"L{d['line']}-{d['end_line']}" if d["end_line"] > d["line"] else f"L{d['line']}"
        lines.append(f"  {d['kind']:6s} {d['name']}  @ {rel}:{span}{tag}")

    # For exact single production symbol in src/, also report callers across src/
    if len(exact) == 1 and exact[0][0].startswith("src/"):
        owner_rel, sym = exact[0]
        sname = sym["name"]
        callers = [
            r for r, m in sorted(idx["files"].items())
            if r.startswith("src/") and r != owner_rel and not m["is_test_file"]
            and sname in m.get("prod_idents", [])
        ]
        lines.append(f"  callers in prod src/ ({len(callers)} files): {', '.join(callers[:10])}")
    return lines


def slice_target(idx: dict[str, Any], spec: str, max_lines: int = 120) -> tuple[int, str]:
    """Slice exact item by `file:symbol` or `file:line` using the precomputed brace spans."""
    if ":" not in spec:
        return 1, f"slice expects <rel_path>:<symbol_or_line>, got: {spec}"
    rel, target = spec.rsplit(":", 1)
    rel = rel.lstrip("./")
    meta = idx["files"].get(rel)
    if not meta:
        # Allow basename match
        matches = [r for r in idx["files"] if r.endswith("/" + rel) or r == rel]
        if len(matches) == 1:
            rel = matches[0]
            meta = idx["files"][rel]
        else:
            return 1, f"file not found in index: {rel} (matches={matches[:5]})"

    file_lines = (ROOT / rel).read_text(encoding="utf-8", errors="ignore").splitlines()
    start = end = None
    if target.isdigit():
        ln = int(target)
        for d in meta["defs"]:
            if d["line"] <= ln <= max(d["end_line"], d["line"]):
                start, end = d["line"], d["end_line"]
                break
        if start is None:
            start = max(1, ln - 10)
            end = min(len(file_lines), ln + 25)
    else:
        for d in meta["defs"]:
            if d["name"] == target:
                start, end = d["line"], d["end_line"]
                break
        if start is None:
            return 1, f"symbol '{target}' not found in {rel}"

    if end - start + 1 > max_lines:
        end = start + max_lines - 1
        trunc = f" (truncated to {max_lines} lines)"
    else:
        trunc = ""
    out = [f"=== {rel}:{start}-{end}{trunc} ==="]
    for i in range(start, min(end, len(file_lines)) + 1):
        out.append(f"{i:5d}: {file_lines[i - 1]}")
    return 0, "\n".join(out)


def compute_extract_plan(idx: dict[str, Any], target: str | None = None, top_n: int = 15) -> list[str]:
    """Compute real symbol-coupling extraction readiness across non-test src/ files."""
    src_files = {
        r: m for r, m in idx["files"].items()
        if r.startswith("src/") and not m["is_test_file"]
    }
    # Map each prod top-level symbol name -> set of defining src/ files
    sym_owners: dict[str, set[str]] = defaultdict(set)
    file_defs: dict[str, set[str]] = {}
    for rel, m in src_files.items():
        names = {
            d["name"] for d in m["defs"]
            if not d["is_test"] and len(d["name"]) > 2 and d["name"] not in ("new", "default", "from", "fmt", "drop", "clone", "deref", "eq", "hash", "cmp", "partial_cmp", "index", "get", "set", "len", "is_empty", "clear", "tick", "run", "main")
        }
        file_defs[rel] = names
        for n in names:
            sym_owners[n].add(rel)

    # Unique-owner symbols give crisp dependency edges
    unique_owner = {n: next(iter(owners)) for n, owners in sym_owners.items() if len(owners) == 1}

    def analyze_subset(subset: set[str]) -> tuple[int, list[str], list[str]]:
        loc = sum(src_files[r]["loc"] for r in subset)
        owned_syms: set[str] = set()
        used_idents: set[str] = set()
        for r in subset:
            owned_syms |= file_defs[r]
            used_idents |= set(src_files[r].get("prod_idents", []))
        # Outgoing: symbols owned uniquely outside `subset` that `subset` references
        out_syms = sorted(
            s for s in used_idents
            if s in unique_owner and unique_owner[s] not in subset
        )
        # Incoming: symbols owned uniquely inside `subset` referenced by outside `src/`
        outside_idents: set[str] = set()
        for r, m in src_files.items():
            if r not in subset:
                outside_idents |= set(m.get("prod_idents", []))
        in_syms = sorted(
            s for s in owned_syms
            if s in unique_owner and unique_owner[s] in subset and s in outside_idents
        )
        return loc, out_syms, in_syms

    if target:
        t = target.rstrip("/")
        if t in src_files:
            subset = {t}
        else:
            prefix = t if t.endswith("/") else t + "/"
            subset = {r for r in src_files if r.startswith(prefix) or r == t}
        if not subset:
            return [f"extract-plan: no non-test src/ files match '{target}'"]
        loc, out_syms, in_syms = analyze_subset(subset)
        out_by_file: dict[str, list[str]] = defaultdict(list)
        for s in out_syms:
            out_by_file[unique_owner[s]].append(s)
        lines = [
            f"=== EXTRACT PLAN: {target} ({len(subset)} files, {loc:,} LOC) ===",
            f"  outgoing deps on rest of src/: {len(out_syms)} unique symbols across {len(out_by_file)} files",
            f"  incoming callers from src/:    {len(in_syms)} symbols exported",
            "  Top outgoing dependency files:",
        ]
        for of, syms in sorted(out_by_file.items(), key=lambda kv: -len(kv[1]))[:10]:
            lines.append(f"    {of} ({len(syms)}): {', '.join(syms[:8])}")
        lines.append(f"  Sample incoming exports ({len(in_syms)}): {', '.join(in_syms[:15])}")
        return lines

    rows: list[tuple[float, int, int, int, str]] = []
    for rel in sorted(src_files):
        if rel == "src/main.rs":
            continue
        loc, out_syms, in_syms = analyze_subset({rel})
        if loc < 250:
            continue
        ratio = loc / (1.0 + len(out_syms) + len(in_syms))
        rows.append((ratio, loc, len(out_syms), len(in_syms), rel))
    rows.sort(reverse=True)
    lines = [f"=== TOP {top_n} CRATE-EXTRACTION CANDIDATES (ranked by LOC / coupling) ==="]
    lines.append(f"  {'SCORE':>6s}  {'LOC':>6s}  {'OUT':>4s}  {'IN':>4s}  FILE")
    for score, loc, n_out, n_in, rel in rows[:top_n]:
        lines.append(f"  {score:6.1f}  {loc:6,d}  {n_out:4d}  {n_in:4d}  {rel}")
    return lines
