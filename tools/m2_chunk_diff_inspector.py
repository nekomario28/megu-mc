#!/usr/bin/env python3
"""Permanent M2 worldgen parity diff and regression inspector.

  tools/m2_chunk_diff_inspector.py --compare-receipts BEFORE.json AFTER.json [--top N]
                                   [--fail-on-regression] [--json]

  tools/m2_chunk_diff_inspector.py --native DIR --megu DIR [--seed S]
                                   [--dimension overworld|the_nether|the_end]
                                   [--chunk cx,cz] [--top N] [--y-min Y] [--y-max Y]
                                   [--band-height N] [--y-bands "0,63,128"]
                                   [--max-chunks N] [--json]

Why this exists: every M2 wave was triaged with a throwaway script under
`/data/tmp` — receipt deltas by hand, hotspot sorting, `(native -> megu)`
transition tallies, block-entity mismatch classification, column vertical runs.
Those scripts were deleted, so the same questions were re-answered from scratch
each wave and the answers could not be re-derived later. This tool is the durable
replacement: one command compares two `megu-m2-worldgen-parity/1` receipts, and
one command opens raw Anvil worlds through `tools/chunk_triage.py`'s
`load_native_chunk` to show where a diff lives.

`--compare-receipts` reads receipt facts only (totals, per-dimension totals,
per-chunk rows, coverage seeds/dimensions) and prints deltas plus the most
improved and any regressed chunks. `--fail-on-regression` turns a regressed
chunk into exit 1 so a wave gate can refuse the build.

`--native`/`--megu` compare a native capture against the port's saved world:
hotspot chunks, `(native_block_state -> megu_block_state)` transitions (state
and block-name-only), a Y band histogram (section cutoffs such as an iceberg
rule that only fires above y=63), block-entity mismatches split into
`downstream_of_block_diff` versus true `payload_only` (with the exact NBT field
diff), and — for one `--chunk` — collapsed per-column vertical runs.

All content facts come from the receipt/world data. Nothing here is a vanilla
block, item, or biome table: block names and states are read from the worlds, Y
bands are derived from `--band-height` or explicit `--y-bands` cutoffs.

Exit codes:
  0  report completed (or 0 regressed chunks when `--fail-on-regression` is set)
  1  regressed chunks with `--fail-on-regression`
  2  invalid input, missing/malformed receipt, or a requested chunk/world that
     cannot be read
"""
import argparse
import gzip
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import chunk_triage as ct  # noqa: E402
from vanilla_region_blocks import parse_nbt  # noqa: E402

RECEIPT_SCHEMA = "megu-m2-worldgen-parity/1"
REPORT_SCHEMA = "megu-m2-worldgen-inspector/1"
TOTAL_METRICS = ("cells", "block_mismatches", "block_entity_mismatches",
                 "missing_chunks", "extra_chunks", "window_mismatches")
DIMENSION_METRICS = ("cells", "block_mismatches", "block_entity_mismatches")
# A block entity is matched by position, so these keys are structural rather
# than payload and never appear as a payload diff.
BE_POSITION_KEYS = ("x", "y", "z")
# `keepPacked` is a save-format packing hint, not block entity content: the
# parity harness (`block_entity_map` in tools/m2_worldgen_parity_proof.py)
# excludes it, so counting it here would disagree with every receipt.
BE_IGNORED_KEYS = ("keepPacked",)
ABSENT = "<absent>"
DEFAULT_BAND_HEIGHT = 16
REGION_NAME_RE = re.compile(r"^r\.(-?\d+)\.(-?\d+)\.mca$")


class InspectorError(Exception):
    """Fail-closed error for missing, unreadable, or malformed inspector inputs."""


class ChunkLoadFailure(Exception):
    """A chunk one side of the comparison could not supply."""

    def __init__(self, role, cx, cz, reason):
        super().__init__(f"{role} chunk ({cx},{cz}): {reason}")
        self.role = role
        self.chunk = [cx, cz]
        self.reason = reason


# --------------------------------------------------------------------------- #
# Receipts
# --------------------------------------------------------------------------- #

def _require_int(mapping, key, where):
    value = mapping.get(key)
    if not isinstance(value, int) or isinstance(value, bool):
        raise InspectorError(f"{where}: missing or non-integer {key!r} (got {value!r})")
    return value


def load_receipt(path):
    """Load and validate one `megu-m2-worldgen-parity/1` receipt, fail closed."""
    receipt_path = Path(path)
    if not receipt_path.is_file():
        raise InspectorError(f"missing receipt file: {receipt_path}")
    try:
        data = json.loads(receipt_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise InspectorError(
            f"{receipt_path}: invalid JSON at line {exc.lineno}: {exc.msg}") from exc
    except (OSError, UnicodeDecodeError) as exc:
        raise InspectorError(f"{receipt_path}: unreadable receipt: {exc}") from exc
    if not isinstance(data, dict):
        raise InspectorError(f"{receipt_path}: receipt root must be an object")
    schema = data.get("schema")
    if schema != RECEIPT_SCHEMA:
        raise InspectorError(
            f"{receipt_path}: schema {schema!r}, expected {RECEIPT_SCHEMA!r}")
    totals = data.get("totals")
    if not isinstance(totals, dict):
        raise InspectorError(f"{receipt_path}: missing totals object")
    for metric in TOTAL_METRICS:
        _require_int(totals, metric, f"{receipt_path} totals")
    dimensions = data.get("dimensions")
    if not isinstance(dimensions, dict) or not dimensions:
        raise InspectorError(f"{receipt_path}: missing dimensions object")
    for name, body in dimensions.items():
        if not isinstance(body, dict):
            raise InspectorError(
                f"{receipt_path}: dimensions[{name!r}] must be an object")
        for metric in DIMENSION_METRICS:
            _require_int(body, metric, f"{receipt_path} dimensions[{name!r}]")
        chunks = body.get("chunks")
        if chunks is not None and not isinstance(chunks, list):
            raise InspectorError(
                f"{receipt_path}: dimensions[{name!r}].chunks must be a list")
    coverage = data.get("coverage")
    if coverage is not None and not isinstance(coverage, dict):
        raise InspectorError(f"{receipt_path}: coverage must be an object")
    return data


def receipt_coverage(receipt):
    """Seeds, dimension names and coverage counts a receipt declares."""
    coverage = receipt.get("coverage") or {}
    seeds = []
    for seed in coverage.get("seeds") or []:
        if not isinstance(seed, int) or isinstance(seed, bool):
            raise InspectorError(f"coverage.seeds holds non-integer {seed!r}")
        seeds.append(seed)
    counts = coverage.get("counts") or {}
    if not isinstance(counts, dict):
        raise InspectorError("coverage.counts must be an object")
    return {
        "seeds": sorted(set(seeds)),
        "dimensions": sorted(str(name) for name in (coverage.get("dimensions") or {})),
        "counts": {str(k): v for k, v in counts.items() if isinstance(v, int)},
    }


def receipt_identity(path, receipt):
    coverage = receipt_coverage(receipt)
    return {
        "path": str(Path(path)),
        "schema": receipt.get("schema"),
        "verdict": receipt.get("verdict"),
        "git_sha": receipt.get("git_sha"),
        "inventory_digest": receipt.get("inventory_digest"),
        "unknown_biome_quarts": receipt.get("unknown_biome_quarts"),
        "seeds": coverage["seeds"],
        "dimensions": coverage["dimensions"],
        "samples": len(receipt.get("samples") or []),
    }


def receipt_chunks(receipt):
    """Per-chunk mismatch rows keyed by `(dimension, seed, cx, cz)`.

    A duplicate row is counted rather than hidden, and the last row wins: a
    receipt must never appear to carry fewer chunks than it lists.
    """
    rows = {}
    duplicates = 0
    for dimension, body in receipt["dimensions"].items():
        for raw in body.get("chunks") or []:
            if not isinstance(raw, dict):
                raise InspectorError(
                    f"dimensions[{dimension!r}].chunks holds a non-object row")
            coords = raw.get("chunk")
            if (not isinstance(coords, list) or len(coords) != 2
                    or not all(isinstance(c, int) and not isinstance(c, bool) for c in coords)):
                raise InspectorError(
                    f"dimensions[{dimension!r}] chunk row missing [cx, cz]: {coords!r}")
            seed = raw.get("seed", 0)
            if not isinstance(seed, int) or isinstance(seed, bool):
                raise InspectorError(f"chunk {coords} seed {seed!r} is not an integer")
            key = (dimension, seed, coords[0], coords[1])
            if key in rows:
                duplicates += 1
            rows[key] = {
                "dimension": dimension,
                "seed": seed,
                "chunk": [coords[0], coords[1]],
                "cells": _require_int(raw, "cells", f"chunk {coords}"),
                "block_mismatches": _require_int(raw, "block_mismatches", f"chunk {coords}"),
                "block_entity_mismatches": _require_int(
                    raw, "block_entity_mismatches", f"chunk {coords}"),
                "structures": list(raw.get("structures") or []),
            }
    return rows, duplicates


def cell_match_pct(mismatches, cells):
    """Percentage of cells that match; a zero-cell scope is a hard error."""
    if cells <= 0:
        raise InspectorError(f"cannot compute a match rate over {cells} cells")
    return 100.0 * (cells - mismatches) / cells


def _delta_text(delta):
    return "0" if delta == 0 else f"{delta:+,}"


def compare_receipts(before_path, after_path, *, top=10):
    """Wave-over-wave receipt comparison: totals, dimensions, chunks, coverage."""
    before = load_receipt(before_path)
    after = load_receipt(after_path)
    report = {
        "schema": REPORT_SCHEMA,
        "mode": "compare_receipts",
        "before": receipt_identity(before_path, before),
        "after": receipt_identity(after_path, after),
        "totals": {},
        "cell_match": {},
        "dimensions": {},
        "coverage": {},
        "chunks": {},
        "improved": [],
        "regressed": [],
        "cells_changed": [],
    }
    for metric in TOTAL_METRICS:
        value_before = before["totals"][metric]
        value_after = after["totals"][metric]
        report["totals"][metric] = {
            "before": value_before,
            "after": value_after,
            "delta": value_after - value_before,
        }

    report["cell_match"] = {
        "before": round(cell_match_pct(before["totals"]["block_mismatches"],
                                       before["totals"]["cells"]), 6),
        "after": round(cell_match_pct(after["totals"]["block_mismatches"],
                                      after["totals"]["cells"]), 6),
    }
    report["cell_match"]["delta"] = round(
        report["cell_match"]["after"] - report["cell_match"]["before"], 6)

    for dimension in sorted(set(before["dimensions"]) | set(after["dimensions"])):
        entry = {"before": None, "after": None}
        for label, receipt in (("before", before), ("after", after)):
            body = receipt["dimensions"].get(dimension)
            if body is None:
                continue
            entry[label] = {metric: body[metric] for metric in DIMENSION_METRICS}
            entry[label]["chunks"] = len(body.get("chunks") or [])
            entry[label]["cell_match_pct"] = round(
                cell_match_pct(body["block_mismatches"], body["cells"]), 6)
        for metric in (*DIMENSION_METRICS, "chunks", "cell_match_pct"):
            if entry["before"] is None or entry["after"] is None:
                entry[f"{metric}_delta"] = None
            else:
                entry[f"{metric}_delta"] = round(
                    entry["after"][metric] - entry["before"][metric], 6)
        report["dimensions"][dimension] = entry

    coverage_before = receipt_coverage(before)
    coverage_after = receipt_coverage(after)
    report["coverage"] = {
        "seeds": {
            "before": coverage_before["seeds"],
            "after": coverage_after["seeds"],
            "added": sorted(set(coverage_after["seeds"]) - set(coverage_before["seeds"])),
            "removed": sorted(set(coverage_before["seeds"]) - set(coverage_after["seeds"])),
        },
        "dimensions": {
            "before": coverage_before["dimensions"],
            "after": coverage_after["dimensions"],
            "added": sorted(set(coverage_after["dimensions"])
                            - set(coverage_before["dimensions"])),
            "removed": sorted(set(coverage_before["dimensions"])
                              - set(coverage_after["dimensions"])),
        },
        "counts": {},
        "unknown_biome_quarts": {
            "before": before.get("unknown_biome_quarts"),
            "after": after.get("unknown_biome_quarts"),
            "delta": None,
        },
    }
    for key in sorted(set(coverage_before["counts"]) | set(coverage_after["counts"])):
        value_before = coverage_before["counts"].get(key)
        value_after = coverage_after["counts"].get(key)
        report["coverage"]["counts"][key] = {
            "before": value_before,
            "after": value_after,
            "delta": None if value_before is None or value_after is None
            else value_after - value_before,
        }
    quarts_before = before.get("unknown_biome_quarts")
    quarts_after = after.get("unknown_biome_quarts")
    if isinstance(quarts_before, int) and isinstance(quarts_after, int):
        report["coverage"]["unknown_biome_quarts"]["delta"] = quarts_after - quarts_before

    chunks_before, duplicates_before = receipt_chunks(before)
    chunks_after, duplicates_after = receipt_chunks(after)
    report["chunks"] = {
        "before": len(chunks_before),
        "after": len(chunks_after),
        "compared": 0,
        "added": 0,
        "removed": 0,
        "unchanged": 0,
        "duplicate_rows": {"before": duplicates_before, "after": duplicates_after},
    }
    for key in sorted(set(chunks_before) | set(chunks_after)):
        row_before = chunks_before.get(key)
        row_after = chunks_after.get(key)
        if row_before is None:
            report["chunks"]["added"] += 1
            continue
        if row_after is None:
            report["chunks"]["removed"] += 1
            continue
        report["chunks"]["compared"] += 1
        delta_block = row_after["block_mismatches"] - row_before["block_mismatches"]
        delta_be = (row_after["block_entity_mismatches"]
                    - row_before["block_entity_mismatches"])
        delta_cells = row_after["cells"] - row_before["cells"]
        row = {
            "dimension": key[0],
            "seed": key[1],
            "chunk": [key[2], key[3]],
            "cells_before": row_before["cells"],
            "cells_after": row_after["cells"],
            "block_mismatches_before": row_before["block_mismatches"],
            "block_mismatches_after": row_after["block_mismatches"],
            "block_mismatches_delta": delta_block,
            "block_entity_mismatches_before": row_before["block_entity_mismatches"],
            "block_entity_mismatches_after": row_after["block_entity_mismatches"],
            "block_entity_mismatches_delta": delta_be,
            "mismatch_delta": delta_block + delta_be,
            "structures": row_after["structures"],
        }
        if delta_block > 0 or delta_be > 0:
            report["regressed"].append(row)
        elif delta_block < 0 or delta_be < 0:
            report["improved"].append(row)
        elif delta_cells != 0:
            report["cells_changed"].append(row)
        else:
            report["chunks"]["unchanged"] += 1

    report["improved"].sort(
        key=lambda row: (row["mismatch_delta"], row["dimension"], row["chunk"]))
    report["regressed"].sort(
        key=lambda row: (-row["mismatch_delta"], row["dimension"], row["chunk"]))
    report["improved_count"] = len(report["improved"])
    report["regression_count"] = len(report["regressed"])
    report["improved"] = report["improved"][:top]
    report["regressed"] = report["regressed"][:top]
    return report


def _short_sha(sha):
    return sha[:7] if isinstance(sha, str) and sha else "-"


def _table(headers, rows):
    widths = []
    for index, header in enumerate(headers):
        width = len(str(header))
        for row in rows:
            width = max(width, len(str(row[index])))
        widths.append(width)
    lines = []
    header_cells = [str(headers[0]).ljust(widths[0])]
    header_cells += [str(header).rjust(widths[index])
                     for index, header in enumerate(headers[1:], start=1)]
    lines.append("  " + "  ".join(header_cells))
    for row in rows:
        cells = [str(row[0]).ljust(widths[0])]
        cells += [str(value).rjust(widths[index])
                  for index, value in enumerate(row[1:], start=1)]
        lines.append("  " + "  ".join(cells))
    return "\n".join(lines)


def _format_chunk_row(row):
    return (f"  {row['dimension']} seed {row['seed']} {tuple(row['chunk'])}"
            f"  blocks {row['block_mismatches_before']:,} ->"
            f" {row['block_mismatches_after']:,}"
            f" ({_delta_text(row['block_mismatches_delta'])})"
            f"  BE {row['block_entity_mismatches_before']:,} ->"
            f" {row['block_entity_mismatches_after']:,}"
            f" ({_delta_text(row['block_entity_mismatches_delta'])})")


def format_compare(report):
    """Compact text rendering of a `--compare-receipts` report."""
    lines = ["M2 receipt comparison"]
    for label in ("before", "after"):
        identity = report[label]
        lines.append(f"  {label:<7} {identity['path']}")
        lines.append(f"          verdict {identity['verdict']}"
                     f"  git {_short_sha(identity['git_sha'])}"
                     f"  seeds {identity['seeds']}"
                     f"  samples {identity['samples']}")
    lines.append("")
    rows = []
    for metric in TOTAL_METRICS:
        row = report["totals"][metric]
        rows.append((metric, f"{row['before']:,}", f"{row['after']:,}",
                     _delta_text(row["delta"])))
    match = report["cell_match"]
    rows.append(("cell match %", f"{match['before']:.4f}", f"{match['after']:.4f}",
                 f"{match['delta']:+.4f}"))
    lines.append("totals")
    lines.append(_table(("metric", "before", "after", "delta"), rows))

    lines.append("")
    lines.append("dimensions")
    dim_rows = []
    for name, entry in report["dimensions"].items():
        if entry["before"] is None or entry["after"] is None:
            note = "added" if entry["before"] is None else "removed"
            dim_rows.append((name, "n/a", "n/a", "n/a", "n/a", "n/a", note))
            continue
        after = entry["after"]
        dim_rows.append((
            name,
            f"{after['cells']:,} ({_delta_text(entry['cells_delta'])})",
            f"{after['block_mismatches']:,} ({_delta_text(entry['block_mismatches_delta'])})",
            f"{after['block_entity_mismatches']:,}"
            f" ({_delta_text(entry['block_entity_mismatches_delta'])})",
            f"{after['chunks']:,} ({_delta_text(entry['chunks_delta'])})",
            f"{after['cell_match_pct']:.4f} ({entry['cell_match_pct_delta']:+.4f})",
            "",
        ))
    lines.append(_table(
        ("dimension", "cells", "blocks", "BE", "chunks", "match %", "note"), dim_rows))

    coverage = report["coverage"]
    lines.append("")
    lines.append("coverage")
    seeds = coverage["seeds"]
    if not seeds["added"] and not seeds["removed"]:
        lines.append(f"  seeds       unchanged {seeds['before']}")
    else:
        lines.append(f"  seeds       added {seeds['added']} removed {seeds['removed']}"
                     f" (before {seeds['before']}, after {seeds['after']})")
    dims = coverage["dimensions"]
    if not dims["added"] and not dims["removed"]:
        lines.append(f"  dimensions  unchanged {dims['before']}")
    else:
        lines.append(f"  dimensions  added {dims['added']} removed {dims['removed']}")
    quarts = coverage["unknown_biome_quarts"]
    quart_delta = quarts["delta"]
    lines.append(f"  unknown_biome_quarts  {quarts['before']} -> {quarts['after']}"
                 f" ({_delta_text(quart_delta) if quart_delta is not None else 'n/a'})")
    if coverage["counts"]:
        parts = []
        for key, row in coverage["counts"].items():
            delta = row["delta"]
            parts.append(f"{key} {row['before']} -> {row['after']}"
                         + (f" ({_delta_text(delta)})" if delta is not None else ""))
        lines.append("  counts      " + "  ".join(parts))

    chunks = report["chunks"]
    lines.append("")
    lines.append(f"chunks  {chunks['compared']} compared, {chunks['added']} added,"
                 f" {chunks['removed']} removed, {chunks['unchanged']} unchanged,"
                 f" {len(report['cells_changed'])} cell-count changed")
    duplicates = chunks["duplicate_rows"]
    if duplicates["before"] or duplicates["after"]:
        lines.append(f"  WARNING duplicate chunk rows: before {duplicates['before']},"
                     f" after {duplicates['after']}")

    lines.append("")
    lines.append(f"improved chunks: {report['improved_count']}"
                 f" (showing {len(report['improved'])})")
    if not report["improved"]:
        lines.append("  none")
    for row in report["improved"]:
        lines.append(_format_chunk_row(row))

    lines.append("")
    if report["regressed"]:
        lines.append(f"REGRESSED chunks: {report['regression_count']}"
                     f" (showing {len(report['regressed'])})")
        for row in report["regressed"]:
            lines.append(_format_chunk_row(row))
    else:
        lines.append("REGRESSED chunks: none")
    return "\n".join(lines)


# --------------------------------------------------------------------------- #
# Native world inspection
# --------------------------------------------------------------------------- #

def parse_chunk_arg(text):
    parts = [part.strip() for part in str(text).split(",")]
    if len(parts) != 2:
        raise InspectorError(f"--chunk expects 'cx,cz', got {text!r}")
    try:
        return int(parts[0]), int(parts[1])
    except ValueError as exc:
        raise InspectorError(f"--chunk expects integer 'cx,cz', got {text!r}") from exc


def parse_y_bands(text):
    try:
        cuts = [int(part.strip()) for part in str(text).split(",") if part.strip()]
    except ValueError as exc:
        raise InspectorError(
            f"--y-bands expects comma-separated integers, got {text!r}") from exc
    if not cuts:
        raise InspectorError("--y-bands needs at least one cutoff")
    if cuts != sorted(set(cuts)):
        raise InspectorError(f"--y-bands cutoffs must be unique and ascending, got {cuts}")
    return cuts


def read_world_seed(world):
    """World seed from `level.dat`, or None when that file is absent."""
    level_dat = ct.resolve_level_dat(world)
    if level_dat is None:
        return None
    root, _ = parse_nbt(gzip.decompress(Path(level_dat).read_bytes()))
    if not isinstance(root, dict):
        raise InspectorError(f"invalid NBT root in {level_dat}")
    data = root.get("Data") or {}
    seed = (data.get("WorldGenSettings") or {}).get("seed")
    if seed is None:
        seed = data.get("RandomSeed")
    return None if seed is None else int(seed)


def resolve_world_dir(root, dimension):
    """The dimension directory holding `region/` for `root`."""
    base = Path(root)
    if not base.is_dir():
        raise InspectorError(f"world directory does not exist: {base}")
    try:
        return ct.resolve_dimension_world(str(base), dim=dimension)
    except ct.TriageError as exc:
        raise InspectorError(str(exc)) from exc


def iter_region_chunks(world):
    """Every chunk coordinate present in `world/region`, sorted.

    The region header is the authoritative list of present chunks: region files
    are allocated lazily, so an unallocated slot has no chunk to compare.
    """
    region_dir = Path(world) / "region"
    if not region_dir.is_dir():
        raise InspectorError(f"missing region directory: {region_dir}")
    coords = []
    for path in sorted(region_dir.iterdir()):
        match = REGION_NAME_RE.match(path.name)
        if not match:
            continue
        rx, rz = int(match.group(1)), int(match.group(2))
        with open(path, "rb") as handle:
            header = handle.read(4096)
        if not header:
            # A server pre-touches region files it never wrote to; an empty file
            # has no location table and therefore no chunk.
            continue
        if len(header) < 4096:
            raise InspectorError(f"truncated region header: {path}")
        for index in range(1024):
            entry = header[index * 4:index * 4 + 4]
            if entry[:3] == b"\x00\x00\x00":
                continue
            coords.append((rx * 32 + (index % 32), rz * 32 + (index // 32)))
    coords.sort()
    return coords


def compare_chunk_cells(native, megu):
    """Per-cell diffs between two loaded chunk dicts over one shared window."""
    if native["min_y"] != megu["min_y"] or native["height"] != megu["height"]:
        raise InspectorError(
            f"window mismatch for chunk ({native['cx']},{native['cz']}):"
            f" native y={native['min_y']}+{native['height']},"
            f" megu y={megu['min_y']}+{megu['height']}")
    min_y = native["min_y"]
    cx, cz = native["cx"], native["cz"]
    diffs = []
    for index, (state_native, state_megu) in enumerate(zip(native["cells"], megu["cells"])):
        if state_native == state_megu:
            continue
        diffs.append({
            "x": cx * 16 + (index & 15),
            "y": min_y + (index >> 8),
            "z": cz * 16 + ((index >> 4) & 15),
            "native": state_native,
            "megu": state_megu,
        })
    return diffs


def block_name(state):
    """Block name of a canonical block state, properties dropped."""
    return state.split("[", 1)[0]


def transition_rows(counter, *, top=None):
    ordered = sorted(counter.items(), key=lambda item: (-item[1], item[0]))
    if top is not None:
        ordered = ordered[:top]
    return [{"native": pair[0], "megu": pair[1], "count": count}
            for pair, count in ordered]


def y_band_key(y, *, band_height=DEFAULT_BAND_HEIGHT, cuts=None):
    """The `(low, high)` band one y value falls into."""
    if cuts is not None:
        previous = None
        for cut in cuts:
            if y < cut:
                return (previous, cut)
            previous = cut
        return (previous, None)
    if band_height <= 0:
        raise InspectorError(f"band height must be positive, got {band_height}")
    low = (y // band_height) * band_height
    return (low, low + band_height)


def _band_label(low, high):
    if low is None:
        return f"<{high}"
    if high is None:
        return f"{low}+"
    return f"{low}..{high - 1}"


def band_rows(counter):
    """`(low, high) -> count` bands as ordered report rows."""
    rows = [{"band": [low, high], "label": _band_label(low, high), "count": count}
            for (low, high), count in counter.items()]
    rows.sort(key=lambda row: (row["band"][0] is not None, row["band"][0] or 0))
    return rows


def column_runs(diffs):
    """Collapse column diffs into vertical runs of one `native -> megu` pair.

    A y-shift bug becomes a handful of long runs instead of one line per cell,
    which is what makes a deep dive readable.
    """
    by_column = defaultdict(list)
    for diff in diffs:
        by_column[(diff["x"] % 16, diff["z"] % 16)].append(diff)
    runs = []
    for (lx, lz), items in sorted(by_column.items()):
        items.sort(key=lambda diff: diff["y"])
        current = None
        for diff in items:
            if (current is not None
                    and current["native"] == diff["native"]
                    and current["megu"] == diff["megu"]
                    and current["y1"] + 1 == diff["y"]):
                current["y1"] = diff["y"]
                current["cells"] += 1
                continue
            if current is not None:
                runs.append(current)
            current = {"lx": lx, "lz": lz, "y0": diff["y"], "y1": diff["y"],
                       "native": diff["native"], "megu": diff["megu"], "cells": 1}
        if current is not None:
            runs.append(current)
    runs.sort(key=lambda run: (-run["cells"], run["lz"], run["lx"], run["y0"]))
    return runs


def _jsonable(value, limit=160):
    """JSON-safe, bounded rendering of an NBT value."""
    if isinstance(value, bytes):
        text = value.hex()
        return text if len(text) <= limit else text[:limit] + "..."
    if isinstance(value, (dict, list)):
        text = json.dumps(value, sort_keys=True, default=str)
        return value if len(text) <= limit else text[:limit] + "..."
    return value


def _flatten_value_diff(native, megu, prefix, out):
    if isinstance(native, dict) and isinstance(megu, dict):
        for key in sorted(set(native) | set(megu)):
            child = f"{prefix}.{key}" if prefix else key
            _flatten_value_diff(native.get(key, ABSENT), megu.get(key, ABSENT), child, out)
        return
    if isinstance(native, list) and isinstance(megu, list):
        if len(native) == len(megu):
            for index, (left, right) in enumerate(zip(native, megu)):
                _flatten_value_diff(left, right, f"{prefix}[{index}]", out)
            return
    if native == megu:
        return
    out.append({"key": prefix, "native": _jsonable(native), "megu": _jsonable(megu)})


def nbt_field_diff(native, megu, *, ignore=BE_POSITION_KEYS + BE_IGNORED_KEYS):
    """Field-level NBT diff: top-level presence plus dotted-path value diffs."""
    native_keys = set(native) - set(ignore)
    megu_keys = set(megu) - set(ignore)
    value_diffs = []
    for key in sorted(native_keys & megu_keys):
        _flatten_value_diff(native[key], megu[key], key, value_diffs)
    return {
        "missing_keys": sorted(native_keys - megu_keys),
        "extra_keys": sorted(megu_keys - native_keys),
        "value_diffs": value_diffs,
    }


def block_entity_index(nbt):
    """Block entities keyed by absolute position, plus the unpositioned count."""
    index = {}
    unpositioned = 0
    for entry in nbt.get("block_entities") or []:
        if not isinstance(entry, dict) or any(key not in entry for key in BE_POSITION_KEYS):
            unpositioned += 1
            continue
        index[tuple(int(entry[key]) for key in BE_POSITION_KEYS)] = entry
    return index, unpositioned


def compare_block_entities(native_nbt, megu_nbt, block_diff_positions):
    """Classify BE mismatches, keeping the exact field diff of payload-only ones.

    A BE on a cell whose block already differs is downstream of the block diff:
    its payload is not an independent defect. Everything else is compared field
    by field, so `payload_only` counts true payload defects only.
    """
    native_index, native_unpositioned = block_entity_index(native_nbt)
    megu_index, megu_unpositioned = block_entity_index(megu_nbt)
    result = {
        "native_count": len(native_index),
        "megu_count": len(megu_index),
        "unpositioned": {"native": native_unpositioned, "megu": megu_unpositioned},
        "matched": 0,
        "downstream_of_block_diff": [],
        "payload_only": [],
        "native_only": [],
        "megu_only": [],
    }
    for position in sorted(set(native_index) | set(megu_index)):
        entry_native = native_index.get(position)
        entry_megu = megu_index.get(position)
        if entry_native is None:
            result["megu_only"].append({"pos": list(position), "id": entry_megu.get("id")})
            continue
        if entry_megu is None:
            result["native_only"].append({"pos": list(position), "id": entry_native.get("id")})
            continue
        if position in block_diff_positions:
            result["downstream_of_block_diff"].append({
                "pos": list(position),
                "id": entry_native.get("id"),
                "megu_id": entry_megu.get("id"),
            })
            continue
        diff = nbt_field_diff(entry_native, entry_megu)
        if diff["missing_keys"] or diff["extra_keys"] or diff["value_diffs"]:
            result["payload_only"].append({
                "pos": list(position),
                "id": entry_native.get("id"),
                "diff": diff,
            })
        else:
            result["matched"] += 1
    result["mismatch_count"] = (
        len(result["downstream_of_block_diff"]) + len(result["payload_only"])
        + len(result["native_only"]) + len(result["megu_only"])
        + abs(native_unpositioned - megu_unpositioned))
    return result


def chunk_structures(nbt):
    starts = (nbt.get("structures") or {}).get("starts") or {}
    return sorted(str(name) for name in starts)


def load_chunk_pair(native_dir, megu_dir, cx, cz, nbt_cache):
    """Load one chunk from both worlds over their union window."""
    try:
        native = ct.load_native_chunk(native_dir, cx, cz, nbt_cache=nbt_cache,
                                      out_of_window="report")
    except ct.TriageError as exc:
        raise ChunkLoadFailure("native", cx, cz, str(exc)) from exc
    try:
        megu = ct.load_native_chunk(megu_dir, cx, cz, nbt_cache=nbt_cache,
                                    out_of_window="report")
    except ct.TriageError as exc:
        raise ChunkLoadFailure("megu", cx, cz, str(exc)) from exc
    low = min(native["min_y"], megu["min_y"])
    high = max(native["min_y"] + native["height"], megu["min_y"] + megu["height"])
    height = high - low
    try:
        if (native["min_y"], native["height"]) != (low, height):
            native = ct.load_native_chunk(native_dir, cx, cz, nbt_cache=nbt_cache,
                                          min_y_override=low, height_override=height,
                                          out_of_window="report")
        if (megu["min_y"], megu["height"]) != (low, height):
            megu = ct.load_native_chunk(megu_dir, cx, cz, nbt_cache=nbt_cache,
                                        min_y_override=low, height_override=height,
                                        out_of_window="report")
    except ct.TriageError as exc:
        raise ChunkLoadFailure("window", cx, cz, str(exc)) from exc
    return native, megu


def inspect_worlds(native_root, megu_root, *, seed=None, dimension="overworld",
                   chunk=None, top=10, y_min=None, y_max=None,
                   band_height=DEFAULT_BAND_HEIGHT, y_bands=None, max_chunks=None):
    """Diff a native capture against the port's world, chunk by chunk."""
    warnings = []
    native_dir = resolve_world_dir(native_root, dimension)
    megu_dir = resolve_world_dir(megu_root, dimension)
    level_seeds = {}
    for label, world in (("native", native_dir), ("megu", megu_dir)):
        try:
            level_seeds[label] = read_world_seed(world)
        except Exception as exc:  # a corrupt level.dat must not hide the chunk diff
            level_seeds[label] = None
            warnings.append(f"{label} level.dat seed unreadable: {exc}")
    if seed is None:
        seed = (level_seeds["native"] if level_seeds["native"] is not None
                else level_seeds["megu"])
    else:
        for label, value in level_seeds.items():
            if value is not None and value != seed:
                raise InspectorError(
                    f"{label} world seed {value} != --seed {seed}; pass the seed the"
                    " world was actually generated with")

    if chunk is not None:
        coords = [chunk]
    else:
        coords = iter_region_chunks(native_dir)
        if max_chunks is not None:
            if max_chunks <= 0:
                raise InspectorError(f"--max-chunks must be positive, got {max_chunks}")
            coords = coords[:max_chunks]
    if not coords:
        raise InspectorError(f"no chunks found in {native_dir}/region")

    nbt_cache = {}
    windows = set()
    missing = {"native": [], "megu": [], "other": []}
    hotspots = []
    transitions_state = Counter()
    transitions_name = Counter()
    bands = Counter()
    be_totals = {
        "native_count": 0,
        "megu_count": 0,
        "matched": 0,
        "downstream_of_block_diff": 0,
        "payload_only": 0,
        "native_only": 0,
        "megu_only": 0,
        "unpositioned": {"native": 0, "megu": 0},
        "ignored_keys": list(BE_IGNORED_KEYS),
        "sample_cap": None,
        "payload_only_samples": [],
        "native_only_samples": [],
        "megu_only_samples": [],
    }
    totals = {"cells": 0, "block_mismatches": 0, "block_entity_mismatches": 0}
    chunk_diffs = None
    chunk_structures_found = []
    sample_cap = None if chunk is not None else max(top, 1)
    be_totals["sample_cap"] = sample_cap

    for cx, cz in coords:
        try:
            native, megu = load_chunk_pair(native_dir, megu_dir, cx, cz, nbt_cache)
        except ChunkLoadFailure as exc:
            if chunk is not None:
                raise InspectorError(str(exc)) from exc
            bucket = exc.role if exc.role in missing else "other"
            missing[bucket].append({"chunk": exc.chunk, "reason": exc.reason})
            continue

        windows.add((native["min_y"], native["height"]))
        diffs = compare_chunk_cells(native, megu)
        # BE classification uses every block diff, not just the reported y band:
        # a BE below a filtered-out block diff is still downstream of it.
        positions = {(diff["x"], diff["y"], diff["z"]) for diff in diffs}
        if y_min is not None or y_max is not None:
            diffs = [diff for diff in diffs
                     if (y_min is None or diff["y"] >= y_min)
                     and (y_max is None or diff["y"] <= y_max)]
        totals["cells"] += len(native["cells"])
        totals["block_mismatches"] += len(diffs)
        for diff in diffs:
            transitions_state[(diff["native"], diff["megu"])] += 1
            transitions_name[(block_name(diff["native"]), block_name(diff["megu"]))] += 1
            bands[y_band_key(diff["y"], band_height=band_height, cuts=y_bands)] += 1

        block_entities = compare_block_entities(native["nbt"], megu["nbt"], positions)
        totals["block_entity_mismatches"] += block_entities["mismatch_count"]
        be_totals["native_count"] += block_entities["native_count"]
        be_totals["megu_count"] += block_entities["megu_count"]
        be_totals["matched"] += block_entities["matched"]
        for bucket in ("downstream_of_block_diff", "payload_only",
                       "native_only", "megu_only"):
            be_totals[bucket] += len(block_entities[bucket])
        for label in ("native", "megu"):
            be_totals["unpositioned"][label] += block_entities["unpositioned"][label]
        for bucket in ("payload_only", "native_only", "megu_only"):
            samples = be_totals[f"{bucket}_samples"]
            for entry in block_entities[bucket]:
                if sample_cap is not None and len(samples) >= sample_cap:
                    break
                samples.append({**entry, "chunk": [cx, cz]})

        hotspot = {
            "dimension": dimension,
            "seed": seed,
            "chunk": [cx, cz],
            "cells": len(native["cells"]),
            "block_mismatches": len(diffs),
            "block_entity_mismatches": block_entities["mismatch_count"],
            "structures": chunk_structures(native["nbt"]),
        }
        hotspots.append(hotspot)
        if chunk is not None:
            chunk_diffs = diffs
            chunk_structures_found = hotspot["structures"]

    if not hotspots:
        raise InspectorError(f"no comparable chunk between {native_dir} and {megu_dir}")

    hotspots.sort(key=lambda row: (-row["block_mismatches"],
                                   -row["block_entity_mismatches"],
                                   row["chunk"]))
    report = {
        "schema": REPORT_SCHEMA,
        "mode": "native",
        "dimension": dimension,
        "native": {"root": str(native_root), "world": native_dir,
                   "level_seed": level_seeds["native"]},
        "megu": {"root": str(megu_root), "world": megu_dir,
                 "level_seed": level_seeds["megu"]},
        "seed": seed,
        "options": {
            "top": top,
            "y_min": y_min,
            "y_max": y_max,
            "band_height": None if y_bands is not None else band_height,
            "y_bands": list(y_bands) if y_bands is not None else None,
            "chunk": list(chunk) if chunk is not None else None,
            "max_chunks": max_chunks,
        },
        "windows": [{"min_y": low, "height": height}
                    for low, height in sorted(windows)],
        "chunks": {
            "requested": len(coords),
            "compared": len(hotspots),
            "missing_native": missing["native"],
            "missing_megu": missing["megu"],
            "missing_other": missing["other"],
        },
        "totals": {
            "cells": totals["cells"],
            "block_mismatches": totals["block_mismatches"],
            "block_entity_mismatches": totals["block_entity_mismatches"],
        },
        "hotspots": hotspots[:top],
        "transitions": transition_rows(transitions_state, top=top),
        "transitions_names": transition_rows(transitions_name, top=top),
        "y_bands": band_rows(bands),
        "block_entities": be_totals,
        "columns": None,
        "chunk_structures": chunk_structures_found,
        "warnings": warnings,
    }
    report["totals"]["cell_match_pct"] = round(
        cell_match_pct(totals["block_mismatches"], totals["cells"]), 6)
    if chunk is not None:
        report["columns"] = column_runs(chunk_diffs or [])
    return report


def format_native(report):
    """Compact text rendering of a `--native/--megu` report."""
    lines = ["M2 native chunk diff"]
    lines.append(f"  dimension {report['dimension']}")
    for label in ("native", "megu"):
        body = report[label]
        lines.append(f"  {label:<7} {body['world']}  seed {report['seed']}"
                     f" (level.dat {body['level_seed']})")
    for window in report["windows"]:
        lines.append(f"  window  y={window['min_y']}.."
                     f"{window['min_y'] + window['height'] - 1}"
                     f" ({window['height']})")
    chunks = report["chunks"]
    lines.append(f"  chunks  {chunks['compared']}/{chunks['requested']} compared"
                 + (f", {len(chunks['missing_native'])} missing native"
                    if chunks["missing_native"] else "")
                 + (f", {len(chunks['missing_megu'])} missing megu"
                    if chunks["missing_megu"] else "")
                 + (f", {len(chunks['missing_other'])} unreadable"
                    if chunks["missing_other"] else ""))
    for warning in report["warnings"]:
        lines.append(f"  WARNING {warning}")
    options = report["options"]
    if options["y_min"] is not None or options["y_max"] is not None:
        lines.append(f"  filter  y={options['y_min']}..{options['y_max']}")

    totals = report["totals"]
    lines.append("")
    lines.append("totals")
    lines.append(f"  cells {totals['cells']:,}  blocks {totals['block_mismatches']:,}"
                 f"  BE {totals['block_entity_mismatches']:,}"
                 f"  match {totals['cell_match_pct']:.4f}%")

    lines.append("")
    lines.append(f"top {len(report['hotspots'])} hotspot chunks")
    if not report["hotspots"]:
        lines.append("  none")
    for row in report["hotspots"]:
        structures = (f"  structures {','.join(row['structures'])}"
                      if row["structures"] else "")
        lines.append(f"  {tuple(row['chunk'])}  blocks {row['block_mismatches']:,}"
                     f"  BE {row['block_entity_mismatches']:,}{structures}")

    lines.append("")
    lines.append(f"top {len(report['transitions'])} block transitions")
    for row in report["transitions"]:
        lines.append(f"  {row['native']} -> {row['megu']}  {row['count']:,}")
    name_only = [row for row in report["transitions_names"]
                 if row["native"] != row["megu"]]
    if name_only:
        lines.append("  name-only")
        for row in name_only:
            lines.append(f"    {row['native']} -> {row['megu']}  {row['count']:,}")

    lines.append("")
    label = "y bands"
    if options["y_bands"] is not None:
        label += f" (cuts {options['y_bands']})"
    else:
        label += f" (band {options['band_height']})"
    lines.append(label)
    present = [row for row in report["y_bands"] if row["count"]]
    if not present:
        lines.append("  none")
    for row in present:
        lines.append(f"  {row['label']:<12} {row['count']:,}")
    empty = len(report["y_bands"]) - len(present)
    if empty:
        lines.append(f"  ({empty} empty bands omitted)")

    be = report["block_entities"]
    lines.append("")
    lines.append(f"block entities  native {be['native_count']:,}"
                 f"  megu {be['megu_count']:,}  payload match {be['matched']:,}")
    lines.append(f"  downstream_of_block_diff {be['downstream_of_block_diff']:,}")
    lines.append(f"  payload_only             {be['payload_only']:,}")
    lines.append(f"  native_only              {be['native_only']:,}")
    lines.append(f"  megu_only                {be['megu_only']:,}")
    if be["unpositioned"]["native"] or be["unpositioned"]["megu"]:
        lines.append(f"  unpositioned             native {be['unpositioned']['native']:,}"
                     f"  megu {be['unpositioned']['megu']:,}")
    if be["ignored_keys"]:
        lines.append(f"  payload keys ignored     {','.join(be['ignored_keys'])}")
    for entry in be["payload_only_samples"]:
        diff = entry["diff"]
        lines.append(f"  payload-only {tuple(entry['pos'])} {entry.get('id')}"
                     f"  chunk {tuple(entry['chunk'])}")
        for key in diff["missing_keys"]:
            lines.append(f"    missing_keys {key}")
        for key in diff["extra_keys"]:
            lines.append(f"    extra_keys {key}")
        for item in diff["value_diffs"]:
            lines.append(f"    value_diffs {item['key']}: native {item['native']!r}"
                         f" -> megu {item['megu']!r}")
    for label, key in (("native_only", "native_only_samples"),
                       ("megu_only", "megu_only_samples")):
        for sample in be[key]:
            lines.append(f"  {label} {tuple(sample['pos'])} {sample.get('id')}"
                         f"  chunk {tuple(sample['chunk'])}")
    if be["sample_cap"] is not None and (
            be["payload_only"] > len(be["payload_only_samples"])
            or be["native_only"] > len(be["native_only_samples"])
            or be["megu_only"] > len(be["megu_only_samples"])):
        lines.append(f"  samples capped at {be['sample_cap']} per bucket")

    if report["columns"] is not None:
        lines.append("")
        lines.append(f"columns for chunk {tuple(options['chunk'])}")
        if not report["columns"]:
            lines.append("  no column diffs")
        for run in report["columns"]:
            lines.append(f"  ({run['lx']}, {run['lz']}) y={run['y0']}..{run['y1']}:"
                         f" {run['native']} -> {run['megu']}")
    return "\n".join(lines)


# --------------------------------------------------------------------------- #
# CLI
# --------------------------------------------------------------------------- #

def build_parser():
    parser = argparse.ArgumentParser(
        description="M2 worldgen parity diff and regression inspector.")
    parser.add_argument("--compare-receipts", nargs=2, metavar=("BEFORE", "AFTER"),
                        help="compare two megu-m2-worldgen-parity/1 receipts")
    parser.add_argument("--fail-on-regression", action="store_true",
                        help="exit 1 when --compare-receipts finds a regressed chunk")
    parser.add_argument("--native", metavar="DIR",
                        help="native Anvil world (or multi-dimension root) to compare")
    parser.add_argument("--megu", metavar="DIR",
                        help="port Anvil world (or multi-dimension root) to compare")
    parser.add_argument("--seed", type=int, default=None,
                        help="declared world seed, verified against level.dat")
    parser.add_argument("--dimension", default="overworld",
                        help="overworld | the_nether | the_end (default overworld)")
    parser.add_argument("--chunk", default=None, metavar="CX,CZ",
                        help="deep-dive one chunk and print column vertical runs")
    parser.add_argument("--top", type=int, default=10,
                        help="rows per ranked list (default 10)")
    parser.add_argument("--y-min", type=int, default=None, help="lowest reported y")
    parser.add_argument("--y-max", type=int, default=None, help="highest reported y")
    parser.add_argument("--band-height", type=int, default=None,
                        help=f"Y band height for the histogram"
                             f" (default {DEFAULT_BAND_HEIGHT})")
    parser.add_argument("--y-bands", default=None, metavar="CUTS",
                        help="explicit Y cutoffs, e.g. '0,63,128'")
    parser.add_argument("--max-chunks", type=int, default=None,
                        help="bound a native sweep to the first N chunks")
    parser.add_argument("--json", action="store_true", help="emit the report as JSON")
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.top <= 0:
            raise InspectorError(f"--top must be positive, got {args.top}")
        if args.compare_receipts and (args.native or args.megu):
            raise InspectorError(
                "--compare-receipts cannot be combined with --native/--megu")
        if args.compare_receipts:
            report = compare_receipts(args.compare_receipts[0],
                                      args.compare_receipts[1], top=args.top)
            print(json.dumps(report, indent=2, sort_keys=True) if args.json
                  else format_compare(report))
            if args.fail_on_regression and report["regression_count"]:
                print(f"m2_chunk_diff_inspector: {report['regression_count']}"
                      " regressed chunk(s)", file=sys.stderr)
                return 1
            return 0
        if args.native or args.megu:
            if not (args.native and args.megu):
                raise InspectorError("--native and --megu must be given together")
            if args.fail_on_regression:
                raise InspectorError(
                    "--fail-on-regression only applies to --compare-receipts")
            if args.band_height is not None and args.y_bands is not None:
                raise InspectorError("--band-height and --y-bands conflict")
            chunk = parse_chunk_arg(args.chunk) if args.chunk is not None else None
            y_bands = parse_y_bands(args.y_bands) if args.y_bands is not None else None
            band_height = (args.band_height if args.band_height is not None
                           else DEFAULT_BAND_HEIGHT)
            report = inspect_worlds(
                args.native, args.megu, seed=args.seed, dimension=args.dimension,
                chunk=chunk, top=args.top, y_min=args.y_min, y_max=args.y_max,
                band_height=band_height, y_bands=y_bands,
                max_chunks=args.max_chunks)
            print(json.dumps(report, indent=2, sort_keys=True) if args.json
                  else format_native(report))
            return 0
        parser.error("pass --compare-receipts BEFORE AFTER, or --native DIR --megu DIR")
    except (InspectorError, OSError) as exc:
        print(f"m2_chunk_diff_inspector: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
