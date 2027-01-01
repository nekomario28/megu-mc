# SPDX-License-Identifier: LGPL-3.0-or-later
"""Ultra-low-quota batch editor, signature introspector, context bundler, and compact git status.

Designed to minimize agent context/turn consumption:
- `tools/megu patch`  : Atomic multi-file / symbol-scoped batch editor with alias tolerance,
                        smart near-match hints, auto-stash/resume (`--fix-op`), syntax check,
                        and optional 1-turn `--check <crate>` with auto-extracted definition spans.
- `tools/megu sig`    : 1-line-per-symbol signature introspector for `.rs`, `.py`, `.java`, `.json`.
- `tools/megu bundle` : Fair-budgeted multi-target context pack (never truncates).
- `tools/megu ctx`    : Legacy alias/wrapper for budgeted slices + Vanilla refs + grep.
- `tools/megu status` : <=15-line grouped working-tree summary (even with 200+ dirty files).
"""
from __future__ import annotations

import ast
import difflib
import json
import re
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

from .cargo_ops import cargo_env, count_json_errors, count_json_warnings, run_cargo_offline
from .index import ROOT, load_or_update_index, slice_target

PATCH_STASH_PATH = Path("/data/tmp/megu-patch-stash.json")


def _resolve_repo_path(rel: str) -> Path:
    p = Path(rel)
    full = p.resolve() if p.is_absolute() else (ROOT / p).resolve()
    try:
        full.relative_to(ROOT.resolve())
    except ValueError as exc:
        raise ValueError(f"path escapes repository root: {rel}") from exc
    return full


def _syntax_check(path: Path, text: str) -> str | None:
    """Fast parse-only syntax check (<30ms). Returns error string or None."""
    suf = path.suffix.lower()
    if suf == ".py":
        try:
            compile(text, str(path), "exec")
            return None
        except SyntaxError as exc:
            return f"py syntax error L{exc.lineno}: {exc.msg}"
    if suf == ".json":
        try:
            json.loads(text)
            return None
        except json.JSONDecodeError as exc:
            return f"json syntax error L{exc.lineno}: {exc.msg}"
    if suf == ".rs":
        try:
            proc = subprocess.run(
                ["rustfmt", "--edition", "2021", "--emit", "stdout"],
                input=text,
                text=True,
                capture_output=True,
                check=False,
                timeout=10,
            )
        except FileNotFoundError:
            return None
        except subprocess.TimeoutExpired:
            return "rustfmt parse timeout"
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout).strip().splitlines()
            return "rust parse error: " + (err[0] if err else f"rc={proc.returncode}")
    return None


def _find_rust_symbol_span(lines: list[str], symbol: str) -> tuple[int, int] | None:
    """Locate 0-based [start, end) line span of a brace-bounded Rust item."""
    # Support `Type::method` by matching the trailing identifier if bare not found.
    sym_name = symbol.rsplit("::", 1)[-1]
    pat = re.compile(
        rf"^\s*(?:pub(?:\([^)]*\))?\s+)?"
        rf"(?:(?:async|unsafe|const|extern(?:\s+\"[^\"]*\")?)\s+)*"
        rf"(?:fn|struct|enum|trait|type|const|static|mod)\s+{re.escape(sym_name)}\b"
    )
    start = None
    for idx, line in enumerate(lines):
        if pat.match(line):
            start = idx
            break
    if start is None:
        return None
    attr_start = start
    while attr_start > 0:
        prev = lines[attr_start - 1].strip()
        if prev.startswith("#[") or prev.startswith("///"):
            attr_start -= 1
        else:
            break
    depth = 0
    seen_open = False
    for idx in range(start, len(lines)):
        line = lines[idx]
        for ch in line:
            if ch == "{":
                depth += 1
                seen_open = True
            elif ch == "}":
                depth -= 1
        if seen_open and depth <= 0:
            return attr_start, idx + 1
        if not seen_open and line.rstrip().endswith(";"):
            return attr_start, idx + 1
    return None


def _find_symbol_span(path: Path, text: str, symbol: str) -> tuple[int, int] | None:
    """Locate 0-based [start, end) line span of a symbol in Rust, Python, or Java."""
    lines = text.splitlines(keepends=True)
    suf = path.suffix.lower()
    if suf == ".rs":
        return _find_rust_symbol_span(lines, symbol)
    if suf == ".py":
        try:
            tree = ast.parse(text)
        except SyntaxError:
            return None
        parts = symbol.split(".")
        target_cls = parts[0] if len(parts) == 2 else None
        target_fn = parts[-1]
        for node in ast.walk(tree):
            if target_cls and isinstance(node, ast.ClassDef) and node.name == target_cls:
                for child in node.body:
                    if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)) and child.name == target_fn:
                        return child.lineno - 1, (child.end_lineno or child.lineno)
            elif not target_cls and isinstance(node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)):
                if node.name == target_fn:
                    return node.lineno - 1, (node.end_lineno or node.lineno)
        return None
    # Java / C-like fallback
    sym_name = symbol.rsplit(".", 1)[-1]
    pat = re.compile(rf"\b{re.escape(sym_name)}\s*\(")
    for idx, line in enumerate(lines):
        if pat.search(line) and "{" in line:
            depth = 0
            seen = False
            for j in range(idx, len(lines)):
                for ch in lines[j]:
                    if ch == "{":
                        depth += 1
                        seen = True
                    elif ch == "}":
                        depth -= 1
                if seen and depth <= 0:
                    return idx, j + 1
    return None


def _line_of_offset(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


def _find_all_offsets(haystack: str, needle: str, start: int = 0, end: int | None = None) -> list[int]:
    if end is None:
        end = len(haystack)
    out: list[int] = []
    pos = start
    while True:
        idx = haystack.find(needle, pos, end)
        if idx < 0:
            break
        out.append(idx)
        pos = idx + max(1, len(needle))
    return out


def _closest_block_hint(text: str, target: str, *, base_line: int = 1) -> str:
    """Return a compact hint showing the closest matching block with exact line numbers."""
    src_lines = text.splitlines()
    t_lines = [l for l in target.splitlines() if l.strip()]
    if not src_lines or not t_lines:
        return ""
    win = max(1, min(len(target.splitlines()), 12))
    first_nonempty = t_lines[0].strip()
    # Candidate anchors: lines with high similarity to the first or middle non-empty target line
    probe = t_lines[0].strip()
    scored_starts: list[tuple[float, int]] = []
    for i, ln in enumerate(src_lines):
        s = ln.strip()
        if not s:
            continue
        if probe in s or s in probe:
            r = 0.95
        else:
            r = difflib.SequenceMatcher(None, probe, s).ratio()
        if r >= 0.45:
            scored_starts.append((r, i))
    if not scored_starts and len(t_lines) > 1:
        probe2 = t_lines[len(t_lines) // 2].strip()
        for i, ln in enumerate(src_lines):
            r = difflib.SequenceMatcher(None, probe2, ln.strip()).ratio()
            if r >= 0.45:
                scored_starts.append((r, max(0, i - len(t_lines) // 2)))
    if not scored_starts:
        return f" (no line similar to {first_nonempty[:48]!r})"

    scored_starts.sort(key=lambda kv: kv[0], reverse=True)
    best_score = -1.0
    best_i = scored_starts[0][1]
    target_norm = "\n".join(l.strip() for l in target.splitlines())
    for _, i in scored_starts[:25]:
        chunk = "\n".join(l.strip() for l in src_lines[i : i + win])
        sc = difflib.SequenceMatcher(None, target_norm, chunk).ratio()
        if sc > best_score:
            best_score = sc
            best_i = i

    lo = max(0, best_i - 1)
    hi = min(len(src_lines), best_i + min(win + 2, 8))
    preview = "\n".join(f"      {base_line + k:5d} | {src_lines[k]}" for k in range(lo, hi))
    return f"\n    closest match (sim={best_score:.2f} near L{base_line + best_i}):\n{preview}"


def _normalize_op(raw: dict[str, Any]) -> dict[str, Any]:
    """Accept common agent key aliases so schema slips never waste a turn."""
    op = dict(raw)
    if "file" not in op and "path" in op:
        op["file"] = op["path"]
    if "old" not in op:
        for alias in ("target", "find", "search"):
            if alias in op:
                op["old"] = op[alias]
                break
    if "new" not in op:
        for alias in ("replacement", "replace"):
            if alias in op:
                op["new"] = op[alias]
                break
    if "text" not in op and "insert" in op:
        op["text"] = op["insert"]
    if "anchor" not in op and op.get("op") in ("insert_after", "insert_before") and "old" in op:
        op["anchor"] = op["old"]
    return op


def _resolve_single_offset(
    cur: str,
    offsets: list[int],
    op: dict[str, Any],
    *,
    rel: str,
    idx: int,
) -> tuple[int | None, str | None]:
    if len(offsets) == 1:
        return offsets[0], None
    occ = op.get("occurrence")
    if occ is not None:
        if occ == "first":
            return offsets[0], None
        if occ == "last":
            return offsets[-1], None
        try:
            k = int(occ)
        except (TypeError, ValueError):
            return None, f"op[{idx}] {rel}: invalid occurrence={occ!r}"
        if 1 <= k <= len(offsets):
            return offsets[k - 1], None
        return None, f"op[{idx}] {rel}: occurrence={k} out of range (matched {len(offsets)} times)"
    near = op.get("near_line")
    if near is not None:
        near_i = int(near)
        best = min(offsets, key=lambda o: abs(_line_of_offset(cur, o) - near_i))
        return best, None
    lines_preview = ", ".join(f"L{_line_of_offset(cur, o)}" for o in offsets[:6])
    return (
        None,
        f"op[{idx}] {rel}: matched {len(offsets)} times at [{lines_preview}] "
        f"(pass in_symbol, near_line, occurrence=1..{len(offsets)}, or all=true)",
    )


def apply_patch_ops(
    raw_ops: list[dict[str, Any]],
    *,
    dry_run: bool = False,
    check_syntax: bool = True,
    show_diff: bool = False,
    stash_on_fail: bool = True,
) -> tuple[int, list[str]]:
    """Atomically validate and apply batch patch ops across one or more files."""
    if not raw_ops:
        return 2, ["patch: empty ops list"]

    ops = [_normalize_op(o) for o in raw_ops]
    buffers: dict[Path, str] = {}
    originals: dict[Path, str | None] = {}
    errors: list[str] = []

    def get_buf(path: Path) -> str:
        if path not in buffers:
            if path.is_file():
                txt = path.read_text(encoding="utf-8")
                buffers[path] = txt
                originals[path] = txt
            else:
                buffers[path] = ""
                originals[path] = None
        return buffers[path]

    def scoped_bounds(path: Path, cur: str, op: dict[str, Any], idx: int, rel: str) -> tuple[int, int, int] | None:
        """Return (byte_start, byte_end, base_line_1idx) for optional `in_symbol` scope."""
        sym = op.get("in_symbol")
        if not sym:
            return 0, len(cur), 1
        span = _find_symbol_span(path, cur, str(sym))
        if span is None:
            errors.append(f"op[{idx}] {rel}: in_symbol '{sym}' not found")
            return None
        lines = cur.splitlines(keepends=True)
        s_off = sum(len(l) for l in lines[: span[0]])
        e_off = sum(len(l) for l in lines[: span[1]])
        return s_off, e_off, span[0] + 1

    for i, op in enumerate(ops):
        kind = op.get("op", "replace")
        rel = op.get("file")
        if not rel:
            errors.append(f"op[{i}]: missing 'file'")
            continue
        try:
            path = _resolve_repo_path(rel)
        except ValueError as exc:
            errors.append(f"op[{i}]: {exc}")
            continue

        if kind == "write":
            if path.exists() and not op.get("overwrite", True) and path not in buffers:
                errors.append(f"op[{i}] {rel}: file exists and overwrite=false")
                continue
            get_buf(path)
            buffers[path] = str(op.get("content", ""))
            continue

        if not path.is_file() and path not in buffers:
            errors.append(f"op[{i}] {rel}: file not found")
            continue
        cur = get_buf(path)

        if kind == "replace":
            old = op.get("old")
            new = op.get("new", "")
            if not isinstance(old, str) or old == "":
                errors.append(f"op[{i}] {rel}: 'old' must be non-empty string")
                continue
            bounds = scoped_bounds(path, cur, op, i, rel)
            if bounds is None:
                continue
            s_off, e_off, base_ln = bounds
            offsets = _find_all_offsets(cur, old, s_off, e_off)
            if not offsets:
                hint = _closest_block_hint(cur[s_off:e_off], old, base_line=base_ln)
                errors.append(f"op[{i}] {rel}: target not found{hint}")
                continue
            if op.get("all", False):
                sub = cur[s_off:e_off].replace(old, new)
                buffers[path] = cur[:s_off] + sub + cur[e_off:]
            else:
                off, err = _resolve_single_offset(cur, offsets, op, rel=rel, idx=i)
                if err is not None or off is None:
                    errors.append(err or f"op[{i}] {rel}: ambiguous match")
                    continue
                buffers[path] = cur[:off] + new + cur[off + len(old) :]
        elif kind in ("insert_after", "insert_before"):
            anchor = op.get("anchor")
            text = op.get("text", "")
            if not isinstance(anchor, str) or anchor == "":
                errors.append(f"op[{i}] {rel}: 'anchor' must be non-empty string")
                continue
            bounds = scoped_bounds(path, cur, op, i, rel)
            if bounds is None:
                continue
            s_off, e_off, base_ln = bounds
            offsets = _find_all_offsets(cur, anchor, s_off, e_off)
            if not offsets:
                hint = _closest_block_hint(cur[s_off:e_off], anchor, base_line=base_ln)
                errors.append(f"op[{i}] {rel}: anchor not found{hint}")
                continue
            off, err = _resolve_single_offset(cur, offsets, op, rel=rel, idx=i)
            if err is not None or off is None:
                errors.append(err or f"op[{i}] {rel}: ambiguous anchor")
                continue
            repl = (anchor + text) if kind == "insert_after" else (text + anchor)
            buffers[path] = cur[:off] + repl + cur[off + len(anchor) :]
        elif kind == "replace_symbol":
            sym = op.get("symbol")
            new = op.get("new", "")
            if not sym:
                errors.append(f"op[{i}] {rel}: missing 'symbol'")
                continue
            span = _find_symbol_span(path, cur, str(sym))
            if span is None:
                errors.append(f"op[{i}] {rel}: symbol '{sym}' not found")
                continue
            lines = cur.splitlines(keepends=True)
            s, e = span
            new_body = new if (new == "" or new.endswith("\n")) else (new + "\n")
            buffers[path] = "".join(lines[:s]) + new_body + "".join(lines[e:])
        elif kind == "replace_lines":
            start = int(op.get("start", 0))
            end = int(op.get("end", 0))
            new = op.get("new", "")
            lines = cur.splitlines(keepends=True)
            if start < 1 or end < start or end > len(lines):
                errors.append(f"op[{i}] {rel}: invalid line range {start}..={end} (len={len(lines)})")
                continue
            new_body = new if (new == "" or new.endswith("\n")) else (new + "\n")
            buffers[path] = "".join(lines[: start - 1]) + new_body + "".join(lines[end:])
        else:
            errors.append(f"op[{i}] {rel}: unknown op '{kind}'")

    if errors:
        if stash_on_fail and len(ops) > 1:
            PATCH_STASH_PATH.parent.mkdir(parents=True, exist_ok=True)
            PATCH_STASH_PATH.write_text(json.dumps({"ops": ops}, indent=2, ensure_ascii=False), encoding="utf-8")
            errors.append(f"stashed {len(ops)} ops to {PATCH_STASH_PATH} -> retry only failed op via: tools/megu patch --fix-op <idx>")
        return 1, ["FAIL patch (0 files written):"] + [f"  - {e}" for e in errors]

    if check_syntax:
        for path, text in buffers.items():
            err = _syntax_check(path, text)
            if err:
                rel = path.relative_to(ROOT).as_posix()
                errors.append(f"{rel}: {err}")
        if errors:
            if stash_on_fail and len(ops) > 1:
                PATCH_STASH_PATH.parent.mkdir(parents=True, exist_ok=True)
                PATCH_STASH_PATH.write_text(json.dumps({"ops": ops}, indent=2, ensure_ascii=False), encoding="utf-8")
                errors.append(f"stashed {len(ops)} ops -> retry via: tools/megu patch --fix-op <idx>")
            return 1, ["FAIL patch syntax check (0 files written):"] + [f"  - {e}" for e in errors]

    summaries: list[str] = []
    diffs: list[str] = []
    total_ins = 0
    total_del = 0
    for path, new_text in buffers.items():
        rel = path.relative_to(ROOT).as_posix()
        old_text = originals[path] or ""
        old_lines = old_text.splitlines()
        new_lines = new_text.splitlines()
        diff_lines = list(
            difflib.unified_diff(old_lines, new_lines, fromfile=f"a/{rel}", tofile=f"b/{rel}", lineterm="", n=2)
        )
        ins = sum(1 for l in diff_lines if l.startswith("+") and not l.startswith("+++"))
        dels = sum(1 for l in diff_lines if l.startswith("-") and not l.startswith("---"))
        total_ins += ins
        total_del += dels
        summaries.append(f"{rel} (+{ins}/-{dels})")
        if show_diff and diff_lines:
            diffs.extend(diff_lines)
        if not dry_run:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(new_text, encoding="utf-8")

    mode = "DRY-RUN" if dry_run else "OK"
    chk = "syntax OK" if check_syntax else "no-check"
    out = [f"{mode} patch: {len(buffers)} file(s) (+{total_ins}/-{total_del}) [{chk}]: " + ", ".join(summaries)]
    if diffs:
        out.extend(diffs[:120])
        if len(diffs) > 120:
            out.append(f"... ({len(diffs) - 120} diff lines truncated)")
    return 0, out


def check_crate_with_def_context(crate: str, *, profile: str = "dev-iter", max_errs: int = 4) -> tuple[int, list[str]]:
    """Run cargo check JSON and auto-attach referenced definition spans on error (saves 1-2 turns)."""
    cmd = ["cargo", "check", "--profile", profile, "--offline", "-p", crate, "--tests", "--message-format=json"]
    rc, raw, dt = run_cargo_offline(cmd, timeout_s=240, env=cargo_env())
    errs = count_json_errors(raw)
    warns = count_json_warnings(raw)
    if rc == 0 and errs == 0 and warns == 0:
        return 0, [f"CHECK [{crate}] ({profile}): OK 0 warn ({dt:.1f}s)"]

    out = [f"CHECK [{crate}] ({profile}): FAIL rc={rc} errs={errs} warns={warns} ({dt:.1f}s)"]
    seen_defs: set[tuple[str, int]] = set()
    shown = 0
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
        if errs > 0 and lvl != "error":
            continue
        if errs == 0 and lvl != "warning":
            continue
        if shown >= max_errs:
            continue
        shown += 1
        rendered = str(msg.get("rendered", "")).strip()
        if rendered:
            out.extend(rendered.splitlines()[:14])
        # Auto-extract referenced definitions from child notes (e.g. `method defined here`)
        for child in msg.get("children", []):
            for sp in child.get("spans", []):
                fname = sp.get("file_name")
                lstart = sp.get("line_start")
                if not fname or not lstart:
                    continue
                key = (fname, int(lstart))
                if key in seen_defs:
                    continue
                seen_defs.add(key)
                p = ROOT / fname
                if p.is_file():
                    flines = p.read_text(encoding="utf-8", errors="replace").splitlines()
                    lo = max(1, int(lstart) - 2)
                    hi = min(len(flines), int(lstart) + 4)
                    out.append(f"  [def-context] {fname}:{lo}-{hi}:")
                    for ln in range(lo, hi + 1):
                        out.append(f"    {ln:5d} | {flines[ln - 1]}")
    return 1, out


def _extract_diag_causes(raw_json: str, limit: int = 5) -> list[str]:
    causes: list[str] = []
    for line in raw_json.splitlines():
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("reason") != "compiler-message":
            continue
        msg = obj.get("message", {})
        lvl = str(msg.get("level", "")).upper()
        if lvl not in ("ERROR", "WARNING"):
            continue
        spans = msg.get("spans") or []
        loc = "unknown:1"
        for sp in spans:
            if sp.get("is_primary"):
                loc = f"{sp.get('file_name', 'unknown')}:{sp.get('line_start', 1)}"
                break
        else:
            if spans:
                loc = f"{spans[0].get('file_name', 'unknown')}:{spans[0].get('line_start', 1)}"
        text = str(msg.get("message", "")).strip()[:85]
        causes.append(f"  [{lvl[:4]}] {loc}: {text}")
        if len(causes) >= limit:
            break
    return causes


def run_patch_loop(
    touched_files: list[str],
    *,
    explicit_crates: list[str] | None = None,
    profile: str = "dev-iter",
    auto_fix: bool = False,
    run_tests: bool = False,
) -> tuple[int, list[str]]:
    """Closed 1-turn inner loop: check minimal affected crates/scripts -> optional autofix -> targeted tests.

    Guaranteed <=25 lines compact output, delta vs previous run, top causes with file:line.
    """
    from datetime import datetime, timezone
    from .autofix import apply_machine_applicable_from_json, compute_test_map
    from .index import crate_for_rel, load_or_update_index
    from .ledger import BASELINES_DIR, RUNS_DIR

    latest_path = BASELINES_DIR / "patch_loop_latest.json"
    prev: dict[str, Any] | None = None
    if latest_path.exists():
        try:
            prev = json.loads(latest_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            prev = None

    rs_files = [f for f in touched_files if f.endswith(".rs")]
    py_files = [f for f in touched_files if f.endswith(".py")]
    json_files = [f for f in touched_files if f.endswith(".json")]

    crates: list[str] = list(explicit_crates or [])
    filters: list[str] = []
    if rs_files and not crates:
        idx, _ = load_or_update_index(rebuild=False)
        tmap = compute_test_map(idx, rs_files)
        if isinstance(tmap, dict):
            crates = list(tmap.get("crates") or [])
            filters = list(tmap.get("filters") or [])
        if not crates:
            crates = sorted({crate_for_rel(f) for f in rs_files})

    total_errs = 0
    total_warns = 0
    autofixed = 0
    tests_run = 0
    tests_failed = 0
    causes: list[str] = []
    steps_summary: list[str] = []

    # 1. Validate Python/JSON files fast (0 cargo)
    for rel in py_files:
        p = ROOT / rel
        if p.is_file():
            err = _syntax_check(p, p.read_text(encoding="utf-8", errors="replace"))
            if err:
                total_errs += 1
                causes.append(f"  [PY]   {rel}:1: {err[:85]}")
    for rel in json_files:
        p = ROOT / rel
        if p.is_file():
            err = _syntax_check(p, p.read_text(encoding="utf-8", errors="replace"))
            if err:
                total_errs += 1
                causes.append(f"  [JSON] {rel}:1: {err[:85]}")
    if py_files or json_files:
        steps_summary.append(f"syntax({len(py_files)}py/{len(json_files)}json): {'OK' if total_errs == 0 else 'FAIL'}")

    # 2. Check minimal Rust crates
    for crate in crates:
        cmd = ["cargo", "check", "--profile", profile, "--offline", "-p", crate, "--tests", "--message-format=json"]
        rc, raw, dt = run_cargo_offline(cmd, timeout_s=240, env=cargo_env())
        errs = count_json_errors(raw)
        warns = count_json_warnings(raw)
        if auto_fix and (errs > 0 or warns > 0):
            res = apply_machine_applicable_from_json(raw, ROOT, apply=True)
            applied = int(res.get("applied", 0)) if isinstance(res, dict) else 0
            if applied > 0:
                autofixed += applied
                rc, raw, dt = run_cargo_offline(cmd, timeout_s=240, env=cargo_env())
                errs = count_json_errors(raw)
                warns = count_json_warnings(raw)
        total_errs += errs + (1 if rc != 0 and errs == 0 else 0)
        total_warns += warns
        st = "OK" if (rc == 0 and errs == 0 and warns == 0) else "FAIL"
        steps_summary.append(f"check[{crate}]({profile}): {st} err={errs} warn={warns} ({dt:.1f}s)")
        if st != "OK":
            causes.extend(_extract_diag_causes(raw, limit=5))

    # 3. Targeted tests when check succeeded
    if run_tests and total_errs == 0:
        if any(f.startswith("tools/megu_cli/") for f in py_files):
            tests_run += 1
            p = subprocess.run(
                [sys.executable, "-m", "tools.megu_cli.self_test"],
                cwd=ROOT,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                timeout=60,
            )
            if p.returncode != 0:
                tests_failed += 1
                total_errs += 1
                tail = (p.stdout.splitlines() or ["self_test failed"])[-1][:85]
                causes.append(f"  [TEST] tools/megu_cli/self_test.py:1: {tail}")
            steps_summary.append(f"test[megu_cli]: {'PASS' if p.returncode == 0 else 'FAIL'}")
        for crate in crates[:2]:
            tests_run += 1
            tcmd = ["cargo", "test", "--profile", profile, "--offline", "-p", crate, "--", "--quiet"]
            if filters and crate == crates[0]:
                tcmd = ["cargo", "test", "--profile", profile, "--offline", "-p", crate, filters[0], "--", "--quiet"]
            trc, tout, tdt = run_cargo_offline(tcmd, timeout_s=240, env=cargo_env())
            if trc != 0:
                tests_failed += 1
                total_errs += 1
                fail_line = next((l.strip() for l in tout.splitlines() if "FAILED" in l or "panicked at" in l), "cargo test failed")
                causes.append(f"  [TEST] {crate}/src/lib.rs:1: {fail_line[:85]}")
            steps_summary.append(f"test[{crate}]: {'PASS' if trc == 0 else 'FAIL'} ({tdt:.1f}s)")

    ok = total_errs == 0 and total_warns == 0 and tests_failed == 0
    rec = {
        "schema": "megu-patch-loop/1",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "ok": ok,
        "touched_files": touched_files,
        "crates": crates,
        "errors": total_errs,
        "warnings": total_warns,
        "autofixed": autofixed,
        "tests_run": tests_run,
        "tests_failed": tests_failed,
        "steps": steps_summary,
        "causes": causes,
    }
    RUNS_DIR.mkdir(parents=True, exist_ok=True)
    BASELINES_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_file = RUNS_DIR / f"patch-loop-{stamp}.json"
    run_file.write_text(json.dumps(rec, indent=2), encoding="utf-8")
    latest_path.write_text(json.dumps(rec, indent=2), encoding="utf-8")

    if prev and isinstance(prev.get("errors"), int):
        de = total_errs - int(prev["errors"])
        dw = total_warns - int(prev.get("warnings", 0))
        d_str = f"Δerr={de:+d} Δwarn={dw:+d}"
    else:
        d_str = "Δ=first"

    out = [
        f"MEGU PATCH-LOOP {'PASS' if ok else 'FAIL'} | files={len(touched_files)} crates={len(crates)} err={total_errs} warn={total_warns} fix={autofixed} tests={tests_run - tests_failed}/{tests_run} | {d_str}",
        f"artifact: {run_file.relative_to(ROOT)}",
    ]
    for s in steps_summary[:8]:
        out.append(f"  {s}")
    if causes:
        out.append("TOP CAUSES (file:line):")
        budget = max(1, 25 - len(out))
        out.extend(causes[:budget])
    return (0 if ok else 1), out[:25]


def run_patch_cli(args: Any) -> int:
    if getattr(args, "fix_op", None) is not None:
        if not PATCH_STASH_PATH.is_file():
            print(f"patch --fix-op: no stash found at {PATCH_STASH_PATH}", file=sys.stderr)
            return 2
        stashed = json.loads(PATCH_STASH_PATH.read_text(encoding="utf-8"))
        ops = stashed["ops"] if isinstance(stashed, dict) else stashed
        raw = Path(args.spec).read_text(encoding="utf-8") if args.spec else sys.stdin.read()
        if not raw.strip():
            print("patch --fix-op: provide replacement op JSON on stdin or --spec", file=sys.stderr)
            return 2
        rep = json.loads(raw)
        if isinstance(rep, dict) and "ops" in rep and len(rep["ops"]) == 1:
            rep = rep["ops"][0]
        idx = int(args.fix_op)
        if idx < 0 or idx >= len(ops):
            print(f"patch --fix-op: index {idx} out of range (len={len(ops)})", file=sys.stderr)
            return 2
        ops[idx] = rep
    elif getattr(args, "resume", False):
        if not PATCH_STASH_PATH.is_file():
            print(f"patch --resume: no stash found at {PATCH_STASH_PATH}", file=sys.stderr)
            return 2
        stashed = json.loads(PATCH_STASH_PATH.read_text(encoding="utf-8"))
        ops = stashed["ops"] if isinstance(stashed, dict) else stashed
    elif args.file and args.find is not None:
        ops = [
            {
                "op": "replace",
                "file": args.file,
                "old": args.find,
                "new": args.replace or "",
                "all": bool(args.all_matches),
            }
        ]
    else:
        raw = Path(args.spec).read_text(encoding="utf-8") if args.spec else sys.stdin.read()
        if not raw.strip():
            print("patch: provide --spec FILE, --file/--find/--replace, --fix-op IDX, or JSON on stdin", file=sys.stderr)
            return 2
        parsed = json.loads(raw)
        ops = parsed["ops"] if isinstance(parsed, dict) else parsed

    rc, lines = apply_patch_ops(
        ops,
        dry_run=args.dry_run,
        check_syntax=not args.no_check,
        show_diff=args.diff,
    )
    for line in lines:
        print(line)
    if rc != 0:
        return rc

    check_crates = getattr(args, "check", None) or []
    use_loop = bool(getattr(args, "loop", False))
    if use_loop and not args.dry_run:
        touched = sorted({str(op.get("file", "")).lstrip("./") for op in ops if op.get("file")})
        lrc, llines = run_patch_loop(
            touched,
            explicit_crates=check_crates or None,
            profile=str(getattr(args, "profile", "dev-iter") or "dev-iter"),
            auto_fix=bool(getattr(args, "auto_fix", False)),
            run_tests=bool(getattr(args, "test", False)),
        )
        for l in llines:
            print(l)
        return lrc

    if check_crates and not args.dry_run:
        for crate in check_crates:
            crc, clines = check_crate_with_def_context(crate)
            for l in clines:
                print(l)
            if crc != 0:
                return crc
    return 0


# ---------------------------------------------------------------------------
# `tools/megu sig`: 1-line-per-symbol signature & JSON schema introspector
# ---------------------------------------------------------------------------


def _sig_python(path: Path, text: str) -> list[str]:
    tree = ast.parse(text, filename=str(path))
    out: list[str] = []

    def fmt_args(a: ast.arguments) -> str:
        parts: list[str] = []
        for arg in a.posonlyargs + a.args:
            ann = f": {ast.unparse(arg.annotation)}" if arg.annotation else ""
            parts.append(f"{arg.arg}{ann}")
        if a.vararg:
            parts.append(f"*{a.vararg.arg}")
        if a.kwonlyargs:
            if not a.vararg:
                parts.append("*")
            for arg in a.kwonlyargs:
                ann = f": {ast.unparse(arg.annotation)}" if arg.annotation else ""
                parts.append(f"{arg.arg}{ann}")
        if a.kwarg:
            parts.append(f"**{a.kwarg.arg}")
        return ", ".join(parts)

    for node in tree.body:
        if isinstance(node, ast.ClassDef):
            bases = ", ".join(ast.unparse(b) for b in node.bases)
            bstr = f"({bases})" if bases else ""
            out.append(f"L{node.lineno:<4d} class {node.name}{bstr}")
            for child in node.body:
                if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    ret = f" -> {ast.unparse(child.returns)}" if child.returns else ""
                    pfx = "async " if isinstance(child, ast.AsyncFunctionDef) else ""
                    out.append(f"L{child.lineno:<4d}   {pfx}def {child.name}({fmt_args(child.args)}){ret}")
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            ret = f" -> {ast.unparse(node.returns)}" if node.returns else ""
            pfx = "async " if isinstance(node, ast.AsyncFunctionDef) else ""
            out.append(f"L{node.lineno:<4d} {pfx}def {node.name}({fmt_args(node.args)}){ret}")
    return out


_RS_SIG_RE = re.compile(
    r"^(?P<indent>\s*)(?P<vis>pub(?:\([^)]*\))?\s+)?"
    r"(?P<qual>(?:async|unsafe|const|extern(?:\s+\"[^\"]*\")?)\s+)*"
    r"(?P<kind>fn|struct|enum|trait|impl|type|const|static|mod)\s+(?P<rest>.+)$"
)


def _sig_rust(text: str) -> list[str]:
    lines = text.splitlines()
    out: list[str] = []
    i = 0
    while i < len(lines):
        m = _RS_SIG_RE.match(lines[i])
        if m:
            kind = m.group("kind")
            indent = "  " if len(m.group("indent")) >= 4 else ""
            vis = (m.group("vis") or "").strip()
            vstr = (vis + " ") if vis else ""
            head = lines[i].strip()
            # Collapse multi-line fn signatures up to `{` or `;` (max 5 lines)
            if kind == "fn" and "{" not in head and ";" not in head:
                buf = [head]
                j = i + 1
                while j < min(len(lines), i + 6):
                    part = lines[j].strip()
                    buf.append(part)
                    if "{" in part or ";" in part:
                        break
                    j += 1
                head = " ".join(buf)
            head = head.split("{", 1)[0].rstrip()
            if len(head) > 130:
                head = head[:127] + "..."
            out.append(f"L{i + 1:<4d} {indent}{head}")
            if not vstr and kind == "const":
                pass
        i += 1
    return out


_JAVA_SIG_RE = re.compile(
    r"^\s*(?:(?:public|private|protected|static|final|abstract|synchronized)\s+)*"
    r"(?:(class|interface|enum|record)\s+\w+|[\w<>\[\], ?]+\s+\w+\s*\([^;]*\))\s*(?:throws\s+[^{]+)?\{"
)


def _sig_java(text: str) -> list[str]:
    out: list[str] = []
    for i, ln in enumerate(text.splitlines(), 1):
        s = ln.strip()
        if s.startswith(("if ", "if(", "for ", "for(", "while ", "while(", "switch ", "catch ", "try ", "else")):
            continue
        if _JAVA_SIG_RE.match(ln):
            head = s.split("{", 1)[0].strip()
            if len(head) > 130:
                head = head[:127] + "..."
            out.append(f"L{i:<4d} {head}")
    return out


def _sig_json(text: str, max_depth: int = 3) -> list[str]:
    obj = json.loads(text)
    out: list[str] = []

    def walk(val: Any, prefix: str, depth: int) -> None:
        if depth > max_depth:
            return
        if isinstance(val, dict):
            keys = list(val.keys())
            out.append(f"{prefix}dict({len(keys)} keys): {keys[:12]}" + (" ..." if len(keys) > 12 else ""))
            for k in keys[:15]:
                v = val[k]
                if isinstance(v, (dict, list)):
                    walk(v, f"{prefix}  .{k}: ", depth + 1)
                else:
                    rep = repr(v)
                    if len(rep) > 60:
                        rep = rep[:57] + "..."
                    out.append(f"{prefix}  .{k}: {type(v).__name__} = {rep}")
        elif isinstance(val, list):
            out.append(f"{prefix}list(len={len(val)})")
            if val and isinstance(val[0], (dict, list)):
                walk(val[0], f"{prefix}  [0]: ", depth + 1)
            elif val:
                out.append(f"{prefix}  [0]: {type(val[0]).__name__} = {repr(val[0])[:60]}")
        else:
            out.append(f"{prefix}{type(val).__name__} = {repr(val)[:80]}")

    walk(obj, "", 0)
    return out


def introspect_signatures(target: str, *, grep: str | None = None, max_lines: int = 80) -> tuple[int, list[str]]:
    p = Path(target)
    if not p.is_absolute():
        cand = ROOT / p
        if cand.exists():
            p = cand
    if not p.exists():
        # Support dotted Python module name (e.g. tools.gui_parity.megu_daemon)
        mod_p = ROOT / (target.replace(".", "/") + ".py")
        if mod_p.is_file():
            p = mod_p
        else:
            return 1, [f"sig: target not found: {target}"]

    if p.is_dir():
        files = sorted(
            f for f in p.rglob("*")
            if f.is_file() and f.suffix in (".rs", ".py", ".java") and "__pycache__" not in f.parts
        )
        out = [f"=== sig dir {target} ({len(files)} files) ==="]
        for f in files[:30]:
            rel = f.relative_to(ROOT).as_posix() if f.is_relative_to(ROOT) else str(f)
            txt = f.read_text(encoding="utf-8", errors="replace")
            sigs = _sig_python(f, txt) if f.suffix == ".py" else (_sig_rust(txt) if f.suffix == ".rs" else _sig_java(txt))
            if grep:
                sigs = [s for s in sigs if re.search(grep, s, re.I)]
            if sigs:
                out.append(f"  {rel} ({len(sigs)} items): " + "; ".join(s.split(" ", 1)[-1].strip()[:48] for s in sigs[:3]))
            if len(out) >= max_lines:
                break
        return 0, out[:max_lines]

    txt = p.read_text(encoding="utf-8", errors="replace")
    suf = p.suffix.lower()
    if suf == ".py":
        rows = _sig_python(p, txt)
    elif suf == ".rs":
        rows = _sig_rust(txt)
    elif suf == ".java":
        rows = _sig_java(txt)
    elif suf == ".json":
        rows = _sig_json(txt)
    else:
        return 1, [f"sig: unsupported file type '{suf}'"]

    if grep:
        rows = [r for r in rows if re.search(grep, r, re.I)]
    rel = p.relative_to(ROOT).as_posix() if p.is_relative_to(ROOT) else str(p)
    header = f"=== sig {rel} ({len(rows)} items) ==="
    if len(rows) > max_lines - 1:
        return 0, [header] + rows[: max_lines - 2] + [f"... ({len(rows) - (max_lines - 2)} more; use --grep or --max-lines)"]
    return 0, [header] + rows


def run_sig_cli(args: Any) -> int:
    rc, lines = introspect_signatures(args.target, grep=args.grep, max_lines=args.max_lines)
    for l in lines:
        print(l)
    return rc


# ---------------------------------------------------------------------------
# `tools/megu bundle`: fair-budgeted multi-item one-shot context packer
# ---------------------------------------------------------------------------


def build_context_bundle(items: list[str], *, max_lines: int = 140) -> list[str]:
    """Pack multiple file ranges, symbols, sigs, vanilla refs, and greps without truncation."""
    if not items:
        return ["bundle: no items specified"]
    budget = max(24, max_lines)
    per_item = max(10, (budget - len(items)) // max(1, len(items)))
    out: list[str] = []
    idx = None

    for raw in items:
        rem = budget - len(out)
        if rem <= 2:
            out.append(f"... ({len(items)} items reached budget={budget})")
            break
        cap = min(per_item + 6, rem - 1)
        if raw.startswith("sig:"):
            _, rows = introspect_signatures(raw[4:], max_lines=cap)
            out.extend(rows[:rem])
        elif raw.startswith("vanilla:"):
            vref = raw[8:]
            parts = vref.split(".", 1)
            cmd = [sys.executable, str(ROOT / "tools" / "vanilla_ref.py"), "java", parts[0]]
            if len(parts) == 2 and parts[1]:
                cmd.append(parts[1])
            proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
            body = (proc.stdout or proc.stderr).splitlines()
            out.append(f"=== vanilla {vref} ===")
            out.extend(body[: cap - 1])
            if len(body) > cap - 1:
                out.append(f"... (+{len(body) - (cap - 1)} lines)")
        elif raw.startswith("grep:"):
            spec = raw[5:]
            pat, scope = (spec.rsplit("@", 1) if "@" in spec else (spec, "."))
            proc = subprocess.run(["git", "grep", "-n", "-I", "-E", pat, "--", scope], cwd=ROOT, capture_output=True, text=True, check=False)
            hits = proc.stdout.splitlines()
            out.append(f"=== grep /{pat}/ in {scope} ({len(hits)} hits) ===")
            out.extend(hits[: cap - 1])
            if len(hits) > cap - 1:
                out.append(f"... (+{len(hits) - (cap - 1)} hits)")
        elif re.match(r"^.+:\d+-\d+$", raw):
            rel, span = raw.rsplit(":", 1)
            s_str, e_str = span.split("-", 1)
            p = _resolve_repo_path(rel)
            lines = p.read_text(encoding="utf-8", errors="replace").splitlines()
            s, e = max(1, int(s_str)), min(len(lines), int(e_str))
            out.append(f"=== {rel}:{s}-{e} ===")
            body = [f"{ln:5d} | {lines[ln - 1]}" for ln in range(s, e + 1)]
            out.extend(body[: cap - 1])
            if len(body) > cap - 1:
                out.append(f"... (+{len(body) - (cap - 1)} lines)")
        else:
            if idx is None:
                idx, _ = load_or_update_index()
            rc, text = slice_target(idx, raw, max_lines=max(8, cap - 1))
            body = text.splitlines()
            out.append(f"=== slice {raw} (rc={rc}) ===")
            out.extend(body[: cap - 1])
    return out[:budget]


def run_bundle_cli(args: Any) -> int:
    items = list(args.items or [])
    if not items and not sys.stdin.isatty():
        raw = sys.stdin.read().strip()
        if raw:
            parsed = json.loads(raw)
            items = parsed["items"] if isinstance(parsed, dict) else parsed
    for line in build_context_bundle(items, max_lines=args.max_lines):
        print(line)
    return 0


def run_ctx_cli(args: Any) -> int:
    """One-shot budgeted context bundle: Rust slices + Vanilla refs + compact grep."""
    items: list[str] = list(args.targets or [])
    for vref in args.vanilla or []:
        items.append(f"vanilla:{vref}")
    if args.grep:
        scope = args.grep_in or "."
        items.append(f"grep:{args.grep}@{scope}")
    for line in build_context_bundle(items, max_lines=max(20, int(args.max_lines))):
        print(line)
    return 0


def run_status_cli(args: Any) -> int:
    """Compact <=15-line git working-tree summary grouped by top-level crate/dir."""
    porc = subprocess.run(
        ["git", "status", "--porcelain=v1"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.splitlines()
    branch = subprocess.run(
        ["git", "rev-parse", "--abbrev-ref", "HEAD"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    numstat = subprocess.run(
        ["git", "diff", "--numstat"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.splitlines()

    area_files: dict[str, list[str]] = defaultdict(list)
    untracked: list[str] = []
    for line in porc:
        if len(line) < 4:
            continue
        code = line[:2]
        path = line[3:].strip().strip('"')
        top = path.split("/", 1)[0]
        if code == "??":
            untracked.append(path)
        area_files[top].append(path)

    area_ins: Counter[str] = Counter()
    area_del: Counter[str] = Counter()
    file_stats: dict[str, tuple[int, int]] = {}
    for line in numstat:
        parts = line.split("\t")
        if len(parts) != 3:
            continue
        ins = int(parts[0]) if parts[0].isdigit() else 0
        dels = int(parts[1]) if parts[1].isdigit() else 0
        path = parts[2]
        top = path.split("/", 1)[0]
        area_ins[top] += ins
        area_del[top] += dels
        file_stats[path] = (ins, dels)

    if getattr(args, "groups", False):
        buckets: dict[str, list[str]] = defaultdict(list)
        for files in area_files.values():
            for p in files:
                if p.startswith("tools/gui_parity/") or p in (
                    "tools/megu_cli/edit_ops.py",
                    "tools/megu_cli/quota_ops.py",
                    "tools/megu_cli/self_test.py",
                    "tools/megu_cli/main.py",
                    "AGENTS.md",
                    "client-ui/src/bin/megu_gui_probe.rs",
                    "client-ui/src/glyph_cache.rs",
                ):
                    buckets["gui_parity_and_low_quota_infra"].append(p)
                elif p.startswith("client-ui/") or p in (
                    "tools/gui_parity_xray.py",
                    "client-gpu/src/world_env_pass.rs",
                    "client-gpu/src/renderer/world_env.rs",
                    "client-gpu/src/window/screens/mod.rs",
                    "client-gpu/src/window/hud.rs",
                    "client-gpu/src/window/handler.rs",
                ):
                    buckets["gui_and_underwater_fixes"].append(p)
                elif p.startswith(("client-gpu/", "client-app/", "client-port/", "client-kernel/")):
                    buckets["client_renderer_lod_session"].append(p)
                elif p.startswith(("src/", "sim/", "worldgen/", "redstone/", "state-store/", "server-net/", "server-files/", "core/", "proto/", "command/")):
                    buckets["server_worldgen_gameplay"].append(p)
                else:
                    buckets["tools_tests_and_other"].append(p)
        print(f"branch={branch} logical_commit_buckets={len(buckets)} total_dirty={sum(len(v) for v in buckets.values())}")
        for bname, bfiles in sorted(buckets.items(), key=lambda kv: (-len(kv[1]), kv[0])):
            bins = sum(file_stats.get(f, (0, 0))[0] for f in bfiles)
            bdel = sum(file_stats.get(f, (0, 0))[1] for f in bfiles)
            print(f"  {bname:<34} {len(bfiles):3d} files  +{bins:5d}/-{bdel:4d}")
        return 0

    if args.area:
        pref = args.area.rstrip("/")
        matches = [
            (p, file_stats.get(p, (0, 0)))
            for files in area_files.values()
            for p in files
            if p == pref or p.startswith(pref + "/")
        ]
        print(f"branch={branch} area={pref} files={len(matches)}")
        for p, (ins, dels) in sorted(matches)[:40]:
            tag = " [??]" if p in untracked else ""
            print(f"  {p} (+{ins}/-{dels}){tag}")
        if len(matches) > 40:
            print(f"  ... ({len(matches) - 40} more)")
        return 0

    total_files = sum(len(v) for v in area_files.values())
    total_ins = sum(area_ins.values())
    total_del = sum(area_del.values())
    print(f"branch={branch} dirty={total_files} (untracked={len(untracked)}) diff=+{total_ins}/-{total_del}")
    ranked = sorted(area_files.items(), key=lambda kv: (-len(kv[1]), kv[0]))
    for top, files in ranked[:12]:
        print(f"  {top:<18} {len(files):3d} files  +{area_ins[top]:5d}/-{area_del[top]:4d}")
    if len(ranked) > 12:
        rest = sum(len(v) for _, v in ranked[12:])
        print(f"  ... (+{len(ranked) - 12} areas, {rest} files)")
    return 0
