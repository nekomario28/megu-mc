"""Preflight analyzer for extracting root src/ modules into standalone crates."""
from __future__ import annotations

import re
from collections import defaultdict
from pathlib import Path
from typing import Any

from .index import ROOT, strip_line_comment

HOST_TEST_SYMBOLS = (
    "world_guard",
    "client_pair",
    "server_stores_root",
    "live_server_policy",
    "global_world_test_guard",
)

RE_CFG_TEST_ATTR = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\b)")
RE_MOD_OPEN = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{")
RE_VANILLA_DATA_CFG = re.compile(r"#\s*!?\s*\[\s*cfg\s*\([^]]*\bmegu_vanilla_data\b[^]]*\]")
RE_CRATE_REF = re.compile(r"\bcrate::([A-Za-z_][A-Za-z0-9_:]*)")
RE_SUPER_REF = re.compile(r"\bsuper::([A-Za-z_][A-Za-z0-9_:*]*)")
RE_HOST_TEST_SYM = re.compile(
    r"\b(" + "|".join(re.escape(s) for s in HOST_TEST_SYMBOLS) + r")\b"
)


def _strip_comment_keep_strings(line: str) -> str:
    """Strip trailing // comments while keeping string literal contents intact."""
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
            return line[:i]
        if ch == '"':
            in_str = True
        i += 1
    return line


def _check_dst_vanilla_data_cfg(dst_crate_path: Path) -> tuple[bool, bool]:
    """Return (build_rs_exists, emits_megu_vanilla_data)."""
    build_rs = dst_crate_path / "build.rs"
    if not build_rs.is_file():
        return False, False
    for raw in build_rs.read_text(encoding="utf-8", errors="ignore").splitlines():
        code = _strip_comment_keep_strings(raw)
        if "megu_vanilla_data" in code:
            return True, True
    return True, False


def _find_inline_test_mods(lines: list[str], stem: str) -> tuple[list[dict[str, Any]], list[bool]]:
    """Find inline #[cfg(test)] / #[cfg(all(test, ...))] mod blocks and build a line mask."""
    n = len(lines)
    in_test_mod = [False] * n
    mods: list[dict[str, Any]] = []
    i = 0
    while i < n:
        code = strip_line_comment(lines[i])
        if RE_CFG_TEST_ATTR.search(code):
            j = i + 1
            while j < n:
                s = strip_line_comment(lines[j]).strip()
                if s == "" or s.startswith("#["):
                    j += 1
                    continue
                break
            if j < n:
                m = RE_MOD_OPEN.match(strip_line_comment(lines[j]).strip())
                if m:
                    mod_name = m.group(1)
                    depth = 0
                    k = j
                    while k < n:
                        c = strip_line_comment(lines[k])
                        depth += c.count("{") - c.count("}")
                        in_test_mod[k] = True
                        if depth <= 0:
                            break
                        k += 1
                    for t in range(i, j):
                        in_test_mod[t] = True
                    mods.append(
                        {
                            "name": mod_name,
                            "attr_line": i + 1,
                            "start_line": j + 1,
                            "end_line": k + 1,
                            "lines": (k - i + 1),
                        }
                    )
                    i = k + 1
                    continue
        i += 1

    for mod in mods:
        mod["suggested_file"] = (
            f"{stem}_tests.rs" if len(mods) == 1 else f"{stem}_{mod['name']}.rs"
        )
    return mods, in_test_mod


def _next_item_preview(lines: list[str], start_idx: int) -> str:
    for idx in range(start_idx, min(len(lines), start_idx + 8)):
        s = lines[idx].strip()
        if s and not s.startswith("#[") and not s.startswith("///"):
            return s[:90]
    return ""


def preflight_extract(
    src_rel: str,
    dst_crate_dir: str,
    split_tests_over: int = 2200,
    root: Path = ROOT,
) -> dict[str, Any]:
    """Inspect a candidate src/ file before extracting it into dst_crate_dir."""
    src_path = root / src_rel
    dst_path = root / dst_crate_dir
    if not src_path.is_file():
        return {
            "src": src_rel,
            "dst_crate": dst_crate_dir,
            "exists": False,
            "error": f"missing source file: {src_rel}",
        }

    lines = src_path.read_text(encoding="utf-8", errors="ignore").splitlines()
    stem = Path(src_rel).stem
    build_rs_exists, dst_has_vd = _check_dst_vanilla_data_cfg(dst_path)
    test_mods, in_test_mod = _find_inline_test_mods(lines, stem)

    vanilla_data_items: list[dict[str, Any]] = []
    crate_ref_lines: dict[str, list[int]] = defaultdict(list)
    super_ref_lines: dict[str, list[int]] = defaultdict(list)
    host_test_symbols: dict[str, list[int]] = defaultdict(list)

    for idx, raw in enumerate(lines):
        lineno = idx + 1
        code = strip_line_comment(raw)
        if not code.strip():
            continue

        if RE_VANILLA_DATA_CFG.search(raw):
            vanilla_data_items.append(
                {
                    "line": lineno,
                    "attr": raw.strip()[:100],
                    "item": _next_item_preview(lines, idx + 1),
                    "in_test": in_test_mod[idx],
                }
            )

        for sym in RE_HOST_TEST_SYM.findall(code):
            host_test_symbols[sym].append(lineno)

        if not in_test_mod[idx]:
            for ref in RE_CRATE_REF.findall(code):
                crate_ref_lines[ref].append(lineno)
            for ref in RE_SUPER_REF.findall(code):
                super_ref_lines[ref].append(lineno)

    line_count = len(lines)
    needs_test_split = line_count > split_tests_over and bool(test_mods)
    blockers = [] if dst_has_vd else list(vanilla_data_items)

    return {
        "src": src_rel,
        "dst_crate": dst_crate_dir,
        "exists": True,
        "lines": line_count,
        "split_tests_over": split_tests_over,
        "needs_test_split": needs_test_split,
        "test_mods": test_mods,
        "dst_build_rs_exists": build_rs_exists,
        "dst_has_megu_vanilla_data": dst_has_vd,
        "vanilla_data_items": vanilla_data_items,
        "vanilla_data_blockers": blockers,
        "crate_refs": sorted(crate_ref_lines),
        "super_refs": sorted(super_ref_lines),
        "crate_ref_lines": {k: crate_ref_lines[k] for k in sorted(crate_ref_lines)},
        "super_ref_lines": {k: super_ref_lines[k] for k in sorted(super_ref_lines)},
        "host_test_symbols": {k: host_test_symbols[k] for k in sorted(host_test_symbols)},
    }


def format_preflight_report(report: dict[str, Any]) -> list[str]:
    """Format a compact preflight extraction report (guaranteed <= 25 lines)."""
    if not report.get("exists", False):
        return [f"preflight: ERROR — {report.get('error', 'source missing')}"]

    lines = [
        f"preflight: {report['src']} -> {report['dst_crate']} ({report['lines']}L)"
    ]
    vd_status = "yes" if report["dst_has_megu_vanilla_data"] else "no"
    build_status = "present" if report["dst_build_rs_exists"] else "missing"
    lines.append(
        f"  build.rs: {build_status} | emits megu_vanilla_data: {vd_status} "
        f"| #[cfg(megu_vanilla_data)] items: {len(report['vanilla_data_items'])}"
    )
    blockers = report["vanilla_data_blockers"]
    if blockers:
        lines.append(f"  BLOCKER: {len(blockers)} megu_vanilla_data item(s) must remain in host:")
        for item in blockers[:3]:
            lines.append(f"    L{item['line']}: {item['attr']} -> {item['item']}")

    tmods = report["test_mods"]
    if report["needs_test_split"]:
        lines.append(
            f"  test-split: RECOMMENDED ({report['lines']}L > {report['split_tests_over']}L, "
            f"{len(tmods)} inline mod(s))"
        )
    elif tmods:
        lines.append(f"  test-split: optional ({len(tmods)} inline mod(s))")
    else:
        lines.append("  test-split: no inline #[cfg(test)] mod found")
    for m in tmods[:3]:
        lines.append(
            f"    mod {m['name']} L{m['attr_line']}-{m['end_line']} ({m['lines']}L) -> {m['suggested_file']}"
        )

    c_refs = report["crate_refs"]
    s_refs = report["super_refs"]
    lines.append(f"  non-test crate:: refs: {len(c_refs)}")
    if c_refs:
        sample = [f"{r}@{report['crate_ref_lines'][r][0]}" for r in c_refs[:6]]
        more = f" (+{len(c_refs) - 6})" if len(c_refs) > 6 else ""
        lines.append(f"    {', '.join(sample)}{more}")
    lines.append(f"  non-test super:: refs: {len(s_refs)}")
    if s_refs:
        sample = [f"{r}@{report['super_ref_lines'][r][0]}" for r in s_refs[:6]]
        more = f" (+{len(s_refs) - 6})" if len(s_refs) > 6 else ""
        lines.append(f"    {', '.join(sample)}{more}")

    ht = report["host_test_symbols"]
    lines.append(f"  host-only test symbols: {sum(len(v) for v in ht.values())} hit(s)")
    for sym, lns in list(ht.items())[:5]:
        preview = ", ".join(str(x) for x in lns[:6])
        more = f" (+{len(lns) - 6})" if len(lns) > 6 else ""
        lines.append(f"    {sym}: L{preview}{more}")

    return lines[:25]
