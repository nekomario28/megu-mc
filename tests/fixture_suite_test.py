#!/usr/bin/env python3
"""Contracts for tools/fixture_suite.py: manifest acceptance, child contract, and inventory.

What these cases pin, in the order the suite decides it:

* every declared row appears in the result - a failing row never removes the others;
* a child that exits 0 but reports zero/partial comparisons, a truncated JSON, or a
  diff count contradicting its exit code is INVALID, not MATCH;
* stale sha256 bindings, an unmatched generation stage, a seed/grid/dimension that the
  fixture does not record, a non-positive `n`, a missing binding and a duplicate id are
  all invalid input (exit 2), and the remaining rows still run and are inventoried;
* a `world` outside the fixture is invalid even when it is a byte-identical copy with every
  sha256 re-bound (the provenance describes the fixture's own world), and an unhashable or
  wrongly typed field in `boundary.json`/the row is INVALID instead of a `TypeError`;
* an unbound writer trace stays `UNKNOWN` and nothing is inferred from block names;
* the suite resolves manifest paths from the manifest's own directory, and refuses an
  output directory that overlaps an input or an earlier run;
* the *real* comparators are exercised as child processes with the suite's argument
  contract: `chunk_triage.py` produces a MATCH and then a DIFF for one edited cell, and
  `sculk_gate.py` catches a same-block-name/different-property cell.

Fixtures are synthetic and local (no capture, no network): the native chunk dict comes
from `tests/chunk_triage_test.make_chunk_nbt`, the region layout from
`tests/nbt_region_test.write_region`, the level.dat from `tests/port_triage_test`, and the
state ids from the shipped `assets/blocks_1211.json`.
"""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import struct
import sys
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tests"))
from port_triage_test import make_level_dat  # noqa: E402
from chunk_triage_test import make_chunk_nbt  # noqa: E402
from sculk_gate_test import (  # noqa: E402
    LongArray, all_props, block_state, cell_offset, chunk_cells, chunk_payload, make_dump,
    nbt_encode, write_region_many,
)
from vanilla_region_blocks import parse_nbt as real_parse_nbt  # noqa: E402

_spec = importlib.util.spec_from_file_location("fixture_suite", ROOT / "tools/fixture_suite.py")
fs = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(fs)

FAKE_TOOL = '''#!/usr/bin/env python3
"""Test-only stand-in for a comparator: behaviour comes from FAKE_CHILD_SPEC."""
import json
import os
import sys
from pathlib import Path

out = Path(sys.argv[sys.argv.index("--json-out") + 1])
spec = json.loads(os.environ["FAKE_CHILD_SPEC"])
behaviour = spec.get(out.stem, spec.get("*", {}))
sys.stderr.write(behaviour.get("stderr", ""))
if behaviour.get("json") is not None:
    value = behaviour["json"]
    out.write_text(value if isinstance(value, str) else json.dumps(value) + "\\n")
print(behaviour.get("stdout", ""), end="")
sys.exit(behaviour.get("exit", 0))
'''


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def rel(root, path):
    return str(Path(path).resolve().relative_to(Path(root).resolve()))


def build_fixture(root, *, n=1, origin=(0, 0), height=32, seed=4242, stage="features",
                  dimension="minecraft:overworld", boundary_overrides=None,
                  cells_by_chunk=None, statuses=None, heightmaps=None):
    """A local capture directory: world/region + level.dat + boundary.json + port.bin.

    `heightmaps` = {stored heightmap name: words} adds those stored heightmaps to every chunk
    (the reference side of the section 4-4 comparison). It needs `n == 1`, because the values
    describe one chunk.
    """
    root = Path(root)
    fixture = root / "capture"
    world = fixture / "world"
    cells_by_chunk = cells_by_chunk or {}
    statuses = statuses or {}
    if heightmaps is not None and n != 1:
        raise AssertionError("stored heightmap fixtures describe a single chunk")
    payloads = {}
    for dz in range(n):
        for dx in range(n):
            cx, cz = origin[0] + dx, origin[1] + dz
            cells = cells_by_chunk.get((cx, cz), {})
            status = statuses.get((cx, cz), "minecraft:full")
            if heightmaps is None:
                payloads[(cx, cz)] = chunk_payload(cells, cx, cz, height=height, status=status)
            else:
                payloads[(cx, cz)] = chunk_payload_with_heightmaps(
                    cells, cx, cz, height=height, status=status, heightmaps=heightmaps)
    write_region_many(world, payloads)
    (world / "level.dat").write_bytes(make_level_dat(seed=seed))
    boundary = {
        "mode": "frozen", "dimension": dimension, "min_y": -64, "height": height,
        "seed": seed, "stage": stage, "world_subdirectory": "world",
        "game_times": [2, 2], "chunks": n * n, "decorated_chunks": n * n, "runtime_writes": 0,
    }
    boundary.update(boundary_overrides or {})
    (fixture / "boundary.json").write_text(json.dumps(boundary, indent=2) + "\n")
    (fixture / "port.bin").write_bytes(bytes(n * n * (height // 16) * 4096 * 4))
    return fixture


def chunk_payload_with_heightmaps(cells, cx, cz, *, height, status, heightmaps):
    """A chunk payload carrying exactly `heightmaps` = {name: packed 9-bit words}.

    The same NBT shape and the same encoder as `sculk_gate_test.chunk_payload`, so the stored
    heightmaps go through the same parser `heightmap_diff` reads.
    """
    nbt = make_chunk_nbt(cx, cz, status=status, height=height, blocks=cells)
    for section in nbt["sections"]:
        data = section["block_states"].get("data")
        if data is not None:
            section["block_states"]["data"] = LongArray(data)
    nbt["Heightmaps"] = {name: LongArray(words) for name, words in heightmaps.items()}
    raw = nbt_encode(nbt)
    parsed, _ = real_parse_nbt(raw)
    assert parsed["Status"] == status
    assert set(parsed["Heightmaps"]) == set(heightmaps), "fixture heightmaps did not round-trip"
    return zlib.compress(raw)


def packed_heightmap(value):
    """One stored heightmap whose 256 columns all hold `value` (the stored, relative value)."""
    words = [0] * ((256 + 6) // 7)
    for index in range(256):
        words[index // 7] |= (value & 0x1FF) << ((index % 7) * 9)
    return words


def window_dump(path, origin, n, height, cells):
    """cells: {(x, y, z): canonical_state_id} across the window; air elsewhere."""
    by_chunk = {}
    for (x, y, z), state in cells.items():
        cx, cz = x >> 4, z >> 4
        by_chunk.setdefault((cx - origin[0], cz - origin[1]), {})[cell_offset(cx, cz, x, y, z)] = state
    return make_dump(path, n, by_chunk, cells=(height // 16) * 4096)


def window_regions(world, origin, n):
    regions = set()
    for dz in range(n):
        for dx in range(n):
            cx, cz = origin[0] + dx, origin[1] + dz
            regions.add(Path(world) / "region" / f"r.{cx >> 5}.{cz >> 5}.mca")
    return sorted(regions)


def make_row(root, fixture, *, rid="row-1", kind="chunk", n=1, origin=(0, 0), height=32,
             seed=4242, stage=("features", "features"), preset=None, bind=True,
             writer_trace=None, expected_runtime_writes=None, heightmaps=None):
    fixture = Path(fixture)
    world = fixture / "world"
    row = {
        "id": rid, "kind": kind,
        "fixture": rel(root, fixture), "world": rel(root, world), "port": rel(root, fixture / "port.bin"),
        "origin": [origin[0], origin[1]], "n": n, "grid": {"min_y": -64, "height": height},
        "seed": seed, "stage": {"reference": stage[0], "port": stage[1]},
    }
    if preset is not None:
        row["preset"] = preset
    if heightmaps:
        row["heightmaps"] = {name: rel(root, Path(path)) for name, path in heightmaps.items()}
    if bind:
        paths = [world / "level.dat", fixture / "port.bin", *window_regions(world, origin, n)]
        if heightmaps:
            paths.extend(Path(path) for path in heightmaps.values())
        inputs = {"sha256": {rel(root, path): sha256(path) for path in paths}}
        if writer_trace is not None:
            trace_path = Path(writer_trace["path"])
            entry = {"path": rel(root, trace_path), "sha256": sha256(trace_path)}
            if "attribution" in writer_trace:
                entry["attribution"] = writer_trace["attribution"]
            inputs["writer_trace"] = entry
        if expected_runtime_writes is not None:
            inputs["expected_runtime_writes"] = expected_runtime_writes
        row["inputs"] = inputs
    return row


def write_manifest(root, rows, *, version=1):
    path = Path(root) / "manifest.json"
    path.write_text(json.dumps({"version": version, "rows": rows}, indent=2) + "\n")
    return path


def write_template(root, rows, *, name="template.json"):
    """A synthetic tracked template over the identity of `rows` (the suite only reads identity)."""
    doc = {
        "version": 1,
        "template": {
            "schema": "fixture-suite/manifest-template",
            "schema_version": 1,
            "source": "tests/fixture_suite_test.py (synthetic)",
            "sha256_placeholder": "$UNRESOLVED",
            "capture_placeholder": "$CAPTURES",
        },
        "rows": [
            {
                "id": row["id"], "kind": row["kind"], "structure": ["synthetic"],
                "dimension": "minecraft:overworld", "seed": row["seed"],
                "origin": list(row["origin"]), "n": row["n"],
                "grid": dict(row["grid"]), "stage": dict(row["stage"]),
                "runtime_writes": 0, "sha256": "$UNRESOLVED",
                "evidence": "tests/fixture_suite_test.py",
            }
            for row in rows
        ],
    }
    path = Path(root) / name
    path.write_text(json.dumps(doc, indent=2) + "\n")
    return path


def run_suite(argv, *, fake=None, cwd=None):
    """Call the suite's entry point; `fake` becomes the child behaviour spec."""
    previous = os.environ.get("FAKE_CHILD_SPEC")
    if fake is not None:
        os.environ["FAKE_CHILD_SPEC"] = json.dumps(fake)
    stdout, stderr = io.StringIO(), io.StringIO()
    old_cwd = os.getcwd()
    try:
        if cwd is not None:
            os.chdir(cwd)
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = fs.main([str(arg) for arg in argv])
    finally:
        os.chdir(old_cwd)
        if previous is None:
            os.environ.pop("FAKE_CHILD_SPEC", None)
        else:
            os.environ["FAKE_CHILD_SPEC"] = previous
    return code, stdout.getvalue() + stderr.getvalue()


def chunk_json(diffs=0, compared=1, cells=8192, skipped=None):
    return {"grid": {"origin": [0, 0], "n": 1}, "min_y": -64, "height": 32,
            "compared_chunks": compared, "skipped": skipped or [],
            "totals": {"all_air_diffs": diffs, "total_cells": cells}}


class FixtureSuiteContracts(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp(prefix="fixture-suite-test-"))
        cls.fake_tool = cls.root / "fake_tool.py"
        cls.fake_tool.write_text(FAKE_TOOL)
        # A real, local fixture: one overworld chunk, 2 sections, one stone cell.
        cls.fixture = build_fixture(cls.root / "fixtures/plain", n=1, height=32,
                                    cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
        window_dump(cls.fixture / "port.bin", (0, 0), 1, 32,
                    {(0, -60, 0): block_state("stone")})

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root, ignore_errors=True)

    def out(self, name):
        path = self.root / "out" / name
        shutil.rmtree(path, ignore_errors=True)
        return path

    def fake_argv(self, manifest, out):
        return [manifest, "--out", out, "--chunk-tool", self.fake_tool, "--sculk-tool", self.fake_tool]

    def test_two_rows_are_both_counted_one_diff_one_match_is_exit_1(self):
        manifest = write_manifest(self.root, [
            make_row(self.root, self.fixture, rid="row-match"),
            make_row(self.root, self.fixture, rid="row-diff"),
        ])
        out = self.out("two-rows")
        code, text = run_suite(self.fake_argv(manifest, out), fake={
            "row-match": {"json": chunk_json(diffs=0)},
            "row-diff": {"json": chunk_json(diffs=3), "exit": 1, "stdout": "3 differences\n"},
        })
        self.assertEqual(code, 1, text)
        result = json.loads((out / "result.json").read_text())
        self.assertEqual([row["status"] for row in result["rows"]], ["MATCH", "DIFF"])
        self.assertEqual(result["counts"], {"MATCH": 1, "DIFF": 1, "INVALID": 0, "NOT_RUN": 0})
        self.assertEqual(result["exit_code"], 1)
        diff_row = result["rows"][1]
        self.assertEqual(diff_row["comparison"]["diffs"], 3)   # the child's own count
        self.assertEqual(diff_row["command"]["exit"], 1)
        self.assertEqual(Path(diff_row["command"]["stdout"]).read_text(), "3 differences\n")
        summary = (out / "summary.md").read_text()
        self.assertIn("row-match", summary)
        self.assertIn("row-diff", summary)
        self.assertIn("no automatic fixture discovery", summary)

    def test_child_contract_violations_are_invalid_not_match(self):
        cases = {
            "child crash": ({"exit": 3}, "crashed with exit 3"),
            "child invalid input": ({"exit": 2, "stderr": "missing dump"}, "invalid input (exit 2)"),
            "truncated child json": ({"json": "{\"totals\": {", "exit": 0}, "missing or truncated"),
            "exit 0 with diffs": ({"json": chunk_json(diffs=5), "exit": 0}, "exited 0"),
            "zero comparisons": ({"json": chunk_json(diffs=0, compared=0, cells=0), "exit": 0},
                                 "compared 0/1"),
            "partial grid": ({"json": chunk_json(diffs=0, compared=0,
                                                 skipped=[{"chunk": [1, 0]}])}, "skipped 1 chunk"),
            "exit 1 without diffs": ({"json": chunk_json(diffs=0), "exit": 1}, "no differences"),
            "no json written": ({"exit": 0}, "missing or truncated"),
            "empty json file": ({"json": "", "exit": 0}, "missing or truncated"),
        }
        for label, (behaviour, reason) in cases.items():
            with self.subTest(label=label):
                manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="row-1")])
                out = self.out("child-" + label.replace(" ", "-"))
                code, text = run_suite(self.fake_argv(manifest, out), fake={"row-1": behaviour})
                self.assertEqual(code, 2, text)
                result = json.loads((out / "result.json").read_text())
                row = result["rows"][0]
                self.assertEqual(row["status"], "INVALID", label)
                self.assertIn(reason, row["reason"], label)
                # The child's own record survives the rejection: raw stdout/stderr stay linked.
                self.assertTrue(Path(row["command"]["stderr"]).is_file(), label)
                self.assertEqual(result["counts"]["MATCH"], 0, label)

    def test_a_sculk_row_needs_a_positive_reference(self):
        fixture = build_fixture(self.root / "fixtures/sculk", n=1, height=384,
                                cells_by_chunk={(0, 0): chunk_cells(0, 0)})
        row = make_row(self.root, fixture, rid="sculk-row", kind="sculk", height=384)
        manifest = write_manifest(self.root, [row])
        out = self.out("sculk-zero")
        code, text = run_suite(self.fake_argv(manifest, out), fake={"sculk-row": {"json": {
            "chunks_compared": 1, "chunks_expected": 1, "counts": {"diffs": 0},
            "reference": {"total": 0}, "port": {"total": 0}, "exit_code": 0}}})
        self.assertEqual(code, 2, text)
        result = json.loads((out / "result.json").read_text())
        self.assertEqual(result["rows"][0]["status"], "INVALID")
        self.assertIn("no sculk cells", result["rows"][0]["reason"])

    def test_bad_inputs_are_invalid_and_other_rows_still_run(self):
        good = make_row(self.root, self.fixture, rid="good")
        cases = {}
        expected = {
            "stale sha binding": "sha256 mismatch",
            "missing binding": "no sha256 binding",
            "stage mismatch": "reference stage",
            "fixture stage mismatch": "fixture stage",
            "seed mismatch": "declared seed",
            "non-positive n": "n must be >= 1",
            "grid mismatch": "declared grid",
        }
        stale = json.loads(json.dumps(good))
        stale["id"] = "stale"
        key = next(iter(stale["inputs"]["sha256"]))
        stale["inputs"]["sha256"][key] = "0" * 64
        cases["stale sha binding"] = stale

        unbind = json.loads(json.dumps(good))
        unbind["id"] = "unbind"
        unbind["inputs"]["sha256"].pop(next(iter(unbind["inputs"]["sha256"])))
        cases["missing binding"] = unbind

        stage = json.loads(json.dumps(good))
        stage["id"] = "stage"
        stage["stage"] = {"reference": "features", "port": "structures"}
        cases["stage mismatch"] = stage

        fixture_stage = json.loads(json.dumps(good))
        fixture_stage["id"] = "fixture-stage"
        fixture_stage["stage"] = {"reference": "structures", "port": "structures"}
        cases["fixture stage mismatch"] = fixture_stage

        seed = json.loads(json.dumps(good))
        seed["id"] = "seed"
        seed["seed"] = 7
        cases["seed mismatch"] = seed

        zero = json.loads(json.dumps(good))
        zero["id"] = "zero-n"
        zero["n"] = 0
        cases["non-positive n"] = zero

        grid = json.loads(json.dumps(good))
        grid["id"] = "grid"
        grid["grid"] = {"min_y": -64, "height": 16}
        cases["grid mismatch"] = grid

        for label, row in cases.items():
            with self.subTest(label=label):
                manifest = write_manifest(self.root, [row, good])
                out = self.out("bad-" + label.replace(" ", "-"))
                code, text = run_suite(self.fake_argv(manifest, out), fake={"*": {"json": chunk_json()}})
                self.assertEqual(code, 2, text)
                result = json.loads((out / "result.json").read_text())
                self.assertEqual(len(result["rows"]), 2, "a bad row must not drop the other rows")
                self.assertEqual(result["rows"][0]["status"], "INVALID", label)
                self.assertIn(expected[label], result["rows"][0]["reason"], label)
                self.assertEqual(result["rows"][1]["status"], "MATCH", label)

    def test_a_world_outside_the_fixture_is_invalid_even_when_rebound(self):
        """`boundary.json` describes one fixture; a copied world is not that world.

        The failure this pins: a byte-identical copy of `world/` under another path, with
        every sha256 re-bound to the copy, was accepted as MATCH because only the file
        hashes were checked - nothing tied `world`/`region_world` back to the fixture
        whose boundary.json records the stage and window.
        """
        fixture = self.fixture
        unrelated = self.root / "unrelated" / "world"
        shutil.rmtree(unrelated.parent, ignore_errors=True)
        shutil.copytree(fixture / "world", unrelated)
        row = make_row(self.root, fixture, rid="foreign-world")
        row["world"] = rel(self.root, unrelated)
        row["inputs"]["sha256"] = {rel(self.root, path): sha256(path) for path in
                                   (unrelated / "level.dat", unrelated / "region/r.0.0.mca",
                                    fixture / "port.bin")}
        manifest = write_manifest(self.root, [row])
        out = self.out("foreign-world")
        code, text = run_suite(self.fake_argv(manifest, out), fake={"*": {"json": chunk_json()}})
        self.assertEqual(code, 2, text)
        result = json.loads((out / "result.json").read_text())
        row_result = result["rows"][0]
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("not the fixture's world", row_result["reason"])
        self.assertNotIn("command", row_result, "the comparator must not run on a foreign world")

    def test_unhashable_boundary_fields_are_invalid_not_a_typeerror(self):
        """A typed field in boundary.json is checked before any dict/set lookup.

        The failure this pins: `dimension: {}` reached `DIMENSION_PRESETS.get(dimension)`
        and raised `TypeError: unhashable type: 'dict'` out of the suite instead of
        inventorying the row as INVALID with exit 2. A boolean is not an integer here
        either: `runtime_writes: true` and `chunks: true` used to satisfy `!= 0`/`== n*n`.
        """
        cases = {
            "dimension-object": ("dimension", {}, "dimension"),
            "dimension-list": ("dimension", [], "dimension"),
            "dimension-bool": ("dimension", True, "dimension"),
            "dimension-number": ("dimension", 7, "dimension"),
            "mode-object": ("mode", {}, "mode"),
            "stage-list": ("stage", [], "stage"),
            "runtime-writes-bool": ("runtime_writes", True, "runtime_writes"),
            "chunks-bool": ("chunks", True, "chunks"),
            "seed-bool": ("seed", True, "seed"),
            "min-y-string": ("min_y", "-64", "min_y"),
            "height-float": ("height", 32.0, "height"),
        }
        for label, (field, value, reason) in cases.items():
            with self.subTest(case=label):
                fixture = build_fixture(self.root / f"fixtures/boundary/{label}", n=1, height=32,
                                        cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
                window_dump(fixture / "port.bin", (0, 0), 1, 32,
                            {(0, -60, 0): block_state("stone")})
                boundary = json.loads((fixture / "boundary.json").read_text())
                boundary[field] = value
                (fixture / "boundary.json").write_text(json.dumps(boundary))
                manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="bad-boundary")])
                out = self.out("boundary-" + label)
                code, text = run_suite(self.fake_argv(manifest, out),
                                       fake={"*": {"json": chunk_json()}})
                self.assertEqual(code, 2, text)
                self.assertNotIn("Traceback", text)
                row_result = json.loads((out / "result.json").read_text())["rows"][0]
                self.assertEqual(row_result["status"], "INVALID", label)
                self.assertIn(reason, row_result["reason"], label)

    def test_unhashable_row_fields_are_invalid_not_a_typeerror(self):
        """The row's own typed fields are rejected before `in`/`get`/compare."""
        cases = {
            "kind-object": ({"kind": {}}, "kind"),
            "preset-object": ({"preset": {}}, "preset"),
            "dim-list": ({"dim": []}, "dim"),
            "stage-reference-object": ({"stage": {"reference": {}, "port": {}}}, "stage.reference"),
            "stage-port-list": ({"stage": {"reference": "features", "port": []}}, "stage.port"),
            "grid-height-bool": ({"grid": {"min_y": -64, "height": True}}, "grid.height"),
            "seed-bool": ({"seed": True}, "seed"),
        }
        for label, (mutation, reason) in cases.items():
            with self.subTest(case=label):
                row = make_row(self.root, self.fixture, rid="bad-row")
                row.update(mutation)
                manifest = write_manifest(self.root, [row])
                out = self.out("row-" + label)
                code, text = run_suite(self.fake_argv(manifest, out),
                                       fake={"*": {"json": chunk_json()}})
                self.assertEqual(code, 2, text)
                self.assertNotIn("Traceback", text)
                row_result = json.loads((out / "result.json").read_text())["rows"][0]
                self.assertEqual(row_result["status"], "INVALID", label)
                self.assertIn(reason, row_result["reason"], label)

    def test_duplicate_ids_and_truncated_manifests_are_invalid(self):
        row = make_row(self.root, self.fixture, rid="dup")
        manifest = write_manifest(self.root, [row, json.loads(json.dumps(row))])
        out = self.out("duplicate")
        code, text = run_suite(self.fake_argv(manifest, out), fake={"*": {"json": chunk_json()}})
        self.assertEqual(code, 2, text)
        result = json.loads((out / "result.json").read_text())
        self.assertEqual([r["status"] for r in result["rows"]], ["INVALID", "INVALID"])
        self.assertIn("duplicate row id", result["rows"][0]["reason"])

        broken = self.root / "truncated.json"
        broken.write_text('{"version": 1, "rows": [{"id": "x"')
        out = self.out("truncated")
        code, text = run_suite([broken, "--out", out, "--chunk-tool", self.fake_tool,
                                "--sculk-tool", self.fake_tool])
        self.assertEqual(code, 2, text)
        self.assertIn("not valid JSON", text)
        self.assertFalse((out / "result.json").exists())

    def test_unknown_writer_stays_unknown_and_a_declared_trace_is_passed_through(self):
        manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="no-trace")])
        out = self.out("writer-unknown")
        code, text = run_suite(self.fake_argv(manifest, out), fake={"*": {"json": chunk_json()}})
        self.assertEqual(code, 0, text)
        row = json.loads((out / "result.json").read_text())["rows"][0]
        self.assertEqual(row["writer"]["status"], "UNKNOWN")
        self.assertIn("no writer trace", row["writer"]["reason"])
        self.assertNotIn("LIGHT", json.dumps(row))

        trace = self.root / "writer.trace"
        trace.write_text("SPATCH 0 -60 0\n")
        manifest = write_manifest(self.root, [make_row(
            self.root, self.fixture, rid="with-trace",
            writer_trace={"path": trace, "attribution": "sculk_patchFeature (declared)"})])
        out = self.out("writer-declared")
        code, text = run_suite(self.fake_argv(manifest, out), fake={"*": {"json": chunk_json()}})
        self.assertEqual(code, 0, text)
        row = json.loads((out / "result.json").read_text())["rows"][0]
        self.assertEqual(row["writer"]["status"], "DECLARED")
        self.assertEqual(row["writer"]["attribution"], "sculk_patchFeature (declared)")
        self.assertEqual(row["writer"]["trace"]["sha256"], sha256(trace))

    def test_manifest_paths_resolve_from_the_manifest_directory(self):
        elsewhere = self.root / "elsewhere"
        elsewhere.mkdir(exist_ok=True)
        manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="cwd")])
        out = self.out("cwd")
        code, text = run_suite(self.fake_argv(manifest, out), fake={"*": {"json": chunk_json()}},
                               cwd=elsewhere)
        self.assertEqual(code, 0, text)
        self.assertEqual(json.loads((out / "result.json").read_text())["rows"][0]["status"], "MATCH")

    def test_output_directory_cannot_overlap_inputs_or_a_previous_run(self):
        manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="safe")])
        code, text = run_suite(self.fake_argv(manifest, self.fixture / "world"),
                               fake={"*": {"json": chunk_json()}})
        self.assertEqual(code, 2, text)
        self.assertIn("output dir", text)
        self.assertFalse((self.fixture / "world" / "result.json").exists())

        occupied = self.out("occupied")
        occupied.mkdir(parents=True)
        (occupied / "keep.txt").write_text("earlier run\n")
        code, text = run_suite(self.fake_argv(manifest, occupied), fake={"*": {"json": chunk_json()}})
        self.assertEqual(code, 2, text)
        self.assertEqual((occupied / "keep.txt").read_text(), "earlier run\n")

    def test_real_chunk_triage_child_is_a_match_then_a_diff(self):
        fixture = build_fixture(self.root / "fixtures/real", n=1, height=32,
                                cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
        dump = fixture / "port.bin"
        window_dump(dump, (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="real-chunk")])
        out = self.out("real-match")
        code, text = run_suite([manifest, "--out", out])
        self.assertEqual(code, 0, text)
        result = json.loads((out / "result.json").read_text())
        row = result["rows"][0]
        self.assertEqual(row["status"], "MATCH", row.get("reason"))
        self.assertEqual(row["command"]["exit"], 0)
        self.assertEqual(row["comparison"]["compared_chunks"], 1)
        self.assertEqual(row["comparison"]["scoped_cells"], 8192)
        self.assertEqual(row["comparison"]["diffs"], 0)

        window_dump(dump, (0, 0), 1, 32, {(0, -60, 0): block_state("granite")})
        manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="real-chunk")])
        out = self.out("real-diff")
        code, text = run_suite([manifest, "--out", out])
        self.assertEqual(code, 1, text)
        result = json.loads((out / "result.json").read_text())
        row = result["rows"][0]
        self.assertEqual(row["status"], "DIFF")
        self.assertEqual(row["comparison"]["diffs"], 1)
        self.assertEqual(row["command"]["exit"], 1)

    def test_real_sculk_gate_catches_a_same_name_property_difference(self):
        props = all_props("sculk_vein", waterlogged="false")
        cells = chunk_cells(0, 0, name="minecraft:sculk_vein", props=props)
        fixture = build_fixture(self.root / "fixtures/real-sculk", n=1, height=384,
                                cells_by_chunk={(0, 0): cells})
        dump = fixture / "port.bin"
        matching = {(x, y, z): block_state("sculk_vein", props) for (x, y, z) in cells}
        window_dump(dump, (0, 0), 1, 384, matching)
        manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="real-sculk", kind="sculk", height=384)])
        out = self.out("real-sculk-match")
        code, text = run_suite([manifest, "--out", out])
        self.assertEqual(code, 0, text)
        row = json.loads((out / "result.json").read_text())["rows"][0]
        self.assertEqual(row["status"], "MATCH", row.get("reason"))
        self.assertEqual(row["comparison"]["positive_reference_cells"], 4)

        wrong = block_state("sculk_vein", all_props("sculk_vein", waterlogged="true"))
        changed = dict(matching)
        changed[(0, -60, 0)] = wrong
        window_dump(dump, (0, 0), 1, 384, changed)
        manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="real-sculk", kind="sculk", height=384)])
        out = self.out("real-sculk-diff")
        code, text = run_suite([manifest, "--out", out])
        self.assertEqual(code, 1, text)
        row = json.loads((out / "result.json").read_text())["rows"][0]
        self.assertEqual(row["status"], "DIFF")
        self.assertEqual(row["comparison"]["diffs"], 1)
        self.assertEqual(row["comparison"]["counts"]["wrong_state"], 1)


_STATE_TABLE = None


def state_id(name):
    """The block-state id `chunk_triage` names `name`, from the shipped 1.21.1 table."""
    global _STATE_TABLE
    if _STATE_TABLE is None:
        import chunk_triage
        _STATE_TABLE = chunk_triage.load_block_state_table()
    for sid, canonical in _STATE_TABLE.items():
        if canonical == name or canonical.startswith(name + "["):
            return sid
    raise AssertionError(name)


def canonical(sid):
    return _STATE_TABLE[sid]


def write_run_log(fixture, writes, refused=()):
    """The capture agent's own record: one RUNTIME line per attempted write.

    `writes`/`refused` are `(x, y, z, state_id)` tuples. The lines are written in a
    deliberately unsorted order and with a per-line log prefix, so a suite that hashed the
    raw lines (or trusted their order) would not reproduce the sorted-payload hash.
    """
    lines = []
    for index, (wrote, cells) in enumerate(((True, writes), (False, refused))):
        for x, y, z, sid in cells:
            payload = (f"RUNTIME {x} {y} {z} state={sid} wrote={'true' if wrote else 'false'} "
                       f"stack=dcw.a(SourceFile:267) | dcb.a(SourceFile:217) | aqb.a(SourceFile:691)")
            lines.append(f"[00:00:{index:02d}] [Server thread/INFO]: [STDOUT]: {payload}")
    path = Path(fixture) / "run.log"
    path.write_text("\n".join(lines) + ("\n" if lines else ""))
    return path


def expected_declaration(writes, refused=()):
    """The declaration computed by hand from the intended record (not by the suite).

    This is the independent half of the test: the algorithm is the *contract* (strip the log
    prefix, sort, sha256 over every RUNTIME payload; census over `wrote=true` only), so a
    change to the suite's normalization has to change this too, deliberately.
    """
    payloads = []
    for _index, (wrote, cells) in enumerate(((True, writes), (False, refused))):
        for x, y, z, sid in cells:
            payloads.append(f"RUNTIME {x} {y} {z} state={sid} wrote={'true' if wrote else 'false'} "
                            f"stack=dcw.a(SourceFile:267) | dcb.a(SourceFile:217) | aqb.a(SourceFile:691)")
    census = {}
    for _x, _y, _z, sid in writes:
        census[canonical(sid)] = census.get(canonical(sid), 0) + 1
    digest = hashlib.sha256("".join(line + "\n" for line in sorted(payloads)).encode()).hexdigest()
    return {"count": len(writes), "blocks": dict(sorted(census.items())), "writes_sha256": digest}


class RuntimeWriteDeclarationContracts(unittest.TestCase):
    """`inputs.expected_runtime_writes` is a fail-closed provenance rule, not an exemption.

    The recorded finding this pins: the nether-fortress capture records
    `runtime_writes: 16` (deterministic `nether_brick_fence` writes inside the chunk-gen
    task, identical in matrix-v1 and matrix-v2), so every row was INVALID even after a
    0-difference comparison. The rule below makes such a row comparable *only* when the
    row's declaration reproduces the capture's own `run.log` exactly - count, canonical
    state census, and the sha256 of the sorted RUNTIME lines - and leaves the
    `runtime_writes == 0` default untouched for undeclared rows.
    """

    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp(prefix="fixture-suite-runtime-"))
        cls.fake_tool = cls.root / "fake_tool.py"
        cls.fake_tool.write_text(FAKE_TOOL)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root, ignore_errors=True)

    def out(self, name):
        path = self.root / "out" / name
        shutil.rmtree(path, ignore_errors=True)
        return path

    def make_fixture(self, label, *, boundary_writes, writes, refused=()):
        fixture = build_fixture(self.root / f"fixtures/{label}", n=1, height=32,
                                cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}},
                                boundary_overrides={"runtime_writes": boundary_writes})
        window_dump(fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        if writes or refused:
            write_run_log(fixture, writes, refused)
        return fixture

    def run_one(self, row):
        manifest = write_manifest(self.root, [row])
        out = self.out(row["id"])
        code, text = run_suite([manifest, "--out", out, "--chunk-tool", self.fake_tool,
                                "--sculk-tool", self.fake_tool],
                               fake={"*": {"json": chunk_json()}})
        result = json.loads((out / "result.json").read_text())
        return code, text, result["rows"][0]

    def test_a_declared_and_matching_record_is_comparable(self):
        writes = [(10, 56, 10, state_id("minecraft:stone")),
                  (11, 56, 10, state_id("minecraft:stone")),
                  (12, 56, 10, state_id("minecraft:water[level=1]"))]
        refused = [(13, 56, 10, state_id("minecraft:stone"))]   # attempted, not written
        fixture = self.make_fixture("matching", boundary_writes=3, writes=writes, refused=refused)
        declaration = expected_declaration(writes, refused)
        row = make_row(self.root, fixture, rid="declared-ok", expected_runtime_writes=declaration)
        code, text, row_result = self.run_one(row)
        self.assertEqual(code, 0, text)
        self.assertEqual(row_result["status"], "MATCH", row_result.get("reason"))
        writes_facts = row_result["provenance"]["runtime_writes"]
        self.assertEqual(writes_facts["boundary"], 3)
        self.assertEqual(writes_facts["count"], 3)          # the wrote=false line is not a write
        self.assertTrue(writes_facts["declared"])
        self.assertTrue(writes_facts["verified"])
        self.assertEqual(writes_facts["blocks"], declaration["blocks"])
        self.assertEqual(writes_facts["writes_sha256"], declaration["writes_sha256"])
        # Two stone + one water[level=1]: the census keeps the canonical state id (properties
        # included), so a same-name/different-property write cannot pass as the declared one.
        self.assertEqual(writes_facts["blocks"],
                         {"minecraft:stone": 2, "minecraft:water[level=1]": 1})
        summary = (self.root / "out" / "declared-ok" / "summary.md").read_text()
        self.assertIn("runtime writes: fixture=3 log_wrote_true=3 declared=True verified=True", summary)

    def test_a_declared_record_that_differs_in_any_way_is_invalid(self):
        writes = [(10, 56, 10, state_id("minecraft:stone")),
                  (11, 56, 10, state_id("minecraft:stone"))]
        fixture = self.make_fixture("mismatch", boundary_writes=2, writes=writes)
        declaration = expected_declaration(writes)
        cases = {}
        count = json.loads(json.dumps(declaration))
        count["count"] = 3
        count["blocks"] = {"minecraft:stone": 3}
        cases["count differs"] = (count, "does not describe this fixture's runtime writes")
        blocks = json.loads(json.dumps(declaration))
        blocks["blocks"] = {"minecraft:stone": 1, "minecraft:dirt": 1}
        cases["census differs"] = (blocks, "census")
        digest = json.loads(json.dumps(declaration))
        digest["writes_sha256"] = "0" * 64
        cases["hash differs"] = (digest, "writes_sha256")
        extra = json.loads(json.dumps(declaration))
        extra["writes_sha256"] = expected_declaration(
            writes + [(12, 56, 10, state_id("minecraft:stone"))])["writes_sha256"]
        cases["one more cell in the hash"] = (extra, "writes_sha256")
        unknown = json.loads(json.dumps(declaration))
        unknown["stack_sha256"] = "0" * 64
        cases["unknown member"] = (unknown, "cannot verify")

        for label, (mutated, reason) in cases.items():
            with self.subTest(label=label):
                row = make_row(self.root, fixture, rid="declared-bad",
                               expected_runtime_writes=mutated)
                code, text, row_result = self.run_one(row)
                self.assertEqual(code, 2, text)
                self.assertEqual(row_result["status"], "INVALID", label)
                self.assertIn(reason, row_result["reason"], label)
                self.assertNotIn("command", row_result,
                                 "the comparator must not run for an unverifiable declaration")

    def test_a_count_without_the_hash_is_invalid(self):
        writes = [(10, 56, 10, state_id("minecraft:stone"))]
        fixture = self.make_fixture("count-only", boundary_writes=1, writes=writes)
        declaration = expected_declaration(writes)
        cases = {
            "count only": {"count": 1},
            "count and census": {"count": 1, "blocks": declaration["blocks"]},
        }
        for label, mutated in cases.items():
            with self.subTest(label=label):
                row = make_row(self.root, fixture, rid="count-only",
                               expected_runtime_writes=mutated)
                code, text, row_result = self.run_one(row)
                self.assertEqual(code, 2, text)
                self.assertEqual(row_result["status"], "INVALID", label)
                self.assertIn("writes_sha256", row_result["reason"], label)
                self.assertIn("missing", row_result["reason"], label)

    def test_an_undeclared_fixture_with_writes_stays_invalid(self):
        """The default is untouched: a write without a declaration is not excused."""
        writes = [(10, 56, 10, state_id("minecraft:stone"))]
        fixture = self.make_fixture("undeclared", boundary_writes=1, writes=writes)
        code, text, row_result = self.run_one(make_row(self.root, fixture, rid="undeclared-writes"))
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("fixture records 1 runtime write(s)", row_result["reason"])
        self.assertIn("declares no inputs.expected_runtime_writes", row_result["reason"])

    def test_attempted_but_refused_writes_are_not_writes(self):
        """`wrote=false` lines are in the hash but not in the count (the sculk capture's shape)."""
        refused = [(10, 56, 10, state_id("minecraft:stone")),
                   (11, 56, 10, state_id("minecraft:stone"))]
        fixture = self.make_fixture("refused", boundary_writes=0, writes=[], refused=refused)
        code, text, row_result = self.run_one(make_row(self.root, fixture, rid="refused-only"))
        self.assertEqual(code, 0, text)
        self.assertEqual(row_result["status"], "MATCH", row_result.get("reason"))
        writes_facts = row_result["provenance"]["runtime_writes"]
        self.assertEqual(writes_facts["count"], 0)
        self.assertFalse(writes_facts["declared"])
        self.assertEqual(writes_facts["blocks"], {})

    def test_boundary_and_run_log_counts_must_agree(self):
        """Neither the boundary's count nor the log's can be trusted once they disagree."""
        writes = [(10, 56, 10, state_id("minecraft:stone"))]
        fixture = self.make_fixture("disagree", boundary_writes=0, writes=writes)
        code, text, row_result = self.run_one(make_row(self.root, fixture, rid="disagree"))
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("disagrees with its own log", row_result["reason"])

        # A declaration cannot paper over a boundary/log disagreement either: the capture's
        # own numbers are checked before the declaration is compared.
        declaration = expected_declaration(writes)
        fixture = self.make_fixture("disagree-declared", boundary_writes=0, writes=writes)
        code, text, row_result = self.run_one(make_row(self.root, fixture, rid="declared-disagree",
                                                      expected_runtime_writes=declaration))
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("disagrees with its own log", row_result["reason"])

    def test_a_declaration_without_a_run_log_is_invalid(self):
        fixture = self.make_fixture("no-log", boundary_writes=1, writes=[])
        declaration = {"count": 1, "blocks": {"minecraft:stone": 1}, "writes_sha256": "0" * 64}
        code, text, row_result = self.run_one(make_row(self.root, fixture, rid="no-log",
                                                       expected_runtime_writes=declaration))
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("has no run.log", row_result["reason"])


class VerifyManifestContracts(unittest.TestCase):
    """`--verify-manifest`: refuse, never pass, when the captures are absent or stale.

    The finding this pins: `matrix-v2/manifest-promotable.json` is local evidence outside Git,
    so a clean clone could neither re-run nor verify the 21-23 row M2 structure gate, and a
    suite that finds no capture had no explicit refusal status (only INVALID, which read like a
    bad row). These cases pin the refusal statuses, the tracked template, and the template
    row-set check that makes the gate's identities reproducible from a clean clone.
    """

    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp(prefix="fixture-suite-verify-"))
        cls.fixture = build_fixture(cls.root / "fixtures/plain", n=1, height=32,
                                    cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
        window_dump(cls.fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        cls.template_path = ROOT / "specs" / "worldgen-parity" / "manifest-promotable-template.json"

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root, ignore_errors=True)

    def out(self, name):
        path = self.root / "out" / name
        shutil.rmtree(path, ignore_errors=True)
        return path

    def verify(self, manifest, name, *, strict=False, template=None):
        out = self.out(name)
        argv = [str(manifest), "--verify-manifest", "--out", str(out)]
        if template is not None:
            argv += ["--template", str(template)]
        if strict:
            argv.append("--strict")
        code, text = run_suite(argv)
        report = out / "result.json"
        result = json.loads(report.read_text()) if report.is_file() else None
        return code, text, result

    def test_absent_captures_are_missing_capture_and_never_a_pass(self):
        row = make_row(self.root, self.fixture, rid="absent")
        row["fixture"] = rel(self.root, self.root / "fixtures/absent/capture")
        row["world"] = rel(self.root, self.root / "fixtures/absent/capture/world")
        manifest = write_manifest(self.root, [row])

        code, text, result = self.verify(manifest, "absent")
        self.assertEqual(code, 0, text)          # report-only without --strict
        self.assertFalse(result["verified"])
        self.assertEqual(result["rows"][0]["status"], "MISSING_CAPTURE")
        self.assertIn("not a directory", result["rows"][0]["reason"])
        self.assertEqual(result["counts"]["OK"], 0)
        self.assertNotIn("MATCH", result["counts"])
        self.assertIn("NOT VERIFIED", text)

        code, text, result = self.verify(manifest, "absent-strict", strict=True)
        self.assertEqual(code, 2, text)
        self.assertEqual(result["exit_code"], 2)
        self.assertTrue(result["strict"])
        self.assertFalse(result["verified"])
        self.assertEqual(result["counts"]["MISSING_CAPTURE"], 1)
        self.assertIn("STRICT: refusing", text)

    def test_a_changed_artifact_is_a_hash_mismatch(self):
        fixture = build_fixture(self.root / "fixtures/tamper", n=1, height=32,
                                cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
        window_dump(fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="tamper")])
        # Same window, one different cell: every binding was computed over the old bytes.
        window_dump(fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("granite")})
        code, text, result = self.verify(manifest, "tamper", strict=True)
        self.assertEqual(code, 2, text)
        self.assertEqual(result["rows"][0]["status"], "HASH_MISMATCH")
        self.assertIn("sha256 mismatch", result["rows"][0]["reason"])
        self.assertFalse(result["verified"])

    def test_a_deleted_artifact_is_a_missing_capture(self):
        fixture = build_fixture(self.root / "fixtures/deleted", n=1, height=32,
                                cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
        window_dump(fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        manifest = write_manifest(self.root, [make_row(self.root, fixture, rid="deleted")])
        (fixture / "port.bin").unlink()
        code, text, result = self.verify(manifest, "deleted", strict=True)
        self.assertEqual(code, 2, text)
        self.assertEqual(result["rows"][0]["status"], "MISSING_CAPTURE")
        self.assertIn("port dump is not a file", result["rows"][0]["reason"])

    def test_a_placeholder_binding_is_unresolved_not_ok(self):
        row = make_row(self.root, self.fixture, rid="placeholder")
        row["inputs"]["sha256"] = {key: "$UNRESOLVED" for key in row["inputs"]["sha256"]}
        manifest = write_manifest(self.root, [row])
        code, text, result = self.verify(manifest, "placeholder", strict=True)
        self.assertEqual(code, 2, text)
        self.assertEqual(result["rows"][0]["status"], "UNRESOLVED_SHA256")
        self.assertIn("must be a hex sha256", result["rows"][0]["reason"])

    def test_a_fully_bound_manifest_verifies_and_strict_exits_zero(self):
        manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="bound")])
        code, text, result = self.verify(manifest, "bound", strict=True)
        self.assertEqual(code, 0, text)
        self.assertTrue(result["verified"])
        self.assertEqual(result["counts"]["OK"], 1)
        self.assertEqual(result["rows"][0]["status"], "OK")
        summary = (self.root / "out" / "bound" / "summary.md").read_text()
        self.assertIn("verified: True", summary)
        self.assertIn("never that the worlds agree", summary)

    def test_verify_runs_no_comparator_at_all(self):
        """The tool paths are never executed: a nonexistent comparator still verifies the rows."""
        manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="no-child")])
        out = self.out("no-child")
        code, text = run_suite([str(manifest), "--verify-manifest", "--strict", "--out", str(out),
                                "--chunk-tool", str(self.root / "does-not-exist.py"),
                                "--sculk-tool", str(self.root / "does-not-exist.py"),
                                "--heightmap-tool", str(self.root / "does-not-exist.py")])
        self.assertEqual(code, 0, text)
        self.assertTrue(json.loads((out / "result.json").read_text())["verified"])
        self.assertFalse((out / "raw").exists(), "no child may be spawned in verify mode")

    def test_the_tracked_template_refuses_from_a_clean_clone(self):
        doc = json.loads(self.template_path.read_text())
        self.assertGreaterEqual(len(doc["rows"]), 16)
        for row in doc["rows"]:
            self.assertEqual(row["sha256"], "$UNRESOLVED")
            self.assertNotIn("fixture", row, "a template row holds no resolvable capture path")
            self.assertNotIn("inputs", row)
        code, text, result = self.verify(self.template_path, "tracked-template", strict=True)
        self.assertEqual(code, 2, text)
        self.assertTrue(result["manifest"]["template_document"])
        self.assertEqual(result["manifest"]["rows_declared"], len(doc["rows"]))
        self.assertEqual(result["counts"]["MISSING_CAPTURE"], len(doc["rows"]))
        self.assertEqual(result["counts"]["OK"], 0)
        self.assertFalse(result["verified"])
        reasons = {row["reason"] for row in result["rows"]}
        self.assertEqual(len(reasons), 1)
        self.assertIn("tracked template", reasons.pop())
        summary = (self.root / "out" / "tracked-template" / "summary.md").read_text()
        self.assertIn("verified: False", summary)

    def test_the_template_row_set_is_checked_and_extra_rows_are_reported(self):
        fixture = build_fixture(self.root / "fixtures/gate", n=1, height=32,
                                cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}})
        window_dump(fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        rows = [make_row(self.root, fixture, rid="gate-a"),
                make_row(self.root, fixture, rid="gate-b")]
        template = write_template(self.root, rows)

        manifest = write_manifest(self.root, rows)
        code, text, result = self.verify(manifest, "gate", strict=True, template=template)
        self.assertEqual(code, 0, text)
        self.assertTrue(result["verified"])
        self.assertEqual(result["template"]["matched"], 2)
        self.assertEqual(result["template"]["missing_rows"], [])

        # A manifest row the tracked template does not declare is reported, not dropped.
        extra = make_row(self.root, fixture, rid="gate-extra")
        manifest = write_manifest(self.root, [*rows, extra])
        code, text, result = self.verify(manifest, "gate-extra", strict=True, template=template)
        self.assertEqual(code, 0, text)
        self.assertEqual(result["template"]["unmatched_manifest_rows"], ["gate-extra"])
        self.assertTrue(result["template"]["verified"])
        self.assertTrue(result["verified"])

        # A declared template row that is absent from the manifest refuses the gate.
        manifest = write_manifest(self.root, [rows[0]])
        code, text, result = self.verify(manifest, "gate-missing", strict=True, template=template)
        self.assertEqual(code, 2, text)
        self.assertEqual(result["template"]["missing_rows"], ["gate-b"])
        self.assertFalse(result["template"]["verified"])
        self.assertFalse(result["verified"])
        self.assertIn("NOT VERIFIED (template row set)", text)

        # The same id with another window is identity drift, not a match.
        drifted = json.loads(json.dumps(rows[0]))
        drifted["origin"] = [1, 0]
        manifest = write_manifest(self.root, [drifted, rows[1]])
        code, text, result = self.verify(manifest, "gate-drift", strict=True, template=template)
        self.assertEqual(code, 2, text)
        self.assertEqual(result["rows"][0]["status"], "IDENTITY_MISMATCH")
        self.assertIn("origin", result["rows"][0]["reason"])
        self.assertEqual(result["template"]["identity_mismatches"][0]["id"], "gate-a")

    def test_comparison_mode_and_strict_flags_refuse_the_wrong_mode(self):
        out = self.out("compare-template")
        code, text = run_suite([str(self.template_path), "--out", str(out)])
        self.assertEqual(code, 2, text)
        self.assertIn("tracked manifest template", text)
        self.assertFalse((out / "result.json").exists())

        manifest = write_manifest(self.root, [make_row(self.root, self.fixture, rid="mode")])
        code, text = run_suite([str(manifest), "--out", str(self.out("strict-alone")), "--strict"])
        self.assertEqual(code, 2, text)
        self.assertIn("--verify-manifest", text)
        code, text = run_suite([str(manifest), "--out", str(self.out("template-alone")),
                                "--template", str(self.template_path)])
        self.assertEqual(code, 2, text)
        code, text = run_suite([str(manifest), "--verify-manifest", "--out", str(self.out("no-manifest-row"))])
        self.assertEqual(code, 0, text)


class HeightmapContracts(unittest.TestCase):
    """Section 4-4: a stored WORLD_SURFACE / MOTION_BLOCKING mismatch is a DIFF.

    `tools/heightmap_diff.py` existed but was not reachable from the gate, so the 4-4 rule was
    unexecuted (`finite-acceptance-set.md` section 6: "the port-side heightmap dump is
    OCEAN_FLOOR only"). These cases drive the wiring and the fail-closed edges: a column that
    differs is a DIFF even when every block cell matched, while a dump of another window, an
    unbound dump, a dump for a heightmap the saved chunk does not carry, and a child that fails
    are INVALID rather than a quiet zero-difference pass. Rows without `heightmaps` keep the
    previous block-only path.
    """

    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp(prefix="fixture-suite-heightmap-"))
        cls.fake_tool = cls.root / "fake_tool.py"
        cls.fake_tool.write_text(FAKE_TOOL)
        # One stone cell at y=-60 -> first free y is -59 -> stored value = -59 - (-64) = 5.
        cls.stored = 5
        cls.expected = -59
        cls.fixture = build_fixture(
            cls.root / "fixtures/hm", n=1, height=32,
            cells_by_chunk={(0, 0): {(0, -60, 0): ("minecraft:stone", {})}},
            heightmaps={"WORLD_SURFACE": packed_heightmap(cls.stored),
                        "MOTION_BLOCKING": packed_heightmap(cls.stored)})
        window_dump(cls.fixture / "port.bin", (0, 0), 1, 32, {(0, -60, 0): block_state("stone")})
        cls.dumps = {}
        for name in ("WORLD_SURFACE", "MOTION_BLOCKING"):
            path = cls.root / "fixtures" / f"hm-{name.lower()}.bin"
            path.write_bytes(struct.pack("<256i", *([cls.expected] * 256)))
            cls.dumps[name] = path

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root, ignore_errors=True)

    def out(self, name):
        path = self.root / "out" / name
        shutil.rmtree(path, ignore_errors=True)
        return path

    def run_row(self, row, name=None):
        manifest = write_manifest(self.root, [row])
        out = self.out(name or row["id"])
        code, text = run_suite([str(manifest), "--out", str(out), "--chunk-tool", str(self.fake_tool),
                                "--sculk-tool", str(self.fake_tool)], fake={"*": {"json": chunk_json()}})
        result = json.loads((out / "result.json").read_text())
        return code, text, result["rows"][0], out

    def test_a_matching_stored_heightmap_is_a_match_with_both_names(self):
        row = make_row(self.root, self.fixture, rid="hm-match", heightmaps=self.dumps)
        code, text, row_result, out = self.run_row(row)
        self.assertEqual(code, 0, text)
        self.assertEqual(row_result["status"], "MATCH", row_result.get("reason"))
        records = row_result["comparison"]["heightmap_comparison"]
        self.assertEqual(sorted(records), ["MOTION_BLOCKING", "WORLD_SURFACE"])
        for record in records.values():
            self.assertEqual(record["columns"], 256)
            self.assertEqual(record["differ"], 0)
            self.assertEqual(record["missing"], 0)
            self.assertTrue(Path(record["command"]["stdout"]).is_file())
        self.assertEqual(row_result["comparison"]["heightmap_diffs"], 0)
        self.assertEqual(len(row_result["heightmap_commands"]), 2)
        summary = (out / "summary.md").read_text()
        self.assertIn("heightmap WORLD_SURFACE: 0/256 columns differ", summary)

    def test_a_differing_column_is_a_diff_even_when_every_block_matches(self):
        dumps = dict(self.dumps)
        dumps["WORLD_SURFACE"] = self.root / "fixtures/hm-world-surface-shifted.bin"
        values = [self.expected] * 256
        values[7] += 1
        dumps["WORLD_SURFACE"].write_bytes(struct.pack("<256i", *values))
        row = make_row(self.root, self.fixture, rid="hm-diff", heightmaps=dumps)
        code, text, row_result, out = self.run_row(row)
        self.assertEqual(code, 1, text)
        self.assertEqual(row_result["status"], "DIFF")
        self.assertEqual(row_result["comparison"]["diffs"], 0)   # the block comparison matched
        self.assertEqual(row_result["comparison"]["heightmap_diffs"], 1)
        self.assertIn("heightmap WORLD_SURFACE: 1/256", row_result["reason"])
        self.assertIn("1/256 columns differ", (out / "summary.md").read_text())

    def test_an_unbound_dump_is_invalid(self):
        row = make_row(self.root, self.fixture, rid="hm-unbound", heightmaps=self.dumps)
        row["inputs"]["sha256"].pop(rel(self.root, self.dumps["MOTION_BLOCKING"]))
        code, text, row_result, _ = self.run_row(row)
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("no sha256 binding", row_result["reason"])
        self.assertNotIn("command", row_result, "the comparator must not run on an unbound dump")

    def test_a_missing_dump_is_invalid(self):
        path = self.root / "fixtures/hm-world-surface-gone.bin"
        path.write_bytes(struct.pack("<256i", *([self.expected] * 256)))
        dumps = dict(self.dumps)
        dumps["WORLD_SURFACE"] = path
        row = make_row(self.root, self.fixture, rid="hm-missing", heightmaps=dumps)
        path.unlink()
        code, text, row_result, _ = self.run_row(row)
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("does not exist", row_result["reason"])

    def test_a_dump_for_another_window_is_invalid(self):
        dumps = dict(self.dumps)
        dumps["WORLD_SURFACE"] = self.root / "fixtures/hm-world-surface-short.bin"
        dumps["WORLD_SURFACE"].write_bytes(struct.pack("<255i", *([self.expected] * 255)))
        row = make_row(self.root, self.fixture, rid="hm-short", heightmaps=dumps)
        code, text, row_result, _ = self.run_row(row)
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("heightmap_diff exited 1", row_result["reason"])

    def test_a_heightmap_the_saved_chunk_does_not_carry_is_invalid(self):
        dumps = {"OCEAN_FLOOR": self.root / "fixtures/hm-ocean-floor.bin"}
        dumps["OCEAN_FLOOR"].write_bytes(struct.pack("<256i", *([self.expected] * 256)))
        row = make_row(self.root, self.fixture, rid="hm-absent", heightmaps=dumps)
        code, text, row_result, _ = self.run_row(row)
        self.assertEqual(code, 2, text)
        self.assertEqual(row_result["status"], "INVALID")
        self.assertIn("no stored OCEAN_FLOOR", row_result["reason"])

    def test_a_row_without_heightmaps_keeps_the_block_only_path(self):
        row = make_row(self.root, self.fixture, rid="hm-none")
        code, text, row_result, _ = self.run_row(row)
        self.assertEqual(code, 0, text)
        self.assertEqual(row_result["status"], "MATCH", row_result.get("reason"))
        self.assertNotIn("heightmap_comparison", row_result["comparison"])
        self.assertEqual(row_result["heightmap_commands"], [])


if __name__ == "__main__":
    unittest.main()
