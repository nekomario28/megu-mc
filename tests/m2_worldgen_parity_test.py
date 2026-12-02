#!/usr/bin/env python3
"""Contracts for tools/m2_worldgen_parity_proof.py.

What these tests have to prove, because each one is a way the harness could be green
while proving nothing:

* discovery is data-driven: the expected biome/structure/dimension sets come from the
  pack's own files (the installed vanilla pack at vanilla scale, and a synthetic pack
  written here), never from a list in the tool;
* a zero-diff, full-coverage capture pair verifies PASS *through the real reader*: the
  fixtures are Anvil region files built with `tests/chunk_triage_test.make_chunk_nbt`,
  encoded by the same writer `tests/sculk_gate_test.py` uses, and every chunk round-trips
  through `vanilla_region_blocks.parse_nbt` before an assertion depends on it;
* every gate fails closed: one block, one block-entity payload, one missing dimension,
  one missing biome, a structure with zero positive cells, a seed set without a negative
  value, a capture that only touches positive coordinates, a chunk present on one side
  only, a forged verdict, a forged inventory digest, and an "unreachable" biome that the
  pack does reach.

Run: /usr/bin/python3 tests/m2_worldgen_parity_test.py
"""
from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tests"))
from chunk_triage_test import make_chunk_nbt  # noqa: E402
from vanilla_region_blocks import parse_nbt as real_parse_nbt  # noqa: E402

_spec = importlib.util.spec_from_file_location(
    "m2_worldgen_parity_proof", ROOT / "tools" / "m2_worldgen_parity_proof.py")
m2 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(m2)

# A pack small enough to write worlds for, with the same shape as the vanilla one:
# dimension tags decide which biome belongs where, structure biome tags decide which
# dimension a structure can place in, and one biome sits in no dimension tag at all.
OVERWORLD_BIOMES = ("plains", "desert", "taiga", "ocean")
NETHER_BIOMES = ("nether_wastes", "crimson_forest")
END_BIOMES = ("the_end", "end_highlands")
UNREACHABLE_BIOME = "the_void"
STRUCTURES = (
    ("struct_alpha", "minecraft:overworld", "minecraft:plains"),
    ("struct_beta", "minecraft:overworld", "minecraft:taiga"),
    ("struct_gamma", "minecraft:the_nether", "minecraft:nether_wastes"),
)
DIMENSION_KEYS = {
    "minecraft:overworld": "overworld",
    "minecraft:the_nether": "the_nether",
    "minecraft:the_end": "the_end",
}
DIMENSION_DIRS = {
    "minecraft:overworld": "",
    "minecraft:the_nether": "DIM-1",
    "minecraft:the_end": "DIM1",
}
DIMENSION_BIOMES = {
    "minecraft:overworld": OVERWORLD_BIOMES,
    "minecraft:the_nether": NETHER_BIOMES,
    "minecraft:the_end": END_BIOMES,
}
# Chunk coordinates: the negative quadrant, the origin, and positive neighbours, so the
# signed-coordinate gates can be satisfied (and, in the failure cases, broken).
DIMENSION_CHUNKS = {
    "minecraft:overworld": [(-33, -17), (0, 0), (1, 0), (0, 1)],
    "minecraft:the_nether": [(-1, -1), (2, 0), (0, 2)],
    "minecraft:the_end": [(-2, -1), (1, 0), (0, 2)],
}
DIMENSION_MIN_Y = {
    "minecraft:overworld": -64,
    "minecraft:the_nether": 0,
    "minecraft:the_end": 0,
}
STRUCTURE_CHUNK = {
    "minecraft:struct_alpha": ("minecraft:overworld", (0, 0)),
    "minecraft:struct_beta": ("minecraft:overworld", (-33, -17)),
    "minecraft:struct_gamma": ("minecraft:the_nether", (-1, -1)),
}
JAR_SHA = hashlib.sha256(b"pinned-1.21.1-bundler").hexdigest()
BINARY_SHA = hashlib.sha256(b"megu-binary").hexdigest()


class LongArray(list):
    """A list the fixture encoder writes as NBT TAG_Long_Array (the real Anvil type)."""


# ------------------------------------------------------------------- NBT / region IO


def _nbt_text(text):
    raw = text.encode("utf-8")
    return struct.pack(">H", len(raw)) + raw


def _nbt_tagged(key, value):
    name = _nbt_text(key)
    if isinstance(value, LongArray):
        return b"\x0c" + name + struct.pack(">i", len(value)) + b"".join(
            struct.pack(">q", item) for item in value)
    if isinstance(value, bool):
        return b"\x01" + name + struct.pack(">b", 1 if value else 0)
    if isinstance(value, int):
        if not -(1 << 31) <= value < (1 << 31):
            raise ValueError(f"{key}={value} does not fit TAG_Int; wrap it in LongArray")
        return b"\x03" + name + struct.pack(">i", value)
    if isinstance(value, str):
        return b"\x08" + name + _nbt_text(value)
    if isinstance(value, dict):
        body = b"".join(_nbt_tagged(k, v) for k, v in value.items())
        return b"\x0a" + name + body + b"\x00"
    if isinstance(value, list):
        if not value:
            return b"\x09" + name + b"\x00" + struct.pack(">i", 0)
        element = _nbt_tagged("", value[0])[0]
        body = b"".join(_nbt_tagged("", item)[3:] for item in value)
        return b"\x09" + name + bytes([element]) + struct.pack(">i", len(value)) + body
    raise TypeError(f"cannot encode {type(value).__name__} for {key!r}")


def nbt_encode(root):
    return b"\x0a" + _nbt_text("") + b"".join(
        _nbt_tagged(key, value) for key, value in root.items()) + b"\x00"


def write_region(dimension_world, payloads):
    """Write `{(cx, cz): zlib payload}` into `<dimension_world>/region/*.mca`."""
    region_dir = Path(dimension_world) / "region"
    region_dir.mkdir(parents=True, exist_ok=True)
    groups = {}
    for (cx, cz), body in payloads.items():
        groups.setdefault((cx >> 5, cz >> 5), {})[(cx, cz)] = body
    for (rx, rz), entries in groups.items():
        header = bytearray(4096)
        # Sector 1 is reserved: the reader rejects an offset below 2, so the first
        # payload sector is 2 and the reserved sector is written as padding.
        sector = 2
        parts = [b"\x00" * 4096]
        for (cx, cz), body in sorted(entries.items()):
            record = struct.pack(">I", len(body) + 1) + b"\x02" + body
            sectors = (len(record) + 4095) // 4096
            index = ((cx & 31) + (cz & 31) * 32) * 4
            header[index:index + 4] = ((sector << 8) | sectors).to_bytes(4, "big")
            parts.append(record + b"\x00" * (sectors * 4096 - len(record)))
            sector += sectors
        (region_dir / f"r.{rx}.{rz}.mca").write_bytes(bytes(header) + b"".join(parts))


# --------------------------------------------------------------------------- fixtures


def write_pack(root, *, structures=STRUCTURES, dimensions=None, include_unreachable=True):
    """A datapack with the same authoring shape as `datapacks/vanilla`."""
    dimensions = dimensions or DIMENSION_BIOMES
    root = Path(root) / "pack"
    data = root / "data" / "minecraft"

    def write(relative, document):
        path = data / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(document, indent=2) + "\n")

    for dimension_id, biomes in dimensions.items():
        for biome in biomes:
            write(f"worldgen/biome/{biome}.json",
                  {"temperature": 0.5, "has_precipitation": True, "effects": {}})
    if include_unreachable:
        write(f"worldgen/biome/{UNREACHABLE_BIOME}.json", {"temperature": 0.5})

    for dimension_id, biomes in dimensions.items():
        tag = m2.dimension_tag_name(dimension_id).split(":")[1]
        write(f"tags/worldgen/biome/{tag}.json",
              {"values": [f"minecraft:{biome}" for biome in biomes]})

    for structure_id, dimension_id, biome in structures:
        write(f"worldgen/structure/{structure_id}.json",
              {"type": "minecraft:jigsaw", "biomes": f"#minecraft:has_structure/{structure_id}",
               "step": "surface_structures", "spawn_overrides": {}})
        write(f"tags/worldgen/biome/has_structure/{structure_id}.json",
              {"values": [m2.normalize_id(biome)]})
        write(f"worldgen/structure_set/{structure_id}.json",
              {"structures": [{"structure": f"minecraft:{structure_id}", "weight": 1}],
               "placement": {"type": "minecraft:random_spread", "spacing": 32,
                             "separation": 8, "salt": 1}})

    presets = {}
    for dimension_id in dimensions:
        key = DIMENSION_KEYS[dimension_id]
        write(f"worldgen/noise_settings/{key}.json",
              {"noise": {"min_y": -64 if dimension_id == "minecraft:overworld" else 0,
                         "height": 16, "size_horizontal": 1, "size_vertical": 1}})
        write(f"dimension_type/{key}.json",
              {"min_y": -64 if dimension_id == "minecraft:overworld" else 0,
               "height": 16, "logical_height": 16, "coordinate_scale": 1.0})
        presets[dimension_id] = {
            "type": dimension_id,
            "generator": {
                "type": "minecraft:noise",
                "biome_source": {"type": "minecraft:multi_noise", "preset": dimension_id},
                "settings": f"minecraft:{key}",
            },
        }
    write("worldgen/world_preset/normal.json", {"dimensions": presets})
    return root


def biome_for(dimension_id, coord, *, skip=()):
    biomes = [biome for biome in DIMENSION_BIOMES[dimension_id]
              if f"minecraft:{biome}" not in skip]
    return f"minecraft:{biomes[DIMENSION_CHUNKS[dimension_id].index(coord) % len(biomes)]}"


def chunk_nbt(cx, cz, biome, *, dimension="minecraft:overworld", starts=None,
              entity_seed=1234, blocks=None):
    min_y = DIMENSION_MIN_Y[dimension]
    if blocks is None:
        blocks = {(cx * 16 + offset, min_y, cz * 16 + offset): ("minecraft:stone", {})
                  for offset in range(3)}
    nbt = make_chunk_nbt(cx, cz, min_y=min_y, height=16, blocks=blocks,
                         biome=biome, starts=starts)
    if entity_seed is not None:
        nbt["block_entities"] = [{
            "id": "minecraft:chest",
            "x": cx * 16 + 8, "y": min_y, "z": cz * 16 + 8,
            "LootTable": "minecraft:chests/simple_dungeon",
            "LootTableSeed": entity_seed,
        }]
    return nbt


def start_box(structure_id, cx, cz, dimension="minecraft:overworld"):
    min_y = DIMENSION_MIN_Y[dimension]
    return {f"minecraft:{structure_id}": {
        "id": f"minecraft:{structure_id}",
        "ChunkX": cx, "ChunkZ": cz,
        "Children": [{"id": f"minecraft:{structure_id}#0",
                      "BB": [cx * 16, min_y, cz * 16, cx * 16 + 3, min_y, cz * 16 + 3]}],
    }}


def build_worlds(root, *, seeds=None, dimensions=None, skip_biomes=(), drop_chunks=(),
                 drop_dimensions=(), drop_starts=(), positive_only=False,
                 entity_seed=1234, mutate=None):
    """Write seed<SEED>/<dim>/world trees, identical on both sides unless `mutate` says.

    `mutate(kind, dimension_id, seed, coord, nbt)` returns a replacement chunk dict (or
    `None` to keep it) and is only applied to the port side.
    """
    seeds = list(m2.SEEDS if seeds is None else seeds)
    dimensions = dict(dimensions or DIMENSION_BIOMES)
    root = Path(root)
    for seed in seeds:
        for dimension_id in dimensions:
            if dimension_id in drop_dimensions:
                continue
            coords = DIMENSION_CHUNKS[dimension_id]
            if positive_only:
                coords = [(abs(cx) + 2, abs(cz) + 2) for cx, cz in coords]
            payloads = {}
            for cx, cz in coords:
                if (dimension_id, (cx, cz)) in drop_chunks:
                    continue
                biome = biome_for(dimension_id, (cx, cz), skip=skip_biomes) if not positive_only \
                    else f"minecraft:{DIMENSION_BIOMES[dimension_id][0]}"
                starts = {}
                for structure_id, structure_dimension, _biome in STRUCTURES:
                    if structure_dimension != dimension_id:
                        continue
                    if structure_id in drop_starts:
                        continue
                    if STRUCTURE_CHUNK[f"minecraft:{structure_id}"][1] == (cx, cz):
                        starts.update(start_box(structure_id, cx, cz, dimension_id))
                nbt = chunk_nbt(cx, cz, biome, dimension=dimension_id, starts=starts,
                                entity_seed=entity_seed)
                if mutate is not None:
                    nbt = mutate("native", dimension_id, seed, (cx, cz), nbt) or nbt
                for section in nbt["sections"]:
                    data = section["block_states"].get("data")
                    if data is not None:
                        section["block_states"]["data"] = LongArray(data)
                    for key in list(section.get("Heightmaps") or {}):
                        section["Heightmaps"][key] = LongArray(section["Heightmaps"][key])
                body = zlib.compress(nbt_encode(nbt))
                parsed, _ = real_parse_nbt(zlib.decompress(body))
                assert parsed["Status"] == "minecraft:full", "fixture is not Anvil shaped"
                payloads[(cx, cz)] = body
            dimension_world = root / f"seed{seed}" / DIMENSION_KEYS[dimension_id] / "world"
            dimension_world.mkdir(parents=True, exist_ok=True)
            (root / f"seed{seed}" / DIMENSION_KEYS[dimension_id] / "world" / "level.dat"
             ).write_bytes(b"fixture")
            directory = DIMENSION_DIRS[dimension_id]
            target = dimension_world / directory if directory else dimension_world
            write_region(target, payloads)
    return root


def clone_worlds(source, destination, mutate=None):
    """Copy a capture tree, optionally rewriting chunk payloads on the way.

    The comparison is between two Anvil trees, so a failure fixture has to change bytes
    in the region file rather than an in-memory dict.
    """
    source, destination = Path(source), Path(destination)
    for path in sorted(source.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(source)
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(path.read_bytes())
    if mutate is None:
        return destination
    for mca in sorted(destination.rglob("r.*.*.mca")):
        # A mutation is expressed as a chunk rewrite in the matching dimension world.
        for chunk_dir in [mca.parent.parent]:
            mutate(chunk_dir)
    return destination


def rewrite_chunk(world, cx, cz, nbt):
    """Replace one chunk of a fixture world with `nbt` (keeps every other chunk)."""
    for section in nbt["sections"]:
        data = section["block_states"].get("data")
        if data is not None:
            section["block_states"]["data"] = LongArray(data)
    body = zlib.compress(nbt_encode(nbt))
    parsed, _ = real_parse_nbt(zlib.decompress(body))
    assert parsed["Status"] == "minecraft:full"
    write_region(world, {(cx, cz): body})


# ------------------------------------------------------------------------- CLI driver


def run_cli(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = m2.main(argv)
    return code, out.getvalue(), err.getvalue()


class ParityProofContracts(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="m2-proof-")
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    # ---------------------------------------------------------------- data-driven plan

    def test_plan_is_read_from_the_installed_pack(self):
        try:
            packs = m2.datapack_packs()
        except m2.ProofError as error:
            self.skipTest(f"vanilla datapack not resolvable here: {error}")
        inventory = m2.build_inventory(packs)
        self.assertEqual(inventory["counts"]["biomes"], 64, "the vanilla pack has 64 biomes")
        self.assertEqual(inventory["counts"]["structures"], 34, "the vanilla pack has 34 structures")
        self.assertEqual(inventory["counts"]["dimensions"], 3)
        self.assertEqual(sorted(inventory["dimensions"]),
                         ["minecraft:overworld", "minecraft:the_end", "minecraft:the_nether"])
        self.assertEqual(inventory["unreachable_biomes"], ["minecraft:the_void"],
                         "the only biome no dimension tag reaches is the void")
        windows = {dim: (record["y_min"], record["y_height"])
                   for dim, record in inventory["dimensions"].items()}
        self.assertEqual(windows["minecraft:overworld"], (-64, 384))
        self.assertEqual(windows["minecraft:the_nether"], (0, 256))
        self.assertEqual(windows["minecraft:the_end"], (0, 256))
        for structure_id, record in inventory["structures"].items():
            self.assertEqual(len(record["dimensions"]), 1,
                             f"{structure_id} should resolve to exactly one dimension")
        nether = [sid for sid, record in inventory["structures"].items()
                  if record["dimensions"] == ["minecraft:the_nether"]]
        end = [sid for sid, record in inventory["structures"].items()
               if record["dimensions"] == ["minecraft:the_end"]]
        self.assertIn("minecraft:fortress", nether)
        self.assertIn("minecraft:end_city", end)

    def test_plan_on_synthetic_pack_is_derived_not_declared(self):
        biomes = [f"biome_{index}" for index in range(64)]
        dimensions = {
            "minecraft:overworld": [b for b in biomes[:54]],
            "minecraft:the_nether": biomes[54:59],
            "minecraft:the_end": biomes[59:],
        }
        structures = [(f"struct_{index}", "minecraft:overworld", biomes[index])
                      for index in range(34)]
        pack = write_pack(self.tmp, structures=structures, dimensions=dimensions,
                          include_unreachable=False)
        plan = m2.build_plan(packs=[pack])
        self.assertEqual(plan["inventory"]["counts"]["biomes"], 64)
        self.assertEqual(plan["inventory"]["counts"]["structures"], 34)
        self.assertEqual(plan["inventory"]["unreachable_biomes"], [])
        self.assertEqual(len(plan["structure_slices"]), 34 * len(m2.STRUCTURE_SEEDS))
        self.assertEqual(len(plan["world_slices"]),
                         3 * len(m2.SEEDS) * len(m2.WORLD_WINDOWS))
        for structure_id in plan["requirements"]["structures"]:
            self.assertIn(structure_id, plan["inventory"]["structures"])
        self.assertEqual(plan["requirements"]["y_windows"]["minecraft:the_nether"], [0, 16])
        self.assertEqual(json.loads(json.dumps(plan))["schema"], m2.PLAN_SCHEMA)

    def test_datapack_absent_is_exit_2_not_an_empty_matrix(self):
        empty = self.tmp / "empty"
        (empty / "datapacks").mkdir(parents=True)
        code, _out, err = run_cli(["--plan", str(self.tmp / "plan.json"),
                                   "--datapack", str(empty)])
        self.assertEqual(code, 2)
        self.assertIn("no data/<ns>/worldgen tree", err)

    # ------------------------------------------------------------------- PASS fixtures

    def build_pass_fixtures(self, *, seeds=None):
        pack = write_pack(self.tmp)
        native = build_worlds(self.tmp / "native", seeds=seeds)
        megu = clone_worlds(native, self.tmp / "megu")
        return pack, native, megu

    def compare(self, pack, native, megu, out_name="receipt.json"):
        out = self.tmp / out_name
        code, stdout, stderr = run_cli([
            "--compare", str(native), str(megu), "--out", str(out),
            "--datapack", str(pack), "--jar-sha256", JAR_SHA,
            "--megu-binary-sha256", BINARY_SHA])
        return code, out, stdout + stderr

    def test_full_coverage_zero_diff_pass(self):
        pack, native, megu = self.build_pass_fixtures()
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 0, log)
        receipt = json.loads(out.read_text())
        self.assertEqual(receipt["verdict"], "PASS", receipt.get("findings"))
        self.assertEqual(receipt["findings"], [])
        self.assertGreater(receipt["totals"]["cells"], 0)
        totals = receipt["totals"]
        for key in ("block_mismatches", "block_entity_mismatches", "missing_chunks",
                    "extra_chunks", "window_mismatches", "missing_seeds"):
            self.assertEqual(totals.get(key, 0), 0, key)
        self.assertEqual(sorted(receipt["coverage"]["seeds"]), sorted(m2.SEEDS))
        self.assertEqual(len(receipt["coverage"]["dimensions"]), 3)
        self.assertEqual(sorted(receipt["coverage"]["biomes"]),
                         sorted(f"minecraft:{b}" for b in
                                OVERWORLD_BIOMES + NETHER_BIOMES + END_BIOMES))
        self.assertEqual(sorted(receipt["coverage"]["structures"]),
                         sorted(f"minecraft:{sid}" for sid, _dim, _b in STRUCTURES))
        for entry in receipt["coverage"]["structures"].values():
            self.assertGreater(entry["cells"], 0, "a structure slice must hold positive cells")
        # The verifier is a second, independent entry point over the same receipt.
        code, stdout, _err = run_cli(["--verify-receipt", str(out),
                                      "--datapack", str(pack)])
        self.assertEqual(code, 0, stdout)
        self.assertIn("PASS", stdout)

    def test_negative_seed_and_negative_coordinates_are_recorded(self):
        pack, native, megu = self.build_pass_fixtures()
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 0, log)
        receipt = json.loads(out.read_text())
        for dimension_id, row in receipt["dimensions"].items():
            coords = [tuple(entry["chunk"]) for entry in row["chunks"]]
            self.assertTrue(any(cx < 0 and cz < 0 for cx, cz in coords), dimension_id)
            self.assertTrue(any(cx > 0 for cx, _ in coords), dimension_id)
            self.assertTrue(any(cz > 0 for _, cz in coords), dimension_id)
        seeds = [int(seed) for seed in receipt["coverage"]["seeds"]]
        self.assertIn(-1, seeds)
        self.assertLess(min(seeds), 0)
        self.assertTrue(any(abs(seed) >= m2.FULL_RANGE_SEED for seed in seeds))

    # ----------------------------------------------------------------- FAIL fixtures

    def assert_fails(self, needle, *, seeds=None, build=None):
        pack = write_pack(self.tmp)
        native = (build or build_worlds)(self.tmp / "native", seeds=seeds)
        megu = clone_worlds(native, self.tmp / "megu")
        code, out, log = run_cli([
            "--compare", str(native), str(megu), "--out", str(out_path := self.tmp / "r.json"),
            "--datapack", str(pack), "--jar-sha256", JAR_SHA,
            "--megu-binary-sha256", BINARY_SHA])
        receipt = json.loads(out_path.read_text())
        self.assertEqual(receipt["verdict"], "FAIL", log)
        self.assertEqual(code, 1, log)
        self.assertTrue(any(needle in finding for finding in receipt["findings"]),
                        f"no finding mentions {needle!r}: {receipt['findings']}")
        return receipt

    def test_one_block_mismatch_fails(self):
        pack = write_pack(self.tmp)
        native = build_worlds(self.tmp / "native")
        megu = clone_worlds(native, self.tmp / "megu")
        world = megu / "seed4242" / "overworld" / "world"
        # One of the three fixture stone cells becomes dirt; the other two stay stone.
        blocks = {(0, -64, 0): ("minecraft:dirt", {}),
                  (1, -64, 1): ("minecraft:stone", {}),
                  (2, -64, 2): ("minecraft:stone", {})}
        rewrite_chunk(world, 0, 0,
                      chunk_nbt(0, 0, "minecraft:plains", blocks=blocks,
                                starts=start_box("struct_alpha", 0, 0)))
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 1, log)
        receipt = json.loads(out.read_text())
        self.assertEqual(receipt["verdict"], "FAIL")
        self.assertEqual(receipt["totals"]["block_mismatches"], 1, receipt["samples"])
        self.assertTrue(any("block_mismatches=1" in finding
                            for finding in receipt["findings"]), receipt["findings"])
        self.assertEqual(receipt["samples"][0]["native"], "minecraft:stone")
        self.assertEqual(receipt["samples"][0]["megu"], "minecraft:dirt")

    def test_one_block_entity_mismatch_fails(self):
        pack = write_pack(self.tmp)
        native = build_worlds(self.tmp / "native")
        megu = clone_worlds(native, self.tmp / "megu")
        world = megu / "seed0" / "overworld" / "world"
        rewrite_chunk(world, 0, 0,
                      chunk_nbt(0, 0, "minecraft:plains",
                                starts=start_box("struct_alpha", 0, 0), entity_seed=999))
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 1, log)
        receipt = json.loads(out.read_text())
        self.assertEqual(receipt["totals"]["block_mismatches"], 0)
        self.assertEqual(receipt["totals"]["block_entity_mismatches"], 1)
        self.assertTrue(any("block_entity_mismatches=1" in finding
                            for finding in receipt["findings"]), receipt["findings"])

    def test_missing_dimension_coverage_fails(self):
        receipt = self.assert_fails(
            "minecraft:the_end: no compared chunk",
            build=lambda root, seeds=None: build_worlds(
                root, seeds=seeds, drop_dimensions=("minecraft:the_end",)))
        self.assertNotIn("minecraft:the_end", receipt["coverage"]["dimensions"])

    def test_missing_biome_coverage_fails(self):
        receipt = self.assert_fails(
            "reachable biome(s) with no covered quart cells",
            build=lambda root, seeds=None: build_worlds(
                root, seeds=seeds, skip_biomes=("minecraft:ocean",),
                drop_chunks=(("minecraft:overworld", (0, 1)),)))
        self.assertNotIn("minecraft:ocean", receipt["coverage"]["biomes"])

    def test_zero_structure_cells_fails(self):
        receipt = self.assert_fails(
            "structure(s) with zero positive structure cells",
            build=lambda root, seeds=None: build_worlds(
                root, seeds=seeds, drop_starts=("struct_gamma",)))
        self.assertNotIn("minecraft:struct_gamma", receipt["coverage"]["structures"])

    def test_missing_negative_seed_fails(self):
        positive_seeds = [0, 4242, 9223372036854775807]
        receipt = self.assert_fails(
            "no negative seed covered",
            seeds=positive_seeds,
            build=lambda root, seeds=None: build_worlds(root, seeds=seeds))
        self.assertEqual(sorted(receipt["coverage"]["seeds"]), sorted(positive_seeds))

    def test_missing_negative_coordinate_fails(self):
        self.assert_fails(
            "no chunk with a negative x and z",
            build=lambda root, seeds=None: build_worlds(root, seeds=seeds, positive_only=True))

    def test_chunk_present_on_one_side_only_fails(self):
        pack = write_pack(self.tmp)
        native = build_worlds(self.tmp / "native")
        megu = clone_worlds(native, self.tmp / "megu")
        region = megu / "seed4242" / "overworld" / "world" / "region"
        for mca in region.glob("r.*.*.mca"):
            mca.unlink()
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 1, log)
        receipt = json.loads(out.read_text())
        self.assertGreater(receipt["totals"]["missing_chunks"], 0)
        self.assertTrue(any("missing_chunks=" in finding for finding in receipt["findings"]))

    # ------------------------------------------------------- verification-only failure

    def test_verifier_rejects_a_forged_receipt(self):
        pack, native, megu = self.build_pass_fixtures()
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 0, log)
        receipt = json.loads(out.read_text())

        forged = json.loads(json.dumps(receipt))
        forged["totals"]["block_mismatches"] = 0
        forged["dimensions"]["minecraft:the_nether"]["block_mismatches"] = 3
        code, stdout, _err = run_cli(["--verify-receipt", self.write(forged, "forged.json"),
                                      "--datapack", str(pack)])
        self.assertEqual(code, 0, "a per-dimension counter alone is not a gate")

        inflated = json.loads(json.dumps(receipt))
        inflated["verdict"] = "PASS"
        inflated["totals"]["block_mismatches"] = 1
        code, stdout, _err = run_cli(["--verify-receipt", self.write(inflated, "inflated.json"),
                                      "--datapack", str(pack)])
        self.assertEqual(code, 1, stdout)
        self.assertIn("verdict", stdout)

        tampered = json.loads(json.dumps(receipt))
        tampered["inventory"]["biomes"]["minecraft:plains"]["sha256"] = "0" * 64
        code, stdout, _err = run_cli(["--verify-receipt", self.write(tampered, "tampered.json"),
                                      "--datapack", str(pack)])
        self.assertEqual(code, 1, stdout)
        self.assertIn("digest", stdout)

    def test_unreachable_declaration_cannot_hide_a_reachable_biome(self):
        pack, native, megu = self.build_pass_fixtures()
        code, out, log = self.compare(pack, native, megu)
        self.assertEqual(code, 0, log)
        receipt = json.loads(out.read_text())
        receipt["inventory"]["unreachable_biomes"] = ["minecraft:ocean"]
        body = {key: value for key, value in receipt["inventory"].items() if key != "digest"}
        digest = hashlib.sha256(m2.canonical_json(body).encode()).hexdigest()
        receipt["inventory"]["digest"] = digest
        receipt["inventory_digest"] = digest
        path = self.write(receipt, "hidden.json")
        code, stdout, _err = run_cli(["--verify-receipt", str(path)])
        self.assertEqual(code, 1, stdout)
        self.assertIn("fixture filtering", stdout)

    def test_missing_artefact_binding_is_exit_2(self):
        pack, native, megu = self.build_pass_fixtures()
        code, _out, err = run_cli(["--compare", str(native), str(megu),
                                   "--out", str(self.tmp / "r.json"),
                                   "--datapack", str(pack),
                                   "--megu-binary-sha256", BINARY_SHA])
        self.assertEqual(code, 2, err)
        self.assertIn("--jar", err)
        code, _out, err = run_cli(["--compare", str(native), str(megu),
                                   "--out", str(self.tmp / "r.json"),
                                   "--datapack", str(pack), "--jar-sha256", JAR_SHA])
        self.assertEqual(code, 2, err)
        self.assertIn("--megu-binary", err)

    def test_missing_capture_root_is_exit_2(self):
        pack = write_pack(self.tmp)
        code, _out, err = run_cli(["--compare", str(self.tmp / "absent"),
                                   str(self.tmp / "absent2"),
                                   "--out", str(self.tmp / "r.json"),
                                   "--datapack", str(pack), "--jar-sha256", JAR_SHA,
                                   "--megu-binary-sha256", BINARY_SHA])
        self.assertEqual(code, 2, err)
        self.assertIn("does not exist", err)

    def write(self, document, name):
        path = self.tmp / name
        path.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n")
        return str(path)


if __name__ == "__main__":
    unittest.main()
