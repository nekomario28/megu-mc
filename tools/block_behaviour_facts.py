#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Export the pinned 1.21.1 per-block and per-item behaviour facts.

    block_behaviour_facts.py --write [--jar PATH]
    block_behaviour_facts.py --verify [--allow-missing-oracle]
    block_behaviour_facts.py --dump SECTION

`--write` produces the artifact `assets/block_behaviour_facts_1211.json` (a local
generator output that `.gitignore` keeps out of the index, exactly like every other
`assets/**/*_1211*` table) and `tools/block_behaviour_facts.pin.json`, the tracked
digest manifest with no content in it. Production Rust reads the artifact at runtime
through `src/datapack.rs`; it never carries a copy of the facts.

The facts, and the vanilla object each one is read from by
`tools/block-behaviour-facts-oracle/BlockBehaviourFactsOracle.java`:

  pushReaction       BlockBehaviour.BlockStateBase.pushReaction, the field
                     BlockStateBase.getPistonPushReaction() returns
  instrument         BlockBehaviour.BlockStateBase.instrument, the field
                     BlockStateBase.instrument() returns (HARP when never set)
  blockEntityType    the BlockEntityType whose validBlocks set lists the block
  containerSlots     Container.getContainerSize() of the block entity that type creates,
                     or 0 when it is not a Container
  friction           BlockBehaviour.getFriction(), the value
                     BlockBehaviour.Properties.friction(...) sets and Entity.move reads as the
                     ground friction (0.6 when the block never sets one)
  openSound          the `BlockSetType`/`WoodType` sound event a DoorBlock/TrapDoorBlock/
  closeSound         FenceGateBlock neighborChanged plays when its OPEN flips (null for
                     every other block)
  redstoneComponent  BlockStateBase.isSignalSource() (vanilla's own "this state emits a
                     redstone signal"), or membership of a redstone device class resolved as
                     the nearest common ancestor of the family's witness blocks (door,
                     trapdoor, fence gate, piston, rail, bulb, hopper, dispenser/dropper,
                     crafter, note block, TNT, lamp, bell, tripwire, structure block, command
                     blocks, big dripleaf). A container a comparator can read but nothing
                     else reacts to (chest, barrel, furnace, ...) is not a device.
  suspiciousStewEffects
                     SuspiciousEffectHolder.getSuspiciousEffects(): the
                     `SuspiciousStewEffects` the suspicious-stew recipe copies into the bowl,
                     each entry as the MobEffect's registry id and its duration in game ticks
                     (null for a block that is not a holder)
  walkPathLand       BlockStateBase.isPathfindable(PathComputationType.LAND), the predicate
                     WalkNodeEvaluator.getPathTypeFromState asks last (false answers BLOCKED,
                     true answers OPEN or WATER). Read for all 26,684 states and folded into
                     the smallest rule that reproduces every state of the block: a constant,
                     the boolean property the answer follows (doors, trapdoors and gates
                     answer their `open`), or an integer threshold (snow answers
                     `layers < 5`)
  placementFacing    Block.getStateForPlacement(BlockPlaceContext), classified by probing the
                     block's own class with a fixed horizontal direction over all six clicked
                     faces: opposite_horizontal, horizontal, right_horizontal,
                     left_horizontal, clicked_face, vertical_up, vertical_down,
                     fixed_<direction>, probe_dependent, or none (null for a block whose
                     default state carries no `facing` property)
  canBeReplaced      BlockStateBase.canBeReplaced(), the predicate a placement asks before it
                     overwrites a cell: air, the three air kinds, the fluids, both grasses, ferns,
                     the seagrasses, fire, snow, vines, glow lichen, the light block,
                     structure_void, the roots and the sprouts. The same for every state.
  isFallingBlock     membership of vanilla's falling-block class, resolved as the nearest common
                     ancestor of the registered blocks that fall when unsupported: sand, red sand,
                     gravel, the three anvils, the 16 concrete powders and the dragon egg.
                     Suspicious sand and suspicious gravel are brushable blocks and do not fall.
  isRedstoneConductor
                     BlockStateBase.isRedstoneConductor(EmptyBlockGetter.INSTANCE, origin) on the
                     default state: the full cube a signal crosses, which glass, tinted glass,
                     glowstone, a sea lantern, ice, TNT, a piston, a beacon and an observer are not
  isSolidRender      BlockStateBase.isSolidRender(EmptyBlockGetter.INSTANCE, origin) on the
                     default state: the solid full-cube renderer, which glass, chain, a lantern, a
                     ladder, a hopper, a cauldron, an anvil, a conduit, a lily pad, bamboo, a
                     sea pickle and scaffolding are not
  isSuffocating      BlockStateBase.isSuffocating(EmptyBlockGetter.INSTANCE, origin) on the
                     default state: the block an entity suffocates inside
  fireOdds           FireBlock.getIgniteOdds/getBurnOdds for the default state, i.e. the pair
                     FireBlock.setFlammable installed: TNT [15, 100], planks [5, 20], wool
                     [30, 60], short grass [60, 100], coal block [5, 5]. Null when the block
                     never ignites and never burns.
  nutrition          FoodProperties.nutrition() from the item's DataComponents.FOOD
  saturation         FoodProperties.saturation(), already nutrition * modifier * 2
  composterChance    ComposterBlock.COMPOSTABLES' value for the item
  burnTicks          AbstractFurnaceBlockEntity.getFuel()'s value for the item
  blocksMotion       BlockStateBase.blocksMotion(): `isSolid()` minus cobweb and bamboo sapling,
                     read off the default state and carried as one boolean per block (its states
                     agree on every block, which the oracle checks)
  shapeCheckBlock    membership of StructurePiece.SHAPE_CHECK_BLOCKS: the eleven blocks a
                     structure piece re-asks its shape for after placing
  overridesUpdateShape
                     whether the block's own class (or a class between it and BlockBehaviour)
                     declares BlockBehaviour.updateShape, i.e. whether a neighbour change can
                     re-ask its shape at all
  randomizableContainer
                     whether the block's block entity implements RandomizableContainer, the
                     interface that carries a loot table (decorated_pot implements it without
                     extending RandomizableContainerBlockEntity)
  legacyIronGolemFloorBlocked
                     SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn negated, with the cell above
                     fixed to air's default state (what the caller's spawn loop passes): vanilla's
                     refusal to put a village-summoned golem on the block

Four registry-wide tables are emitted as their own sections, because they are not per-block
columns:

  basalt_columns_cannot_place_on
                     BasaltColumnsFeature's ten cannot-place-on blocks, in jar order
  blackstone_replacements
                     BlackstoneReplacementStructureProcessor.INSTANCE's twenty-three
                     `minecraft:<from>` -> `minecraft:<to>` block swaps
  boss_bar_colors    BossEvent.BossBarColor's seven serialized names in ordinal order (the packet
                     carries the ordinal)
  chat_formattings   ChatFormatting's twenty-two serialized names in ordinal order

The state predicates, the fire odds and the two predicates added with version 8 are read off the
default state and carried as one value per block. That is exact for every block whose states
agree, which is all of them except the shapes whose answer follows a state property: a slab's
`type=double` half and a piston's `extended` head decide the three shape predicates, and snow's
`layers` decide its render solidity. The oracle pins those three families and additionally proves
that `blocksMotion` and `legacyIronGolemFloorBlocked` answer the same for every state of every
block, so those two need no per-state variant; the extractor's tests pin the families again, so a
consumer that needs the per-state answer knows exactly where the block-level one is not enough.

Blocks are emitted in `assets/blocks_1211.json` order, so the artifact shares the
block-registry numbering every other `*_1211` table uses. Items are emitted in
`Item.getId` order, which is the protocol item registry order; the extractor checks
that order against the tracked `proto/src/data_v767.rs` `V767_ITEMS` table, so a
drifted item id fails the export instead of writing a plausible table.

The oracle reflection reads the jar's live registries; the obfuscated class names it
spells (`dfy`, `dtb$a`, `dqj`, `bqk`, `jz`, `lt`, `cul`, `kq`, `cpr`, `dhj`, `dpv`, `dob`,
`cxw`, `ept`, `cye`, `jd`, `ji`, `exc`, `ewy`, `dwy`, `dcc`, `dcl` and `aqu`) are the pinned
mappings' names for Block, BlockStateBase, BlockEntityType, Container, Registry,
BuiltInRegistries, Item, DataComponents, FoodProperties, ComposterBlock,
AbstractFurnaceBlockEntity, SuspiciousEffectHolder, SuspiciousStewEffects, PathComputationType,
BlockPlaceContext, BlockPos, Direction, Vec3, BlockHitResult, DimensionType, BlockGetter,
EmptyBlockGetter and ServerLevel, and the oracle asserts named anchors per column so a wrong
name fails the run.

Exit status: 0 match, 1 mismatch, 2 invalid input (including a missing oracle input,
which is never reported as a pass).
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

from vanilla_java import DEFAULT_JAR, pinned_runtime, run_probe

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/block_behaviour_facts_1211.json"
PIN = ROOT / "tools/block_behaviour_facts.pin.json"
BLOCKS = ROOT / "assets/blocks_1211.json"
PROTO = ROOT / "proto/src/data_v767.rs"
ORACLE = ROOT / "tools/block-behaviour-facts-oracle/BlockBehaviourFactsOracle.java"
MAIN = "dev.megu.tools.BlockBehaviourFactsOracle"
EXTRACTOR = "tools/block_behaviour_facts.py"
# 2: the block rows carry `friction`. 3: the block rows carry `openSound`/`closeSound`
# (the `BlockSetType`/`WoodType` powerable sounds). 4: `openSound`/`closeSound` also cover
# `ButtonBlock`, `BasePressurePlateBlock` (`BlockSetType` click on/off), and container
# blocks (`ChestBlock`, `EnderChestBlock`, `BarrelBlock`, `ShulkerBoxBlock`). 5: the block
# rows carry `redstoneComponent` (`BlockStateBase.isSignalSource()` plus redstone device
# class membership). 6: the block rows carry `suspiciousStewEffects`
# (`SuspiciousEffectHolder.getSuspiciousEffects()`), `walkPathLand`
# (`BlockStateBase.isPathfindable(LAND)` folded into one rule per block) and
# `placementFacing` (`Block.getStateForPlacement` classified against the context inputs). 7: the
# block rows carry `canBeReplaced` (`BlockStateBase.canBeReplaced()`), `isFallingBlock`
# (membership of vanilla's falling-block class), `isRedstoneConductor`, `isSolidRender` and
# `isSuffocating` (`BlockStateBase.*` against `EmptyBlockGetter.INSTANCE` on the default state)
# and `fireOdds` (`FireBlock.getIgniteOdds`/`getBurnOdds` for the default state). 8: the block
# rows carry `blocksMotion` (`BlockStateBase.blocksMotion()`), `shapeCheckBlock` (membership of
# `StructurePiece.SHAPE_CHECK_BLOCKS`), `overridesUpdateShape` (whether the block's own class
# declares `BlockBehaviour.updateShape`), `randomizableContainer` (whether its block entity
# implements `RandomizableContainer`) and `legacyIronGolemFloorBlocked`
# (`SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn` negated), and the artifact carries four
# registry-wide sections (`basalt_columns_cannot_place_on`, `blackstone_replacements`,
# `boss_bar_colors`, `chat_formattings`).
# The artifact `format` stays 1 because the columns are additive and a reader may omit them;
# the extractor version moves so a stale artifact that predates a column is distinguishable
# from a current one.
EXTRACTOR_VERSION = 8
FORMAT = 1
MINECRAFT = "1.21.1"
PREFIX = "minecraft:"
BLOCK_COUNT = 1060
ITEM_COUNT = 1333
PUSH_REACTIONS = ("normal", "destroy", "block", "ignore", "push_only")
INSTRUMENTS = (
    "harp", "basedrum", "snare", "hat", "bass", "flute", "bell", "guitar", "chime",
    "xylophone", "iron_xylophone", "cow_bell", "didgeridoo", "bit", "banjo", "pling",
    "zombie", "skeleton", "creeper", "dragon", "wither_skeleton", "piglin", "custom_head",
)
# `BlockBehaviour.Properties.friction` is a multiplier on the block's horizontal velocity,
# so the pinned jar answers inside `0.0 .. 1.0`; the anchor test lives in the oracle, this
# is only the range a row may carry.
FRICTION_RANGE = (0.0, 1.0)
# `SuspiciousStewEffects.Entry.duration()` is a tick count; the pinned flowers answer 7..240.
STEW_DURATION_RANGE = (1, 100_000)
# The `walkPathLand` rule vocabulary: one constant, one boolean property (`open`) and one
# integer threshold (`layers < 5`). The oracle fails if a block needs a fourth shape.
LAND_RULES = ("constant", "property", "below")
# `DirectionProperty` values a rule may name; the oracle discovers the property itself.
LAND_BELOW_RANGE = (0, 16)
# The `placementFacing` vocabulary. `fixed_<direction>` is one absolute direction whatever
# the context; the oracle's anchors pin which block answers which token.
PLACEMENT_FACINGS = (
    "opposite_horizontal", "horizontal", "right_horizontal", "left_horizontal",
    "clicked_face", "vertical_up", "vertical_down", "probe_dependent", "none",
)
PLACEMENT_FIXED = "fixed_"
# `FireBlock.getIgniteOdds`/`getBurnOdds` answer the constants `FireBlock.bootStrap` installs
# (`IGNITE_INSTANT` 1,000 down to 5, `BURN_INSTANT` 100 down to 5). The pinned jar's whole table
# answers 5..60 ignite and 5..100 burn; this is only the range a row may carry, and a row whose
# pair is `0,0` is rejected because `-` is the one encoding for "never flammable".
FIRE_ODDS_RANGE = (0, 1000)
# The four new name lists. Each count is the jar's own; a row count that drifts means the
# extractor read a different table, not that the version changed.
BASALT_CANNOT_PLACE_ON_COUNT = 10
BLACKSTONE_REPLACEMENTS_COUNT = 23
BOSS_BAR_COLORS_COUNT = 7
CHAT_FORMATTINGS_COUNT = 22
# `boss_bar_colors` and `chat_formattings` are serialized names: lowercase, no namespace. A row
# carrying anything else is a broken row rather than a name the packet cannot carry.
SERIALIZED_NAME = re.compile(r"[a-z0-9_]+")
# `basalt_columns_cannot_place_on` and `blackstone_replacements` carry registry ids.
BLOCK_ID = re.compile(r"minecraft:[a-z0-9_/]+")
DERIVATION = {
    "bytecode": (
        "tools/block_behaviour_facts.py runs BlockBehaviourFactsOracle against the pinned "
        "server jar's live registries: Block.BLOCK_STATE_REGISTRY for the state fields, "
        "BlockBehaviour.getFriction() for the friction column, "
        "BlockStateBase.isSignalSource() plus the vanilla redstone device classes (the "
        "nearest common ancestor of each family's registered witness blocks) for "
        "redstoneComponent, "
        "SuspiciousEffectHolder.getSuspiciousEffects() with each entry's MobEffect resolved "
        "through BuiltInRegistries.MOB_EFFECT for suspiciousStewEffects, "
        "BlockStateBase.isPathfindable(PathComputationType.LAND) over every state, folded "
        "into the smallest rule that reproduces them, for walkPathLand, "
        "Block.getStateForPlacement(BlockPlaceContext) over three horizontal directions and "
        "six clicked faces for placementFacing, "
        "the default state's BlockStateBase.canBeReplaced(), isRedstoneConductor, "
        "isSolidRender and isSuffocating against EmptyBlockGetter.INSTANCE for those four "
        "columns, "
        "vanilla's falling-block class (the nearest common ancestor of sand, red sand, gravel, "
        "the three anvils, the concrete powders and the dragon egg) for isFallingBlock, "
        "FireBlock.getIgniteOdds and getBurnOdds for fireOdds, "
        "the DoorBlock/TrapDoorBlock/ButtonBlock/BasePressurePlateBlock BlockSetType, "
        "FenceGateBlock WoodType, and container block SoundEvents for openSound/closeSound, "
        "BuiltInRegistries.BLOCK_ENTITY_TYPE validBlocks plus Container.getContainerSize() on "
        "the type's own block entity for the container columns, and "
        "BuiltInRegistries.ITEM's DataComponents.FOOD / ComposterBlock.COMPOSTABLES / "
        "AbstractFurnaceBlockEntity.getFuel() for the item columns, "
        "BlockStateBase.blocksMotion() resolved by its answers (a cobweb and a bamboo sapling are "
        "solid without blocking motion) for blocksMotion, "
        "StructurePiece.SHAPE_CHECK_BLOCKS for shapeCheckBlock, "
        "the declaring class of BlockBehaviour.updateShape along each block's class hierarchy for "
        "overridesUpdateShape, "
        "the interface every loot-carrying container's block entity implements and no plain "
        "container's does for randomizableContainer, "
        "SpawnUtil.Strategy.LEGACY_IRON_GOLEM.canSpawnOn with the cell above fixed to air for "
        "legacyIronGolemFloorBlocked, "
        "BasaltColumnsFeature's cannot-place-on list for basalt_columns_cannot_place_on, "
        "BlackstoneReplacementStructureProcessor.INSTANCE's map for blackstone_replacements, and "
        "BossEvent.BossBarColor's and ChatFormatting's serialized names in ordinal order for the "
        "two name lists"
    ),
    "resource": (
        "assets/blocks_1211.json supplies the block order and proto/src/data_v767.rs "
        "V767_ITEMS the item order; the extractor fails when the jar registries and those "
        "orders disagree"
    ),
}
PIN_NOTE = (
    "Digests only: the generated artifact itself is a local output that .gitignore keeps out "
    "of the index, the same as every other assets/**/*_1211* table. "
    "tools/block_behaviour_facts.py --verify regenerates from the pinned jar and fails when "
    "either the artifact or this manifest no longer matches the generator."
)


def fail(message):
    raise SystemExit(f"block behaviour facts: {message}")


def read_blocks(path=None):
    path = BLOCKS if path is None else Path(path)
    raw = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(raw, list) or len(raw) != BLOCK_COUNT:
        fail(f"{path.name} must carry {BLOCK_COUNT} blocks")
    names = []
    for entry in raw:
        name = entry.get("name") if isinstance(entry, dict) else None
        if not isinstance(name, str) or not name:
            fail(f"{path.name} carries a block without a name")
        names.append(name)
    if len(set(names)) != len(names):
        fail(f"{path.name} repeats a block name")
    return names


def read_proto_items(path=None):
    path = PROTO if path is None else Path(path)
    source = path.read_text(encoding="utf-8")
    start = source.find("V767_ITEMS:")
    if start < 0:
        fail(f"{path.name} has no V767_ITEMS table")
    start = source.find("[", start)
    end = source.find("];", start)
    if start < 0 or end < 0:
        fail(f"{path.name} V767_ITEMS table is unterminated")
    names = re.findall(r'"([^"]+)"', source[start:end])
    if len(names) != ITEM_COUNT:
        fail(f"{path.name} V767_ITEMS has {len(names)} names, expected {ITEM_COUNT}")
    return [name.removeprefix(PREFIX) for name in names]


def parse_stew_effects(name, text):
    """`SuspiciousEffectHolder.getSuspiciousEffects()`: `-`, or `effect=ticks` entries."""
    if text == "-":
        return None
    entries = []
    for part in text.split(";"):
        effect, _, duration = part.partition("=")
        if not effect or not re.fullmatch(r"[a-z0-9_]+", effect):
            fail(f"{name}: invalid suspiciousStewEffects entry {part}")
        if not duration.isdigit():
            fail(f"{name}: suspiciousStewEffects duration {duration} is not a tick count")
        ticks = int(duration)
        if not STEW_DURATION_RANGE[0] <= ticks <= STEW_DURATION_RANGE[1]:
            fail(f"{name}: suspiciousStewEffects duration {ticks} outside {STEW_DURATION_RANGE}")
        entries.append({"effect": effect, "duration": ticks})
    if len({entry["effect"] for entry in entries}) != len(entries):
        fail(f"{name}: suspiciousStewEffects repeats an effect")
    return entries


def parse_walk_path_land(name, text):
    """The folded `isPathfindable(LAND)` rule: a constant, a property, or a threshold."""
    if text.startswith("="):
        value = text[1:]
        if value not in ("true", "false"):
            fail(f"{name}: invalid walkPathLand constant {text}")
        return {"rule": "constant", "value": value == "true"}
    if "=" in text:
        prop, _, value = text.partition("=")
        if value != "true" or not re.fullmatch(r"[a-z0-9_]+", prop):
            fail(f"{name}: invalid walkPathLand property rule {text}")
        return {"rule": "property", "property": prop}
    prop, separator, below = text.partition("<")
    if not separator or not re.fullmatch(r"[a-z0-9_]+", prop) or not below.isdigit():
        fail(f"{name}: invalid walkPathLand threshold rule {text}")
    bound = int(below)
    if not LAND_BELOW_RANGE[0] <= bound <= LAND_BELOW_RANGE[1]:
        fail(f"{name}: walkPathLand threshold {bound} outside {LAND_BELOW_RANGE}")
    return {"rule": "below", "property": prop, "below": bound}


def parse_placement_facing(name, text):
    """`Block.getStateForPlacement`'s facing formula, or `None` for a block without FACING."""
    if text == "-":
        return None
    if text in PLACEMENT_FACINGS:
        return text
    if text.startswith(PLACEMENT_FIXED) and text[len(PLACEMENT_FIXED):] in (
            "north", "south", "east", "west", "up", "down"):
        return text
    fail(f"{name}: invalid placementFacing {text}")


def parse_flag(name, label, text):
    """One `true`/`false` predicate column; anything else is a broken row, never a default."""
    if text not in ("true", "false"):
        fail(f"{name}: unexpected {label} {text}")
    return text == "true"


def parse_fire_odds(name, text):
    """`FireBlock`'s (ignite, burn) pair for the default state: `-`, or `ignite,burn`."""
    if text == "-":
        return None
    ignite, separator, burn = text.partition(",")
    if not separator or not ignite.isdigit() or not burn.isdigit():
        fail(f"{name}: invalid fireOdds {text}")
    odds = [int(ignite), int(burn)]
    if odds == [0, 0]:
        fail(f"{name}: fireOdds 0,0 is written as -")
    for value in odds:
        if not FIRE_ODDS_RANGE[0] <= value <= FIRE_ODDS_RANGE[1]:
            fail(f"{name}: fireOdds {value} outside {FIRE_ODDS_RANGE}")
    return odds


def parse(rows, blocks, proto_items):
    """Turn the oracle's TSV into the artifact's two sections plus the four tables."""
    by_block = {}
    items = []
    basalt_cannot_place_on = []
    blackstone_replacements = {}
    boss_bar_colors = []
    chat_formattings = []
    for row in rows.splitlines():
        fields = row.split("\t")
        if fields[0] == "B":
            if len(fields) != 24:
                fail("invalid block row: " + row)
            (_, name, push, instrument, entity_type, slots, friction,
             open_sound, close_sound, redstone, stew, walk_land, placement,
             replaceable, falling, conductor, solid, suffocating, odds,
             blocks_motion, shape_check, update_shape, randomizable, golem) = fields
            if name in by_block:
                fail("duplicate block row: " + name)
            if push.lower() not in PUSH_REACTIONS:
                fail(f"{name}: unexpected pushReaction {push}")
            if instrument.lower() not in INSTRUMENTS:
                fail(f"{name}: unexpected instrument {instrument}")
            if not (slots.isdigit() and int(slots) <= 64):
                fail(f"{name}: invalid containerSlots {slots}")
            try:
                block_friction = float(friction)
            except ValueError:
                fail(f"{name}: invalid friction {friction}")
            if not FRICTION_RANGE[0] <= block_friction <= FRICTION_RANGE[1]:
                fail(f"{name}: friction {friction} outside {FRICTION_RANGE}")
            if (open_sound == "-") != (close_sound == "-"):
                fail(f"{name}: only one of openSound/closeSound")
            for label, sound in (("openSound", open_sound), ("closeSound", close_sound)):
                if sound != "-" and not sound.startswith("block."):
                    fail(f"{name}: unexpected {label} {sound}")
            if redstone not in ("true", "false"):
                fail(f"{name}: unexpected redstoneComponent {redstone}")
            by_block[name] = {
                "name": name,
                "pushReaction": push.lower(),
                "instrument": instrument.lower(),
                "blockEntityType": None if entity_type == "-" else entity_type,
                "containerSlots": int(slots),
                "friction": block_friction,
                "openSound": None if open_sound == "-" else open_sound,
                "closeSound": None if close_sound == "-" else close_sound,
                "redstoneComponent": redstone == "true",
                "suspiciousStewEffects": parse_stew_effects(name, stew),
                "walkPathLand": parse_walk_path_land(name, walk_land),
                "placementFacing": parse_placement_facing(name, placement),
                "canBeReplaced": parse_flag(name, "canBeReplaced", replaceable),
                "isFallingBlock": parse_flag(name, "isFallingBlock", falling),
                "isRedstoneConductor": parse_flag(name, "isRedstoneConductor", conductor),
                "isSolidRender": parse_flag(name, "isSolidRender", solid),
                "isSuffocating": parse_flag(name, "isSuffocating", suffocating),
                "fireOdds": parse_fire_odds(name, odds),
                "blocksMotion": parse_flag(name, "blocksMotion", blocks_motion),
                "shapeCheckBlock": parse_flag(name, "shapeCheckBlock", shape_check),
                "overridesUpdateShape": parse_flag(name, "overridesUpdateShape", update_shape),
                "randomizableContainer": parse_flag(name, "randomizableContainer", randomizable),
                "legacyIronGolemFloorBlocked": parse_flag(name, "legacyIronGolemFloorBlocked",
                                                          golem),
            }
        elif fields[0] == "I":
            if len(fields) != 7:
                fail("invalid item row: " + row)
            _, item_id, name, nutrition, saturation, composter, burn = fields
            if int(item_id) != len(items):
                fail(f"item {name} has out-of-order id {item_id}")
            items.append({
                "name": name,
                # A non-food row carries zeros: `FoodProperties` has no "absent" answer
                # once the item has no `food` component, and 0 nutrition is exactly
                # what the consumers test for.
                "nutrition": 0 if nutrition == "-" else int(nutrition),
                "saturation": 0.0 if saturation == "-" else float(saturation),
                "composterChance": None if composter == "-" else float(composter),
                "burnTicks": 0 if burn == "-" else int(burn),
            })
        elif fields[0] == "BC":
            if len(fields) != 2 or not BLOCK_ID.fullmatch(fields[1]):
                fail("invalid basalt cannot-place-on row: " + row)
            if fields[1] in basalt_cannot_place_on:
                fail("basalt cannot-place-on repeats " + fields[1])
            basalt_cannot_place_on.append(fields[1])
        elif fields[0] == "BR":
            if len(fields) != 3 or not all(BLOCK_ID.fullmatch(value) for value in fields[1:]):
                fail("invalid blackstone replacement row: " + row)
            if fields[1] in blackstone_replacements:
                fail("blackstone replacement repeats " + fields[1])
            blackstone_replacements[fields[1]] = fields[2]
        elif fields[0] == "BBC":
            if len(fields) != 2 or not SERIALIZED_NAME.fullmatch(fields[1]):
                fail("invalid boss bar colour row: " + row)
            if fields[1] in boss_bar_colors:
                fail("boss bar colours repeat " + fields[1])
            boss_bar_colors.append(fields[1])
        elif fields[0] == "CF":
            if len(fields) != 2 or not SERIALIZED_NAME.fullmatch(fields[1]):
                fail("invalid chat formatting row: " + row)
            if fields[1] in chat_formattings:
                fail("chat formattings repeat " + fields[1])
            chat_formattings.append(fields[1])
        else:
            fail("unknown row kind: " + row)
    invented = sorted(set(by_block) - set(blocks))
    missing = sorted(set(blocks) - set(by_block))
    if invented or missing:
        fail(f"block set differs from {BLOCKS.name}: "
             f"invented={invented[:4]} missing={missing[:4]}")
    if [item["name"] for item in items] != proto_items:
        at = next((i for i, (a, b) in enumerate(zip(items, proto_items))
                   if a["name"] != b) if len(items) == len(proto_items) else None)
        fail(f"item order differs from {PROTO.name} V767_ITEMS"
             + (f" at id {at}: {items[at]['name']!r} vs {proto_items[at]!r}"
                if at is not None else ""))
    # The four tables are present exactly once each and complete: a row count that differs means
    # the oracle read a different table, so it is a hard failure and not a quietly shorter list.
    for label, found, expected in (
            ("basalt_columns_cannot_place_on", len(basalt_cannot_place_on),
             BASALT_CANNOT_PLACE_ON_COUNT),
            ("blackstone_replacements", len(blackstone_replacements),
             BLACKSTONE_REPLACEMENTS_COUNT),
            ("boss_bar_colors", len(boss_bar_colors), BOSS_BAR_COLORS_COUNT),
            ("chat_formattings", len(chat_formattings), CHAT_FORMATTINGS_COUNT)):
        if found != expected:
            fail(f"{label} carries {found} rows, expected {expected}")
    return {
        "blocks": [by_block[block] for block in blocks],
        "items": items,
        "basalt_columns_cannot_place_on": basalt_cannot_place_on,
        "blackstone_replacements": blackstone_replacements,
        "boss_bar_colors": boss_bar_colors,
        "chat_formattings": chat_formattings,
    }


def render(facts, jar_sha1):
    artifact = {
        "format": FORMAT,
        "extractor_version": EXTRACTOR_VERSION,
        "generated_by": EXTRACTOR,
        "minecraft": MINECRAFT,
        "jar_sha1": jar_sha1,
        "derivation": DERIVATION,
        "blocks": facts["blocks"],
        "items": facts["items"],
        "basalt_columns_cannot_place_on": facts["basalt_columns_cannot_place_on"],
        "blackstone_replacements": facts["blackstone_replacements"],
        "boss_bar_colors": facts["boss_bar_colors"],
        "chat_formattings": facts["chat_formattings"],
    }
    return json.dumps(artifact, indent=1, ensure_ascii=False) + "\n"


def collect(work, classpath, blocks, proto_items, jar_sha1, oracle=None):
    """Run the oracle in an already-open pinned runtime and render the artifact.

    Split out so the installer's `export_block_registry_assets.py` can reuse the
    one extraction step with the runtime it already opened, instead of unpacking
    the jar a second time. The caller supplies the block-name list (its order is
    the artifact's block numbering) and the protocol item order.
    """
    rows = work / "block-behaviour-facts.tsv"
    run_probe(work, classpath, ORACLE if oracle is None else oracle, MAIN, rows)
    facts = parse(rows.read_text(encoding="utf-8"), blocks, proto_items)
    return render(facts, jar_sha1).encode("utf-8")


def generate(jar, blocks_path=None, proto_path=None):
    if not ORACLE.is_file():
        fail(f"missing oracle {ORACLE}")
    payload = Path(jar).read_bytes()
    jar_sha1 = hashlib.sha1(payload).hexdigest()
    blocks = read_blocks(blocks_path)
    proto_items = read_proto_items(proto_path)
    with pinned_runtime(Path(jar)) as (work, classpath, _):
        data = collect(work, classpath, blocks, proto_items, jar_sha1)
    return data, jar_sha1


def manifest(data, jar_sha1):
    return json.dumps({
        "artifact": ASSET.relative_to(ROOT).as_posix(),
        "artifact_bytes": len(data),
        "artifact_sha256": hashlib.sha256(data).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": FORMAT,
        "jar_sha1": jar_sha1,
        "minecraft": MINECRAFT,
        "note": PIN_NOTE,
    }, indent=2) + "\n"


def verify(jar, allow_missing):
    try:
        data, jar_sha1 = generate(jar)
    except (OSError, ValueError) as error:
        if allow_missing and isinstance(error, FileNotFoundError):
            print(f"block behaviour facts: no pinned jar ({error}); skipped")
            return 0
        fail(str(error))
    pin = json.loads(PIN.read_text(encoding="utf-8")) if PIN.is_file() else None
    expected = manifest(data, jar_sha1)
    problems = []
    if pin is None:
        problems.append(f"missing {PIN.relative_to(ROOT).as_posix()}")
    else:
        for key, value in json.loads(expected).items():
            if pin.get(key) != value:
                problems.append(f"{key}: pin {pin.get(key)!r} != generated {value!r}")
    if ASSET.is_file():
        current = ASSET.read_bytes()
        if current != data:
            problems.append(f"{ASSET.name} differs from the pinned classes")
    if problems:
        for problem in problems:
            print(f"block behaviour facts: FAIL {problem}", file=sys.stderr)
        return 1
    print(f"block behaviour facts: {json.loads(expected)['artifact_bytes']} bytes match")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true")
    mode.add_argument("--verify", action="store_true")
    mode.add_argument("--dump", metavar="SECTION")
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--allow-missing-oracle", action="store_true")
    args = parser.parse_args()
    if args.dump:
        artifact = json.loads(ASSET.read_text(encoding="utf-8"))
        if args.dump not in artifact:
            fail(f"no section {args.dump}")
        print(json.dumps(artifact[args.dump], indent=1))
        return 0
    if args.verify:
        try:
            return verify(args.jar, args.allow_missing_oracle)
        except (OSError, ValueError) as error:
            print(f"block behaviour facts: FAIL {error}", file=sys.stderr)
            return 1
    try:
        data, jar_sha1 = generate(args.jar)
    except (OSError, ValueError) as error:
        print(f"block behaviour facts: FAIL {error}", file=sys.stderr)
        return 1
    ASSET.write_bytes(data)
    PIN.write_text(manifest(data, jar_sha1), encoding="utf-8")
    print(f"block behaviour facts: wrote {ASSET.relative_to(ROOT).as_posix()} "
          f"({len(data)} bytes) and {PIN.relative_to(ROOT).as_posix()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
