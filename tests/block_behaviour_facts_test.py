#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned per-block `friction` and `redstoneComponent`: artifact anchors, pin parity,
parser shapes.

The first column this file guards is `BlockBehaviour.getFriction()`, the value
`BlockBehaviour.Properties.friction(...)` sets and `Entity.move` multiplies the
horizontal delta by. Vanilla leaves it at the builder's own `0.6F` for every
block except ice, packed ice, frosted ice, blue ice and slime, so the anchors
below are three kinds of evidence in one small table: the exact jar values, the
membership of the override set, and the two neighbours on the same builder
(`getSpeedFactor` for soul sand/honey, `getJumpFactor` for honey) that must not
be what this column reads.

The second is `redstoneComponent`, the fact the server's redstone gate reads: it
is `BlockStateBase.isSignalSource()` (resolved by anchor answers) plus membership
of the jar's redstone device classes (resolved as the nearest common ancestor of
each family's registered witness blocks). The anchors pin both sides of the
boundary, because the boundary is the point: a comparator-readable container
(`chest`, `barrel`, `furnace`) lets a comparator read it but reacts to nothing, so
its placement must not wake a redstone pass.

Groups are separated by what they need:

  ArtifactFacts    the generated artifact alone. Skips with a printed reason in a
                   checkout that carries no generated data.
  PinParity        the tracked digest manifest against the artifact. No jar.
  ParserShapes     synthetic oracle rows. Proves a row without a column, or a
                   value outside the vanilla range or not a boolean, fails instead
                   of being absorbed as the `0.6`/`false` default — the difference
                   between a measured column and a plausible one.
  GeneratorParity  the pinned 1.21.1 server jar. Regenerates the artifact and
                   compares the bytes, so the table cannot drift from the oracle
                   that produced it. Skips with a printed reason without the jar.
"""

import json
import os
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import block_behaviour_facts as facts_module  # noqa: E402
import vanilla_java  # noqa: E402

ASSET = ROOT / "assets/block_behaviour_facts_1211.json"
PIN = ROOT / "tools/block_behaviour_facts.pin.json"
JAR = Path(os.environ.get("MEGU_VANILLA_SERVER_JAR", str(vanilla_java.DEFAULT_JAR)))

DEFAULT_FRICTION = 0.6
# (`Properties.friction(...)` callers, the jar's own float) — the whole override set.
FRICTION_OVERRIDES = {
    "ice": 0.98,
    "packed_ice": 0.98,
    "frosted_ice": 0.98,
    "blue_ice": 0.989,
    "slime_block": 0.8,
}
# Blocks that set a *different* builder float: `getSpeedFactor` is 0.4 for both and
# `getJumpFactor` is 0.5 for honey, while their friction stays at the default.
SPEED_FACTOR_BLOCKS = {"soul_sand": 0.4, "honey_block": 0.4}
JUMP_FACTOR_BLOCKS = {"honey_block": 0.5}


def block_rows():
    if not ASSET.is_file():
        raise unittest.SkipTest(
            f"artifact absent ({ASSET}); generate it with "
            "`python3 tools/block_behaviour_facts.py --write`")
    return json.loads(ASSET.read_text(encoding="utf-8"))["blocks"]


def behaviour_row(**overrides):
    """One oracle `B` row, in the extractor's column order."""
    fields = {
        "name": "stone",
        "push": "normal",
        "instrument": "basedrum",
        "blockEntityType": "-",
        "slots": "0",
        "friction": "0.6",
        "openSound": "-",
        "closeSound": "-",
        "redstoneComponent": "false",
    }
    fields.update(overrides)
    return "\t".join(["B", fields["name"], fields["push"], fields["instrument"],
                      fields["blockEntityType"], fields["slots"], fields["friction"],
                      fields["openSound"], fields["closeSound"],
                      fields["redstoneComponent"]])


def parse_rows(*rows, blocks=("stone", "ice"), proto_items=()):
    return facts_module.parse("\n".join(rows), list(blocks), list(proto_items))


class ArtifactFacts(unittest.TestCase):
    """The artifact must carry the jar's own friction values."""

    @classmethod
    def setUpClass(cls):
        cls.rows = {row["name"]: row for row in block_rows()}

    def test_header_pins_the_generator_that_writes_the_column(self):
        artifact = json.loads(ASSET.read_text(encoding="utf-8"))
        self.assertEqual(artifact["format"], facts_module.FORMAT)
        self.assertEqual(artifact["extractor_version"], facts_module.EXTRACTOR_VERSION)
        self.assertEqual(artifact["generated_by"], facts_module.EXTRACTOR)
        self.assertEqual(artifact["minecraft"], facts_module.MINECRAFT)
        self.assertEqual(artifact["jar_sha1"], vanilla_java.JAR_SHA1)

    def test_every_block_row_carries_a_friction_inside_the_vanilla_range(self):
        for name, row in self.rows.items():
            self.assertIn("friction", row, name)
            self.assertIsInstance(row["friction"], (int, float), name)
            self.assertGreaterEqual(row["friction"], facts_module.FRICTION_RANGE[0], name)
            self.assertLessEqual(row["friction"], facts_module.FRICTION_RANGE[1], name)

    def test_the_jar_friction_values(self):
        for name, friction in FRICTION_OVERRIDES.items():
            self.assertEqual(self.rows[name]["friction"], friction, name)
        for name in ("stone", "oak_planks", "chest", "dirt"):
            self.assertEqual(self.rows[name]["friction"], DEFAULT_FRICTION, name)

    def test_only_the_five_blocks_leave_the_builder_default(self):
        overrides = {name: row["friction"] for name, row in self.rows.items()
                     if row["friction"] != DEFAULT_FRICTION}
        self.assertEqual(overrides, FRICTION_OVERRIDES)

    def test_the_speed_and_jump_factors_are_not_this_column(self):
        # `Block.getSpeedFactor` / `Block.getJumpFactor` live next to friction on the same
        # `Properties` builder; a reader that grabbed either would answer 0.4/0.5 here.
        for name in SPEED_FACTOR_BLOCKS:
            self.assertEqual(self.rows[name]["friction"], DEFAULT_FRICTION, name)
        for name in JUMP_FACTOR_BLOCKS:
            self.assertEqual(self.rows[name]["friction"], DEFAULT_FRICTION, name)

    def test_buttons_pressure_plates_and_containers_carry_open_close_sounds(self):
        expected = {
            "oak_button": ("block.wooden_button.click_on", "block.wooden_button.click_off"),
            "bamboo_button": ("block.bamboo_wood_button.click_on", "block.bamboo_wood_button.click_off"),
            "stone_button": ("block.stone_button.click_on", "block.stone_button.click_off"),
            "polished_blackstone_button": ("block.stone_button.click_on", "block.stone_button.click_off"),
            "oak_pressure_plate": ("block.wooden_pressure_plate.click_on", "block.wooden_pressure_plate.click_off"),
            "stone_pressure_plate": ("block.stone_pressure_plate.click_on", "block.stone_pressure_plate.click_off"),
            "light_weighted_pressure_plate": ("block.metal_pressure_plate.click_on", "block.metal_pressure_plate.click_off"),
            "heavy_weighted_pressure_plate": ("block.metal_pressure_plate.click_on", "block.metal_pressure_plate.click_off"),
            "chest": ("block.chest.open", "block.chest.close"),
            "trapped_chest": ("block.chest.open", "block.chest.close"),
            "ender_chest": ("block.ender_chest.open", "block.ender_chest.close"),
            "barrel": ("block.barrel.open", "block.barrel.close"),
            "shulker_box": ("block.shulker_box.open", "block.shulker_box.close"),
        }
        for name, (open_sound, close_sound) in expected.items():
            self.assertEqual(self.rows[name].get("openSound"), open_sound, name)
            self.assertEqual(self.rows[name].get("closeSound"), close_sound, name)

    def test_the_redstone_component_column_covers_vanilla_devices(self):
        # `BlockStateBase.isSignalSource()`: every block whose state emits a signal.
        for name in ("redstone_wire", "redstone_block", "redstone_torch",
                     "redstone_wall_torch", "lever", "repeater", "comparator", "observer",
                     "daylight_detector", "target", "sculk_sensor", "calibrated_sculk_sensor",
                     "tripwire_hook", "lightning_rod", "jukebox", "lectern", "trapped_chest",
                     "detector_rail", "oak_button", "oak_pressure_plate",
                     "heavy_weighted_pressure_plate"):
            self.assertTrue(self.rows[name]["redstoneComponent"], name)
        # The redstone device classes: the reactive half vanilla's signal hooks do not answer
        # for, resolved here from witness blocks rather than from a block-name list.
        for name in ("redstone_lamp", "piston", "sticky_piston", "powered_rail",
                     "activator_rail", "hopper", "dispenser", "dropper", "crafter",
                     "note_block", "tnt", "bell", "tripwire", "structure_block",
                     "command_block", "repeating_command_block", "chain_command_block",
                     "copper_bulb", "exposed_copper_bulb", "waxed_weathered_copper_bulb",
                     "oak_door", "iron_door", "oak_trapdoor", "oak_fence_gate", "big_dripleaf"):
            self.assertTrue(self.rows[name]["redstoneComponent"], name)

    def test_the_redstone_component_column_keeps_plain_blocks_and_containers_out(self):
        # A container a comparator can read (`hasAnalogOutputSignal`) is not a redstone device:
        # nothing about it reacts to or carries a signal, so it must not wake a redstone pass.
        for name in ("stone", "dirt", "oak_planks", "air", "water", "glass", "oak_log", "sand",
                     "chest", "ender_chest", "barrel", "furnace", "brewing_stand", "cake",
                     "composter", "cauldron", "beehive", "bee_nest", "shulker_box",
                     "decorated_pot", "chiseled_bookshelf", "respawn_anchor",
                     "end_portal_frame", "ice", "frosted_ice", "sponge", "cactus", "rail",
                     "piston_head", "moving_piston"):
            self.assertFalse(self.rows[name]["redstoneComponent"], name)


class PinParity(unittest.TestCase):
    """The tracked manifest is exactly what the generator writes for this artifact."""

    def test_pin_matches_the_artifact_bytes(self):
        if not ASSET.is_file():
            raise unittest.SkipTest(f"artifact absent ({ASSET})")
        if not PIN.is_file():
            self.fail(f"missing {PIN.relative_to(ROOT).as_posix()}")
        data = ASSET.read_bytes()
        pin = json.loads(PIN.read_text(encoding="utf-8"))
        expected = json.loads(facts_module.manifest(data, pin["jar_sha1"]))
        self.assertEqual(pin, expected)


class ParserShapes(unittest.TestCase):
    """A malformed friction or redstoneComponent column fails the export instead of
    defaulting silently."""

    def test_parser_keeps_the_friction_column(self):
        facts = parse_rows(behaviour_row(name="stone"),
                           behaviour_row(name="ice", instrument="chime", friction="0.98"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertEqual(rows["stone"]["friction"], 0.6)
        self.assertEqual(rows["ice"]["friction"], 0.98)

    def test_parser_rejects_a_row_without_the_column(self):
        short = "\t".join(behaviour_row(name="stone").split("\t")[:6])
        with self.assertRaises(SystemExit):
            parse_rows(short)

    def test_parser_rejects_a_friction_outside_the_range(self):
        for friction in ("1.5", "-0.1", "nan"):
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(friction=friction),
                           behaviour_row(name="ice", instrument="chime"))

    def test_parser_rejects_a_friction_that_is_not_a_number(self):
        with self.assertRaises(SystemExit):
            parse_rows(behaviour_row(friction="slippery"),
                       behaviour_row(name="ice", instrument="chime"))

    def test_parser_keeps_the_redstone_component_column(self):
        facts = parse_rows(behaviour_row(name="stone"),
                           behaviour_row(name="oak_door", instrument="bass",
                                         redstoneComponent="true"),
                           blocks=("stone", "oak_door"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertFalse(rows["stone"]["redstoneComponent"])
        self.assertTrue(rows["oak_door"]["redstoneComponent"])

    def test_parser_rejects_a_row_without_the_redstone_component_column(self):
        short = "\t".join(behaviour_row(name="stone").split("\t")[:9])
        with self.assertRaises(SystemExit):
            parse_rows(short)

    def test_parser_rejects_a_redstone_component_that_is_not_a_boolean(self):
        for value in ("yes", "1", ""):
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(redstoneComponent=value))


class GeneratorParity(unittest.TestCase):
    """The artifact is the pinned jar's answers, not a copy that drifted from them."""

    def test_regeneration_reproduces_the_artifact(self):
        if not JAR.is_file():
            raise unittest.SkipTest(f"pinned server jar absent ({JAR})")
        data, jar_sha1 = facts_module.generate(JAR)
        self.assertEqual(data, ASSET.read_bytes(),
                         "the artifact differs from what the pinned jar produces")
        pin = json.loads(PIN.read_text(encoding="utf-8"))
        self.assertEqual(pin["jar_sha1"], jar_sha1)


if __name__ == "__main__":
    unittest.main()
