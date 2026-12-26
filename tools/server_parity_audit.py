#!/usr/bin/env python3
"""Generic server-side structural parity & hygiene invariant gate for Megu.

Permanently guards against systemic server bug classes across `src/`:
  1. `unnamespaced_minecraft_ids`:
     Forbids bare un-namespaced Minecraft IDs (e.g. `"water"`, `"air"`,
     `"stone"`, `"oak_planks"`) passed to `reg.state_id(...)`, `reg.in_tag(...)`,
     `block_name == "..."`, or `name_of(...) == "..."` in non-test code.
  2. `multidim_drop_spawn_misuse`:
     Forbids calling Overworld-hardcoded `drop_spawn(` inside any non-test
     function whose signature accepts a dimension parameter (`dim:` or
     `dim_id:`); callers must use `drop_spawn_in_dim`.
  3. `raw_world_spawn_hazard`:
     Tracks raw `WORLD_SPAWN` references outside its `static WORLD_SPAWN`
     definition and `resolve_safe_world_spawn_pos`, enforcing a strict ratchet
     ceiling so new teleport/respawn sites cannot bypass safe-spawn resolution.
  4. `hygiene_invariants`:
     Enforces strict ratchet ceilings on `#[allow(dead_code)]` (baseline: 5)
     and `SystemTime::now()` (baseline: 1) in non-test `src/` code.
  5. `hardcoded_block_list_ratchet`:
     Detects inline string-literal match arms / arrays hardcoding 4+ vanilla
     block names from standard vanilla tags (doors, trapdoors, fence gates,
     buttons, pressure plates, logs, planks, slabs, stairs, wool) instead of
     `reg.in_tag(...)`, enforcing a strict ratchet ceiling (baseline: 1).
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys

DEFAULT_REPO = Path(__file__).resolve().parents[1]

# Ratchet ceilings pinned to the measured `src/` baseline.
# Lower these constants as legacy sites are migrated; never raise them.
DEFAULT_WORLD_SPAWN_RATCHET = 23
DEFAULT_DEAD_CODE_RATCHET = 5
DEFAULT_SYSTEM_TIME_RATCHET = 1
DEFAULT_HARDCODED_BLOCK_LIST_RATCHET = 0

# Standard vanilla tag families used by the hardcoded block-list detector.
VANILLA_TAG_SUFFIXES: dict[str, re.Pattern[str]] = {
    "doors": re.compile(r"_door$"),
    "trapdoors": re.compile(r"_trapdoor$"),
    "fence_gates": re.compile(r"_fence_gate$"),
    "buttons": re.compile(r"_button$"),
    "pressure_plates": re.compile(r"_pressure_plate$"),
    "logs": re.compile(r"(?:_(?:log|wood|hyphae)|(?:crimson|warped)_stem)$"),
    "planks": re.compile(r"_planks$"),
    "slabs": re.compile(r"_slab$"),
    "stairs": re.compile(r"_stairs$"),
    "wool": re.compile(r"_wool$"),
}

_COMMENT_OR_STRING_RE = re.compile(r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/', flags=re.S)
_TEST_ATTR_RE = re.compile(r"#\[(?:cfg\(test\)|test)\]")
_ITEM_KW_RE = re.compile(
    r"^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(?:fn|mod|impl|struct|enum|trait|const|static|type|use)\b"
)


def strip_comments_preserve_lines(source: str) -> str:
    """Strip Rust `//` and `/* */` comments in one left-to-right pass while preserving lines."""

    def _replace(match: re.Match[str]) -> str:
        tok = match.group(0)
        if tok.startswith('"'):
            return tok
        return "\n" * tok.count("\n")

    return _COMMENT_OR_STRING_RE.sub(_replace, source)


def _find_matching_brace(source: str, open_pos: int) -> int:
    """Return index just past the `}` matching `source[open_pos] == '{'`, skipping strings/chars."""
    n = len(source)
    depth = 0
    k = open_pos
    while k < n:
        ch = source[k]
        if ch == '"':
            k += 1
            while k < n:
                if source[k] == "\\":
                    k += 2
                    continue
                if source[k] == '"':
                    k += 1
                    break
                k += 1
            continue
        if ch == "'" and k + 2 < n:
            if source[k + 1] == "\\" and k + 3 < n and source[k + 3] == "'":
                k += 4
                continue
            if source[k + 2] == "'":
                k += 3
                continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return k + 1
        k += 1
    return n


def strip_tests_preserve_lines(source: str) -> str:
    """Blank out `#[cfg(test)]` and `#[test]` items while preserving line numbers."""
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        match = _TEST_ATTR_RE.search(source, i)
        if not match:
            out.append(source[i:])
            break
        start = match.start()
        out.append(source[i:start])
        j = match.end()
        while j < n:
            while j < n and source[j].isspace():
                j += 1
            if source[j : j + 2] == "#[":
                b = 0
                while j < n:
                    if source[j] == "[":
                        b += 1
                    elif source[j] == "]":
                        b -= 1
                        if b == 0:
                            j += 1
                            break
                    j += 1
                continue
            break
        k = j
        paren = 0
        bracket = 0
        end_pos = n
        while k < n:
            ch = source[k]
            if ch == '"':
                k += 1
                while k < n:
                    if source[k] == "\\":
                        k += 2
                        continue
                    if source[k] == '"':
                        k += 1
                        break
                    k += 1
                continue
            if ch == "(":
                paren += 1
            elif ch == ")":
                paren = max(0, paren - 1)
            elif ch == "[":
                bracket += 1
            elif ch == "]":
                bracket = max(0, bracket - 1)
            elif paren == 0 and bracket == 0:
                if ch == "{":
                    end_pos = _find_matching_brace(source, k)
                    break
                if ch == ";":
                    end_pos = k + 1
                    break
                if ch == "," and not _ITEM_KW_RE.match(source[j:]):
                    end_pos = k + 1
                    break
            k += 1
        chunk = source[start:end_pos]
        out.append("\n" * chunk.count("\n"))
        i = end_pos
    return "".join(out)


def clean_non_test(source: str) -> str:
    return strip_tests_preserve_lines(strip_comments_preserve_lines(source))


def line_number_at(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


def collect_prod_rust_files(repo: Path) -> list[tuple[str, str]]:
    """Return `(rel_path, cleaned_non_test_source)` for production crate sources.

    Scans the root `src/` plus the extracted `worldgen/src/` crate so moving a
    generation module into its own crate keeps it under the same invariants.
    """
    source_dirs = [repo / "src"]
    for crate_src in (repo / "worldgen" / "src", repo / "redstone" / "src"):
        if crate_src.is_dir():
            source_dirs.append(crate_src)
    files: list[tuple[str, str]] = []
    for src_dir in source_dirs:
        if not src_dir.is_dir():
            continue
        for rs_file in sorted(src_dir.rglob("*.rs")):
            if rs_file.name.endswith("_tests.rs"):
                continue
            rel = rs_file.relative_to(repo).as_posix()
            files.append((rel, clean_non_test(rs_file.read_text(encoding="utf-8"))))
    return files


def check_unnamespaced_minecraft_ids(prod_files: list[tuple[str, str]]) -> dict:
    """Invariant 1: forbid bare un-namespaced IDs in state_id / in_tag / block_name checks."""
    violations: list[dict] = []
    pattern = re.compile(
        r'(?:\breg\.state_id\s*\(\s*"([a-z0-9_]+)"'
        r'|\breg\.in_tag\s*\([^,]+,\s*"([a-z0-9_]+)"'
        r'|\bblock_name\s*[!=]=\s*"([a-z0-9_]+)"'
        r'|\bname_of\s*\([^)]*\)\s*[!=]=\s*"([a-z0-9_]+)")'
    )
    for rel, txt in prod_files:
        for m in pattern.finditer(txt):
            bare = m.group(1) or m.group(2) or m.group(3) or m.group(4)
            ln = line_number_at(txt, m.start())
            violations.append(
                {
                    "invariant": "unnamespaced_minecraft_ids",
                    "location": f"{rel}:{ln}",
                    "message": f'un-namespaced Minecraft ID "{bare}" (missing "minecraft:" prefix)',
                }
            )
    return {
        "name": "unnamespaced_minecraft_ids",
        "ok": not violations,
        "count": len(violations),
        "violations": violations,
    }


def check_multidim_drop_spawn_misuse(prod_files: list[tuple[str, str]]) -> dict:
    """Invariant 2: forbid `drop_spawn(` inside functions accepting `dim:` / `dim_id:`."""
    violations: list[dict] = []
    fn_re = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)")
    dim_param_re = re.compile(r"\b(?:dim|dim_id)\s*:")
    drop_call_re = re.compile(r"\bdrop_spawn\s*\(")

    for rel, txt in prod_files:
        if "drop_spawn(" not in txt:
            continue
        for fm in fn_re.finditer(txt):
            fname, params = fm.group(1), fm.group(2)
            if not dim_param_re.search(params):
                continue
            brace = txt.find("{", fm.end())
            if brace < 0:
                continue
            end = _find_matching_brace(txt, brace)
            body = txt[brace:end]
            for dm in drop_call_re.finditer(body):
                ln = line_number_at(txt, brace + dm.start())
                violations.append(
                    {
                        "invariant": "multidim_drop_spawn_misuse",
                        "location": f"{rel}:{ln}",
                        "message": (
                            f"Overworld-hardcoded drop_spawn( called inside dimension-aware "
                            f"fn {fname}(...); use drop_spawn_in_dim"
                        ),
                    }
                )
    return {
        "name": "multidim_drop_spawn_misuse",
        "ok": not violations,
        "count": len(violations),
        "violations": violations,
    }


def check_raw_world_spawn_hazard(prod_files: list[tuple[str, str]], ratchet: int) -> dict:
    """Invariant 3: ratchet raw `WORLD_SPAWN` references outside definition & safe resolver."""
    hits: list[tuple[str, int, str]] = []
    fn_re = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(")
    static_def_re = re.compile(r"\bstatic\s+WORLD_SPAWN\b")

    for rel, txt in prod_files:
        if "WORLD_SPAWN" not in txt:
            continue
        exempt_spans: list[tuple[int, int]] = []
        for fm in fn_re.finditer(txt):
            if fm.group(1) in ("resolve_safe_world_spawn_pos", "world_spawn"):
                brace = txt.find("{", fm.end())
                if brace >= 0:
                    exempt_spans.append((fm.start(), _find_matching_brace(txt, brace)))
        lines = txt.splitlines()
        for m in re.finditer(r"\bWORLD_SPAWN\b", txt):
            pos = m.start()
            if any(lo <= pos < hi for lo, hi in exempt_spans):
                continue
            ln = line_number_at(txt, pos)
            line_text = lines[ln - 1].strip() if ln - 1 < len(lines) else ""
            if static_def_re.search(line_text):
                continue
            hits.append((rel, ln, line_text))

    violations: list[dict] = []
    if len(hits) > ratchet:
        for rel, ln, snippet in hits:
            violations.append(
                {
                    "invariant": "raw_world_spawn_hazard",
                    "location": f"{rel}:{ln}",
                    "message": (
                        f"raw WORLD_SPAWN usage (count={len(hits)} exceeds ratchet={ratchet}): "
                        f"{snippet[:80]}"
                    ),
                }
            )
    return {
        "name": "raw_world_spawn_hazard",
        "ok": not violations,
        "count": len(hits),
        "ratchet": ratchet,
        "violations": violations,
    }


def check_hygiene_invariants(
    prod_files: list[tuple[str, str]],
    dead_code_ratchet: int,
    system_time_ratchet: int,
) -> dict:
    """Invariant 4: enforce zero new `#[allow(dead_code)]` and `SystemTime::now()` in `src/`."""
    dead_code_re = re.compile(r"#\[allow\([^]]*\bdead_code\b[^]]*\)\]")
    systime_re = re.compile(r"\bSystemTime::now\s*\(")

    dead_hits: list[tuple[str, int]] = []
    time_hits: list[tuple[str, int]] = []
    for rel, txt in prod_files:
        for m in dead_code_re.finditer(txt):
            dead_hits.append((rel, line_number_at(txt, m.start())))
        for m in systime_re.finditer(txt):
            time_hits.append((rel, line_number_at(txt, m.start())))

    violations: list[dict] = []
    if len(dead_hits) > dead_code_ratchet:
        for rel, ln in dead_hits:
            violations.append(
                {
                    "invariant": "hygiene_invariants",
                    "location": f"{rel}:{ln}",
                    "message": (
                        f"#[allow(dead_code)] count={len(dead_hits)} exceeds "
                        f"ratchet={dead_code_ratchet}"
                    ),
                }
            )
    if len(time_hits) > system_time_ratchet:
        for rel, ln in time_hits:
            violations.append(
                {
                    "invariant": "hygiene_invariants",
                    "location": f"{rel}:{ln}",
                    "message": (
                        f"SystemTime::now() count={len(time_hits)} exceeds "
                        f"ratchet={system_time_ratchet}"
                    ),
                }
            )
    return {
        "name": "hygiene_invariants",
        "ok": not violations,
        "dead_code_count": len(dead_hits),
        "dead_code_ratchet": dead_code_ratchet,
        "system_time_count": len(time_hits),
        "system_time_ratchet": system_time_ratchet,
        "violations": violations,
    }


def check_hardcoded_block_list_ratchet(prod_files: list[tuple[str, str]], ratchet: int) -> dict:
    """Invariant 5: ratchet inline string lists hardcoding 4+ vanilla tag members."""
    span_re = re.compile(
        r'"(?:minecraft:)?[a-z0-9_]+"(?:\s*[|,]\s*"(?:minecraft:)?[a-z0-9_]+"){3,}',
        flags=re.S,
    )
    lit_re = re.compile(r'"(?:minecraft:)?([a-z0-9_]+)"')

    hits: list[tuple[str, int, str, int]] = []
    for rel, txt in prod_files:
        for m in span_re.finditer(txt):
            lits = lit_re.findall(m.group(0))
            for tag, suf in VANILLA_TAG_SUFFIXES.items():
                matched = [x for x in lits if suf.search(x)]
                if len(matched) >= 4:
                    hits.append((rel, line_number_at(txt, m.start()), tag, len(matched)))
                    break

    violations: list[dict] = []
    if len(hits) > ratchet:
        for rel, ln, tag, count in hits:
            violations.append(
                {
                    "invariant": "hardcoded_block_list_ratchet",
                    "location": f"{rel}:{ln}",
                    "message": (
                        f"hardcoded {count} {tag} block names (total={len(hits)} exceeds "
                        f"ratchet={ratchet}); prefer reg.in_tag(...)"
                    ),
                }
            )
    return {
        "name": "hardcoded_block_list_ratchet",
        "ok": not violations,
        "count": len(hits),
        "ratchet": ratchet,
        "sites": [
            {"location": f"{rel}:{ln}", "tag": tag, "members": count}
            for rel, ln, tag, count in hits
        ],
        "violations": violations,
    }


def run_audit(
    repo: Path,
    world_spawn_ratchet: int = DEFAULT_WORLD_SPAWN_RATCHET,
    dead_code_ratchet: int = DEFAULT_DEAD_CODE_RATCHET,
    system_time_ratchet: int = DEFAULT_SYSTEM_TIME_RATCHET,
    hardcoded_block_list_ratchet: int = DEFAULT_HARDCODED_BLOCK_LIST_RATCHET,
) -> dict:
    prod_files = collect_prod_rust_files(repo)
    checks = [
        check_unnamespaced_minecraft_ids(prod_files),
        check_multidim_drop_spawn_misuse(prod_files),
        check_raw_world_spawn_hazard(prod_files, ratchet=world_spawn_ratchet),
        check_hygiene_invariants(
            prod_files,
            dead_code_ratchet=dead_code_ratchet,
            system_time_ratchet=system_time_ratchet,
        ),
        check_hardcoded_block_list_ratchet(prod_files, ratchet=hardcoded_block_list_ratchet),
    ]
    return {
        "repo": str(repo),
        "files_scanned": len(prod_files),
        "ok": all(c["ok"] for c in checks),
        "checks": checks,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=DEFAULT_REPO, help="Repository root to audit")
    parser.add_argument("--json", action="store_true", help="Emit structured JSON report")
    parser.add_argument(
        "--world-spawn-ratchet",
        type=int,
        default=DEFAULT_WORLD_SPAWN_RATCHET,
        help="Max allowed raw WORLD_SPAWN usages in non-test src/",
    )
    parser.add_argument(
        "--dead-code-ratchet",
        type=int,
        default=DEFAULT_DEAD_CODE_RATCHET,
        help="Max allowed #[allow(dead_code)] in non-test src/",
    )
    parser.add_argument(
        "--system-time-ratchet",
        type=int,
        default=DEFAULT_SYSTEM_TIME_RATCHET,
        help="Max allowed SystemTime::now() in non-test src/",
    )
    parser.add_argument(
        "--hardcoded-block-list-ratchet",
        type=int,
        default=DEFAULT_HARDCODED_BLOCK_LIST_RATCHET,
        help="Max allowed hardcoded vanilla-tag block lists in non-test src/",
    )
    args = parser.parse_args(argv)

    report = run_audit(
        args.repo.resolve(),
        world_spawn_ratchet=args.world_spawn_ratchet,
        dead_code_ratchet=args.dead_code_ratchet,
        system_time_ratchet=args.system_time_ratchet,
        hardcoded_block_list_ratchet=args.hardcoded_block_list_ratchet,
    )
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        for chk in report["checks"]:
            status = "PASS" if chk["ok"] else "FAIL"
            print(f"[{status}] {chk['name']}")
            for v in chk["violations"]:
                print(f"  {v['location']}: {v['invariant']}: {v['message']}")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
