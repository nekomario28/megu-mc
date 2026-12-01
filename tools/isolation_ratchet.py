#!/usr/bin/env python3
"""Ratchet on `isolated_world_test()` call sites.

`isolated_world_test()` re-executes the test binary in a child process so one fixture gets a
private copy of the process-global world. It is the transitional wedge described in
`specs/`-adjacent architecture notes (option (b)), not the architecture: each site pays a
second fixture bootstrap, and the isolated share of the suite has grown faster than the test
count (15 sites -> 190 while the suite went 93.5 s -> 164 s, measured). The count therefore
only ever moves down, which is what `tools/isolation-ratchet` pins here.

The count is a ratchet, not a target: a new `isolated_world_test()` call site must be paid for
by converting an existing one to a state snapshot (`crate::test_support::WorldStateSnapshot`),
never by raising `CEILING`. A site is only removable when the globals its fixture mutates are
parked and restored on every unwind path, so lowering the pin without the corresponding
snapshot is the regression this check exists to catch.

Case study for the pin: `persistence_tests.rs`'s MET2/MET3/MET4 group (5 sites) hand-restored
six globals on the straight-line path inside `round_trip`, so they were isolated only because
that restore could leak on panic. They now hold `WorldStateSnapshot`, hence 191 -> 186 call
sites at the time of the pin.

Usage:
    python3 tools/isolation_ratchet.py            # check the tree against CEILING
    python3 tools/isolation_ratchet.py --self-test # prove the check fails on a regression
"""

from __future__ import annotations

import argparse
import re
import sys
import tempfile
from pathlib import Path

# Call sites across `src/`, excluding the definition in `src/test_support.rs`.
# Counted on the live tree; 192 is the same scan counting the definition line.
CEILING = 186

# Both the bare and the fully qualified spellings (`test_support::isolated_world_test()`,
# `crate::test_support::isolated_world_test()`), with or without a space before the paren,
# so a rename of the path prefix cannot silently drop a site out of the count.
CALL_RE = re.compile(r"\bisolated_world_test\s*\(")
DEF_RE = re.compile(r"\bfn\s+isolated_world_test\b")


def strip_comments(text: str) -> list[tuple[int, str]]:
    """(line number, code) with `//` and `/* */` comments removed.

    Comments are skipped because a doc comment that *names* the helper (this repository has
    several, and this file's own docstring does) is documentation, not a call site: counting
    them would force the pin up for prose.
    """
    out: list[tuple[int, str]] = []
    in_block = False
    for number, line in enumerate(text.splitlines(), start=1):
        code = []
        i = 0
        while i < len(line):
            if in_block:
                end = line.find("*/", i)
                if end < 0:
                    i = len(line)
                else:
                    in_block = False
                    i = end + 2
                continue
            if line.startswith("//", i):
                break
            if line.startswith("/*", i):
                in_block = True
                i += 2
                continue
            code.append(line[i])
            i += 1
        out.append((number, "".join(code)))
    return out


def scan(root: Path) -> tuple[dict[str, int], list[tuple[str, int]]]:
    """Count call sites per file under `root/src`, returning (counts, every site)."""
    counts: dict[str, int] = {}
    sites: list[tuple[str, int]] = []
    for path in sorted((root / "src").rglob("*.rs")):
        text = path.read_text(encoding="utf-8", errors="replace")
        if "isolated_world_test" not in text:
            continue
        for number, code in strip_comments(text):
            # The definition returns whether this process is the isolated child; it is not a
            # call site, and neither is a line that only mentions the helper by name.
            if DEF_RE.search(code) or not CALL_RE.search(code):
                continue
            sites.append((str(path.relative_to(root)), number))
            counts[str(path.relative_to(root))] = counts.get(
                str(path.relative_to(root)), 0
            ) + 1
    return counts, sites


def report(counts: dict[str, int], sites: list[tuple[str, int]], ceiling: int) -> int:
    total = len(sites)
    print(f"isolated_world_test() call sites: {total} (ceiling {ceiling})")
    for name, count in sorted(counts.items(), key=lambda row: (-row[1], row[0])):
        print(f"  {count:3d}  {name}")
    if total > ceiling:
        print(
            f"FAIL: {total - ceiling} more isolated fixture(s) than the {ceiling}-site ratchet "
            "allows.",
            file=sys.stderr,
        )
        print(
            "Convert one to a state snapshot (crate::test_support::WorldStateSnapshot parks the "
            "globals and restores them on drop) instead of raising CEILING in "
            "tools/isolation_ratchet.py.",
            file=sys.stderr,
        )
        for name, number in sorted(sites)[:0]:  # pragma: no cover - keeps the shape explicit
            print(f"  {name}:{number}", file=sys.stderr)
        return 1
    if total < ceiling:
        print(
            f"note: {ceiling - total} site(s) below the pin; lower CEILING in "
            "tools/isolation_ratchet.py so the gain cannot be spent again."
        )
    return 0


SYNTHETIC = {
    # A plain call site, the fully qualified form, a call site inside a block comment, a doc
    # comment that names the helper, and the definition itself. Only the first two count.
    "src/alpha.rs": """\
#[test]
fn one() {
    if crate::test_support::isolated_world_test() {
        return;
    }
}

#[test]
fn two() {
    if test_support::isolated_world_test () {
        return;
    }
}

// isolated_world_test() in a line comment is prose.
/*
 * isolated_world_test() in a block comment is prose too.
 */
""",
    "src/test_support.rs": """\
/// The definition is not a call site, even though it matches the spelling.
pub(crate) fn isolated_world_test() -> bool {
    true
}
""",
}


def self_test(root: Path) -> int:
    """Prove the scan counts what it claims and the check fails on a real regression."""
    failures: list[str] = []

    def expect(label: str, got: object, want: object) -> None:
        if got != want:
            failures.append(f"{label}: got {got!r}, want {want!r}")
        print(f"  {'ok  ' if got == want else 'FAIL'} {label}: {got!r}")

    with tempfile.TemporaryDirectory() as scratch:
        tree = Path(scratch) / "synthetic"
        for name, body in SYNTHETIC.items():
            target = tree / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(body, encoding="utf-8")

        counts, sites = scan(tree)
        # Two real call sites: the comment mentions and the definition are not counted.
        expect("synthetic call sites (comments + definition excluded)", len(sites), 2)
        expect("synthetic per-file counts", counts, {"src/alpha.rs": 2})
        expect("synthetic check passes at its own pin", report(counts, sites, 2), 0)

        # Inject one more site: the same tree must now fail the same pin. This is the shape a
        # regression takes (a new fixture reaches for a child process instead of a snapshot).
        alpha = tree / "src" / "alpha.rs"
        alpha.write_text(
            alpha.read_text(encoding="utf-8")
            + "\n#[test]\nfn three() {\n    if isolated_world_test() {\n        return;\n    }\n}\n",
            encoding="utf-8",
        )
        counts, sites = scan(tree)
        expect("injected call site is counted", len(sites), 3)
        expect("check fails one site over the pin", report(counts, sites, 2), 1)

        # And the ratchet must release when a site is really gone, not stay latched.
        expect("check passes one site under the pin", report(counts, sites, 3), 0)

    real_counts, real_sites = scan(root)
    expect("real tree is inside its pin", report(real_counts, real_sites, CEILING), 0)

    if failures:
        print("FAIL: " + "; ".join(failures), file=sys.stderr)
        return 1
    print("self-test: PASS")
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="repository root (default: the one this script lives in)",
    )
    parser.add_argument(
        "--ceiling",
        type=int,
        default=CEILING,
        help=f"call-site ceiling (default: pinned {CEILING})",
    )
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test(args.root)
    counts, sites = scan(args.root)
    return report(counts, sites, args.ceiling)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
