#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned per-block `friction`, `redstoneComponent`, `suspiciousStewEffects`,
`walkPathLand` and `placementFacing`: artifact anchors, pin parity, parser shapes.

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

The three columns added with extractor_version 6 are guarded the same way:

  suspiciousStewEffects  `SuspiciousEffectHolder.getSuspiciousEffects()`, the component the
                         suspicious-stew recipe copies into the bowl: all fourteen flowers
                         with the jar's effect id and duration, and a plain block or a
                         mushroom answering "no effect" (the recipe's own input test).
  walkPathLand           `BlockStateBase.isPathfindable(PathComputationType.LAND)`, the last
                         predicate `WalkNodeEvaluator.getPathTypeFromState` asks, folded into
                         one rule per block. Both sides of the boundary are pinned — a
                         comparator, a carpet, a bud and a ladder are passable, stone, a slab
                         and a moving piston are not — plus the only two non-constant shapes
                         (a gate's `open`, snow's `layers < 5`).
  placementFacing        `Block.getStateForPlacement`'s facing formula: the retired Rust list's
                         whole membership answers opposite_horizontal, and the neighbours that
                         must not be folded into it (an anvil rotates, stairs and a decorated
                         pot keep the direction, a dispenser flips the nearest direction, a
                         shulker box takes the clicked face) are pinned beside it.

Groups are separated by what they need:

  ArtifactFacts    the generated artifact alone. Skips with a printed reason in a
                   checkout that carries no generated data.
  PinParity        the tracked digest manifest against the artifact. No jar.
  ParserShapes     synthetic oracle rows. Proves a row without a column, or a
                   value outside the vanilla range or not a boolean or outside the
                   vocabulary, fails instead of being absorbed as a default — the
                   difference between a measured column and a plausible one.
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
# `SuspiciousEffectHolder.getSuspiciousEffects()`: every flower, its effect id and its
# duration in game ticks. Vanilla's whole set — a flower that gains a second effect or a
# different duration is a change this table must not absorb silently.
STEW_FLOWERS = {
    "oxeye_daisy": ("regeneration", 160),
    "cornflower": ("jump_boost", 120),
    "lily_of_the_valley": ("poison", 240),
    "wither_rose": ("wither", 160),
    "poppy": ("night_vision", 100),
    "torchflower": ("night_vision", 100),
    "dandelion": ("saturation", 7),
    "blue_orchid": ("saturation", 7),
    "allium": ("fire_resistance", 80),
    "azure_bluet": ("blindness", 160),
    "red_tulip": ("weakness", 180),
    "pink_tulip": ("weakness", 180),
    "orange_tulip": ("weakness", 180),
    "white_tulip": ("weakness", 180),
}
# `BlockStateBase.isPathfindable(LAND)` on the default state: the passable partial shapes and
# the fluids on one side, the solid shapes (and the moving piston the retired Rust code had to
# special-case by name) on the other.
LAND_PASSABLE = ("air", "amethyst_cluster", "azalea", "flowering_azalea", "comparator",
                 "daylight_detector", "repeater", "large_amethyst_bud", "medium_amethyst_bud",
                 "small_amethyst_bud", "moss_carpet", "white_carpet", "pitcher_crop",
                 "sculk_shrieker", "turtle_egg", "ladder", "water", "lava", "pink_petals",
                 "small_dripleaf")
LAND_BLOCKED = ("stone", "oak_planks", "oak_slab", "oak_stairs", "moving_piston",
                "piston_head", "oak_fence", "cobblestone_wall", "chest", "lectern",
                "decorated_pot")
# The three families whose states answer differently, and nothing else in the pinned version:
# a gate's `open`, a door's and a trapdoor's `open`, and snow's layer threshold.
LAND_OPEN_RULE = ("oak_door", "iron_door", "waxed_copper_door", "oak_trapdoor",
                  "iron_trapdoor", "oak_fence_gate", "crimson_fence_gate")
# `getStateForPlacement`'s facing formula, pinned from both sides: the retired Rust list's
# whole membership, and the neighbours a name-shaped approximation gets wrong.
PLACEMENT_OPPOSITE = ("furnace", "smoker", "blast_furnace", "stonecutter", "loom", "lectern",
                      "carved_pumpkin", "jack_o_lantern", "end_portal_frame", "bee_nest",
                      "beehive", "chiseled_bookshelf", "big_dripleaf", "small_dripleaf",
                      "white_glazed_terracotta", "black_glazed_terracotta", "vault")
PLACEMENT_OTHER = {
    "anvil": "right_horizontal",
    "chipped_anvil": "right_horizontal",
    "oak_stairs": "horizontal",
    "oak_door": "horizontal",
    "oak_fence_gate": "horizontal",
    "decorated_pot": "horizontal",
    "dispenser": "vertical_up",
    "piston": "vertical_up",
    "observer": "vertical_down",
    "shulker_box": "clicked_face",
    "hopper": "probe_dependent",
    "piston_head": "fixed_north",
    "stone": None,
    "jukebox": None,
}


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
        "suspiciousStewEffects": "-",
        "walkPathLand": "=false",
        "placementFacing": "-",
    }
    fields.update(overrides)
    return "\t".join(["B", fields["name"], fields["push"], fields["instrument"],
                      fields["blockEntityType"], fields["slots"], fields["friction"],
                      fields["openSound"], fields["closeSound"],
                      fields["redstoneComponent"], fields["suspiciousStewEffects"],
                      fields["walkPathLand"], fields["placementFacing"]])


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

    def test_the_stew_column_carries_every_flower_and_the_jar_values(self):
        flowers = {name: row["suspiciousStewEffects"] for name, row in self.rows.items()
                   if row["suspiciousStewEffects"]}
        # The column's whole membership: exactly the effect holders, and each of them one
        # entry with the jar's effect and duration.
        self.assertEqual(sorted(flowers), sorted(STEW_FLOWERS))
        for name, (effect, duration) in STEW_FLOWERS.items():
            self.assertEqual(flowers[name], [{"effect": effect, "duration": duration}], name)

    def test_the_stew_column_answers_no_effect_for_anything_else(self):
        # The recipe's own input test: a mushroom, a sapling or a plain block contributes no
        # effect, so the crafting special recipe refuses it instead of brewing a stew.
        for name in ("red_mushroom", "brown_mushroom", "stone", "oak_sapling", "sunflower"):
            self.assertIsNone(self.rows[name]["suspiciousStewEffects"], name)

    def test_the_land_rule_column_covers_the_pathfindable_boundary(self):
        for name in LAND_PASSABLE:
            self.assertEqual(self.rows[name]["walkPathLand"],
                             {"rule": "constant", "value": True}, name)
        for name in LAND_BLOCKED:
            self.assertEqual(self.rows[name]["walkPathLand"],
                             {"rule": "constant", "value": False}, name)

    def test_the_land_rule_column_names_the_two_state_shapes(self):
        # Doors, trapdoors and fence gates answer their `open` property; snow answers
        # `layers < 5`. Those are the only two rules that are not a constant, and the set is
        # exactly the tags the LAND fallback's callers own.
        for name in LAND_OPEN_RULE:
            self.assertEqual(self.rows[name]["walkPathLand"],
                             {"rule": "property", "property": "open"}, name)
        self.assertEqual(self.rows["snow"]["walkPathLand"],
                         {"rule": "below", "property": "layers", "below": 5})
        shaped = {name: row["walkPathLand"] for name, row in self.rows.items()
                  if row["walkPathLand"]["rule"] != "constant"}
        self.assertEqual(len(shaped), 52)
        for name in shaped:
            if name == "snow":
                continue
            self.assertTrue(name.endswith(("_door", "_trapdoor", "_fence_gate")), name)
        # Every block carries a rule, so a consumer never falls back to an approximation for a
        # vanilla block.
        self.assertTrue(all(row["walkPathLand"] for row in self.rows.values()))

    def test_the_placement_facing_column_pins_both_sides_of_the_formula(self):
        for name in PLACEMENT_OPPOSITE:
            self.assertEqual(self.rows[name]["placementFacing"], "opposite_horizontal", name)
        for name, token in PLACEMENT_OTHER.items():
            self.assertEqual(self.rows[name]["placementFacing"], token, name)

    def test_only_the_blocks_with_a_facing_property_carry_a_placement_facing(self):
        carrying = {name for name, row in self.rows.items() if row["placementFacing"]}
        self.assertEqual(len(carrying), 282)
        for name in ("stone", "oak_planks", "water", "jukebox", "mangrove_roots"):
            self.assertNotIn(name, carrying)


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

    def test_parser_keeps_the_suspicious_stew_effect_column(self):
        facts = parse_rows(
            behaviour_row(name="poppy", suspiciousStewEffects="night_vision=100"),
            behaviour_row(name="ice", instrument="chime", friction="0.98"),
            blocks=("poppy", "ice"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertEqual(rows["poppy"]["suspiciousStewEffects"],
                         [{"effect": "night_vision", "duration": 100}])
        # A block that is not a holder answers `null`, not an empty list: the recipe's input
        # test asks "does this carry effects", and an empty list is a broken row.
        self.assertIsNone(rows["ice"]["suspiciousStewEffects"])

    def test_parser_rejects_a_malformed_stew_column(self):
        for value in ("night_vision", "night_vision=", "=100", "night_vision=0",
                      "night_vision=999999", "Night Vision=100",
                      "night_vision=100;night_vision=80", ""):
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(suspiciousStewEffects=value))

    def test_parser_keeps_the_land_rule_column(self):
        facts = parse_rows(
            behaviour_row(name="stone", walkPathLand="=false"),
            behaviour_row(name="ice", instrument="chime", walkPathLand="open=true"),
            behaviour_row(name="snow", instrument="snare", walkPathLand="layers<5"),
            blocks=("stone", "ice", "snow"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertEqual(rows["stone"]["walkPathLand"], {"rule": "constant", "value": False})
        self.assertEqual(rows["ice"]["walkPathLand"], {"rule": "property", "property": "open"})
        self.assertEqual(rows["snow"]["walkPathLand"],
                         {"rule": "below", "property": "layers", "below": 5})

    def test_parser_rejects_a_malformed_land_rule(self):
        for value in ("", "true", "=maybe", "open=false", "layers", "layers<",
                      "layers<99", "layers<-1", "Open=true"):
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(walkPathLand=value))

    def test_parser_keeps_the_placement_facing_column(self):
        facts = parse_rows(
            behaviour_row(name="stone", placementFacing="opposite_horizontal"),
            behaviour_row(name="ice", instrument="chime", placementFacing="fixed_south"),
            blocks=("stone", "ice"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertEqual(rows["stone"]["placementFacing"], "opposite_horizontal")
        self.assertEqual(rows["ice"]["placementFacing"], "fixed_south")

    def test_parser_rejects_a_placement_facing_outside_the_vocabulary(self):
        for value in ("sideways", "fixed_north_east", "Opposite_Horizontal", "north", ""):
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(placementFacing=value))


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
