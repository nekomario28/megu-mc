"""Sub-second playability, visual-debt, and silent-drop scanner for Megu."""
from __future__ import annotations

import json
import re
import time
from pathlib import Path
from typing import Any

from .index import ROOT, crate_for_rel, is_test_path, strip_line_comment

SCAN_ROOTS = (
    "client-gpu/src",
    "client-port/src",
    "client-ui/src",
    "client-app/src",
    "src/play_protocol",
    "src/gameplay",
    "src/entities",
    "src/world",
)

RE_CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\b)")
RE_DEBT_MARKER = re.compile(r"\b(?:DEBT:|Debt:|LIMITATION:|OVL-\d+|TODO\()")
RE_OBSERVABLE_DROP = re.compile(
    r"\b(?:note_(?:missing|unclassified|skip|skipped|drop|dropped|fallback|banner_pattern|attack_speed_fallback)\w*\s*\("
    r"|fallback_count\s*\("
    r"|EntityMetaValue::Skipped\b"
    r"|S2cUnmodeled::[A-Z][A-Za-z0-9_]*)"
)
RE_PLAY_EVENT_NOOP = re.compile(
    r"\bPlayEvent::([A-Z][A-Za-z0-9_]*)\b[^=\n]*=>\s*(?:\{\s*\}|\(\))\s*,?"
)
RE_PLAY_EVENT_ARM = re.compile(
    r"\bPlayEvent::([A-Z][A-Za-z0-9_]*)\b([^=\n]*)=>\s*(.*)"
)


def _iter_prod_lines(text: str) -> list[tuple[int, str]]:
    """Return (lineno, raw_line) for lines outside #[cfg(test)] blocks/items."""
    out: list[tuple[int, str]] = []
    lines = text.splitlines()
    brace_depth = 0
    cfg_test_depths: list[int] = []
    pending_cfg_test = False

    for lineno, raw in enumerate(lines, 1):
        code = strip_line_comment(raw)
        if RE_CFG_TEST.search(code):
            pending_cfg_test = True

        in_test = bool(cfg_test_depths) or pending_cfg_test
        if not in_test:
            out.append((lineno, raw))

        opens = code.count("{")
        closes = code.count("}")
        if pending_cfg_test:
            if opens > 0:
                if opens > closes:
                    cfg_test_depths.append(brace_depth)
                pending_cfg_test = False
            elif ";" in code and not code.lstrip().startswith("#["):
                pending_cfg_test = False

        brace_depth = max(0, brace_depth + opens - closes)
        while cfg_test_depths and brace_depth <= cfg_test_depths[-1]:
            cfg_test_depths.pop()
    return out


def _world_rs_handled_events(root: Path) -> set[str]:
    """Collect PlayEvent variants that have at least one non-empty handler arm in world.rs or sim.rs."""
    handled: set[str] = set()
    # Match single-line or multi-line `PlayEvent::Variant ... => <non-empty body>`
    arm_re = re.compile(r"PlayEvent::([A-Z][A-Za-z0-9_]*)\b[^=]*=>\s*([^\n]+)")
    for rel in ("client-app/src/world.rs", "client-app/src/sim.rs"):
        p = root / rel
        if not p.is_file():
            continue
        text = p.read_text(encoding="utf-8", errors="ignore")
        # Strip #[cfg(test)] tail for prod accuracy
        prod_lines = [strip_line_comment(raw) for _, raw in _iter_prod_lines(text)]
        prod_text = "\n".join(prod_lines)
        for m in arm_re.finditer(prod_text):
            variant = m.group(1)
            rhs = m.group(2).strip().rstrip(",").strip()
            if rhs not in ("{}", "()", "continue"):
                handled.add(variant)
    return handled


def _matches_crate_filter(rel: str, crate_filter: str | None) -> bool:
    if not crate_filter:
        return True
    cf = crate_filter.rstrip("/")
    if rel.startswith(cf + "/") or rel == cf:
        return True
    return crate_for_rel(rel) == cf


def scan_playability(
    root: Path = ROOT,
    crate_filter: str | None = None,
) -> dict[str, Any]:
    """Scan client & server source roots for playability debts, drops, and silent no-ops."""
    t0 = time.monotonic()
    handled_in_world = _world_rs_handled_events(root)

    debt_markers: list[dict[str, Any]] = []
    observable_drops: list[dict[str, Any]] = []
    silent_play_event_noops: list[dict[str, Any]] = []
    files_scanned = 0

    for scan_rel in SCAN_ROOTS:
        scan_dir = root / scan_rel
        if not scan_dir.is_dir():
            continue
        for path in sorted(scan_dir.rglob("*.rs")):
            rel = path.relative_to(root).as_posix()
            if is_test_path(rel) or not _matches_crate_filter(rel, crate_filter):
                continue
            files_scanned += 1
            text = path.read_text(encoding="utf-8", errors="ignore")
            is_play_events_dir = rel.startswith("client-gpu/src/live_session/play_events/")

            for lineno, raw in _iter_prod_lines(text):
                stripped = raw.strip()
                # (a) Debt / limitation / OVL / TODO markers in comments.
                if "//" in raw and RE_DEBT_MARKER.search(raw):
                    comment = raw.split("//", 1)[1].lstrip("/! ").strip()
                    if RE_DEBT_MARKER.search(comment):
                        debt_markers.append(
                            {
                                "file": rel,
                                "line": lineno,
                                "snippet": comment[:100],
                            }
                        )

                code = strip_line_comment(raw)
                if not code.strip():
                    continue

                # (b) Observable drop / fallback / skipped-payload counters & enums.
                m_drop = RE_OBSERVABLE_DROP.search(code)
                if m_drop and not stripped.startswith("fn ") and "pub fn " not in stripped:
                    observable_drops.append(
                        {
                            "file": rel,
                            "line": lineno,
                            "symbol": m_drop.group(0).rstrip("( ").strip(),
                            "snippet": stripped[:90],
                        }
                    )

                # (c) Silent PlayEvent no-ops in client-gpu/src/live_session/play_events/
                # that lack a matching non-empty handler in client-app/src/world.rs.
                if is_play_events_dir:
                    m_noop = RE_PLAY_EVENT_NOOP.search(code)
                    if m_noop:
                        variant = m_noop.group(1)
                        # `PlayEvent::Other` is the catch-all wrapper for packets already logged upstream via `S2cUnmodeled`.
                        if variant != "Other" and variant not in handled_in_world:
                            silent_play_event_noops.append(
                                {
                                    "file": rel,
                                    "line": lineno,
                                    "variant": variant,
                                    "snippet": stripped[:90],
                                }
                            )

    elapsed_ms = round((time.monotonic() - t0) * 1000.0, 1)
    return {
        "files_scanned": files_scanned,
        "elapsed_ms": elapsed_ms,
        "crate_filter": crate_filter,
        "counts": {
            "debt_markers": len(debt_markers),
            "observable_drops": len(observable_drops),
            "silent_play_event_noops": len(silent_play_event_noops),
        },
        "debt_markers": debt_markers,
        "observable_drops": observable_drops,
        "silent_play_event_noops": silent_play_event_noops,
    }


def format_playability_report(report: dict[str, Any], limit: int = 8) -> list[str]:
    """Format a compact playability-xray summary (guaranteed <= 35 lines)."""
    c = report["counts"]
    flt = f" [filter={report['crate_filter']}]" if report.get("crate_filter") else ""
    lines = [
        f"playability-xray{flt}: {report['files_scanned']} files in {report['elapsed_ms']}ms | "
        f"debt={c['debt_markers']} drops={c['observable_drops']} silent_noops={c['silent_play_event_noops']}"
    ]

    per_cat = max(1, min(limit, 9))
    sections = (
        ("debt_markers", lambda x: f"{x['file']}:{x['line']}  {x['snippet'][:76]}"),
        ("observable_drops", lambda x: f"{x['file']}:{x['line']}  [{x['symbol']}]"),
        ("silent_play_event_noops", lambda x: f"{x['file']}:{x['line']}  PlayEvent::{x['variant']}"),
    )
    for key, fmt in sections:
        items = report[key]
        lines.append(f"  -- {key} ({len(items)}) --")
        for item in items[:per_cat]:
            lines.append(f"    {fmt(item)}")
        if len(items) > per_cat:
            lines.append(f"    ... (+{len(items) - per_cat} more)")

    return lines[:35]


def run_playability_xray(
    crate_filter: str | None = None,
    limit: int = 8,
    as_json: bool = False,
    strict_debt: bool = False,
) -> int:
    report = scan_playability(ROOT, crate_filter=crate_filter)
    debt_count = report["counts"]["debt_markers"]
    if as_json:
        print(json.dumps(report, indent=2))
        return 1 if (strict_debt and debt_count > 0) else 0
    for line in format_playability_report(report, limit=limit):
        print(line)
    if strict_debt and debt_count > 0:
        print(f"FAIL: playability-xray --strict-debt found {debt_count} debt marker(s)")
        return 1
    return 0
