#!/usr/bin/env python3
"""Contracts for tools/m2_chunk_diff_inspector.py.

The inspector is the permanent replacement for the per-wave scratch diffs, so
these tests pin the three things a wave gate depends on: receipt deltas (with
regression detection), chunk-world diff aggregation (transitions, Y bands,
column runs, BE classification), and fail-closed behaviour on bad input. They
use synthetic receipts and synthetic chunk dicts only — no `/data/m2` world
needed, so the suite runs anywhere.
"""
import collections
import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "m2_chunk_diff_inspector", ROOT / "tools" / "m2_chunk_diff_inspector.py")
insp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(insp)


def make_receipt(dimensions, *, seeds=(0,), counts=None, unknown_biome_quarts=0,
                 schema=insp.RECEIPT_SCHEMA, verdict="FAIL", git_sha="deadbeefcafe"):
    """A receipt shaped like `megu-m2-worldgen-parity/1`.

    `dimensions` maps a dimension id to chunk rows shaped
    `(cx, cz, block_mismatches, block_entity_mismatches, cells)`.
    """
    dims = {}
    for dimension, rows in dimensions.items():
        chunks = [{
            "chunk": [cx, cz],
            "seed": 0,
            "cells": cells,
            "block_mismatches": blocks,
            "block_entity_mismatches": entities,
            "block_entities": 0,
            "structures": [],
        } for cx, cz, blocks, entities, cells in rows]
        dims[dimension] = {
            "cells": sum(row["cells"] for row in chunks),
            "block_mismatches": sum(row["block_mismatches"] for row in chunks),
            "block_entity_mismatches": sum(row["block_entity_mismatches"]
                                           for row in chunks),
            "chunks": chunks,
        }
    totals = {
        "cells": sum(body["cells"] for body in dims.values()),
        "block_mismatches": sum(body["block_mismatches"] for body in dims.values()),
        "block_entity_mismatches": sum(body["block_entity_mismatches"]
                                       for body in dims.values()),
        "missing_chunks": 0,
        "extra_chunks": 0,
        "window_mismatches": 0,
    }
    return {
        "schema": schema,
        "verdict": verdict,
        "git_sha": git_sha,
        "totals": totals,
        "dimensions": dims,
        "coverage": {
            "seeds": list(seeds),
            "dimensions": {name: {} for name in dims},
            "counts": dict(counts or {}),
        },
        "unknown_biome_quarts": unknown_biome_quarts,
        "samples": [],
    }


def write_json(directory, name, data):
    path = Path(directory) / name
    path.write_text(json.dumps(data), encoding="utf-8")
    return path


def make_chunk(cx, cz, *, min_y=0, height=16, fill="minecraft:air", edits=None,
               block_entities=None):
    """A dict with the shape `chunk_triage.load_native_chunk` returns."""
    cells = [fill] * (height * 256)
    for (lx, y, lz), state in (edits or {}).items():
        cells[(y - min_y) * 256 + lz * 16 + lx] = state
    return {
        "nbt": {"block_entities": list(block_entities or [])},
        "world": "synthetic",
        "cx": cx,
        "cz": cz,
        "min_y": min_y,
        "height": height,
        "sections": height // 16,
        "cells": cells,
        "quarts": {},
        "biome_counts": {},
        "heightmaps": {},
        "out_of_window": {"cells": 0, "sections": [], "states": {}},
        "meta": {},
    }


def diff(x, y, z, native, megu):
    return {"x": x, "y": y, "z": z, "native": native, "megu": megu}


def run_main(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = insp.main(argv)
    return code, out.getvalue(), err.getvalue()


class ReceiptComparisonTest(unittest.TestCase):
    def test_totals_and_dimension_deltas(self):
        with tempfile.TemporaryDirectory() as tmp:
            before = write_json(tmp, "before.json", make_receipt({
                "minecraft:overworld": [(0, 0, 100, 10, 256), (1, 0, 50, 0, 256)],
                "minecraft:the_nether": [(0, 0, 20, 2, 256)],
            }))
            after = write_json(tmp, "after.json", make_receipt({
                "minecraft:overworld": [(0, 0, 40, 10, 256), (1, 0, 50, 5, 256)],
                "minecraft:the_nether": [(0, 0, 20, 2, 256)],
            }))
            report = insp.compare_receipts(before, after, top=5)

        self.assertEqual(report["totals"]["block_mismatches"],
                         {"before": 170, "after": 110, "delta": -60})
        self.assertEqual(report["totals"]["block_entity_mismatches"],
                         {"before": 12, "after": 17, "delta": 5})
        self.assertEqual(report["totals"]["cells"]["delta"], 0)
        self.assertAlmostEqual(report["cell_match"]["before"],
                               100.0 * (768 - 170) / 768, places=5)
        self.assertAlmostEqual(report["cell_match"]["after"],
                               100.0 * (768 - 110) / 768, places=5)
        overworld = report["dimensions"]["minecraft:overworld"]
        self.assertEqual(overworld["block_mismatches_delta"], -60)
        self.assertEqual(overworld["block_entity_mismatches_delta"], 5)
        self.assertEqual(overworld["chunks_delta"], 0)
        nether = report["dimensions"]["minecraft:the_nether"]
        self.assertEqual(nether["block_mismatches_delta"], 0)

    def test_improved_and_regressed_chunk_detection(self):
        with tempfile.TemporaryDirectory() as tmp:
            before = write_json(tmp, "before.json", make_receipt({
                "minecraft:overworld": [
                    (0, 0, 100, 10, 256),
                    (1, 0, 50, 0, 256),
                    (2, 0, 900, 0, 256),
                    (3, 0, 30, 4, 256),
                ],
            }))
            after = write_json(tmp, "after.json", make_receipt({
                "minecraft:overworld": [
                    (0, 0, 40, 10, 256),
                    (1, 0, 50, 5, 256),
                    (2, 0, 800, 0, 256),
                    (3, 0, 30, 4, 256),
                ],
            }))
            report = insp.compare_receipts(before, after, top=10)
            # Truncation must never hide the regression count.
            truncated = insp.compare_receipts(before, after, top=1)

        self.assertEqual(report["improved_count"], 2)
        self.assertEqual(report["regression_count"], 1)
        self.assertEqual(report["improved"][0]["chunk"], [2, 0])
        self.assertEqual(report["improved"][0]["block_mismatches_delta"], -100)
        self.assertEqual(report["improved"][1]["chunk"], [0, 0])
        self.assertEqual(report["improved"][1]["block_mismatches_delta"], -60)
        self.assertEqual(report["regressed"][0]["chunk"], [1, 0])
        self.assertEqual(report["regressed"][0]["block_entity_mismatches_delta"], 5)
        self.assertEqual(report["chunks"]["compared"], 4)
        self.assertEqual(report["chunks"]["unchanged"], 1)
        self.assertEqual(truncated["regression_count"], 1)
        self.assertEqual(len(truncated["improved"]), 1)

    def test_fail_on_regression_exit_codes(self):
        with tempfile.TemporaryDirectory() as tmp:
            before = write_json(tmp, "before.json", make_receipt({
                "minecraft:overworld": [(0, 0, 100, 0, 256)],
            }))
            after = write_json(tmp, "after.json", make_receipt({
                "minecraft:overworld": [(0, 0, 120, 0, 256)],
            }))
            code, out, err = run_main(
                ["--compare-receipts", str(before), str(after), "--fail-on-regression"])
            self.assertEqual(code, 1)
            self.assertIn("REGRESSED chunks: 1", out)
            self.assertIn("1 regressed chunk(s)", err)

            clean = write_json(tmp, "clean.json", make_receipt({
                "minecraft:overworld": [(0, 0, 90, 0, 256)],
            }))
            code, out, _ = run_main(
                ["--compare-receipts", str(before), str(clean), "--fail-on-regression"])
            self.assertEqual(code, 0)
            self.assertIn("REGRESSED chunks: none", out)

    def test_same_receipt_has_no_regression(self):
        with tempfile.TemporaryDirectory() as tmp:
            receipt = write_json(tmp, "one.json", make_receipt({
                "minecraft:overworld": [(0, 0, 5, 1, 256)],
            }))
            report = insp.compare_receipts(receipt, receipt, top=3)
        self.assertEqual(report["regression_count"], 0)
        self.assertEqual(report["improved_count"], 0)
        self.assertEqual(report["chunks"]["unchanged"], 1)

    def test_coverage_seed_and_dimension_changes_are_flagged(self):
        with tempfile.TemporaryDirectory() as tmp:
            before = write_json(tmp, "before.json", make_receipt({
                "minecraft:overworld": [(0, 0, 1, 0, 256)],
            }, seeds=(0,), counts={"biomes": 10}))
            after = write_json(tmp, "after.json", make_receipt({
                "minecraft:overworld": [(0, 0, 1, 0, 256)],
                "minecraft:the_end": [(0, 0, 0, 0, 256)],
            }, seeds=(0, 1), counts={"biomes": 12}, unknown_biome_quarts=7))
            report = insp.compare_receipts(before, after, top=3)
            text = insp.format_compare(report)

        self.assertEqual(report["coverage"]["seeds"]["added"], [1])
        self.assertEqual(report["coverage"]["seeds"]["removed"], [])
        self.assertEqual(report["coverage"]["dimensions"]["added"], ["minecraft:the_end"])
        self.assertEqual(report["coverage"]["counts"]["biomes"]["delta"], 2)
        self.assertEqual(report["coverage"]["unknown_biome_quarts"]["delta"], 7)
        self.assertIsNone(report["dimensions"]["minecraft:the_end"]["before"])
        self.assertEqual(report["chunks"]["added"], 1)
        self.assertIn("added [1]", text)
        self.assertIn("minecraft:the_end", text)
        self.assertIn("added", text)

    def test_added_removed_and_duplicate_chunk_rows(self):
        duplicates = make_receipt({"minecraft:overworld": [(0, 0, 1, 0, 256)]})
        duplicates["dimensions"]["minecraft:overworld"]["chunks"].append(
            {"chunk": [0, 0], "seed": 0, "cells": 256, "block_mismatches": 2,
             "block_entity_mismatches": 0, "structures": []})
        with tempfile.TemporaryDirectory() as tmp:
            before = write_json(tmp, "before.json", make_receipt({
                "minecraft:overworld": [(0, 0, 10, 0, 256), (1, 0, 10, 0, 256)],
            }))
            after = write_json(tmp, "after.json", make_receipt({
                "minecraft:overworld": [(1, 0, 10, 0, 256)],
            }))
            report = insp.compare_receipts(before, after, top=3)
            dup_path = write_json(tmp, "dup.json", duplicates)
            dup_report = insp.compare_receipts(dup_path, dup_path, top=3)
        self.assertEqual(report["chunks"]["removed"], 1)
        self.assertEqual(report["chunks"]["added"], 0)
        self.assertEqual(dup_report["chunks"]["duplicate_rows"]["before"], 1)

    def test_json_output_is_machine_readable(self):
        with tempfile.TemporaryDirectory() as tmp:
            before = write_json(tmp, "before.json", make_receipt({
                "minecraft:overworld": [(0, 0, 10, 1, 256)],
            }))
            after = write_json(tmp, "after.json", make_receipt({
                "minecraft:overworld": [(0, 0, 5, 0, 256)],
            }))
            code, out, _ = run_main(["--compare-receipts", str(before), str(after),
                                     "--json"])
        self.assertEqual(code, 0)
        payload = json.loads(out)
        self.assertEqual(payload["mode"], "compare_receipts")
        self.assertEqual(payload["totals"]["block_mismatches"]["delta"], -5)
        self.assertEqual(payload["improved"][0]["chunk"], [0, 0])


class FailClosedReceiptTest(unittest.TestCase):
    def test_missing_receipt_exits_two(self):
        code, _, err = run_main(["--compare-receipts", "/nonexistent/a.json",
                                 "/nonexistent/b.json"])
        self.assertEqual(code, 2)
        self.assertIn("missing receipt file", err)

    def test_malformed_json_exits_two(self):
        with tempfile.TemporaryDirectory() as tmp:
            bad = Path(tmp) / "bad.json"
            bad.write_text("{not json", encoding="utf-8")
            good = write_json(tmp, "good.json", make_receipt({
                "minecraft:overworld": [(0, 0, 1, 0, 256)]}))
            code, _, err = run_main(["--compare-receipts", str(good), str(bad)])
        self.assertEqual(code, 2)
        self.assertIn("invalid JSON", err)

    def test_wrong_schema_exits_two(self):
        with tempfile.TemporaryDirectory() as tmp:
            wrong = write_json(tmp, "wrong.json", make_receipt({
                "minecraft:overworld": [(0, 0, 1, 0, 256)]},
                schema="megu-m2-worldgen-parity/0"))
            with self.assertRaises(insp.InspectorError) as raised:
                insp.load_receipt(wrong)
        self.assertIn("expected 'megu-m2-worldgen-parity/1'", str(raised.exception))

    def test_missing_totals_metric_exits_two(self):
        data = make_receipt({"minecraft:overworld": [(0, 0, 1, 0, 256)]})
        del data["totals"]["window_mismatches"]
        with tempfile.TemporaryDirectory() as tmp:
            path = write_json(tmp, "broken.json", data)
            with self.assertRaises(insp.InspectorError) as raised:
                insp.load_receipt(path)
        self.assertIn("window_mismatches", str(raised.exception))

    def test_bad_chunk_row_exits_two(self):
        data = make_receipt({"minecraft:overworld": [(0, 0, 1, 0, 256)]})
        data["dimensions"]["minecraft:overworld"]["chunks"][0]["chunk"] = [0]
        with tempfile.TemporaryDirectory() as tmp:
            path = write_json(tmp, "broken.json", data)
            with self.assertRaises(insp.InspectorError) as raised:
                insp.receipt_chunks(insp.load_receipt(path))
        self.assertIn("chunk row missing [cx, cz]", str(raised.exception))

    def test_conflicting_modes_exit_two(self):
        code, _, err = run_main(["--compare-receipts", "a", "b", "--native", "x",
                                 "--megu", "y"])
        self.assertEqual(code, 2)
        self.assertIn("cannot be combined", err)

    def test_native_without_megu_exits_two(self):
        code, _, err = run_main(["--native", "/nonexistent/world"])
        self.assertEqual(code, 2)
        self.assertIn("--native and --megu", err)

    def test_fail_on_regression_with_native_exits_two(self):
        code, _, err = run_main(["--native", "/nonexistent/world",
                                 "--megu", "/nonexistent/world",
                                 "--fail-on-regression"])
        self.assertEqual(code, 2)
        self.assertIn("only applies to --compare-receipts", err)

    def test_no_mode_is_a_usage_error(self):
        with self.assertRaises(SystemExit) as raised:
            run_main([])
        self.assertEqual(raised.exception.code, 2)


class TransitionAndBandTest(unittest.TestCase):
    def test_transition_ranking_by_state_and_name(self):
        diffs = [diff(0, 0, 0, "minecraft:stone", "minecraft:dirt") for _ in range(3)]
        diffs += [diff(0, 1, 0, "minecraft:stone", "minecraft:dirt")]
        diffs += [diff(0, 2, 0, "minecraft:deepslate[axis=y]", "minecraft:gravel")]
        states = collections.Counter((row["native"], row["megu"]) for row in diffs)
        rows = insp.transition_rows(states, top=2)
        self.assertEqual(rows[0],
                         {"native": "minecraft:stone", "megu": "minecraft:dirt",
                          "count": 4})
        self.assertEqual(rows[1]["native"], "minecraft:deepslate[axis=y]")
        self.assertEqual(len(rows), 2)
        names = collections.Counter((insp.block_name(row["native"]),
                                     insp.block_name(row["megu"])) for row in diffs)
        self.assertEqual(names[("minecraft:stone", "minecraft:dirt")], 4)
        self.assertEqual(names[("minecraft:deepslate", "minecraft:gravel")], 1)

    def test_y_bands_derived_from_band_height(self):
        ys = (-5, -1, 0, 62, 63, 64, 127, 128, 200)
        bands = insp.band_rows(collections.Counter(
            insp.y_band_key(y, band_height=64) for y in ys))
        counts = {row["label"]: row["count"] for row in bands}
        self.assertEqual(counts, {"-64..-1": 2, "0..63": 3, "64..127": 2,
                                  "128..191": 1, "192..255": 1})
        self.assertEqual(bands[0]["band"], [-64, 0])
        self.assertEqual(bands[0]["count"], 2)

    def test_y_bands_explicit_cutoffs(self):
        ys = (-5, 0, 62, 63, 127, 128, 200)
        bands = insp.band_rows(collections.Counter(
            insp.y_band_key(y, cuts=[0, 63, 128]) for y in ys))
        counts = {row["label"]: row["count"] for row in bands}
        self.assertEqual(counts, {"<0": 1, "0..62": 2, "63..127": 2, "128+": 2})

    def test_y_band_key_rejects_bad_band_height(self):
        with self.assertRaises(insp.InspectorError):
            insp.y_band_key(0, band_height=0)

    def test_parse_y_bands_validation(self):
        self.assertEqual(insp.parse_y_bands("0, 63,128"), [0, 63, 128])
        for bad in ("63,0", "0,0", "", "a,b"):
            with self.assertRaises(insp.InspectorError):
                insp.parse_y_bands(bad)

    def test_column_runs_collapse_contiguous_pairs(self):
        diffs = [diff(3, 1, 5, "minecraft:basalt", "minecraft:air"),
                 diff(3, 2, 5, "minecraft:basalt", "minecraft:air"),
                 diff(3, 3, 5, "minecraft:basalt", "minecraft:air"),
                 diff(3, 5, 5, "minecraft:soul_sand", "minecraft:air"),
                 diff(3, 6, 5, "minecraft:soul_sand", "minecraft:air")]
        runs = insp.column_runs(diffs)
        self.assertEqual(len(runs), 2)
        self.assertEqual((runs[0]["y0"], runs[0]["y1"], runs[0]["cells"]), (1, 3, 3))
        self.assertEqual((runs[0]["lx"], runs[0]["lz"]), (3, 5))
        self.assertEqual((runs[1]["y0"], runs[1]["y1"]), (5, 6))

    def test_column_runs_split_on_pair_change(self):
        diffs = [diff(0, 0, 0, "a", "b"), diff(0, 1, 0, "a", "c")]
        runs = insp.column_runs(diffs)
        self.assertEqual(len(runs), 2)
        self.assertEqual({run["megu"] for run in runs}, {"b", "c"})

    def test_column_runs_use_local_coordinates(self):
        runs = insp.column_runs([diff(-35, 0, -17, "a", "b")])
        self.assertEqual((runs[0]["lx"], runs[0]["lz"]), (13, 15))


class ChunkDiffTest(unittest.TestCase):
    def test_compare_chunk_cells_decodes_positions(self):
        native = make_chunk(-2, 3, edits={(0, 0, 0): "minecraft:stone"})
        megu = make_chunk(-2, 3, edits={(0, 0, 0): "minecraft:dirt",
                                        (15, 15, 15): "minecraft:air"})
        diffs = insp.compare_chunk_cells(native, megu)
        self.assertEqual(len(diffs), 1)
        self.assertEqual(diffs[0]["x"], -2 * 16)
        self.assertEqual(diffs[0]["y"], 0)
        self.assertEqual(diffs[0]["z"], 3 * 16)
        self.assertEqual(diffs[0]["native"], "minecraft:stone")
        self.assertEqual(diffs[0]["megu"], "minecraft:dirt")

    def test_compare_chunk_cells_rejects_mismatched_windows(self):
        native = make_chunk(0, 0, height=16)
        megu = make_chunk(0, 0, height=32)
        with self.assertRaises(insp.InspectorError) as raised:
            insp.compare_chunk_cells(native, megu)
        self.assertIn("window mismatch", str(raised.exception))

    def test_cell_match_pct(self):
        self.assertAlmostEqual(insp.cell_match_pct(0, 100), 100.0)
        self.assertAlmostEqual(insp.cell_match_pct(25, 100), 75.0)
        with self.assertRaises(insp.InspectorError):
            insp.cell_match_pct(0, 0)


class BlockEntityTest(unittest.TestCase):
    def chest(self, x, y, z, count=3, **extra):
        entry = {"x": x, "y": y, "z": z, "id": "minecraft:chest",
                 "Items": [{"id": "minecraft:stone", "Count": count}]}
        entry.update(extra)
        return entry

    def test_downstream_versus_payload_only(self):
        native = {"block_entities": [
            self.chest(0, 60, 0, 3),
            self.chest(0, 61, 0, 3),
            self.chest(0, 62, 0, 3),
        ]}
        megu = {"block_entities": [
            self.chest(0, 60, 0, 4),
            self.chest(0, 61, 0, 9),
            self.chest(0, 62, 0, 3),
            self.chest(0, 63, 0, 3),
        ]}
        result = insp.compare_block_entities(native, megu, {(0, 61, 0)})
        self.assertEqual(len(result["downstream_of_block_diff"]), 1)
        self.assertEqual(result["downstream_of_block_diff"][0]["pos"], [0, 61, 0])
        self.assertEqual(len(result["payload_only"]), 1)
        self.assertEqual(result["payload_only"][0]["pos"], [0, 60, 0])
        self.assertEqual(result["native_only"], [])
        self.assertEqual(result["matched"], 1)
        self.assertEqual([row["pos"] for row in result["megu_only"]], [[0, 63, 0]])
        self.assertEqual(result["mismatch_count"], 3)

    def test_payload_diff_is_field_level(self):
        native = {"block_entities": [self.chest(0, 60, 0, 3)]}
        megu = {"block_entities": [self.chest(0, 60, 0, 4)]}
        result = insp.compare_block_entities(native, megu, set())
        entry = result["payload_only"][0]
        self.assertEqual(entry["diff"]["missing_keys"], [])
        self.assertEqual(entry["diff"]["extra_keys"], [])
        self.assertEqual(entry["diff"]["value_diffs"], [
            {"key": "Items[0].Count", "native": 3, "megu": 4}])

    def test_missing_and_extra_payload_keys(self):
        native = {"block_entities": [{"x": 1, "y": 2, "z": 3,
                                      "id": "minecraft:chest", "LootTable": "x"}]}
        megu = {"block_entities": [{"x": 1, "y": 2, "z": 3,
                                    "id": "minecraft:chest", "CustomName": "y"}]}
        result = insp.compare_block_entities(native, megu, set())
        field_diff = result["payload_only"][0]["diff"]
        self.assertEqual(field_diff["missing_keys"], ["LootTable"])
        self.assertEqual(field_diff["extra_keys"], ["CustomName"])

    def test_keep_packed_is_not_payload(self):
        native = {"block_entities": [self.chest(0, 60, 0, 3, keepPacked=True)]}
        megu = {"block_entities": [self.chest(0, 60, 0, 3)]}
        result = insp.compare_block_entities(native, megu, set())
        self.assertEqual(result["payload_only"], [])
        self.assertEqual(result["matched"], 1)
        self.assertEqual(result["mismatch_count"], 0)

    def test_unpositioned_entities_are_counted_not_dropped(self):
        native = {"block_entities": [{"id": "minecraft:chest"}]}
        megu = {"block_entities": []}
        result = insp.compare_block_entities(native, megu, set())
        self.assertEqual(result["unpositioned"], {"native": 1, "megu": 0})
        self.assertEqual(result["mismatch_count"], 1)

    def test_nested_value_diff_uses_dotted_paths(self):
        native = {"id": "minecraft:sign", "front_text": {"messages": ["a", "b"]}}
        megu = {"id": "minecraft:sign", "front_text": {"messages": ["a", "c"]}}
        field_diff = insp.nbt_field_diff(native, megu)
        self.assertEqual(field_diff["value_diffs"], [
            {"key": "front_text.messages[1]", "native": "b", "megu": "c"}])
        self.assertEqual(insp.nbt_field_diff(native, megu)["missing_keys"], [])


class RegionEnumerationTest(unittest.TestCase):
    def make_header(self, slots):
        header = bytearray(4096)
        for cx, cz in slots:
            index = (cx & 31) + (cz & 31) * 32
            header[index * 4:index * 4 + 3] = (2).to_bytes(3, "big")
            header[index * 4 + 3] = 1
        return bytes(header)

    def test_present_slots_decode_to_world_coordinates(self):
        with tempfile.TemporaryDirectory() as tmp:
            region = Path(tmp) / "region"
            region.mkdir()
            (region / "r.0.0.mca").write_bytes(self.make_header([(5, 7)]))
            (region / "r.-1.-1.mca").write_bytes(self.make_header([(-1, -33)]))
            coords = insp.iter_region_chunks(tmp)
        self.assertEqual(coords, sorted([(5, 7), (-1, -1)]))

    def test_zero_byte_region_file_has_no_chunks(self):
        with tempfile.TemporaryDirectory() as tmp:
            region = Path(tmp) / "region"
            region.mkdir()
            (region / "r.0.0.mca").write_bytes(b"")
            (region / "r.0.1.mca").write_bytes(self.make_header([(0, 1)]))
            coords = insp.iter_region_chunks(tmp)
        self.assertEqual(coords, [(0, 33)])

    def test_truncated_header_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            region = Path(tmp) / "region"
            region.mkdir()
            (region / "r.0.0.mca").write_bytes(b"\x00" * 64)
            with self.assertRaises(insp.InspectorError) as raised:
                insp.iter_region_chunks(tmp)
        self.assertIn("truncated region header", str(raised.exception))

    def test_missing_region_directory_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(insp.InspectorError) as raised:
                insp.iter_region_chunks(tmp)
        self.assertIn("missing region directory", str(raised.exception))


class NativeInspectionTest(unittest.TestCase):
    def fake_worlds(self, pairs):
        """Patch world resolution/seeding and serve synthetic chunk pairs."""
        def load_pair(native_dir, megu_dir, cx, cz, cache):
            for (pair_cx, pair_cz), outcome in pairs.items():
                if (pair_cx, pair_cz) != (cx, cz):
                    continue
                if isinstance(outcome, Exception):
                    raise outcome
                return outcome
            raise AssertionError(f"unexpected chunk {(cx, cz)}")

        return [
            patch.object(insp, "resolve_world_dir", side_effect=lambda root, dim: str(root)),
            patch.object(insp, "read_world_seed", return_value=0),
            patch.object(insp, "iter_region_chunks", return_value=sorted(pairs)),
            patch.object(insp, "load_chunk_pair", side_effect=load_pair),
        ]

    def test_report_aggregates_hotspots_transitions_and_bands(self):
        native_a = make_chunk(0, 0, edits={(0, 3, 0): "minecraft:stone",
                                           (1, 3, 0): "minecraft:stone",
                                           (2, 4, 0): "minecraft:stone"})
        megu_a = make_chunk(0, 0, edits={(0, 3, 0): "minecraft:dirt",
                                         (1, 3, 0): "minecraft:dirt",
                                         (2, 4, 0): "minecraft:gravel"})
        native_b = make_chunk(1, 0, edits={(0, 3, 0): "minecraft:stone"})
        megu_b = make_chunk(1, 0, edits={(0, 3, 0): "minecraft:stone"})
        patches = self.fake_worlds({(0, 0): (native_a, megu_a),
                                    (1, 0): (native_b, megu_b)})
        for context in patches:
            context.start()
        try:
            report = insp.inspect_worlds("/native", "/megu", seed=0, top=5)
        finally:
            for context in patches:
                context.stop()

        self.assertEqual(report["chunks"]["compared"], 2)
        self.assertEqual(report["totals"]["cells"], 2 * 16 * 256)
        self.assertEqual(report["totals"]["block_mismatches"], 3)
        self.assertEqual(report["hotspots"][0]["chunk"], [0, 0])
        self.assertEqual(report["hotspots"][1]["chunk"], [1, 0])
        states = {(row["native"], row["megu"]): row["count"]
                  for row in report["transitions"]}
        self.assertEqual(states[("minecraft:stone", "minecraft:dirt")], 2)
        self.assertEqual(len(report["y_bands"]), 1)
        self.assertEqual(report["y_bands"][0]["label"], "0..15")
        self.assertEqual(report["y_bands"][0]["count"], 3)
        self.assertAlmostEqual(report["totals"]["cell_match_pct"],
                               100.0 * (8192 - 3) / 8192, places=5)
        json.dumps(report)

    def test_missing_side_is_reported_not_fatal(self):
        pair = (make_chunk(0, 0), make_chunk(0, 0))
        failure = insp.ChunkLoadFailure("megu", 1, 0, "chunk not present")
        patches = self.fake_worlds({(0, 0): pair, (1, 0): failure})
        for context in patches:
            context.start()
        try:
            report = insp.inspect_worlds("/native", "/megu", top=5)
        finally:
            for context in patches:
                context.stop()
        self.assertEqual(report["chunks"]["compared"], 1)
        self.assertEqual(report["chunks"]["missing_megu"][0]["chunk"], [1, 0])

    def test_unreadable_window_is_its_own_bucket(self):
        pair = (make_chunk(0, 0), make_chunk(0, 0))
        failure = insp.ChunkLoadFailure("window", 2, 0, "truncated palette")
        patches = self.fake_worlds({(0, 0): pair, (2, 0): failure})
        for context in patches:
            context.start()
        try:
            report = insp.inspect_worlds("/native", "/megu", top=5)
        finally:
            for context in patches:
                context.stop()
        self.assertEqual(report["chunks"]["missing_other"][0]["chunk"], [2, 0])
        self.assertEqual(report["chunks"]["missing_native"], [])
        self.assertEqual(report["chunks"]["missing_megu"], [])

    def test_chunk_mode_yields_column_runs(self):
        native = make_chunk(0, 0, edits={(2, 5, 4): "minecraft:basalt",
                                         (2, 6, 4): "minecraft:basalt"})
        megu = make_chunk(0, 0)
        patches = self.fake_worlds({(0, 0): (native, megu)})
        for context in patches:
            context.start()
        try:
            report = insp.inspect_worlds("/native", "/megu", chunk=(0, 0), top=3)
            text = insp.format_native(report)
        finally:
            for context in patches:
                context.stop()
        for section in ("M2 native chunk diff", "totals", "hotspot chunks",
                        "block transitions", "y bands", "block entities",
                        "columns for chunk (0, 0)"):
            self.assertIn(section, text)
        self.assertIn("(2, 4) y=5..6: minecraft:basalt -> minecraft:air", text)
        self.assertEqual(len(report["columns"]), 1)
        run = report["columns"][0]
        self.assertEqual((run["lx"], run["lz"]), (2, 4))
        self.assertEqual((run["y0"], run["y1"]), (5, 6))
        self.assertEqual(run["native"], "minecraft:basalt")
        self.assertEqual(run["megu"], "minecraft:air")

    def test_y_filter_limits_reported_diffs(self):
        native = make_chunk(0, 0, edits={(0, 3, 0): "minecraft:stone",
                                         (0, 9, 0): "minecraft:stone"})
        megu = make_chunk(0, 0)
        patches = self.fake_worlds({(0, 0): (native, megu)})
        for context in patches:
            context.start()
        try:
            report = insp.inspect_worlds("/native", "/megu", y_min=8, y_max=10, top=3)
        finally:
            for context in patches:
                context.stop()
        self.assertEqual(report["totals"]["block_mismatches"], 1)
        self.assertEqual(report["options"]["y_min"], 8)

    def test_y_filter_does_not_change_be_classification(self):
        chest = {"id": "minecraft:chest", "x": 0, "y": 3, "z": 0}
        native = make_chunk(0, 0, edits={(0, 3, 0): "minecraft:stone"},
                            block_entities=[dict(chest)])
        megu = make_chunk(0, 0, block_entities=[dict(chest)])
        patches = self.fake_worlds({(0, 0): (native, megu)})
        for context in patches:
            context.start()
        try:
            report = insp.inspect_worlds("/native", "/megu", y_min=8, top=3)
        finally:
            for context in patches:
                context.stop()
        self.assertEqual(report["totals"]["block_mismatches"], 0)
        self.assertEqual(report["block_entities"]["downstream_of_block_diff"], 1)
        self.assertEqual(report["block_entities"]["payload_only"], 0)

    def test_explicit_chunk_load_failure_is_fatal(self):
        failure = insp.ChunkLoadFailure("native", 4, 4, "chunk not present")
        patches = self.fake_worlds({(4, 4): failure})
        for context in patches:
            context.start()
        try:
            with self.assertRaises(insp.InspectorError) as raised:
                insp.inspect_worlds("/native", "/megu", chunk=(4, 4))
        finally:
            for context in patches:
                context.stop()
        self.assertIn("native chunk (4,4)", str(raised.exception))

    def test_seed_mismatch_against_level_dat_fails_closed(self):
        with patch.object(insp, "resolve_world_dir",
                          side_effect=lambda root, dim: str(root)), \
                patch.object(insp, "read_world_seed", return_value=7), \
                patch.object(insp, "iter_region_chunks", return_value=[(0, 0)]):
            with self.assertRaises(insp.InspectorError) as raised:
                insp.inspect_worlds("/native", "/megu", seed=3)
        self.assertIn("world seed 7 != --seed 3", str(raised.exception))

    def test_empty_region_sweep_fails_closed(self):
        with patch.object(insp, "resolve_world_dir",
                          side_effect=lambda root, dim: str(root)), \
                patch.object(insp, "read_world_seed", return_value=0), \
                patch.object(insp, "iter_region_chunks", return_value=[]):
            with self.assertRaises(insp.InspectorError) as raised:
                insp.inspect_worlds("/native", "/megu")
        self.assertIn("no chunks found", str(raised.exception))

    def test_nonexistent_world_directory_exits_two(self):
        code, _, err = run_main(["--native", "/nonexistent/world",
                                 "--megu", "/nonexistent/world"])
        self.assertEqual(code, 2)
        self.assertIn("world directory does not exist", err)


class ArgParsingTest(unittest.TestCase):
    def test_chunk_argument(self):
        self.assertEqual(insp.parse_chunk_arg(" -12, 7 "), (-12, 7))
        for bad in ("1", "1,2,3", "a,b"):
            with self.assertRaises(insp.InspectorError):
                insp.parse_chunk_arg(bad)

    def test_top_must_be_positive(self):
        code, _, err = run_main(["--compare-receipts", "a", "b", "--top", "0"])
        self.assertEqual(code, 2)
        self.assertIn("--top must be positive", err)


if __name__ == "__main__":
    unittest.main()
