#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned per-block `friction`, `redstoneComponent`, `suspiciousStewEffects`,
`walkPathLand`, `placementFacing`, `canBeReplaced`, `isFallingBlock`, `isRedstoneConductor`,
`isSolidRender`, `isSuffocating` and `fireOdds`: artifact anchors, pin parity, parser shapes.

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

Extractor version 7 adds the six columns the surviving hard-coded Rust block tables
copied, and they are guarded the same way:

  canBeReplaced        BlockStateBase.canBeReplaced(): exactly 24 blocks, the whole
                       replaceable set (the three airs, the fluids, both grasses, the
                       ferns, the seagrasses, fire, snow, the vines, glow lichen, the
                       light block, structure_void, the roots and the sprouts).
  isFallingBlock       membership of vanilla's falling-block class: exactly 23 blocks
                       (sand, red sand, gravel, three anvils, the dragon egg and the 16
                       concrete powders). Suspicious sand and gravel are brushable
                       blocks and must stay out — the reason the set is pinned whole.
  isRedstoneConductor  BlockStateBase.isRedstoneConductor against EmptyBlockGetter: the
                       full cube a signal crosses. Both sides are pinned because the
                       non-conductors are the interesting half (glass, tinted glass,
                       glowstone, a sea lantern, ice, TNT, a piston, a beacon, an
                       observer, a chest).
  isSolidRender        BlockStateBase.isSolidRender against the same empty getter: the
                       solid full-cube renderer, and not a beacon, ice, a sea lantern's
                       translucent neighbour, chain, lantern, ladder, hopper, cauldron,
                       conduit, lily pad, bamboo or scaffolding.
  isSuffocating        BlockStateBase.isSuffocating: the block an entity suffocates in,
                       which is glass-free and ice-full — the boundary a spawn/suffocation
                       check depends on.
  fireOdds             FireBlock.getIgniteOdds/getBurnOdds: the jar's whole flammable set
                       (174 blocks) with its exact pairs, and `None` for everything else.
                       TNT 15/100, planks 5/20, wool 30/60, short grass 60/100 and coal
                       block 5/5 are the anchors a swapped or widened table breaks.

Extractor version 8 adds five columns and four tables, and `ExtractorV8Facts` guards them:

  blocksMotion         BlockStateBase.blocksMotion(): `isSolid()` minus cobweb and bamboo
                       sapling, 834 of 1,060 blocks. The two exclusions are the anchors that
                       separate it from `isSolid()`; `bamboo` and `ladder` separate it from
                       "the collision shape is empty".
  shapeCheckBlock      StructurePiece.SHAPE_CHECK_BLOCKS: exactly the eleven blocks a structure
                       piece re-asks its shape for. Not a tag and not a suffix family — a cherry,
                       crimson, warped or bamboo fence and a soul torch stay out.
  overridesUpdateShape whether the block's own class declares BlockBehaviour.updateShape, 654 of
                       1,060 blocks. `mud` and `piston` inherit it; `barrier` and `note_block`
                       override it for a reason that is not a shape, which is why both sides are
                       pinned by family instead of by name.
  randomizableContainer
                       whether the block's block entity implements RandomizableContainer: 17
                       shulker boxes plus barrel, chest, trapped chest, hopper, dispenser,
                       dropper, crafter and decorated pot. The pot is the anchor that proves the
                       predicate is the interface and not the randomizable container base class.
  legacyIronGolemFloorBlocked
                       SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn negated with the cell above
                       fixed to air: the blacklist half (cobweb, cactus, a glass pane, conduit,
                       ice, TNT, glowstone, a beacon, a sea lantern, frosted ice, tinted glass,
                       glass, every stained glass and pane, every leaves block) plus the solidity
                       half, with powder snow the one non-solid block vanilla allows.
  the four registry tables
                       basalt_columns_cannot_place_on, blackstone_replacements, boss_bar_colors
                       and chat_formattings: the feature's ten refused blocks in jar order, the
                       processor's twenty-three swaps, and the two ordered name lists the
                       boss-bar and chat packets carry as ordinals.
"""

import json
import os
from collections import Counter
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
# `BlockStateBase.canBeReplaced()`: the whole replaceable set. Vanilla's placement replaces air,
# the three air kinds, the fluids, both grasses, the ferns, the seagrasses, fire, snow, the vines,
# glow lichen, the light block, structure_void, the roots and the sprouts — and nothing else.
CAN_BE_REPLACED = frozenset({
    "air", "cave_air", "void_air", "water", "lava", "short_grass", "tall_grass", "fern",
    "large_fern", "dead_bush", "seagrass", "tall_seagrass", "fire", "soul_fire", "snow", "vine",
    "glow_lichen", "light", "structure_void", "bubble_column", "warped_roots", "crimson_roots",
    "nether_sprouts", "hanging_roots",
})
# Membership of vanilla's falling-block class. Suspicious sand and suspicious gravel are
# brushable blocks, not falling blocks, and are the reason this set is pinned whole.
FALLING_BLOCKS = frozenset({
    "sand", "red_sand", "gravel", "anvil", "chipped_anvil", "damaged_anvil", "dragon_egg",
    "white_concrete_powder", "orange_concrete_powder", "magenta_concrete_powder",
    "light_blue_concrete_powder", "yellow_concrete_powder", "lime_concrete_powder",
    "pink_concrete_powder", "gray_concrete_powder", "light_gray_concrete_powder",
    "cyan_concrete_powder", "purple_concrete_powder", "blue_concrete_powder",
    "brown_concrete_powder", "green_concrete_powder", "red_concrete_powder",
    "black_concrete_powder",
})
# `isRedstoneConductor`: the full cubes a signal crosses, and the full cubes it does not — the
# second group is why the retired Rust list existed (glass, glowstone, a sea lantern, ice), and
# `redstone_block` belongs on the false side because a power source does not carry a signal.
CONDUCTOR_TRUE = ("stone", "dirt", "oak_planks", "cobblestone", "sand", "gravel", "oak_log",
                  "white_wool", "coal_block", "hay_block", "bookshelf", "dried_kelp_block",
                  "beehive", "packed_ice", "barrier", "furnace", "dispenser", "note_block")
CONDUCTOR_FALSE = ("glass", "tinted_glass", "glowstone", "sea_lantern", "ice", "frosted_ice",
                   "tnt", "piston", "sticky_piston", "observer", "beacon", "chest", "ender_chest",
                   "hopper", "chain", "lantern", "ladder", "cauldron", "conduit", "anvil",
                   "oak_leaves", "snow", "scaffolding", "bamboo", "lily_pad", "sea_pickle",
                   "composter", "oak_slab", "oak_stairs", "oak_fence", "redstone_block",
                   "honey_block")
# `isSolidRender`: a solid full-cube renderer. `glowstone` and a sea lantern render solid without
# conducting, and ice and a beacon conduct nothing but are not rendered solid.
SOLID_RENDER_TRUE = ("stone", "oak_planks", "cobblestone", "sand", "gravel", "oak_log",
                     "white_wool", "obsidian", "glowstone", "sea_lantern", "tnt", "piston",
                     "observer", "packed_ice")
SOLID_RENDER_FALSE = ("glass", "tinted_glass", "ice", "beacon", "chain", "lantern", "ladder",
                      "hopper", "cauldron", "conduit", "anvil", "lily_pad", "bamboo", "sea_pickle",
                      "scaffolding", "oak_leaves", "chest", "slime_block", "spawner", "oak_slab",
                      "farmland")
# `isSuffocating`: what an entity suffocates inside. Glass and tinted glass do not, ice and a
# beacon do, and the partial shapes (a slab, a carpet, a ladder, a chest) do not.
SUFFOCATING_TRUE = ("stone", "dirt", "oak_planks", "sand", "tnt", "ice", "beacon", "glowstone",
                    "sea_lantern", "barrier", "farmland", "dirt_path", "obsidian", "white_wool")
SUFFOCATING_FALSE = ("air", "water", "lava", "glass", "tinted_glass", "chain", "lantern",
                     "ladder", "hopper", "cauldron", "oak_leaves", "snow", "cobweb", "scaffolding",
                     "sea_pickle", "cactus", "anvil", "conduit", "piston_head", "moving_piston",
                     "oak_slab", "chest")
# `FireBlock.getIgniteOdds`/`getBurnOdds`: the jar's pair for the default state. TNT is the
# instant-burn landmark, planks the ordinary build block, wool and leaves the 30/60 family, a
# carpet the 60/20 one, and coal block the block that ignites as easily as it burns.
FIRE_ODDS = {
    "tnt": (15, 100),
    "vine": (15, 100),
    "target": (15, 20),
    "oak_planks": (5, 20),
    "oak_slab": (5, 20),
    "oak_stairs": (5, 20),
    "oak_fence": (5, 20),
    "composter": (5, 20),
    "beehive": (5, 20),
    "oak_log": (5, 5),
    "coal_block": (5, 5),
    "white_wool": (30, 60),
    "oak_leaves": (30, 60),
    "dried_kelp_block": (30, 60),
    "hanging_roots": (30, 60),
    "bookshelf": (30, 20),
    "lectern": (30, 20),
    "white_carpet": (60, 20),
    "hay_block": (60, 20),
    "short_grass": (60, 100),
    "dead_bush": (60, 100),
    "bamboo": (60, 60),
    "scaffolding": (60, 60),
}
# Every pair the jar's table uses, with how many blocks carry it: the whole column's shape, so a
# widened or reclassified flammability fails here and not in a downstream fire tick.
FIRE_ODDS_PAIRS = {
    (5, 20): 51,
    (5, 5): 35,
    (30, 60): 30,
    (60, 100): 30,
    (60, 20): 17,
    (15, 100): 3,
    (30, 20): 3,
    (60, 60): 2,
    (15, 60): 2,
    (15, 20): 1,
}
# `BlockStateBase.blocksMotion()`: `isSolid()` minus cobweb and bamboo sapling, so the two
# excluded blocks are the anchors that separate it from `isSolid()` and `bamboo` (a stalk, which
# does block motion) separates it from "the collision shape is empty".
BLOCKS_MOTION_FALSE = ("air", "cave_air", "void_air", "water", "lava", "cobweb",
                       "bamboo_sapling", "ladder", "lily_pad", "snow", "sea_pickle", "scaffolding",
                       "azalea", "flowering_azalea", "white_carpet", "moss_carpet",
                       "powder_snow", "redstone_wire", "tripwire", "vine", "glow_lichen", "torch",
                       "soul_torch", "kelp", "tall_seagrass", "sugar_cane", "nether_portal",
                       "structure_void", "light", "small_dripleaf", "big_dripleaf")
BLOCKS_MOTION_TRUE = ("stone", "dirt", "cobblestone", "grass_block", "dirt_path", "hopper",
                      "oak_fence_gate", "cobblestone_wall", "oak_pressure_plate",
                      "stone_pressure_plate", "oak_fence", "nether_brick_fence", "iron_bars",
                      "glass", "chest", "oak_slab", "oak_sign", "oak_stairs", "sand", "obsidian",
                      "tnt", "piston", "moving_piston", "piston_head", "mud", "soul_sand",
                      "honey_block", "composter", "cauldron", "water_cauldron", "bamboo",
                      "oak_door", "oak_trapdoor", "barrier")
# `StructurePiece.SHAPE_CHECK_BLOCKS`: exactly eleven blocks, and neither a tag nor a family —
# a cherry fence, a soul torch and a glass pane are the neighbours that stay out.
SHAPE_CHECK_BLOCKS = ("nether_brick_fence", "torch", "wall_torch", "oak_fence", "spruce_fence",
                      "dark_oak_fence", "acacia_fence", "birch_fence", "jungle_fence", "ladder",
                      "iron_bars")
SHAPE_CHECK_EXCLUDED = ("cherry_fence", "mangrove_fence", "crimson_fence", "soul_torch",
                        "glass_pane", "stone", "copper_bulb")
# `BlockBehaviour.updateShape` overrides, from the declaring class of the block's own hierarchy.
# `mud` and `piston` inherit the base declaration; `barrier` and `note_block` override it.
UPDATE_SHAPE_TRUE = ("azalea", "flowering_azalea", "oak_fence", "nether_brick_fence", "torch",
                     "soul_torch", "water", "lava", "sand", "chest", "oak_stairs", "fire",
                     "cactus", "iron_bars", "kelp", "vine", "glow_lichen", "oak_slab",
                     "grass_block", "soul_sand", "oak_door", "oak_trapdoor", "oak_fence_gate",
                     "wheat", "mud_brick_wall", "barrier", "note_block")
UPDATE_SHAPE_FALSE = ("stone", "dirt", "air", "obsidian", "mud", "oak_planks", "oak_log",
                      "bedrock", "cobblestone", "glass", "piston", "honey_block", "sponge",
                      "slime_block")
# `RandomizableContainer`: the interface that carries a loot table. Every shulker box (17), the
# eight other containers a bastion/structure can fill, and no plain container.
RANDOMIZABLE_CONTAINERS = frozenset({
    "barrel", "chest", "trapped_chest", "hopper", "dispenser", "dropper", "crafter",
    "decorated_pot", "shulker_box", "white_shulker_box", "orange_shulker_box",
    "magenta_shulker_box", "light_blue_shulker_box", "yellow_shulker_box", "lime_shulker_box",
    "pink_shulker_box", "gray_shulker_box", "light_gray_shulker_box", "cyan_shulker_box",
    "purple_shulker_box", "blue_shulker_box", "brown_shulker_box", "green_shulker_box",
    "red_shulker_box", "black_shulker_box",
})
RANDOMIZABLE_EXCLUDED = ("furnace", "blast_furnace", "smoker", "brewing_stand", "ender_chest",
                         "jukebox", "chiseled_bookshelf", "beacon", "campfire", "lectern", "stone")
# `SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn` negated, with the cell above fixed to air:
# the blacklist half (cobweb, cactus, a glass pane, conduit, ice, TNT, glowstone, a beacon, a sea
# lantern, frosted ice, tinted glass, glass, every stained glass and pane, every leaves block)
# plus the solidity half.
GOLEM_BLOCKED = ("cobweb", "cactus", "glass_pane", "conduit", "ice", "tnt", "glowstone", "beacon",
                 "sea_lantern", "frosted_ice", "tinted_glass", "glass", "white_stained_glass",
                 "white_stained_glass_pane", "oak_leaves", "air", "water", "lava", "torch",
                 "oak_sapling", "redstone_wire", "snow", "ladder")
GOLEM_ALLOWED = ("stone", "dirt", "dirt_path", "hopper", "powder_snow", "oak_slab", "sand",
                 "gravel", "mud", "oak_planks", "grass_block", "oak_fence_gate",
                 "cobblestone_wall", "oak_pressure_plate", "barrier", "honey_block", "soul_sand")
# `BasaltColumnsFeature`'s cannot-place-on list, in jar order, and the neighbours that stay out.
BASALT_CANNOT_PLACE_ON = ("minecraft:lava", "minecraft:bedrock", "minecraft:magma_block",
                          "minecraft:soul_sand", "minecraft:nether_bricks",
                          "minecraft:nether_brick_fence", "minecraft:nether_brick_stairs",
                          "minecraft:nether_wart", "minecraft:chest", "minecraft:spawner")
BASALT_PLACEABLE = ("minecraft:stone", "minecraft:netherrack", "minecraft:obsidian",
                    "minecraft:cobblestone", "minecraft:blackstone", "minecraft:basalt")
# `BlackstoneReplacementStructureProcessor.INSTANCE`'s map: every cobblestone-family block
# collapses onto its blackstone counterpart and iron bars become chains.
BLACKSTONE_REPLACEMENTS = {
    "minecraft:cobblestone": "minecraft:blackstone",
    "minecraft:cobblestone_slab": "minecraft:blackstone_slab",
    "minecraft:cobblestone_stairs": "minecraft:blackstone_stairs",
    "minecraft:cobblestone_wall": "minecraft:blackstone_wall",
    "minecraft:mossy_cobblestone": "minecraft:blackstone",
    "minecraft:mossy_cobblestone_slab": "minecraft:blackstone_slab",
    "minecraft:mossy_cobblestone_stairs": "minecraft:blackstone_stairs",
    "minecraft:mossy_cobblestone_wall": "minecraft:blackstone_wall",
    "minecraft:stone": "minecraft:polished_blackstone",
    "minecraft:stone_slab": "minecraft:polished_blackstone_slab",
    "minecraft:stone_stairs": "minecraft:polished_blackstone_stairs",
    "minecraft:smooth_stone_slab": "minecraft:polished_blackstone_slab",
    "minecraft:stone_bricks": "minecraft:polished_blackstone_bricks",
    "minecraft:stone_brick_slab": "minecraft:polished_blackstone_brick_slab",
    "minecraft:stone_brick_stairs": "minecraft:polished_blackstone_brick_stairs",
    "minecraft:stone_brick_wall": "minecraft:polished_blackstone_brick_wall",
    "minecraft:mossy_stone_bricks": "minecraft:polished_blackstone_bricks",
    "minecraft:mossy_stone_brick_slab": "minecraft:polished_blackstone_brick_slab",
    "minecraft:mossy_stone_brick_stairs": "minecraft:polished_blackstone_brick_stairs",
    "minecraft:mossy_stone_brick_wall": "minecraft:polished_blackstone_brick_wall",
    "minecraft:chiseled_stone_bricks": "minecraft:chiseled_polished_blackstone",
    "minecraft:cracked_stone_bricks": "minecraft:cracked_polished_blackstone_bricks",
    "minecraft:iron_bars": "minecraft:chain",
}
# The two ordered name lists: the packets carry the ordinal, so the order is the fact.
BOSS_BAR_COLORS = ("pink", "blue", "red", "green", "yellow", "purple", "white")
CHAT_FORMATTINGS = ("black", "dark_blue", "dark_green", "dark_aqua", "dark_red", "dark_purple",
                    "gold", "gray", "dark_gray", "blue", "green", "aqua", "red", "light_purple",
                    "yellow", "white", "obfuscated", "bold", "strikethrough", "underline",
                    "italic", "reset")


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
        "canBeReplaced": "false",
        "isFallingBlock": "false",
        "isRedstoneConductor": "true",
        "isSolidRender": "true",
        "isSuffocating": "true",
        "fireOdds": "-",
        "blocksMotion": "true",
        "shapeCheckBlock": "false",
        "overridesUpdateShape": "false",
        "randomizableContainer": "false",
        "legacyIronGolemFloorBlocked": "false",
    }
    fields.update(overrides)
    return "\t".join(["B", fields["name"], fields["push"], fields["instrument"],
                      fields["blockEntityType"], fields["slots"], fields["friction"],
                      fields["openSound"], fields["closeSound"],
                      fields["redstoneComponent"], fields["suspiciousStewEffects"],
                      fields["walkPathLand"], fields["placementFacing"],
                      fields["canBeReplaced"], fields["isFallingBlock"],
                      fields["isRedstoneConductor"], fields["isSolidRender"],
                      fields["isSuffocating"], fields["fireOdds"],
                      fields["blocksMotion"], fields["shapeCheckBlock"],
                      fields["overridesUpdateShape"], fields["randomizableContainer"],
                      fields["legacyIronGolemFloorBlocked"]])


def section_rows():
    """The four registry-wide tables, as the oracle emits them."""
    return (
        ["BC\t" + name for name in BASALT_CANNOT_PLACE_ON]
        + ["BR\t" + from_name + "\t" + to_name
           for from_name, to_name in BLACKSTONE_REPLACEMENTS.items()]
        + ["BBC\t" + name for name in BOSS_BAR_COLORS]
        + ["CF\t" + name for name in CHAT_FORMATTINGS]
    )


def parse_rows(*rows, blocks=("stone", "ice"), proto_items=(), sections=None):
    if sections is None:
        sections = section_rows()
    return facts_module.parse("\n".join(list(rows) + list(sections)), list(blocks),
                              list(proto_items))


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

    def test_every_block_row_carries_the_six_new_columns(self):
        for name, row in self.rows.items():
            for column in ("canBeReplaced", "isFallingBlock", "isRedstoneConductor",
                           "isSolidRender", "isSuffocating"):
                self.assertIn(column, row, name)
                self.assertIsInstance(row[column], bool, f"{name} {column}")
            self.assertIn("fireOdds", row, name)
            odds = row["fireOdds"]
            if odds is None:
                continue
            self.assertEqual(len(odds), 2, name)
            for value in odds:
                self.assertIsInstance(value, int, name)
                self.assertGreaterEqual(value, facts_module.FIRE_ODDS_RANGE[0], name)
                self.assertLessEqual(value, facts_module.FIRE_ODDS_RANGE[1], name)
            # `0,0` is written as `-`, so a pair always means "some fire behaviour".
            self.assertNotEqual(odds, [0, 0], name)

    def test_the_replacement_column_is_exactly_the_replaceable_set(self):
        replaceable = {name for name, row in self.rows.items() if row["canBeReplaced"]}
        self.assertEqual(replaceable, CAN_BE_REPLACED)
        # A waterlogged plant is not replaceable, a fire is, and a plain block is not: the
        # boundaries a hand-written list usually gets wrong.
        self.assertFalse(self.rows["kelp"]["canBeReplaced"])
        self.assertFalse(self.rows["kelp_plant"]["canBeReplaced"])
        self.assertTrue(self.rows["fire"]["canBeReplaced"])
        self.assertTrue(self.rows["structure_void"]["canBeReplaced"])
        self.assertFalse(self.rows["stone"]["canBeReplaced"])

    def test_the_falling_column_is_exactly_the_falling_class(self):
        falling = {name for name, row in self.rows.items() if row["isFallingBlock"]}
        self.assertEqual(falling, FALLING_BLOCKS)
        # Suspicious sand and gravel are brushable blocks, so they do not fall; a sand-like name
        # is not what makes a block fall.
        for name in ("suspicious_sand", "suspicious_gravel"):
            self.assertFalse(self.rows[name]["isFallingBlock"], name)
        self.assertFalse(self.rows["dirt"]["isFallingBlock"])

    def test_the_conductor_column_separates_full_cubes_from_signalling_shapes(self):
        for name in CONDUCTOR_TRUE:
            self.assertTrue(self.rows[name]["isRedstoneConductor"], name)
        for name in CONDUCTOR_FALSE:
            self.assertFalse(self.rows[name]["isRedstoneConductor"], name)
        # Not `isSolidRender` (a sea lantern renders solid without conducting) and not
        # `canOcclude` (a beacon occludes without conducting); a redstone block is a source, not a
        # conductor, so it belongs on the false side even though it renders solid.
        self.assertTrue(self.rows["sea_lantern"]["isSolidRender"])
        self.assertFalse(self.rows["sea_lantern"]["isRedstoneConductor"])
        self.assertTrue(self.rows["beacon"]["isSuffocating"])
        self.assertFalse(self.rows["beacon"]["isRedstoneConductor"])
        self.assertTrue(self.rows["redstone_block"]["isSolidRender"])
        self.assertFalse(self.rows["redstone_block"]["isRedstoneConductor"])

    def test_the_solid_render_column_keeps_translucent_and_shaped_blocks_out(self):
        for name in SOLID_RENDER_TRUE:
            self.assertTrue(self.rows[name]["isSolidRender"], name)
        for name in SOLID_RENDER_FALSE:
            self.assertFalse(self.rows[name]["isSolidRender"], name)
        # Ice and a beacon are not rendered solid yet they conduct nothing; glowstone and a sea
        # lantern are the pair that renders solid without conducting.
        self.assertFalse(self.rows["ice"]["isSolidRender"])
        self.assertTrue(self.rows["ice"]["isSuffocating"])
        self.assertFalse(self.rows["beacon"]["isSolidRender"])

    def test_the_suffocating_column_follows_the_collision_shape(self):
        for name in SUFFOCATING_TRUE:
            self.assertTrue(self.rows[name]["isSuffocating"], name)
        for name in SUFFOCATING_FALSE:
            self.assertFalse(self.rows[name]["isSuffocating"], name)
        # Glass suffocates nothing while ice does, and the three shapes that answer differently
        # from their own other states are read off the default state here.
        self.assertFalse(self.rows["glass"]["isSuffocating"])
        self.assertTrue(self.rows["ice"]["isSuffocating"])
        self.assertTrue(self.rows["farmland"]["isSuffocating"])
        self.assertFalse(self.rows["oak_slab"]["isSuffocating"])

    def test_the_fire_odds_column_carries_the_jars_table(self):
        odds = {name: tuple(row["fireOdds"]) for name, row in self.rows.items()
                if row["fireOdds"]}
        self.assertEqual(len(odds), 174)
        self.assertEqual(Counter(odds.values()), Counter(FIRE_ODDS_PAIRS))
        for name, pair in FIRE_ODDS.items():
            self.assertEqual(odds[name], pair, name)
        # The two numbers are not interchangeable: TNT ignites at 15 and burns at 100, and a
        # swapped pair would make it the other way round without changing either set's size.
        self.assertEqual(odds["tnt"], (15, 100))
        self.assertNotEqual(odds["tnt"], odds["coal_block"])

    def test_the_fire_odds_column_answers_nothing_for_a_non_flammable_block(self):
        for name in ("stone", "glass", "obsidian", "netherite_block", "deepslate",
                     "crimson_planks", "warped_planks", "honey_block", "barrier", "water"):
            self.assertIsNone(self.rows[name]["fireOdds"], name)


class ExtractorV8Facts(unittest.TestCase):
    """The five columns and four tables added with extractor_version 8.

    Each group pins both sides of the fact's boundary and its whole membership, because the point
    of every one of them is a hand-written Rust table whose failure mode was a plausible-looking
    name list: `blocksMotion` is `isSolid` minus exactly two blocks, the shape-check set is
    neither a tag nor a suffix family, the updateShape override is a property of the class
    hierarchy, the loot-table interface is not the block-entity base class, and the golem floor is
    one vanilla lambda that mixes a blacklist with a solidity test.
    """

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file():
            raise unittest.SkipTest(
                f"artifact absent ({ASSET}); generate it with "
                "`python3 tools/block_behaviour_facts.py --write`")
        cls.artifact = json.loads(ASSET.read_text(encoding="utf-8"))
        cls.rows = {row["name"]: row for row in cls.artifact["blocks"]}

    def test_every_block_row_carries_the_five_new_columns(self):
        for name, row in self.rows.items():
            for column in ("blocksMotion", "shapeCheckBlock", "overridesUpdateShape",
                           "randomizableContainer", "legacyIronGolemFloorBlocked"):
                self.assertIn(column, row, name)
                self.assertIsInstance(row[column], bool, f"{name} {column}")

    def test_blocks_motion_answers_the_collision_predicate(self):
        blocked = {name for name, row in self.rows.items() if row["blocksMotion"]}
        self.assertEqual(len(blocked), 834)
        for name in BLOCKS_MOTION_TRUE:
            self.assertTrue(self.rows[name]["blocksMotion"], name)
        for name in BLOCKS_MOTION_FALSE:
            self.assertFalse(self.rows[name]["blocksMotion"], name)

    def test_blocks_motion_is_not_is_solid_and_not_the_collision_shape(self):
        # The two blocks that separate `blocksMotion` from `isSolid`: both are solid (a cobweb
        # sets `forceSolidOn`, a bamboo sapling is a full collision cube in vanilla's solid
        # sense) and neither stops motion.
        for name in ("cobweb", "bamboo_sapling"):
            self.assertFalse(self.rows[name]["blocksMotion"], name)
        # And the pair that separates it from "the collision shape is empty": a bamboo stalk has
        # a collision box and blocks motion, a ladder has one and does not.
        self.assertTrue(self.rows["bamboo"]["blocksMotion"])
        self.assertFalse(self.rows["ladder"]["blocksMotion"])
        # A slab, a sign and a fence gate carry collision boxes and answer the predicate
        # positively; a carpet and a torch do not.
        for name in ("oak_slab", "oak_sign", "oak_fence_gate", "cobblestone_wall"):
            self.assertTrue(self.rows[name]["blocksMotion"], name)
        for name in ("white_carpet", "torch", "snow"):
            self.assertFalse(self.rows[name]["blocksMotion"], name)

    def test_the_shape_check_column_is_the_structure_piece_set(self):
        checked = {name for name, row in self.rows.items() if row["shapeCheckBlock"]}
        self.assertEqual(checked, set(SHAPE_CHECK_BLOCKS))
        self.assertEqual(len(checked), 11)
        for name in SHAPE_CHECK_EXCLUDED:
            self.assertNotIn(name, checked, name)
        # The two shapes the set exists for and the wall torch that is in it beside the torch.
        self.assertTrue(self.rows["wall_torch"]["shapeCheckBlock"])
        self.assertTrue(self.rows["iron_bars"]["shapeCheckBlock"])
        self.assertFalse(self.rows["cobblestone_wall"]["shapeCheckBlock"])

    def test_the_shape_check_column_is_not_a_suffix_family(self):
        # A name-shaped approximation would catch every fence and every torch; vanilla's set is
        # five wooden fences from before the nether woods, the two torches, a ladder and bars.
        checked = {name for name, row in self.rows.items() if row["shapeCheckBlock"]}
        self.assertNotIn("crimson_fence", checked)
        self.assertNotIn("warped_fence", checked)
        self.assertNotIn("bamboo_fence", checked)
        self.assertTrue(self.rows["torch"]["shapeCheckBlock"])

    def test_the_update_shape_override_column_follows_the_class_hierarchy(self):
        overriding = {name for name, row in self.rows.items() if row["overridesUpdateShape"]}
        self.assertEqual(len(overriding), 654)
        for name in UPDATE_SHAPE_TRUE:
            self.assertTrue(self.rows[name]["overridesUpdateShape"], name)
        for name in UPDATE_SHAPE_FALSE:
            self.assertFalse(self.rows[name]["overridesUpdateShape"], name)
        # `FallingBlock` overrides `updateShape`, so the falling column and this one agree about
        # sand; a plain solid block inherits the base declaration.
        self.assertTrue(self.rows["sand"]["isFallingBlock"])
        self.assertTrue(self.rows["sand"]["overridesUpdateShape"])
        self.assertFalse(self.rows["stone"]["overridesUpdateShape"])

    def test_the_randomizable_container_column_is_the_loot_table_interface(self):
        carrying = {name for name, row in self.rows.items() if row["randomizableContainer"]}
        self.assertEqual(carrying, RANDOMIZABLE_CONTAINERS)
        self.assertEqual(len(carrying), 25)
        for name in RANDOMIZABLE_EXCLUDED:
            self.assertFalse(self.rows[name]["randomizableContainer"], name)
        # `decorated_pot` implements the interface without extending the randomizable container
        # block entity, which is why the column asks the interface.
        self.assertTrue(self.rows["decorated_pot"]["randomizableContainer"])
        self.assertTrue(self.rows["crafter"]["randomizableContainer"])

    def test_the_golem_floor_column_is_the_legacy_strategy(self):
        for name in GOLEM_BLOCKED:
            self.assertTrue(self.rows[name]["legacyIronGolemFloorBlocked"], name)
        for name in GOLEM_ALLOWED:
            self.assertFalse(self.rows[name]["legacyIronGolemFloorBlocked"], name)
        self.assertEqual(
            sum(1 for row in self.rows.values() if row["legacyIronGolemFloorBlocked"]), 277)

    def test_the_golem_floor_column_mixes_the_blacklist_with_solidity(self):
        # The blacklist half: a solid block vanilla still refuses.
        for name in ("cobweb", "ice", "tnt", "glowstone", "beacon", "sea_lantern", "glass",
                     "tinted_glass", "frosted_ice", "conduit"):
            self.assertTrue(self.rows[name]["legacyIronGolemFloorBlocked"], name)
        # The solidity half, and the one non-solid block vanilla allows.
        self.assertTrue(self.rows["torch"]["legacyIronGolemFloorBlocked"])
        self.assertFalse(self.rows["powder_snow"]["legacyIronGolemFloorBlocked"])
        # Every leaves block and every stained glass is refused by class, not by name suffix.
        for name in ("oak_leaves", "azalea_leaves", "white_stained_glass",
                     "black_stained_glass_pane"):
            self.assertTrue(self.rows[name]["legacyIronGolemFloorBlocked"], name)

    def test_the_basalt_table_is_the_features_list(self):
        self.assertEqual(self.artifact["basalt_columns_cannot_place_on"],
                         list(BASALT_CANNOT_PLACE_ON))
        for name in BASALT_PLACEABLE:
            self.assertNotIn(name, self.artifact["basalt_columns_cannot_place_on"], name)

    def test_the_blackstone_table_is_the_processors_map(self):
        self.assertEqual(self.artifact["blackstone_replacements"], BLACKSTONE_REPLACEMENTS)
        # The four pairs a name-shaped guess gets wrong: an iron bar becomes a chain, and a
        # smooth stone slab and a mossy cobblestone collapse onto the same blackstone slab.
        for name in ("minecraft:iron_bars", "minecraft:smooth_stone_slab",
                     "minecraft:cracked_stone_bricks", "minecraft:stone"):
            self.assertIn(name, self.artifact["blackstone_replacements"], name)
        self.assertEqual(
            self.artifact["blackstone_replacements"]["minecraft:iron_bars"], "minecraft:chain")

    def test_the_boss_bar_and_chat_name_lists_are_in_ordinal_order(self):
        self.assertEqual(self.artifact["boss_bar_colors"], list(BOSS_BAR_COLORS))
        self.assertEqual(self.artifact["chat_formattings"], list(CHAT_FORMATTINGS))
        # The chat packet carries the ordinal, so `white` is 15, `obfuscated` 16 and `reset` 21.
        formattings = self.artifact["chat_formattings"]
        self.assertEqual(formattings.index("black"), 0)
        self.assertEqual(formattings.index("white"), 15)
        self.assertEqual(formattings.index("obfuscated"), 16)
        self.assertEqual(formattings.index("reset"), 21)
        self.assertEqual(len(formattings), 22)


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
    """A malformed column — a missing field, a non-boolean predicate, an out-of-range value —
    fails the export instead of defaulting silently."""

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

    def test_parser_keeps_the_state_predicate_columns(self):
        facts = parse_rows(
            behaviour_row(name="stone"),
            behaviour_row(name="sand", instrument="snare", isFallingBlock="true"),
            behaviour_row(name="air", instrument="harp", canBeReplaced="true",
                          isRedstoneConductor="false", isSolidRender="false",
                          isSuffocating="false"),
            blocks=("stone", "sand", "air"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertFalse(rows["stone"]["canBeReplaced"])
        self.assertFalse(rows["stone"]["isFallingBlock"])
        self.assertTrue(rows["stone"]["isRedstoneConductor"])
        self.assertTrue(rows["stone"]["isSolidRender"])
        self.assertTrue(rows["stone"]["isSuffocating"])
        self.assertTrue(rows["sand"]["isFallingBlock"])
        self.assertTrue(rows["air"]["canBeReplaced"])
        self.assertFalse(rows["air"]["isRedstoneConductor"])
        self.assertFalse(rows["air"]["isSolidRender"])
        self.assertFalse(rows["air"]["isSuffocating"])

    def test_parser_rejects_a_row_without_the_predicate_columns(self):
        short = "\t".join(behaviour_row(name="stone").split("\t")[:13])
        with self.assertRaises(SystemExit):
            parse_rows(short)

    def test_parser_rejects_a_predicate_that_is_not_a_boolean(self):
        for column in ("canBeReplaced", "isFallingBlock", "isRedstoneConductor",
                       "isSolidRender", "isSuffocating"):
            for value in ("yes", "1", "", "TRUE", "-", "false "):
                with self.assertRaises(SystemExit):
                    parse_rows(behaviour_row(**{column: value}))

    def test_parser_keeps_the_fire_odds_column(self):
        facts = parse_rows(
            behaviour_row(name="stone"),
            behaviour_row(name="tnt", instrument="pling", fireOdds="15,100"),
            behaviour_row(name="short_grass", instrument="harp", canBeReplaced="true",
                          fireOdds="60,100"),
            blocks=("stone", "tnt", "short_grass"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertIsNone(rows["stone"]["fireOdds"])
        self.assertEqual(rows["tnt"]["fireOdds"], [15, 100])
        self.assertEqual(rows["short_grass"]["fireOdds"], [60, 100])

    def test_parser_rejects_a_malformed_fire_odds_pair(self):
        # `0,0` is written as `-`, and a single number, a third field, a negative, an
        # out-of-range value or a float is a broken row rather than a block that quietly never
        # burns.
        for value in ("", "15", "15,", ",100", "15,100,5", "0,0", "-5,10", "15,-100",
                      "1001,10", "15,1001", "1.5,20", "15, 100"):
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(fireOdds=value))

    def test_parser_keeps_the_extractor_v8_columns(self):
        facts = parse_rows(
            behaviour_row(name="stone"),
            behaviour_row(name="ice", instrument="chime", friction="0.98",
                          blocksMotion="false", shapeCheckBlock="true",
                          overridesUpdateShape="true", randomizableContainer="true",
                          legacyIronGolemFloorBlocked="true"),
            blocks=("stone", "ice"))
        rows = {row["name"]: row for row in facts["blocks"]}
        self.assertTrue(rows["stone"]["blocksMotion"])
        self.assertFalse(rows["stone"]["shapeCheckBlock"])
        self.assertFalse(rows["ice"]["blocksMotion"])
        self.assertTrue(rows["ice"]["shapeCheckBlock"])
        self.assertTrue(rows["ice"]["overridesUpdateShape"])
        self.assertTrue(rows["ice"]["randomizableContainer"])
        self.assertTrue(rows["ice"]["legacyIronGolemFloorBlocked"])

    def test_parser_rejects_a_row_without_the_extractor_v8_columns(self):
        short = "\t".join(behaviour_row(name="stone").split("\t")[:19])
        with self.assertRaises(SystemExit):
            parse_rows(short)

    def test_parser_rejects_a_v8_column_that_is_not_a_boolean(self):
        for column in ("blocksMotion", "shapeCheckBlock", "overridesUpdateShape",
                       "randomizableContainer", "legacyIronGolemFloorBlocked"):
            for value in ("yes", "1", "", "TRUE", "-", "true "):
                with self.assertRaises(SystemExit):
                    parse_rows(behaviour_row(**{column: value}))

    def test_parser_keeps_the_four_registry_tables(self):
        facts = parse_rows(behaviour_row(name="stone"), blocks=("stone",))
        self.assertEqual(facts["basalt_columns_cannot_place_on"],
                         list(BASALT_CANNOT_PLACE_ON))
        self.assertEqual(facts["blackstone_replacements"], BLACKSTONE_REPLACEMENTS)
        self.assertEqual(facts["boss_bar_colors"], list(BOSS_BAR_COLORS))
        self.assertEqual(facts["chat_formattings"], list(CHAT_FORMATTINGS))
        # The name lists are ordered, so the extractor must not sort them: `reset` stays last and
        # `white` stays at ordinal 15.
        self.assertEqual(facts["chat_formattings"][15], "white")
        self.assertEqual(facts["chat_formattings"][-1], "reset")

    def test_parser_rejects_an_incomplete_registry_table(self):
        # Each table's row count is the jar's; a table that lost a row is a stale or truncated
        # oracle, not a shorter version of the fact.
        full = section_rows()
        for kind, count in (("BC", len(BASALT_CANNOT_PLACE_ON)),
                            ("BR", len(BLACKSTONE_REPLACEMENTS)),
                            ("BBC", len(BOSS_BAR_COLORS)),
                            ("CF", len(CHAT_FORMATTINGS))):
            trimmed = [row for row in full if row.split("\t")[0] != kind]
            keep = [row for row in full if row.split("\t")[0] == kind][1:]
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(name="stone"), blocks=("stone",),
                           sections=trimmed + keep)
            self.assertEqual(count, len([row for row in full if row.split("\t")[0] == kind]))

    def test_parser_rejects_a_missing_registry_table(self):
        with self.assertRaises(SystemExit):
            parse_rows(behaviour_row(name="stone"), blocks=("stone",), sections=[])

    def test_parser_rejects_a_repeated_or_malformed_table_row(self):
        # A repeated member and a row without the namespace are both broken rows.
        basalt = ["BC\t" + name for name in BASALT_CANNOT_PLACE_ON]
        duplicated = [basalt[0].replace("minecraft:lava", "minecraft:bedrock")] + basalt[1:]
        for rows in (
                basalt + [basalt[0]],                        # an eleventh, repeated row
                duplicated,                                  # ten rows with a repeat
                [basalt[0].replace("minecraft:", "")] + basalt[1:],   # no namespace
                [basalt[0] + "\textra"] + basalt[1:],        # a third field
                ["BR\tminecraft:cobblestone\tblackstone"] + [row for row in section_rows()
                                                             if row.split("\t")[0] != "BR"],
        ):
            sections = rows + [row for row in section_rows() if row.split("\t")[0] not in
                               {item.split("\t")[0] for item in rows}]
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(name="stone"), blocks=("stone",), sections=sections)

    def test_parser_rejects_a_name_list_entry_that_is_not_a_serialized_name(self):
        for kind, bad in (("BBC", "Pink"), ("BBC", "light blue"), ("CF", "BLACK"),
                          ("CF", "minecraft:black"), ("BBC", "")):
            sections = [f"{kind}\t{bad}"] + [row for row in section_rows()
                                             if row.split("\t")[0] != kind]
            with self.assertRaises(SystemExit):
                parse_rows(behaviour_row(name="stone"), blocks=("stone",), sections=sections)

    def test_parser_rejects_an_unknown_row_kind(self):
        with self.assertRaises(SystemExit):
            parse_rows("\t".join(["Z", "stone", "1"]), sections=section_rows(),
                       blocks=("stone",))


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
