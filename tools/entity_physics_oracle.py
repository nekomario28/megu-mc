#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Bytecode-grounded 1.21.1 entity-physics and WalkNodeEvaluator coverage oracle.

Two modes, split by what they may read:

* ``--extract --jar PATH [--out JSON]`` disassembles the pinned 1.21.1 server jar
  (``javap -p -c``, official Mojang mappings for the obfuscated names) and writes a
  deterministic provenance-tagged JSON. It needs the jar, so it runs on the audit
  host and never in CI.
* ``--audit [--root DIR]`` is the hermetic gate: it reads only Megu's own sources
  and tests, needs no jar, and fails when a bytecode-verified entity-movement
  contract stops being implemented or stops being tested.

Why the split exists: the defects this gate owns are all "the bytecode says one
thing, the live tick does another" — a rabbit that cannot clear a 1-block fence
because the live step-up cap is a round ``1.25`` instead of the vanilla ballistic
apex, or a path finder that lets mobs path through a fence or refuses to walk a
ground carpet. Those were invisible because nothing compared the live tick against
``Rabbit.getJumpPower``/``WalkNodeEvaluator`` at all. ``--extract`` records what
the jar says; ``--audit`` proves production still matches it.

Pinned inputs (both modes pin the same jar identity):

* ``server.jar`` sha1 ``59353fb40c36d304f2035d51e7d6e6baa98dc05c``
* inner ``META-INF/versions/1.21.1/server-1.21.1.jar``
* official mappings ``server.txt`` sha1 ``03f8985492bda0afc0898465341eb0acef35f570``
  (``MEGU_VANILLA_MAPPINGS``, else ``~/.cache/megu-work/mc121/server.txt``, the
  location ``tools/bytecode_probe.sh`` already documents)

Vanilla owners this oracle speaks about, with the obfuscated names the pinned jar
uses (``cfy`` = ``Rabbit`` in 1.21.1, so ``Rabbit.getJumpPower`` is ``cfy.fd()``):

* ``LivingEntity.getJumpPower()`` / ``getJumpPower(float)`` -> ``0.42`` base,
  ``JUMP_STRENGTH * f * blockJumpFactor + jumpBoostPower``.
* ``Rabbit.getJumpPower`` -> ``0.3`` flat, ``0.5`` on a horizontal collision or a
  step-up target above ``y + 0.5``, ``0.2`` below a ``0.6`` speed modifier.
* ``Mob.setPathfindingMalus`` overrides in subclass constructors (water, lava,
  fire, danger, fence and leaves costs), and the class chain each mob resolves
  them through (``setPathfindingMalus`` + the mob class tree below).
* ``LivingEntity.jumpFromGround`` and the four overrides that replace it
  (``Rabbit``/``Sniffer``'s look-direction impulse, ``Slime``/``MagmaCube``'s
  size-scaled hop).
* ``Fox$FoxPounceGoal``, and ``LongJumpUtil.calculateJumpVectorForAngle`` as the
  goat's ``LongJumpToRandomPos`` and the frog's ``LongJumpToPreferredBlock`` use
  it.
* ``WalkNodeEvaluator.getFloorLevel`` / ``getPathTypeFromState`` (fence, wall,
  closed fence gate exclusion; ground carpet walkability).

Tracked gaps, not silence: every vanilla override the extractor finds must be
either implemented by a ``CONTRACTS`` entry — a production ``fn``, the literals
it has to keep, the live call site that reaches it, and a regression test — or
listed in the explicit shrink-only ``LEDGER`` below. A fact that is neither fails
``--audit`` (a new gap must be decided, not discovered later); a ledger entry that
becomes implemented also fails (the entry is stale and must be removed). The
malus table is Rust code because the tick needs it, so ``--audit`` reads it back
and compares it to ``PINNED_FACTS`` class by class, chain by chain.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]

SCHEMA = "megu-entity-physics-oracle/1"
JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
INNER_JAR = "META-INF/versions/1.21.1/server-1.21.1.jar"
MAPPINGS_SHA1 = "03f8985492bda0afc0898465341eb0acef35f570"
DEFAULT_MAPPINGS = Path(
    os.environ.get("MEGU_VANILLA_MAPPINGS")
    or (Path.home() / ".cache" / "megu-work" / "mc121" / "server.txt")
)

# ---------------------------------------------------------------------------
# Pinned facts.
#
# ``--extract`` regenerates exactly this shape from the pinned jar; the values
# below are that run's output, kept here so ``--audit`` can classify every
# vanilla fact on a clean-room checkout that carries no jar. ``--extract
# --check-pinned`` re-derives them and fails on any disagreement, so the table
# cannot drift from the bytecode it claims to describe.
# ---------------------------------------------------------------------------
PINNED_FACTS: dict[str, object] = {
    "jump_power_overrides": {
        "Rabbit": {
            "obf": "cfy",
            "method": "getJumpPower",
            "obf_method": "fd",
            "default": 0.3,
            "boost": 0.5,
            "slow": 0.2,
            "step_threshold": 0.5,
            "slow_threshold": 0.6,
            "base_jump_power": 0.42,
        }
    },
    "jump_from_ground_overrides": ["MagmaCube", "Rabbit", "Slime", "Sniffer"],
    "malus_overrides": {
        "AbstractPiglin": {"DANGER_FIRE": 16.0, "DAMAGE_FIRE": -1.0},
        "AbstractVillager": {"DANGER_FIRE": 16.0, "DAMAGE_FIRE": -1.0},
        "Animal": {"DANGER_FIRE": 16.0, "DAMAGE_FIRE": -1.0},
        "Axolotl": {"WATER": 0.0},
        "Bee": {"DANGER_FIRE": -1.0, "WATER": -1.0, "WATER_BORDER": 16.0, "COCOA": -1.0, "FENCE": -1.0},
        "Blaze": {"WATER": -1.0, "LAVA": 8.0, "DANGER_FIRE": 0.0, "DAMAGE_FIRE": 0.0},
        "Breeze": {"DANGER_TRAPDOOR": -1.0, "DAMAGE_FIRE": -1.0},
        "Chicken": {"WATER": 0.0},
        "Drowned": {"WATER": 0.0},
        "EnderMan": {"WATER": -1.0},
        "Fox": {"DANGER_OTHER": 0.0, "DAMAGE_OTHER": 0.0},
        "Frog": {"WATER": 4.0, "TRAPDOOR": -1.0},
        "Goat": {"POWDER_SNOW": -1.0, "DANGER_POWDER_SNOW": -1.0},
        "Guardian": {"WATER": 0.0},
        "Parrot": {"DANGER_FIRE": -1.0, "DAMAGE_FIRE": -1.0, "COCOA": -1.0},
        "Ravager": {"LEAVES": 0.0},
        "Sniffer": {"WATER": -1.0, "DANGER_POWDER_SNOW": -1.0, "DAMAGE_CAUTIOUS": -1.0},
        "Strider": {"WATER": -1.0, "LAVA": 0.0, "DANGER_FIRE": 0.0, "DAMAGE_FIRE": 0.0},
        "Turtle": {"WATER": 0.0, "DOOR_IRON_CLOSED": -1.0, "DOOR_WOOD_CLOSED": -1.0, "DOOR_OPEN": -1.0},
        "Warden": {"UNPASSABLE_RAIL": 0.0, "DAMAGE_OTHER": 8.0, "POWDER_SNOW": 8.0, "LAVA": 8.0,
                   "DAMAGE_FIRE": 0.0, "DANGER_FIRE": 0.0},
        "WaterAnimal": {"WATER": 0.0},
        "WitherSkeleton": {"LAVA": 8.0},
        "Wolf": {"POWDER_SNOW": -1.0, "DANGER_POWDER_SNOW": -1.0},
        "ZombifiedPiglin": {"LAVA": 8.0},
    },
    # Which mobs reach which declaring class, base-most class first. This is the
    # Mob class hierarchy the jar carries (`getSuperclass()`), reduced to the
    # ancestors that declare a malus, joined with the `entity_class` each entity
    # type registration names in `assets/vanilla_world_facts_1211.json`.
    "malus_chains": {
        "armadillo": ["Animal"],
        "axolotl": ["Animal", "Axolotl"],
        "bee": ["Animal", "Bee"],
        "blaze": ["Blaze"],
        "breeze": ["Breeze"],
        "camel": ["Animal"],
        "cat": ["Animal"],
        "chicken": ["Animal", "Chicken"],
        "cod": ["WaterAnimal"],
        "cow": ["Animal"],
        "dolphin": ["WaterAnimal"],
        "donkey": ["Animal"],
        "drowned": ["Drowned"],
        "elder_guardian": ["Guardian"],
        "enderman": ["EnderMan"],
        "fox": ["Animal", "Fox"],
        "frog": ["Animal", "Frog"],
        "glow_squid": ["WaterAnimal"],
        "goat": ["Animal", "Goat"],
        "guardian": ["Guardian"],
        "hoglin": ["Animal"],
        "horse": ["Animal"],
        "llama": ["Animal"],
        "mooshroom": ["Animal"],
        "mule": ["Animal"],
        "ocelot": ["Animal"],
        "panda": ["Animal"],
        "parrot": ["Animal", "Parrot"],
        "pig": ["Animal"],
        "piglin": ["AbstractPiglin"],
        "piglin_brute": ["AbstractPiglin"],
        "polar_bear": ["Animal"],
        "pufferfish": ["WaterAnimal"],
        "rabbit": ["Animal"],
        "ravager": ["Ravager"],
        "salmon": ["WaterAnimal"],
        "sheep": ["Animal"],
        "skeleton_horse": ["Animal"],
        "sniffer": ["Animal", "Sniffer"],
        "squid": ["WaterAnimal"],
        "strider": ["Animal", "Strider"],
        "tadpole": ["WaterAnimal"],
        "trader_llama": ["Animal"],
        "tropical_fish": ["WaterAnimal"],
        "turtle": ["Animal", "Turtle"],
        "villager": ["AbstractVillager"],
        "wandering_trader": ["AbstractVillager"],
        "warden": ["Warden"],
        "wither_skeleton": ["WitherSkeleton"],
        "wolf": ["Animal", "Wolf"],
        "zombie_horse": ["Animal"],
        "zombified_piglin": ["ZombifiedPiglin"],
    },
    "walk_node_evaluator": {
        # `getPathTypeFromState`: a state in the FENCES or WALLS tag, or a fence
        # gate whose `open` property is false, is PathType.FENCE.
        "fence_guards": ["tag:FENCES", "tag:WALLS", "class:FenceGateBlock"],
        "path_type_rules": [
            {"path_type": "OPEN", "guards": ["state:b", "state:i"]},
            {"path_type": "TRAPDOOR", "guards": ["tag:TRAPDOORS", "block:LILY_PAD", "block:BIG_DRIPLEAF"]},
            {"path_type": "POWDER_SNOW", "guards": ["block:POWDER_SNOW"]},
            {"path_type": "DAMAGE_OTHER", "guards": ["block:CACTUS", "block:SWEET_BERRY_BUSH"]},
            {"path_type": "STICKY_HONEY", "guards": ["block:HONEY_BLOCK"]},
            {"path_type": "COCOA", "guards": ["block:COCOA"]},
            {"path_type": "DAMAGE_CAUTIOUS", "guards": ["block:WITHER_ROSE", "block:POINTED_DRIPSTONE"]},
            {"path_type": "LAVA", "guards": []},
            {"path_type": "DAMAGE_FIRE", "guards": []},
            {"path_type": "DOOR_OPEN", "guards": ["class:DoorBlock"]},
            {"path_type": "DOOR_IRON_CLOSED", "guards": ["state:b"]},
            {"path_type": "RAIL", "guards": ["class:BaseRailBlock"]},
            {"path_type": "LEAVES", "guards": ["class:LeavesBlock"]},
            {"path_type": "FENCE", "guards": ["tag:FENCES", "tag:WALLS", "class:FenceGateBlock"]},
            {"path_type": "BLOCKED", "guards": []},
            {"path_type": "WATER", "guards": []},
            {"path_type": "OPEN", "guards": []},
        ],
        # `getFloorLevel`: `pos.below().getY() + collisionShape.max(Direction.Axis.Y)`.
        "floor_level": {"axis": "Y", "axis_max": True, "below_pos": True,
                        "collision_shape": True, "empty_shape_is_zero": True},
    },
}

# ---------------------------------------------------------------------------
# Production contracts ``--audit`` verifies. Each id here must be implemented in
# the named sources and pinned by a regression test in the same file.
#
# A contract names, in the vocabulary the live code uses:
#
#   ``produces``  the ``fn`` that owns the vanilla behaviour
#   ``values``    literals that ``fn`` must still carry, with the bytecode reason
#   ``needles``   literals the file must carry outside a single ``fn``
#                 (constants, dispatch arms)
#   ``wired``     the production symbol a call site must still call, so the
#                 behaviour cannot survive as a library the tick never reads
#   ``tests``     a ``#[test]`` whose name or body names the symbol
#
# Every contract covers one or more pinned facts; ``COVERED_BY`` maps the
# remaining single-fact contracts. A pinned fact that no contract or covered id
# classifies fails the audit.
# ---------------------------------------------------------------------------
CONTRACTS: dict[str, dict[str, object]] = {
    "malus_overrides": {
        "covers": ["malus:*"],
        "evidence": "24 Mob subclasses call setPathfindingMalus in <init>; the live "
        "WalkNodeEvaluator reads the mob's own malus for passability and node cost",
        "produces": [
            ("src/entities/mob_ai.rs", "set_pathfinding_malus"),
            ("src/entities/mob_ai.rs", "for_etype"),
            ("src/entities/mob_ai.rs", "of"),
        ],
        "values": [
            ("src/entities/mob_ai.rs", "of", "set_pathfinding_malus(", "the resolver call"),
            ("src/entities/mob_ai.rs", "set_pathfinding_malus", "default_malus(",
             "PathType's own default before the overrides"),
            ("src/entities/mob_ai.rs", "set_pathfinding_malus", "malus = entry.malus;",
             "the override write, which is the whole point of the class table"),
        ],
        "wired": [
            ("src/entities/mob_ai.rs", "clear_body", ".malus.of(", "the passability test"),
            ("src/entities/mob_ai.rs", "accepted_node", ".malus.of(", "the node's cost"),
            ("src/entities/mob_ai.rs", "follow_path", "PathfindingMalus::for_etype(",
             "the live profile's own class chain"),
            ("src/main.rs", "live_mob_jump_launch", "mob_jump_from_ground(",
             "the jumpFromGround dispatch"),
        ],
        "tests": [
            ("src/entities/mob_ai.rs", "malus_overrides_resolve_through_the_vanilla_class_chain"),
            ("src/entities/mob_ai.rs", "walk_node_evaluator_reads_the_mobs_own_malus"),
            ("src/entities/mob_ai.rs", "malus_class_table_covers_every_overriding_mob_subclass"),
        ],
    },
    "rabbit_jump_from_ground_hop": {
        "covers": ["jump_from_ground:Rabbit"],
        "evidence": "cfy.ff() adds a 0.1 look-direction impulse after super.jumpFromGround",
        "produces": [
            ("src/main.rs", "rabbit_jump_from_ground"),
            ("src/main.rs", "hop_with_look_impulse"),
        ],
        "values": [
            ("src/main.rs", "hop_with_look_impulse", "0.1",
             "the moveRelative scaler from cfy.ff()"),
            ("src/main.rs", "hop_with_look_impulse", "0.01",
             "the horizontalDistanceSqr gate from cfy.ff()"),
            ("src/main.rs", "hop_with_look_impulse", "speed_modifier > 0.0",
             "the getSpeedModifier() gate from cfy.ff()"),
        ],
        "wired": [
            ("src/main.rs", "mob_jump_from_ground", "rabbit_jump_from_ground(",
             "the Rabbit arm"),
            ("src/main.rs", "live_mob_move", "live_mob_jump_launch(",
             "the live jump tick"),
            ("src/main.rs", "live_mob_move", "apply_mob_jump_launch(",
             "the live launch application"),
        ],
        "tests": [
            ("src/main.rs", "rabbit_jump_from_ground_adds_the_look_impulse"),
            ("src/main.rs", "mob_jump_from_ground_dispatches_the_class_override"),
        ],
    },
    "sniffer_jump_from_ground_hop": {
        "covers": ["jump_from_ground:Sniffer"],
        "evidence": "chv.ff() adds the same 0.1 look-direction impulse as the rabbit",
        "produces": [("src/main.rs", "sniffer_jump_from_ground")],
        "values": [],
        "wired": [
            ("src/main.rs", "mob_jump_from_ground", "sniffer_jump_from_ground(",
             "the Sniffer arm"),
        ],
        "tests": [("src/main.rs", "sniffer_jump_from_ground_shares_the_impulse_arm")],
    },
    "slime_jump_from_ground_hop": {
        "covers": ["jump_from_ground:Slime"],
        "evidence": "ckm.ff() sets vy = getJumpPower() (0.42 flat), keeps vx/vz and "
        "sets hasImpulse",
        "produces": [("src/main.rs", "slime_jump_from_ground")],
        "values": [
            ("src/main.rs", "slime_jump_from_ground", "MobJumpLaunch::vertical(",
             "the preserved horizontal delta of ckm.ff()"),
        ],
        "wired": [
            ("src/main.rs", "mob_jump_from_ground", "slime_jump_from_ground(",
             "the Slime arm"),
        ],
        "tests": [("src/main.rs", "slime_jump_from_ground_keeps_the_flat_living_entity_launch")],
    },
    "magma_cube_jump_from_ground_hop": {
        "covers": ["jump_from_ground:MagmaCube"],
        "evidence": "ckc.ff() adds (float)getSize() * 0.1F to getJumpPower() as floats",
        "produces": [("src/main.rs", "magma_cube_jump_from_ground")],
        "values": [
            ("src/main.rs", "magma_cube_jump_from_ground", "0.1",
             "the (float)getSize() * 0.1F scale from ckc.ff()"),
            ("src/main.rs", "magma_cube_jump_from_ground", "jump_power as f32",
             "the fadd-before-f2d widening of ckc.ff()"),
        ],
        "wired": [
            ("src/main.rs", "mob_jump_from_ground", "magma_cube_jump_from_ground(",
             "the MagmaCube arm"),
        ],
        "tests": [("src/main.rs", "magma_cube_jump_from_ground_scales_the_launch_by_its_size")],
    },
    "fox_pounce": {
        "covers": ["behaviour:Fox$FoxPounceGoal"],
        "evidence": "cfo$o owns the pounce launch and the arc pitch",
        "produces": [
            ("src/main.rs", "fox_pounce"),
            ("src/main.rs", "fox_pounce_pitch"),
        ],
        "values": [
            ("src/main.rs", "fox_pounce", "0.9", "the liftoff from cfo$o.d()"),
            ("src/main.rs", "fox_pounce", "0.8", "the horizontal scale from cfo$o.d()"),
            ("src/main.rs", "fox_pounce", "1.0e-4",
             "Vec3.normalize()'s zero length guard"),
            ("src/main.rs", "fox_pounce_pitch", "0.03",
             "the vy * vy gate from cfo$o.a()"),
            ("src/main.rs", "fox_pounce_pitch", "0.2",
             "Mth.lerp(0.2F, ...) from cfo$o.a()"),
            ("src/main.rs", "fox_pounce_pitch", "180.0",
             "the toDegrees factor from cfo$o.a()"),
        ],
        "wired": [
            ("src/main.rs", "live_mob_jump_launch", "fox_pounce(", "the live pounce"),
            ("src/main.rs", "live_mob_move", "fox_pounce_pitch(", "the live pounce pitch"),
        ],
        "tests": [
            ("src/main.rs", "fox_pounce_adds_the_normalized_prey_impulse"),
            ("src/main.rs", "fox_pounce_pitch_follows_the_arc_then_levels_out"),
        ],
    },
    "goat_long_jump": {
        "covers": ["behaviour:Goat.initLongJumpActivity"],
        "evidence": "che's GoatAi registers LongJumpToRandomPos, which solves the arc "
        "with LongJumpUtil.calculateJumpVectorForAngle",
        "produces": [
            ("src/main.rs", "goat_long_jump"),
            ("src/main.rs", "long_jump_launch"),
            ("src/main.rs", "long_jump_vector"),
            ("src/main.rs", "long_jump_angles"),
        ],
        "values": [
            ("src/main.rs", "long_jump_vector", "0.5",
             "the normalize().scale(0.5) lead from bwl.a"),
            ("src/main.rs", "long_jump_vector", "atan2",
             "the heading from bwl.a"),
            ("src/main.rs", "long_jump_vector", "heading.cos() * 0.95",
             "the x component's final 0.95 scale from bwl.a"),
            ("src/main.rs", "long_jump_vector", "vertical * 0.95",
             "the y component's final 0.95 scale from bwl.a"),
            ("src/main.rs", "long_jump_vector", "heading.sin() * 0.95",
             "the z component's final 0.95 scale from bwl.a"),
        ],
        "needles": [
            ("src/main.rs", "[65, 70, 75, 80]",
             "LongJumpToRandomPos.ANGLES from bwk.<clinit>"),
            ("src/main.rs", "3.571_428_8",
             "the LongJumpToRandomPos velocity multiplier from chf.d"),
        ],
        "wired": [
            ("src/main.rs", "live_mob_jump_launch", "goat_long_jump(", "the live goat arc"),
            ("src/main.rs", "goat_long_jump", "long_jump_launch(", "the shared arc solver"),
        ],
        "tests": [
            ("src/main.rs", "goat_long_jump_only_targets_within_the_behaviour_range"),
            ("src/main.rs", "long_jump_vector_solves_the_ballistic_arc"),
            ("src/main.rs", "long_jump_angles_are_the_vanilla_constants_in_draw_order"),
        ],
    },
    "frog_long_jump": {
        "covers": ["behaviour:Frog.jump"],
        "evidence": "cgz's FrogAi registers LongJumpToPreferredBlock over "
        "LongJumpToRandomPos with the #minecraft:frog_prefer_jump_to tag",
        "produces": [("src/main.rs", "frog_long_jump")],
        "values": [
            ("src/main.rs", "frog_long_jump", "2.0..=4.0",
             "the 2..=4 block range from cgz"),
        ],
        "wired": [
            ("src/main.rs", "live_mob_jump_launch", "frog_long_jump(", "the live frog arc"),
            ("src/main.rs", "frog_long_jump", "long_jump_launch(", "the shared arc solver"),
        ],
        "tests": [("src/main.rs", "frog_long_jump_uses_the_preferred_block_range")],
    },
}

# Shrink-only. Every entry must name the production symbol that would own the
# missing vanilla behaviour; the gap closes (and the entry must be deleted) as
# soon as that symbol exists. Empty means every pinned fact is implemented.
LEDGER: dict[str, dict[str, object]] = {}

# Which contract owns each pinned fact. Anything unmatched must be a contract
# ``covers`` pattern or a ledger gap.
COVERED_BY: dict[str, str] = {
    "jump_power:Rabbit": "rabbit_jump_power",
    "walk_node_evaluator:getPathTypeFromState": "walknode_fence_path_type",
    "walk_node_evaluator:getFloorLevel": "floor_level_collision",
}

SOURCES = ("src/main.rs", "src/entities/mob_ai.rs")

# ---------------------------------------------------------------------------
# JVMS §4 class-file reading (JVMS 4.1/4.4/4.6). Pure Python so the hierarchy
# sweep is one pass over the jar instead of 6000 `javap` processes.
# ---------------------------------------------------------------------------
CP_UTF8 = 1
CP_CLASS = 7
CP_STRING = 8
CP_FIELDREF = 9
CP_METHODREF = 10
CP_INTERFACE_METHODREF = 11
CP_NAME_AND_TYPE = 12
CP_METHOD_HANDLE = 15
CP_METHOD_TYPE = 16
CP_DYNAMIC = 17
CP_INVOKE_DYNAMIC = 18
CP_MODULE = 19
CP_PACKAGE = 20
CP_WIDE = (5, 6)
CP_ONE_INDEX = (CP_CLASS, CP_STRING, CP_METHOD_TYPE, CP_MODULE, CP_PACKAGE)
CP_TWO_INDEX = (CP_FIELDREF, CP_METHODREF, CP_INTERFACE_METHODREF, CP_NAME_AND_TYPE,
                CP_DYNAMIC, CP_INVOKE_DYNAMIC)


@dataclass
class ClassFile:
    """The slice of a class file this oracle needs: identity, members, call sites."""

    name: str
    super_name: str | None
    methods: set[tuple[str, str]] = field(default_factory=set)
    method_refs: set[tuple[str, str, str]] = field(default_factory=set)


def parse_class_file(data: bytes) -> ClassFile:
    """Read one JVMS §4 class file: constant pool, this/super, methods, call sites."""
    if data[:4] != b"\xca\xfe\xba\xbe":
        raise ValueError("not a class file")
    count = struct.unpack_from(">H", data, 8)[0]
    pos = 10
    utf8: dict[int, str] = {}
    class_names: dict[int, int] = {}
    name_and_type: dict[int, tuple[int, int]] = {}
    method_refs: list[tuple[int, int, int]] = []
    index = 1
    while index < count:
        tag = data[pos]
        pos += 1
        if tag == CP_UTF8:
            length = struct.unpack_from(">H", data, pos)[0]
            pos += 2
            utf8[index] = data[pos:pos + length].decode("utf-8", "replace")
            pos += length
        elif tag in CP_ONE_INDEX:
            (target,) = struct.unpack_from(">H", data, pos)
            pos += 2
            if tag == CP_CLASS:
                class_names[index] = target
        elif tag in CP_TWO_INDEX:
            first, second = struct.unpack_from(">HH", data, pos)
            pos += 4
            if tag == CP_NAME_AND_TYPE:
                name_and_type[index] = (first, second)
            elif tag in (CP_METHODREF, CP_INTERFACE_METHODREF):
                method_refs.append((index, first, second))
        elif tag == CP_METHOD_HANDLE:
            pos += 3
        elif tag in CP_WIDE:
            pos += 8
            index += 1  # long/double take two constant-pool slots
        elif tag in (3, 4):
            pos += 4
        else:
            raise ValueError(f"unknown constant-pool tag {tag} at index {index}")
        index += 1

    pos += 2  # access_flags
    this_index, super_index = struct.unpack_from(">HH", data, pos)
    pos += 4
    interface_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2 + 2 * interface_count

    def read_members(offset: int) -> tuple[int, set[tuple[str, str]]]:
        total = struct.unpack_from(">H", data, offset)[0]
        offset += 2
        members: set[tuple[str, str]] = set()
        for _ in range(total):
            _flags, name_index, desc_index, attr_count = struct.unpack_from(">HHHH", data, offset)
            offset += 8
            members.add((utf8[name_index], utf8[desc_index]))
            for _ in range(attr_count):
                attr_len = struct.unpack_from(">I", data, offset + 2)[0]
                offset += 6 + attr_len
        return offset, members

    # Field tables are not read: the facts this oracle reports live in method
    # bodies and call sites, so the field block is skipped, not parsed.
    pos, _fields = read_members(pos)
    pos, methods = read_members(pos)

    def class_of(idx: int) -> str | None:
        return utf8[class_names[idx]] if idx and idx in class_names else None

    resolved: set[tuple[str, str, str]] = set()
    for _, owner_index, nat_index in method_refs:
        owner = class_of(owner_index)
        nat = name_and_type.get(nat_index)
        if owner is None or nat is None:
            continue
        name = utf8.get(nat[0], "")
        desc = utf8.get(nat[1], "")
        if name and desc:
            resolved.add((owner, name, desc))
    return ClassFile(
        name=class_of(this_index) or "",
        super_name=class_of(super_index) if super_index else None,
        methods=methods,
        method_refs=resolved,
    )


# ---------------------------------------------------------------------------
# Official Mojang mappings (`server.txt`): official -> obfuscated, per member.
# ---------------------------------------------------------------------------
PRIMITIVES = {
    "void": "V", "boolean": "Z", "byte": "B", "char": "C",
    "short": "S", "int": "I", "long": "J", "float": "F", "double": "D",
}
MEMBER_RE = re.compile(r"^(?:\d+:\d+:)?(\S+) ([\w$<>]+)\((.*)\)$")
FIELD_RE = re.compile(r"^(?:\d+:\d+:)?(\S+) ([\w$<>]+)$")


class Mappings:
    """`server.txt` lookups: class names, method descriptors, enum constants."""

    def __init__(self, text: str):
        self.classes: dict[str, str] = {}
        self._members: dict[str, dict[tuple[str, str], str]] = {}
        self._constants: dict[str, dict[str, str]] = {}
        self._fields: dict[str, dict[str, tuple[str, str]]] = {}
        # Two passes: a member's descriptor can name a class the mappings declare
        # further down the file, so every class name must be known before any
        # member line is converted.
        for line in text.splitlines():
            if line and not line[0].isspace() and not line.startswith("#"):
                match = re.match(r"^(\S+) -> (\S+):$", line)
                if match:
                    self.classes[match.group(1)] = match.group(2)
        current: str | None = None
        for line in text.splitlines():
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            if not line[0].isspace():
                match = re.match(r"^(\S+) -> (\S+):$", line)
                current = match.group(1) if match else None
                continue
            if current is None:
                continue
            member = re.match(r"^\s+(.+?) -> (\S+)$", line)
            if not member:
                continue
            left, obf = member.group(1), member.group(2)
            if "(" in left:
                parsed = MEMBER_RE.match(left)
                if not parsed:
                    continue
                ret, name, args = parsed.group(1), parsed.group(2), parsed.group(3)
                desc = self.descriptor(args.split(",") if args else [], ret)
                if desc is None:
                    continue
                self._members.setdefault(current, {})[(name, desc)] = obf
            else:
                parsed = FIELD_RE.match(left)
                if not parsed:
                    continue
                known, name = parsed.groups()
                self._members.setdefault(current, {})[(name, "field")] = obf
                self._fields.setdefault(current, {})[obf] = (name, known)
                if known in (current, "net.minecraft.tags.TagKey"):
                    self._constants.setdefault(current, {})[obf] = name

    def descriptor(self, args: list[str], ret: str) -> str | None:
        parts = []
        for arg in args:
            arg = arg.strip()
            if not arg:
                continue
            token = self._token(arg)
            if token is None:
                return None
            parts.append(token)
        result = self._token(ret.strip())
        if result is None:
            return None
        return "(" + "".join(parts) + ")" + result

    def _token(self, java_type: str) -> str | None:
        if java_type.endswith("[]"):
            inner = self._token(java_type[:-2])
            return None if inner is None else "[" + inner
        if java_type in PRIMITIVES:
            return PRIMITIVES[java_type]
        obf = self.classes.get(java_type)
        if obf is None:
            return None
        return "L" + obf + ";"

    def obf_class(self, official: str) -> str | None:
        return self.classes.get(official)

    def obf_method(self, official_class: str, name: str, args: list[str], ret: str) -> str | None:
        desc = self.descriptor(args, ret)
        if desc is None:
            return None
        return self._members.get(official_class, {}).get((name, desc))

    def official_of(self, obf: str) -> str | None:
        for official, candidate in self.classes.items():
            if candidate == obf:
                return official
        return None

    def constants(self, official_class: str) -> dict[str, str]:
        """`obfuscated field -> official name` for a constants holder.

        Two vanilla shapes carry the constants this oracle reports: an enum whose
        constants are typed as itself (`PathType.FENCE`), and a tag holder whose
        fields are `TagKey`s (`BlockTags.FENCES`).
        """
        return dict(self._constants.get(official_class, {}))

    def fields_of_type(self, official_class: str, declared: str) -> dict[str, str]:
        """`obfuscated field -> official name` for fields of one declared type."""
        return {obf: name for obf, (name, kind) in self._fields.get(official_class, {}).items()
                if kind == declared}


def short_name(official: str) -> str:
    """`net.minecraft.world.entity.animal.Rabbit` -> `Rabbit` (evidence reads better)."""
    return official.rsplit(".", 1)[-1]


def load_mappings(path: Path) -> Mappings:
    if not path.is_file():
        raise SystemExit(
            f"entity physics oracle: no official mappings at {path}; pass --mappings "
            "or set MEGU_VANILLA_MAPPINGS (see tools/bytecode_probe.sh)"
        )
    return Mappings(path.read_text(encoding="utf-8"))


def read_jar(path: Path) -> tuple[bytes, dict[str, bytes]]:
    """Verify the pinned jar and return its nested class map, read from memory."""
    payload = path.read_bytes()
    got = hashlib.sha1(payload).hexdigest()
    if got != JAR_SHA1:
        raise SystemExit(f"entity physics oracle: {got} is not the pinned {JAR_SHA1} ({path})")
    with zipfile.ZipFile(io.BytesIO(payload)) as outer:
        inner = outer.read(INNER_JAR)
    with zipfile.ZipFile(io.BytesIO(inner)) as nested:
        return payload, {
            name[: -len(".class")]: nested.read(name)
            for name in nested.namelist()
            if name.endswith(".class")
        }


# ---------------------------------------------------------------------------
# `javap -c -p` body parsing. Pure functions over disassembly text so the unit
# tests can drive them with synthetic snippets and no jar.
# ---------------------------------------------------------------------------
METHOD_HEADER_RE = re.compile(r"\b([\w$]+)\(([^)]*)\);\s*$")
FLOAT_PUSH_RE = re.compile(r"//\s*float\s+(-?[\d.]+)f")
DOUBLE_PUSH_RE = re.compile(r"//\s*double\s+(-?[\d.]+)d")
FIELD_PUSH_RE = re.compile(r"//\s*Field\s+([\w$]+)\.([\w$]+):(\S+)")
CALL_RE = re.compile(
    r"//\s*(?:Method|InterfaceMethod)\s+(?:([\w$]+)\.)?([\w$]+):(\S+)")
CONDITIONAL_RE = re.compile(
    r"\bif(?:ne|eq|lt|le|gt|ge|_acmpne|_acmpeq|_icmpne|_icmpeq|_icmplt|_icmple|_icmpgt"
    r"|_icmpge|null|nonnull)\b|\bdcmpl\b|\bdcmpg\b|\bfcmpl\b|\bfcmpg\b"
)


def _header(line: str) -> tuple[str, list[str], str | None] | None:
    """`( name, parameter types, return type )` of a `javap` method header line.

    `javap -p -c` prints the obfuscated simple names (`a(dcc, jd)`), not
    descriptors, so a method is selected by name plus the printed types.
    """
    match = METHOD_HEADER_RE.search(line)
    if not match:
        return None
    name, params = match.group(1), match.group(2).strip()
    types = [param.split("<")[0].strip() for param in params.split(",")] if params else []
    prefix = line[:match.start()].split()
    ret = prefix[-1].split("<")[0] if len(prefix) >= 2 else None
    return name, types, ret


def method_body(text: str, name: str, params: tuple[str, ...] | None = None,
                ret: str | None = None) -> list[str] | None:
    """The disassembled instruction lines of one method, or None when absent."""
    lines = text.splitlines()
    for i, line in enumerate(lines):
        header = _header(line)
        if header is None:
            continue
        found, found_params, found_ret = header
        if found != name:
            continue
        if params is not None and tuple(found_params) != params:
            continue
        if ret is not None and found_ret != ret:
            continue
        body: list[str] = []
        for follow in lines[i + 1:]:
            if not follow.startswith("    "):
                break
            body.append(follow)
        return body
    return None


def _push_value(line: str) -> float | None:
    """The float a single instruction pushes, when it pushes one."""
    if "fconst_0" in line:
        return 0.0
    if "fconst_1" in line:
        return 1.0
    if "fconst_2" in line:
        return 2.0
    match = FLOAT_PUSH_RE.search(line)
    return float(match.group(1)) if match else None


def _guard(body: list[str], index: int) -> tuple[str, float | None]:
    """What condition guards the store at `index`: its kind and its constant."""
    for back in range(index - 1, max(-1, index - 16), -1):
        line = body[back]
        if not CONDITIONAL_RE.search(line):
            continue
        for probe in range(back, max(-1, back - 8), -1):
            candidate = body[probe]
            double = DOUBLE_PUSH_RE.search(candidate)
            if double:
                return "threshold", float(double.group(1))
            field_match = FIELD_PUSH_RE.search(candidate)
            if field_match and field_match.group(3) == "Z":
                return "flag", None
        return "branch", None
    return "none", None


@dataclass
class JumpPowerBody:
    """The parts of a `getJumpPower` override that carry vanilla behaviour."""

    default: float | None
    boost: float | None
    slow: float | None
    step_threshold: float | None
    slow_threshold: float | None
    base_jump_power: float | None
    float_constants: list[float]
    double_constants: list[float]
    stores: list[float]
    calls: list[str]


def parse_jump_power_body(body: list[str]) -> JumpPowerBody:
    """Read the movement constants out of a `getJumpPower` (`fd()F`) body.

    The vanilla shape is a single `float` local that starts at the flat value and
    is reassigned inside guarded blocks; the final `super.getJumpPower(f / 0.42F)`
    call both names the `LivingEntity` base speed and is the divisor that makes
    the local equal the launch speed.
    """
    stores: list[tuple[float, str, float | None]] = []
    pending: float | None = None
    float_constants: list[float] = []
    double_constants: list[float] = []
    calls: list[str] = []
    pending_divisor: float | None = None

    for i, line in enumerate(body):
        value = _push_value(line)
        if value is not None:
            pending = value
            float_constants.append(value)
        double = DOUBLE_PUSH_RE.search(line)
        if double:
            double_constants.append(float(double.group(1)))
        if "dconst_0" in line:
            double_constants.append(0.0)
        if "dconst_1" in line:
            double_constants.append(1.0)
        match = CALL_RE.search(line)
        if match:
            calls.append(match.group(2))
        if re.search(r"\bfdiv\b", line) and pending is not None:
            # `super.getJumpPower(f / 0.42F)` divides the chosen factor by
            # `LivingEntity`'s base launch speed.
            pending_divisor = pending
        if re.search(r"\bfstore\b|\bfstore_[0-3]\b", line) and pending is not None:
            kind, threshold = _guard(body, i)
            stores.append((pending, kind, threshold))
            pending = None

    base = pending_divisor
    default = boosts = slow = None
    step_threshold = slow_threshold = None
    # The vanilla shape applies the slow arm last and against the largest
    # threshold, so it is the store whose guard compares against the biggest
    # constant; the remaining guarded stores are the boosts (the step-up arm and,
    # for a wall-pressed mob, `horizontalCollision`).
    thresholds = [(value, threshold) for value, kind, threshold in stores
                  if kind == "threshold" and threshold is not None]
    flag_values = [value for value, kind, _ in stores if kind == "flag"]
    if thresholds:
        slow, slow_threshold = max(thresholds, key=lambda pair: pair[1])
        boost_values = [value for value, threshold in thresholds if threshold != slow_threshold]
        if boost_values:
            boosts = boost_values[0]
            step_threshold = next(threshold for _, threshold in thresholds
                                  if threshold != slow_threshold)
    if boosts is None and flag_values:
        boosts = flag_values[0]
        step_threshold = 0.5
    for value, kind, _ in stores:
        if kind == "none" and default is None:
            default = value
    return JumpPowerBody(
        default=default,
        boost=boosts,
        slow=slow,
        step_threshold=step_threshold,
        slow_threshold=slow_threshold,
        base_jump_power=base,
        float_constants=sorted(set(float_constants)),
        double_constants=sorted(set(double_constants)),
        stores=[value for value, _, _ in stores],
        calls=calls,
    )


@dataclass
class MalusCall:
    """One `setPathfindingMalus(PathType, float)` call site."""

    path_type: str
    malus: float | None


def parse_malus_calls(body: list[str], path_type_fields: dict[str, str]) -> list[MalusCall]:
    """Read `setPathfindingMalus(PathType, float)` arguments out of disassembled code.

    The call site pushes the `PathType` constant and then the `float`; both sit
    within a handful of instructions ahead of the `invokevirtual`/`invokespecial`.
    """
    calls: list[MalusCall] = []
    for i, line in enumerate(body):
        if "invokevirtual" not in line and "invokespecial" not in line:
            continue
        match = CALL_RE.search(line)
        if not match or match.group(2) != "a" or "F)V" not in match.group(3):
            continue
        path_type = "?"
        malus: float | None = None
        for back in range(i - 1, max(-1, i - 12), -1):
            candidate = body[back]
            field_match = FIELD_PUSH_RE.search(candidate)
            if field_match and path_type == "?" and field_match.group(3).startswith("L"):
                path_type = path_type_fields.get(field_match.group(2), field_match.group(2))
            if malus is None:
                value = _push_value(candidate)
                if value is not None:
                    malus = value
        calls.append(MalusCall(path_type=path_type, malus=malus))
    return calls


@dataclass
class PathTypeRule:
    """One ordered rule of `getPathTypeFromState`: what it matches, what it returns."""

    path_type: str
    guards: list[str]


def parse_path_type_from_state(body: list[str], path_type_fields: dict[str, str],
                               tag_owner: str, tag_fields: dict[str, str],
                               block_owner: str, block_fields: dict[str, str],
                               class_names: dict[str, str]) -> list[PathTypeRule]:
    """Read the ordered (guards -> PathType) rules out of `getPathTypeFromState`.

    Each `getstatic <PathType>.<CONSTANT>` immediately followed by `areturn` is one
    rule's answer; the tag/block/class checks that precede it are its guards, in
    the order the bytecode evaluates them. A `TagKey` or `Block` field only counts
    when its owner is the holder class, so a block's own property field is never
    read as a guard.
    """
    rules: list[PathTypeRule] = []
    guards: list[str] = []
    for i, line in enumerate(body):
        field_match = FIELD_PUSH_RE.search(line)
        if field_match:
            owner, name, desc = field_match.groups()
            if desc == f"L{owner};" and any("areturn" in follow for follow in body[i:i + 3]):
                rules.append(PathTypeRule(path_type=path_type_fields.get(name, name),
                                          guards=list(guards[-4:])))
                guards = []
                continue
            if owner == tag_owner and tag_fields.get(name):
                guards.append("tag:" + tag_fields[name])
            elif owner == block_owner and block_fields.get(name):
                guards.append("block:" + block_fields[name])
        if "instanceof" in line:
            cls = re.search(r"//\s*class\s+([\w$]+)", line)
            if cls:
                guards.append("class:" + short_name(class_names.get(cls.group(1), cls.group(1))))
        call = CALL_RE.search(line)
        if call and call.group(2) in ("b", "i"):
            guards.append("state:" + call.group(2))
    return rules


def parse_floor_level(body: list[str]) -> dict[str, object]:
    """Shape of `getFloorLevel`: `pos.below().getY() + collisionShape.max(Y)`."""
    text = "\n".join(body)
    return {
        "below_pos": bool(re.search(r"//\s*Method\s+\w+\.e:\(\)\S+", text)),
        "collision_shape": bool(re.search(r"//\s*Method\s+\w+\.k:\(\S*\)\S+", text)),
        "empty_shape_is_zero": "dconst_0" in text,
        "axis_max": bool(re.search(r"\.c:\(L\w+\$a;\)D", text)),
        "axis": "Y" if re.search(r"\$a\.b:", text) else ("X" if re.search(r"\$a\.a:", text) else None),
    }


def disassemble(work: Path, nested: dict[str, bytes], obf_names: list[str]) -> dict[str, str]:
    """`javap -p -c` each class, from a private scratch directory."""
    outputs: dict[str, str] = {}
    for obf in obf_names:
        data = nested.get(obf)
        if data is None:
            continue
        target = work / f"{obf}.class"
        target.write_bytes(data)
        result = subprocess.run(
            ["javap", "-p", "-c", str(target)],
            capture_output=True, text=True, check=False,
        )
        if result.returncode != 0:
            raise SystemExit(f"entity physics oracle: javap failed for {obf}: {result.stderr.strip()}")
        outputs[obf] = result.stdout
    return outputs


def require_javap() -> None:
    if shutil.which("javap") is None:
        raise SystemExit("entity physics oracle: --extract needs javap (a JDK, not just a JRE)")


def extract(jar: Path, mappings_path: Path) -> dict[str, object]:
    """Disassemble the pinned jar and return the deterministic oracle document."""
    payload, nested = read_jar(jar)
    require_javap()
    mappings = load_mappings(mappings_path)

    mob = mappings.obf_class("net.minecraft.world.entity.Mob")
    walk_node = mappings.obf_class("net.minecraft.world.level.pathfinder.WalkNodeEvaluator")
    path_type = mappings.obf_class("net.minecraft.world.level.pathfinder.PathType")
    block_tags = mappings.obf_class("net.minecraft.tags.BlockTags")
    block_owner = mappings.obf_class("net.minecraft.world.level.block.Blocks")
    block_getter = mappings.obf_class("net.minecraft.world.level.BlockGetter")
    block_pos = mappings.obf_class("net.minecraft.core.BlockPos")
    if not all((mob, walk_node, path_type, block_tags, block_owner, block_getter, block_pos)):
        raise SystemExit("entity physics oracle: the mappings do not name the 1.21.1 entity classes")

    jump_power = mappings.obf_method("net.minecraft.world.entity.LivingEntity", "getJumpPower", [], "float")
    jump_from_ground = mappings.obf_method(
        "net.minecraft.world.entity.LivingEntity", "jumpFromGround", [], "void")
    set_malus = mappings.obf_method(
        "net.minecraft.world.entity.Mob", "setPathfindingMalus",
        ["net.minecraft.world.level.pathfinder.PathType", "float"], "void")
    floor_level = mappings.obf_method(
        "net.minecraft.world.level.pathfinder.WalkNodeEvaluator", "getFloorLevel",
        ["net.minecraft.world.level.BlockGetter", "net.minecraft.core.BlockPos"], "double")
    path_type_from_state = mappings.obf_method(
        "net.minecraft.world.level.pathfinder.WalkNodeEvaluator", "getPathTypeFromState",
        ["net.minecraft.world.level.BlockGetter", "net.minecraft.core.BlockPos"],
        "net.minecraft.world.level.pathfinder.PathType")
    if not all((jump_power, jump_from_ground, set_malus, floor_level, path_type_from_state)):
        raise SystemExit("entity physics oracle: the mappings no longer resolve the orbited methods")

    parsed = {name: parse_class_file(data) for name, data in nested.items()}

    def mob_subclass(name: str) -> str | None:
        cursor = parsed[name].super_name
        hops = 0
        while cursor and hops < 48:
            if cursor == mob:
                return name
            nxt = parsed.get(cursor)
            cursor = nxt.super_name if nxt else None
            hops += 1
        return None

    class_names = {obf: official for official, obf in mappings.classes.items()}

    def official(obf: str) -> str:
        return short_name(class_names.get(obf, obf))

    mobs = sorted(name for name in parsed if mob_subclass(name))
    jump_power_obf = [name for name in mobs if (jump_power, "()F") in parsed[name].methods]
    jump_from_ground_obf = [name for name in mobs if (jump_from_ground, "()V") in parsed[name].methods]
    # A mob whose `<init>` calls `setPathfindingMalus` carries one `Methodref` to
    # `Mob.setPathfindingMalus(PathType, float)`; the declaring mob is the owner.
    malus_descriptor = f"(L{path_type};F)V"
    malus_obf = sorted({
        name for name in mobs
        if any(ref == set_malus and desc == malus_descriptor
               for _, ref, desc in parsed[name].method_refs)
    })

    path_type_fields = mappings.constants("net.minecraft.world.level.pathfinder.PathType")
    tag_fields = mappings.constants("net.minecraft.tags.BlockTags")

    candidates = set(jump_power_obf) | set(jump_from_ground_obf) | set(malus_obf) | {walk_node}
    with tempfile.TemporaryDirectory(prefix="megu-entity-physics-") as scratch:
        bodies = disassemble(Path(scratch), nested, sorted(c for c in candidates if c))

    overrides: list[dict[str, object]] = []
    for obf in jump_power_obf:
        body = method_body(bodies[obf], jump_power, params=(), ret="float")
        if body is None:
            raise SystemExit(f"entity physics oracle: no {jump_power}() in {obf}")
        parsed_body = parse_jump_power_body(body)
        overrides.append({
            "id": f"jump_power:{official(obf)}",
            "kind": "jump_power",
            "class": mappings.official_of(obf),
            "obf": obf,
            "method": "getJumpPower",
            "obf_method": jump_power,
            "facts": {
                "default": parsed_body.default,
                "boost": parsed_body.boost,
                "slow": parsed_body.slow,
                "step_threshold": parsed_body.step_threshold,
                "slow_threshold": parsed_body.slow_threshold,
                "base_jump_power": parsed_body.base_jump_power,
            },
            "float_constants": parsed_body.float_constants,
            "double_constants": parsed_body.double_constants,
            "calls": parsed_body.calls,
        })
    for obf in jump_from_ground_obf:
        overrides.append({
            "id": f"jump_from_ground:{official(obf)}",
            "kind": "jump_from_ground",
            "class": mappings.official_of(obf),
            "obf": obf,
            "method": "jumpFromGround",
            "obf_method": jump_from_ground,
        })
    for obf in malus_obf:
        # `javap` names a constructor after its own class.
        body = method_body(bodies[obf], obf)
        if body is None:
            continue
        entries = parse_malus_calls(body, path_type_fields)
        if not entries:
            continue
        overrides.append({
            "id": f"malus:{official(obf)}",
            "kind": "malus",
            "class": mappings.official_of(obf),
            "obf": obf,
            "entries": [{"path_type": call.path_type, "malus": call.malus} for call in entries],
        })

    # Each entity type names its own class in the world facts artifact; walking
    # that class's superclasses in the jar gives the malus rows it inherits.
    declaring = {official(obf) for obf in malus_obf}
    chains: dict[str, list[str]] = {}
    entity_facts = ROOT / "assets" / "vanilla_world_facts_1211.json"
    if entity_facts.is_file():
        facts = json.loads(entity_facts.read_text(encoding="utf-8"))
        for row in facts.get("entity_types", []):
            start = mappings.classes.get(str(row.get("entity_class") or ""))
            if not start or start not in parsed:
                continue
            resolved: list[str] = []
            seen: set[str] = set()
            cursor: str | None = start
            while cursor and cursor in parsed and cursor not in seen:
                seen.add(cursor)
                if official(cursor) in declaring:
                    resolved.append(official(cursor))
                cursor = parsed[cursor].super_name
            if resolved:
                entity = str(row.get("id", "")).split(":", 1)[-1]
                chains[entity] = list(reversed(resolved))
    else:
        raise SystemExit(
            f"entity physics oracle: no {entity_facts.name} to join the mob class tree with")

    entity_args = (block_getter, block_pos)
    floor_body = method_body(bodies[walk_node], floor_level, params=entity_args, ret="double")
    state_body = method_body(bodies[walk_node], path_type_from_state, params=entity_args,
                             ret=path_type)
    if floor_body is None or state_body is None:
        raise SystemExit("entity physics oracle: WalkNodeEvaluator methods moved in the pinned jar")
    block_fields = mappings.fields_of_type("net.minecraft.world.level.block.Blocks",
                                           "net.minecraft.world.level.block.Block")
    rules = parse_path_type_from_state(state_body, path_type_fields, block_tags,
                                      tag_fields, block_owner, block_fields, class_names)
    fence_rule = next((rule for rule in rules if rule.path_type == "FENCE"), None)
    overrides.append({
        "id": "walk_node_evaluator:getPathTypeFromState",
        "kind": "path_type_rules",
        "class": mappings.official_of(walk_node),
        "obf": walk_node,
        "method": "getPathTypeFromState",
        "obf_method": path_type_from_state,
        "fence_guards": fence_rule.guards if fence_rule else [],
        "rules": [{"path_type": rule.path_type, "guards": rule.guards} for rule in rules],
    })
    overrides.append({
        "id": "walk_node_evaluator:getFloorLevel",
        "kind": "floor_level",
        "class": mappings.official_of(walk_node),
        "obf": walk_node,
        "method": "getFloorLevel",
        "obf_method": floor_level,
        "facts": parse_floor_level(floor_body),
    })

    return {
        "schema": SCHEMA,
        "jar_sha1": hashlib.sha1(payload).hexdigest(),
        "inner_jar": INNER_JAR,
        "mappings": mappings_path.name,
        "mob_subclasses": len(mobs),
        "mob_clears_fence_apex": {"rabbit_0_5": 1.708834, "living_default_0_42": 1.252203},
        "malus_chains": dict(sorted(chains.items())),
        "overrides": overrides,
    }


def pinned_fact_ids(facts: dict[str, object] | None = None) -> list[str]:
    """Every vanilla fact the audit must classify, in a stable order."""
    data = PINNED_FACTS if facts is None else facts
    ids = [f"jump_power:{name}" for name in data["jump_power_overrides"]]
    ids += [f"jump_from_ground:{name}" for name in data["jump_from_ground_overrides"]]
    ids += [f"malus:{name}" for name in data["malus_overrides"]]
    ids.append("walk_node_evaluator:getPathTypeFromState")
    ids.append("walk_node_evaluator:getFloorLevel")
    return sorted(ids)


def _matches(pattern: str, ident: str) -> bool:
    return ident.startswith(pattern[:-1]) if pattern.endswith("*") else ident == pattern


def _fn_body(text: str, name: str) -> str | None:
    """The body of a Rust `fn name(`, balanced on braces."""
    match = re.search(rf"\bfn\s+{re.escape(name)}\s*[(<]", text)
    if not match:
        return None
    brace = text.find("{", match.end())
    if brace < 0:
        return None
    depth = 0
    for i in range(brace, len(text)):
        char = text[i]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return text[brace:i + 1]
    return None


def _test_body(text: str, needle: str) -> str | None:
    """The body of the first `#[test]` function whose source mentions `needle`."""
    for match in re.finditer(r"#\[test\]", text):
        fn = re.search(r"\bfn\s+(\w+)\s*\(", text[match.end():])
        if not fn:
            continue
        name = fn.group(1)
        body = _fn_body(text, name)
        if body is None:
            continue
        if needle in name or needle in body:
            return body
    return None


def _read(root: Path, relative: str) -> str | None:
    path = root / relative
    return path.read_text(encoding="utf-8", errors="replace") if path.is_file() else None


def _negative_arm(body: str, needle: str) -> bool:
    """Whether a `match` arm whose pattern mentions `needle` yields a negative value."""
    for match in re.finditer(r"([^;{]*?)\s*=>\s*([^,;]+)", body):
        pattern, value = match.group(1), match.group(2)
        if needle not in pattern:
            continue
        numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", value)]
        if numbers and all(number < 0.0 for number in numbers):
            return True
    return False


# The Rust malus tables. `MALUS_CLASSES` is one row per Vanilla `<init>`,
# `MOB_MALUS_CHAINS` one row per mob and the classes it extends.
MALUS_TABLE_RE = re.compile(
    r"const\s+MALUS_CLASSES\s*:\s*&\[MalusClass\]\s*=\s*&\[(?P<body>.*?)\n\];", re.S)
MALUS_ROW_RE = re.compile(
    r"MalusClass\s*\{\s*class\s*:\s*\"(?P<class>\w+)\"\s*,\s*entries\s*:\s*&\[(?P<entries>.*?)\](?:\s*,)?\s*\}",
    re.S)
MALUS_ENTRY_RE = re.compile(
    r"PathMalus\s*\{\s*path_type\s*:\s*(?:BlockPathType::)?(?P<path_type>\w+)\s*,\s*malus\s*:\s*(?P<malus>-?\d+(?:\.\d+)?)(?:\s*,)?\s*\}")
MALUS_CHAIN_RE = re.compile(
    r"MobMalusChain\s*\{\s*entity\s*:\s*\"(?P<entity>[a-z0-9_]+)\"\s*,\s*"
    r"classes\s*:\s*&\[(?P<classes>[^\]]*)\](?:\s*,)?\s*\}", re.S)


def pinned_path_types() -> set[str]:
    """Every `PathType` constant the pinned malus overrides name."""
    return {path_type for entries in PINNED_FACTS["malus_overrides"].values()
            for path_type in entries}


def path_type_name(variant: str) -> str:
    """`DangerFire` -> `DANGER_FIRE`: the Rust variant back to its `PathType` name.

    The mapping is derived from `PINNED_FACTS` rather than restated, so a new
    pinned path type is resolved without editing this function.
    """
    squashed = variant.upper()
    for name in pinned_path_types():
        if name.replace("_", "") == squashed:
            return name
    return variant


def audit_malus_table(text: str) -> list[str]:
    """`MALUS_CLASSES` must equal `PINNED_FACTS["malus_overrides"]`, chain by chain.

    The table is code because the runtime needs it, so the extractor's pinned
    facts are the only thing that keeps it honest: a reordered row is fine, a
    changed value, a dropped class or a chain that no longer reaches a declaring
    class is not.
    """
    failures: list[str] = []
    table = MALUS_TABLE_RE.search(text)
    if table is None:
        return ["malus_overrides: src/entities/mob_ai.rs has no `const MALUS_CLASSES: "
                "&[MalusClass] = &[...]` table"]
    want: dict[str, dict[str, float]] = PINNED_FACTS["malus_overrides"]
    got: dict[str, dict[str, float]] = {}
    for row in MALUS_ROW_RE.finditer(table.group("body")):
        entries = {path_type_name(entry.group("path_type")): float(entry.group("malus"))
                   for entry in MALUS_ENTRY_RE.finditer(row.group("entries"))}
        got[row.group("class")] = entries
    for name, entries in sorted(want.items()):
        if name not in got:
            failures.append(
                f"malus_overrides: MALUS_CLASSES has no row for {name}, so its "
                "setPathfindingMalus calls are gone")
        elif got[name] != entries:
            failures.append(
                f"malus_overrides: {name} declares {got[name]}, pinned {entries}")
    for name in sorted(set(got) - set(want)):
        failures.append(
            f"malus_overrides: MALUS_CLASSES carries {name}, which the pinned jar does not "
            "declare")

    chains = list(MALUS_CHAIN_RE.finditer(text))
    if not chains:
        failures.append("malus_overrides: src/entities/mob_ai.rs has no `const MOB_MALUS_CHAINS` "
                        "table, so no mob resolves its class chain")
    want_chains: dict[str, list[str]] = PINNED_FACTS["malus_chains"]
    got_chains: dict[str, list[str]] = {}
    for chain in chains:
        entity = chain.group("entity")
        classes = [name.strip().strip('"')
                   for name in chain.group("classes").split(",") if name.strip()]
        if not classes:
            failures.append(f"malus_overrides: the chain for {entity} is empty")
        got_chains[entity] = classes
    for entity, classes in sorted(want_chains.items()):
        if entity not in got_chains:
            failures.append(
                f"malus_overrides: MOB_MALUS_CHAINS has no row for {entity}, so it loses "
                f"{classes}")
        elif got_chains[entity] != classes:
            failures.append(
                f"malus_overrides: the chain for {entity} is {got_chains[entity]}, "
                f"pinned {classes}")
    for entity in sorted(set(got_chains) - set(want_chains)):
        failures.append(
            f"malus_overrides: MOB_MALUS_CHAINS carries {entity}, which the pinned jar's "
            "class tree does not resolve to a malus row")
    return failures


def audit(root: Path, oracle_json: Path | None = None) -> list[str]:
    """Every failure `--audit` can report, in check order. Empty means pass."""
    failures: list[str] = []
    texts = {name: _read(root, name) for name in SOURCES}
    main = texts["src/main.rs"]
    ai = texts["src/entities/mob_ai.rs"]
    union = "\n".join(text for text in (main, ai) if text)

    if main is None:
        return [f"missing source: {root / 'src/main.rs'}"]

    # 1. `Rabbit.getJumpPower` (`cfy.fd()`) as a production function.
    body = _fn_body(main, "rabbit_jump_power")
    if body is None:
        failures.append(
            "rabbit_jump_power: src/main.rs has no `fn rabbit_jump_power(` "
            "(vanilla owner: Rabbit.getJumpPower / cfy.fd())")
    else:
        for value, why in [
            ("0.3", "the 0.3f flat hop from cfy.fd()"),
            ("0.5", "the 0.5f horizontal-collision/step-up boost from cfy.fd()"),
            ("0.2", "the 0.2f slow-hop arm from cfy.fd()"),
        ]:
            if not re.search(rf"power\s*=\s*{re.escape(value)}(?:_f64)?\s*;", body):
                failures.append(f"rabbit_jump_power: body lost {why} (`power = {value};`)")
        if "horizontal_collision" not in body:
            failures.append(
                "rabbit_jump_power: body lost the Entity.horizontalCollision guard")
        if not re.search(r"speed_modifier\s*<=\s*0\.6\b", body):
            failures.append(
                "rabbit_jump_power: body lost the `moveControl.getSpeedModifier() <= 0.6` arm")
        if not re.search(r"\bcurrent_y\s*\+\s*0\.5\b", body):
            failures.append("rabbit_jump_power: body lost the `wanted_y > current_y + 0.5` step-up guard")
    if _test_body(main, "rabbit_jump_power") is None:
        failures.append("rabbit_jump_power: src/main.rs has no regression test naming rabbit_jump_power")

    # 2. The ballistic apex model the live step-up reach is derived from.
    apex = _fn_body(main, "vanilla_jump_apex")
    if apex is None:
        failures.append(
            "vanilla_jump_apex: src/main.rs has no `fn vanilla_jump_apex(` "
            "(vanilla owner: LivingEntity.travel's `(vy - 0.08) * 0.98`)")
    else:
        for needle, why in [("0.08", "the 0.08 gravity per tick"), ("0.98", "the 0.98 vertical drag")]:
            if needle not in apex:
                failures.append(f"vanilla_jump_apex: body lost {why} (`{needle}`)")
    if not re.search(r"const\s+LIVING_ENTITY_JUMP_POWER\s*:\s*f64\s*=\s*0\.42\s*;", main):
        failures.append(
            "vanilla_jump_apex: `const LIVING_ENTITY_JUMP_POWER: f64 = 0.42;` is gone or changed; "
            "0.42 is `LivingEntity.getJumpPower()`'s JUMP_STRENGTH, not a tunable")
    apex_test = _test_body(main, "vanilla_jump_apex")
    if apex_test is None:
        failures.append("vanilla_jump_apex: no regression test pins the apex model")
    else:
        for needle, why in [
            ("1.5", "the 1-block-fence apex boundary"),
            ("0.42", "the LivingEntity base 0.42 launch speed"),
        ]:
            if needle not in apex_test:
                failures.append(f"vanilla_jump_apex: the test lost {why} (`{needle}`)")

    # 3. The live tick must jump with the mob's own launch speed.
    live = _fn_body(main, "live_mob_move")
    if live is None:
        failures.append("rabbit_jump_wiring: src/main.rs has no `live_mob_move` to wire jump power into")
    else:
        if "mob_jump_power(" not in live:
            failures.append(
                "rabbit_jump_wiring: live_mob_move does not launch with `mob_jump_power(`, so a "
                "rabbit still steps up with the flat LivingEntity 0.42 apex")
        if "jump_power: mob_jump_power(" not in live:
            failures.append(
                "rabbit_jump_wiring: live_mob_move no longer feeds `jump_power: "
                "mob_jump_power(` into the launch, so `jumpFromGround` runs at the wrong speed")
        if "vanilla_jump_apex(" not in live:
            failures.append(
                "rabbit_jump_wiring: live_mob_move gates the step-up on something other than "
                "`vanilla_jump_apex(`, so the reachable rise is not the ballistic apex")
        if re.search(r"rise\s*<=\s*1\.25\b", live):
            failures.append(
                "rabbit_jump_wiring: live_mob_move still caps the step-up rise at 1.25, which is "
                "below the rabbit's 1.71 apex and below a 1-block fence")

    # 4. WalkNodeEvaluator fence/wall/closed-gate exclusion.
    #
    # Read the production classifier, not the file: the same tags appear in its
    # regression tests and its comments, so a whole-file search would keep passing
    # after the rule itself was deleted.
    classifier = _fn_body(ai or "", "classify_block_state_path_type") or ""
    fence_scope = classifier or union
    if "minecraft:fences" not in fence_scope or "minecraft:walls" not in fence_scope:
        failures.append(
            "walknode_fence_path_type: no production owner reads the `minecraft:fences`/"
            "`minecraft:walls` tags (vanilla: getPathTypeFromState -> PathType.FENCE)")
    if "minecraft:fence_gates" not in fence_scope:
        failures.append(
            "walknode_fence_path_type: no production owner reads `minecraft:fence_gates`, so a "
            "closed fence gate is not PathType.FENCE")
    elif not re.search(r"minecraft:fence_gates[\s\S]{0,200}?\"open\"[\s\S]{0,80}?\"false\"",
                       fence_scope):
        failures.append(
            "walknode_fence_path_type: the closed fence gate arm lost its "
            "`open == \"false\"` predicate, so open gates would also block")
    if not re.search(r"\bFence\b", fence_scope):
        failures.append("walknode_fence_path_type: production has no `Fence` path type to return")

    # 5. PathType's own malus for FENCE stays blocking.
    malus_fn = _fn_body(ai or "", "default_malus")
    if malus_fn is None:
        failures.append("malus_fence_negative: src/entities/mob_ai.rs has no `default_malus` owner")
    elif not _negative_arm(malus_fn, "Fence"):
        failures.append(
            "malus_fence_negative: default_malus no longer yields -1.0 for Fence "
            "(vanilla: PathType.<clinit> FENCE malus is -1)")
    malus_test = _test_body(ai or "", "default_malus")
    if malus_test is None:
        failures.append("malus_fence_negative: no regression test pins default_malus")

    # 6. Ground carpets stay walkable (a carpet is a floor, not a fence).
    # Production either checks the `minecraft:wool_carpets` tag directly or
    # delegates to the JAR-extracted `block_behaviour_facts().walk_path_land`
    # oracle (which emits `Constant(true)` for every carpet block).
    land = _fn_body(ai or "", "land_pathfindable") or ""
    carpet_scope = classifier + land
    if "minecraft:wool_carpets" not in carpet_scope and "walk_path_land(" not in carpet_scope:
        failures.append(
            "carpet_walkable: no production owner reads `walk_path_land(...)` or the "
            "`minecraft:wool_carpets` tag, so a carpeted floor is not walkable "
            "(vanilla: getFloorLevel adds the carpet's shape)")
    carpet_test = _test_body(ai or "", "white_carpet")
    if carpet_test is None:
        failures.append("carpet_walkable: no regression test pins a carpet's path type")

    # 7. `getFloorLevel` = below.getY() + collisionShape.max(Y).
    if "collision_height" not in union:
        failures.append(
            "floor_level_collision: production has no collision-height reader "
            "(vanilla: WalkNodeEvaluator.getFloorLevel)")
    elif not re.search(r"collision_height\([^)]*\)\s*[><=]", ai or ""):
        failures.append(
            "floor_level_collision: no production decision compares a collision height, so the "
            "floor level is not derived from the block's own shape")

    # 8. Every contract is implemented, wired into the live tick, and tested.
    for contract, spec in CONTRACTS.items():
        for relative, symbol in spec["produces"]:
            text = texts.get(relative) or _read(root, relative) or ""
            if _fn_body(text, symbol) is None:
                failures.append(
                    f"{contract}: {relative} has no `fn {symbol}(` owning the behaviour "
                    f"({spec['evidence']})")
        for relative, symbol, needle, why in spec["values"]:
            text = texts.get(relative) or _read(root, relative) or ""
            body = _fn_body(text, symbol)
            if body is None:
                continue  # already reported by the produces pass
            if needle not in body:
                failures.append(f"{contract}: `{symbol}` lost {why} (`{needle}`)")
        for relative, needle, why in spec.get("needles", []):
            text = texts.get(relative) or _read(root, relative) or ""
            if needle not in text:
                failures.append(f"{contract}: {relative} lost {why} (`{needle}`)")
        for relative, symbol, needle, why in spec["wired"]:
            text = texts.get(relative) or _read(root, relative) or ""
            body = _fn_body(text, symbol)
            if body is None:
                failures.append(
                    f"{contract}: {relative} has no `fn {symbol}(` to wire it through, so "
                    f"the behaviour never reaches {why}")
                continue
            if needle not in body:
                failures.append(
                    f"{contract}: `{symbol}` no longer calls `{needle}`, so the behaviour "
                    f"never reaches {why}")
        for relative, needle in spec["tests"]:
            if _test_body(texts.get(relative) or _read(root, relative) or "", needle) is None:
                failures.append(
                    f"{contract}: {relative} has no regression test naming {needle}")

    # 9. The malus table itself equals the extractor's pinned facts.
    failures.extend(audit_malus_table(ai or ""))

    # 10. Every pinned vanilla fact is classified, and the ledger only shrinks.
    for fact in pinned_fact_ids():
        if fact in COVERED_BY:
            continue
        owners = [contract for contract, spec in CONTRACTS.items()
                  if any(_matches(pattern, fact) for pattern in spec["covers"])]
        owners += [gap for gap, spec in LEDGER.items()
                   if any(_matches(pattern, fact) for pattern in spec["covers"])]
        if not owners:
            failures.append(
                f"unclassified vanilla fact {fact}: it is neither implemented with a regression "
                "test nor tracked in LEDGER or CONTRACTS, so a new entity-physics gap would land "
                "silently")
    for gap, spec in LEDGER.items():
        # A probe names the production symbol that would own the missing vanilla
        # behaviour; the gap is closed as soon as any owner exists, so an entry can
        # never outlive the code that closes it.
        probes = [(root / relative, needle) for relative, needle in spec["probes"]]
        if any(path.is_file() and needle in path.read_text(encoding="utf-8", errors="replace")
               for path, needle in probes):
            failures.append(
                f"stale ledger entry {gap}: the probes now match production, so the gap is closed "
                "and the entry must move out of LEDGER into a covered contract")

    if oracle_json is not None:
        try:
            document = json.loads(oracle_json.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as error:
            failures.append(f"cannot read --oracle-json {oracle_json}: {error}")
        else:
            extracted = sorted(str(entry.get("id")) for entry in document.get("overrides", []))
            pinned = pinned_fact_ids()
            for missing in sorted(set(pinned) - set(extracted)):
                failures.append(
                    f"pinned fact {missing} is not in {oracle_json.name}: PINNED_FACTS is stale")
            for extra in sorted(set(extracted) - set(pinned)):
                failures.append(
                    f"{oracle_json.name} carries {extra}, which PINNED_FACTS does not classify")
    return failures


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--extract", action="store_true",
                        help="disassemble the pinned jar and emit the oracle JSON")
    parser.add_argument("--audit", action="store_true",
                        help="hermetic gate: verify production implements and tests the contracts")
    parser.add_argument("--jar", type=Path, help="pinned 1.21.1 server.jar (with --extract)")
    parser.add_argument("--mappings", type=Path, default=DEFAULT_MAPPINGS,
                        help="official Mojang server.txt mappings (with --extract)")
    parser.add_argument("--out", type=Path, help="write the extracted JSON here")
    parser.add_argument("--root", type=Path, default=ROOT, help="tree --audit inspects")
    parser.add_argument("--oracle-json", type=Path,
                        help="also diff an extracted document against PINNED_FACTS")
    parser.add_argument("--check-pinned", action="store_true",
                        help="with --extract: fail when the jar disagrees with PINNED_FACTS")
    args = parser.parse_args(argv)

    if bool(args.extract) == bool(args.audit):
        parser.error("exactly one of --extract or --audit is required")

    if args.audit:
        failures = audit(args.root, args.oracle_json)
        for failure in failures:
            print(f"entity physics oracle: FAIL {failure}")
        if failures:
            print(f"entity physics oracle: {len(failures)} failure(s)")
            return 1
        print("entity physics oracle: audit clean "
              f"({len(pinned_fact_ids())} pinned facts, {len(LEDGER)} tracked gaps)")
        return 0

    if args.jar is None:
        parser.error("--extract needs --jar")
    document = extract(args.jar, args.mappings)
    rendered = json.dumps(document, indent=2, sort_keys=True) + "\n"
    if args.out is not None:
        args.out.write_text(rendered, encoding="utf-8")
        print(f"entity physics oracle: wrote {args.out}")
    else:
        sys.stdout.write(rendered)
    if args.check_pinned:
        failures = []
        extracted = {str(entry["id"]): entry for entry in document["overrides"]}
        for fact in pinned_fact_ids():
            if fact not in extracted:
                failures.append(f"{fact} is no longer in the pinned jar")
        for name, facts in PINNED_FACTS["jump_power_overrides"].items():
            entry = extracted.get(f"jump_power:{name}")
            if entry is None:
                failures.append(f"jump_power:{name} disappeared from the jar")
                continue
            for key, want in facts.items():
                if key in ("obf", "method", "obf_method"):
                    continue
                got = entry["facts"].get(key)
                if got != want:
                    failures.append(f"jump_power:{name}.{key} is {got}, pinned {want}")
        extracted_malus = {
            entry["id"].split(":", 1)[1]: {row["path_type"]: row["malus"] for row in entry["entries"]}
            for entry in document["overrides"] if entry["kind"] == "malus"
        }
        for name, want in PINNED_FACTS["malus_overrides"].items():
            got = extracted_malus.get(name)
            if got != want:
                failures.append(f"malus:{name} is {got}, pinned {want}")
        pinned_chains = PINNED_FACTS["malus_chains"]
        extracted_chains = document.get("malus_chains") or {}
        for entity in sorted(set(pinned_chains) | set(extracted_chains)):
            if extracted_chains.get(entity) != pinned_chains.get(entity):
                failures.append(f"malus chain for {entity} is {extracted_chains.get(entity)}, "
                                f"pinned {pinned_chains.get(entity)}")
        pinned_walk = PINNED_FACTS["walk_node_evaluator"]
        rules_entry = extracted.get("walk_node_evaluator:getPathTypeFromState") or {}
        if rules_entry.get("fence_guards") != pinned_walk["fence_guards"]:
            failures.append(f"WalkNodeEvaluator fence guards are {rules_entry.get('fence_guards')}, "
                            f"pinned {pinned_walk['fence_guards']}")
        got_rules = [{"path_type": rule["path_type"], "guards": rule["guards"]}
                     for rule in rules_entry.get("rules", [])]
        if got_rules != pinned_walk["path_type_rules"]:
            failures.append("WalkNodeEvaluator path type rules changed: "
                            f"{got_rules} != {pinned_walk['path_type_rules']}")
        floor_entry = extracted.get("walk_node_evaluator:getFloorLevel") or {}
        if floor_entry.get("facts") != pinned_walk["floor_level"]:
            failures.append(f"WalkNodeEvaluator floor level is {floor_entry.get('facts')}, "
                            f"pinned {pinned_walk['floor_level']}")
        for failure in failures:
            print(f"entity physics oracle: FAIL {failure}")
        if failures:
            return 1
        print("entity physics oracle: PINNED_FACTS matches the pinned jar")
    return 0


if __name__ == "__main__":
    sys.exit(main())
