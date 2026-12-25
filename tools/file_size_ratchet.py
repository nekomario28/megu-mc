#!/usr/bin/env python3
"""Monotonic file-size ratchet for Rust source files.

Prevents new mega-files from ever entering the repository and stops existing
grandfathered mega-files from growing further as Stage 2/3 splits them down.

Rules:
- Any Rust file under `src/` or `<crate>/src/` NOT listed in the baseline
  must be <= MAX_NEW_FILE_LINES (default 2500).
- Any grandfathered file listed in `tools/file_size_ratchet_baseline.json`
  must be <= its recorded ceiling (lines).
- Running `--update` shrinks ceilings monotonically (and drops any file that
  is now <= MAX_NEW_FILE_LINES) without ever raising a ceiling unless
  `--allow-raise` is explicitly passed.
"""
from __future__ import annotations

import argparse
import json
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE_REL = "tools/file_size_ratchet_baseline.json"
MAX_NEW_FILE_LINES = 2500
SKIP_DIRS = frozenset({".git", "target", "node_modules", "__pycache__"})


def iter_rust_src_files(root: Path) -> list[Path]:
    files: list[Path] = []
    for path in sorted(root.rglob("*.rs")):
        rel_parts = path.relative_to(root).parts
        if any(part in SKIP_DIRS for part in rel_parts):
            continue
        # Track production crate source files (`src/...` or `*/src/...`).
        if rel_parts[0] == "src" or (len(rel_parts) >= 3 and rel_parts[1] == "src"):
            files.append(path)
    return files


def count_lines(path: Path) -> int:
    with path.open("rb") as fh:
        return sum(1 for _ in fh)


def scan_sizes(root: Path) -> dict[str, int]:
    return {
        path.relative_to(root).as_posix(): count_lines(path)
        for path in iter_rust_src_files(root)
    }


def check_root(root: Path, baseline_path: Path | None = None) -> tuple[list[str], int, int]:
    bp = baseline_path or (root / BASELINE_REL)
    if not bp.is_file():
        return [f"missing baseline: {bp.relative_to(root).as_posix()}"], 0, 0
    data = json.loads(bp.read_text(encoding="utf-8"))
    limit = int(data.get("max_new_file_lines", MAX_NEW_FILE_LINES))
    ceilings: dict[str, int] = {
        k: int(v) for k, v in data.get("grandfathered", {}).items()
    }
    sizes = scan_sizes(root)
    findings: list[str] = []
    slack_files = 0
    for rel, lines in sorted(sizes.items()):
        if rel in ceilings:
            cap = ceilings[rel]
            if lines > cap:
                findings.append(
                    f"{rel}: {lines} lines exceeds grandfathered ceiling {cap} (+{lines - cap}); "
                    "split into smaller modules instead of growing a mega-file"
                )
            elif lines < cap:
                slack_files += 1
        elif lines > limit:
            findings.append(
                f"{rel}: new file has {lines} lines (limit {limit}); "
                "split into focused modules <= 2500 lines"
            )
    return findings, len(sizes), slack_files


def update_baseline(root: Path, allow_raise: bool = False) -> None:
    bp = root / BASELINE_REL
    existing: dict[str, int] = {}
    if bp.is_file():
        existing = {
            k: int(v)
            for k, v in json.loads(bp.read_text(encoding="utf-8"))
            .get("grandfathered", {})
            .items()
        }
    sizes = scan_sizes(root)
    grandfathered: dict[str, int] = {}
    for rel, lines in sorted(sizes.items()):
        if lines <= MAX_NEW_FILE_LINES:
            continue
        if rel in existing and not allow_raise:
            grandfathered[rel] = min(existing[rel], lines)
        else:
            grandfathered[rel] = lines
    payload = {
        "max_new_file_lines": MAX_NEW_FILE_LINES,
        "grandfathered": grandfathered,
    }
    bp.write_text(json.dumps(payload, indent=2, sort_keys=False) + "\n", encoding="utf-8")
    print(
        f"file_size_ratchet: wrote {bp.relative_to(root)} "
        f"({len(grandfathered)} grandfathered files > {MAX_NEW_FILE_LINES} lines)"
    )


def run_self_test() -> bool:
    with tempfile.TemporaryDirectory(prefix="megu-filesize-ratchet-") as tmp:
        root = Path(tmp)
        (root / "src").mkdir(parents=True)
        (root / "tools").mkdir(parents=True)
        (root / "src/small.rs").write_text("fn ok() {}\n" * 100, encoding="utf-8")
        (root / "src/legacy.rs").write_text("fn old() {}\n" * 3000, encoding="utf-8")
        bp = root / BASELINE_REL
        bp.write_text(
            json.dumps(
                {"max_new_file_lines": 2500, "grandfathered": {"src/legacy.rs": 3000}}
            ),
            encoding="utf-8",
        )
        findings, scanned, _ = check_root(root, bp)
        assert scanned == 2 and not findings, f"clean baseline failed: {findings}"

        # Growing a grandfathered file by +1 line must fail closed.
        (root / "src/legacy.rs").write_text("fn old() {}\n" * 3001, encoding="utf-8")
        findings, _, _ = check_root(root, bp)
        assert len(findings) == 1 and "legacy.rs" in findings[0], f"growth missed: {findings}"
        (root / "src/legacy.rs").write_text("fn old() {}\n" * 2900, encoding="utf-8")

        # Adding a new >2500-line file must fail closed.
        (root / "src/new_god.rs").write_text("fn big() {}\n" * 2600, encoding="utf-8")
        findings, _, _ = check_root(root, bp)
        assert len(findings) == 1 and "new_god.rs" in findings[0], f"new big missed: {findings}"
    print("file_size_ratchet: self-test passed")
    return True


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--update", action="store_true", help="Ratchet baseline ceilings down")
    parser.add_argument("--allow-raise", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        return 0 if run_self_test() else 1
    if args.update:
        update_baseline(args.root, allow_raise=args.allow_raise)
        return 0
    findings, scanned, slack = check_root(args.root)
    if findings:
        for msg in findings:
            print(f"FAIL  {msg}", file=sys.stderr)
        print(f"file_size_ratchet: FAIL ({len(findings)} violation(s))", file=sys.stderr)
        return 1
    extra = f"; {slack} file(s) shrank (run --update to tighten)" if slack else ""
    print(
        f"file_size_ratchet: PASS ({scanned} src files, 0 violations{extra})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
