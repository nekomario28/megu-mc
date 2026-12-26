#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Bytecode-grounded 1.21.1 redstone, piston, fluid and portal specification gate.

    redstone_fluid_spec_gate.py --extract [--jar PATH] [--mappings PATH]
    redstone_fluid_spec_gate.py --audit [--root DIR]

One table of invariants, two consumers.

`--extract` disassembles the classes the table names out of the pinned 1.21.1
`server.jar` (the nested `META-INF/versions/1.21.1/server-1.21.1.jar`, sha1
59353fb40c36d304f2035d51e7d6e6baa98dc05c) with `javap -p -c -constants` and prints
deterministic JSON: `schema`, `jar_sha1`, and one row per invariant carrying both the
value the bytecode produces and the value this file pins. A row whose bytecode value
disagrees with the pin exits 1, so a number in the table below can only come from a
jar - editing a pin to match Megu's source fails here instead of quietly redefining
vanilla.

`--audit` is the CI gate. It reads Megu's production source and its regression tests
and nothing else: no jar, no Java, no build. Every invariant is PASS (the source
carries the vanilla rule at the pinned value and a regression test pins it) or FAIL
(the rule is gone, the value drifted, or the test that guards it was deleted). The
one exception is the explicit TRACKED_GAPS ledger: a vanilla sub-rule Megu genuinely
does not implement is reported as a tracked gap, never as PASS, and the ledger is
shrink-only - implementing the rule turns that row into a FAIL telling the author to
delete the entry, so a closed gap cannot stay recorded as open. That ledger is empty:
every rule in the table is implemented, and the portal landing search was the last
row to leave it.

Why the values are pinned here rather than read from the jar at audit time: the gate
has to run in a checkout with no jar, and a gate that needs a 51 MiB download before
it can say anything is a gate people skip. The pin and the bytecode are tied together
by `--extract` and by `tests/redstone_fluid_spec_gate_test.py`, which runs the
extraction against the real jar whenever it is present.

Anchors are read, not guessed. Each invariant names the official class and member, the
pinned Mojang mappings resolve them to the obfuscated names javap prints, and a reader
that expects one instruction shape fails closed on any other shape:

  field        a compile-time class constant (`public static final int a = 12;`)
  int_return   a method whose whole body pushes one int and returns it
  conditional  a method that returns one of two ints across an `ifeq`/`ifne` branch,
               with the resolved condition member recorded next to the pair
  multiplier   a method that returns `property * N`
  schedule     the delay this class passes to `LevelAccessor.scheduleTick`
  property     `IntegerProperty.create(name, min, max)` in the class's `static {}`
  is_set       the block constants a method tests with `BlockState.is(Block)`
  non_stick    the block constants `PistonStructureResolver.canStickToEachOther`
               hard-codes for its early-false pair
  json         a datapack value inside the pinned jar (`dimension_type` files)

The Mojang mappings are not redistributable, so they are a user-supplied input like
every other `tools/*_facts.py` tier; only their sha256 is recorded in the output.

Exit: 0 pass, 1 FAIL or a drifted pin, 2 invalid input (a missing jar, mappings,
javap, or a Megu source file is never reported as a pass).
"""
import argparse
from dataclasses import dataclass
import glob
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

from vanilla_graphics_facts import (
    Mappings,
    field_ref,
    int_comment,
    method_name,
    method_ref,
    parse_methods,
    string_comment,
)

ROOT = Path(__file__).resolve().parent.parent

SCHEMA = "megu-redstone-fluid-spec/1"
MINECRAFT = "1.21.1"
JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
NESTED_JAR = "META-INF/versions/1.21.1/server-1.21.1.jar"

DEFAULT_JAR = Path(os.environ.get(
    "MEGU_VANILLA_SERVER_JAR",
    str(Path.home() / ".cache/mc-spine-audit/load/vanilla/server.jar")))
DEFAULT_MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-work/mc121/server.txt")))

REDSTONE = (
    "redstone/src/types.rs",
    "redstone/src/analog.rs",
    "redstone/src/engine.rs",
    "redstone/src/world_model.rs",
    "redstone/src/adapter.rs",
    "redstone/src/lib.rs",
    "redstone/src/tests/core_tests.rs",
    "redstone/src/tests/components_tests.rs",
    "redstone/src/tests/piston_tests.rs",
    "redstone/src/tests/p4b_parity_tests.rs",
    "redstone/src/tests/p6c_redstone_parity_tests.rs",
    "redstone/src/tests/adapter_tests.rs",
    "redstone/src/tests/mod.rs",
)
FLUID = "src/flowing_fluid.rs"
MAIN = "src/main.rs"
MECHANISMS = "src/world_mechanisms.rs"
PROTOCOL = "src/play_protocol.rs"
WORLDGEN = "worldgen/src/worldgen.rs"


class GateError(Exception):
    """A fail-closed input, extraction or audit error."""


def fail(message):
    raise GateError(message)


# --- the invariant table ---------------------------------------------------
#
# Every entry is one vanilla rule, the bytecode anchor that produces its numbers, the
# pinned numbers, and the Megu source markers plus regression tests that must carry it.
# Marker patterns are matched line-anchored against the whole file, and every number
# the pattern captures is compared with the pinned value, so a changed literal is a
# FAIL rather than a marker that still matches the surrounding code.


@dataclass(frozen=True)
class Marker:
    """One required (or, in the gap ledger, forbidden) source shape."""

    label: str
    pattern: str
    value: tuple = ()


@dataclass(frozen=True)
class SourceCheck:
    """What one invariant must look like in Megu's tree."""

    patterns: tuple
    markers: tuple = ()
    tests: tuple = ()
    absent: bool = False


@dataclass(frozen=True)
class Anchor:
    """One bytecode anchor: `reader` over `klass`, optionally narrowed by `member`."""

    klass: str
    reader: str
    member: str = ""

    def label(self):
        klass = self.klass
        if "/" not in klass and ":" not in klass:
            klass = klass.rsplit(".", 1)[-1]
        return "%s#%s%s" % (klass, self.reader, "." + self.member if self.member else "")


@dataclass(frozen=True)
class Invariant:
    key: str
    area: str
    rule: str
    anchors: tuple
    expected: tuple
    checks: tuple
    gap: str = ""


def marker(label, pattern, *value):
    return Marker(label, pattern, tuple(value))


def check(paths, markers=(), tests=(), absent=False):
    return SourceCheck(tuple(paths), tuple(markers), tuple(tests), absent)


PISTON_RESOLVER = "net.minecraft.world.level.block.piston.PistonStructureResolver"
PISTON_BASE = "net.minecraft.world.level.block.piston.PistonBaseBlock"
WIRE = "net.minecraft.world.level.block.RedStoneWireBlock"
REPEATER = "net.minecraft.world.level.block.RepeaterBlock"
COMPARATOR = "net.minecraft.world.level.block.ComparatorBlock"
OBSERVER = "net.minecraft.world.level.block.ObserverBlock"
TORCH = "net.minecraft.world.level.block.RedstoneTorchBlock"
WATER = "net.minecraft.world.level.material.WaterFluid"
LAVA = "net.minecraft.world.level.material.LavaFluid"
PORTAL = "net.minecraft.world.level.portal.PortalShape"
BLOCK_PROPERTIES = "net.minecraft.world.level.block.state.properties.BlockStateProperties"

INVARIANTS = (
    Invariant(
        key="piston.max_push_depth",
        area="piston",
        rule="PistonStructureResolver.MAX_PUSH_DEPTH bounds a whole push at 12 moved "
             "cells; the 13th cell makes resolve() give up and nothing moves.",
        anchors=(Anchor(PISTON_RESOLVER, "field", "MAX_PUSH_DEPTH"),),
        expected=(12,),
        checks=(check(
            REDSTONE,
            (
                marker("push cap constant", r"^(?:pub )?const RS_PISTON_MAX_PUSH: usize = (\d+);$", 12),
                marker("cap enforced while walking the line",
                       r"self\.to_move\.len\(\) >= RS_PISTON_MAX_PUSH"),
            ),
            tests=("memory_piston_respects_the_twelve_block_push_cap",
                   "p4b_parity_piston_twelve_block_push_cap"),
        ),),
    ),
    Invariant(
        key="piston.slime_honey_non_stick",
        area="piston",
        rule="PistonStructureResolver.canStickToEachOther: slime and honey never stick "
             "to each other in either order; every other pair sticks when either side "
             "is sticky.",
        anchors=(Anchor(PISTON_RESOLVER, "non_stick", "canStickToEachOther"),),
        expected=(("honey_block", "slime_block"),),
        checks=(check(
            REDSTONE,
            (
                marker("slime/honey clash pair",
                       r"\(RsSticky::Slime, RsSticky::Honey\)\s*\|\s*"
                       r"\(RsSticky::Honey, RsSticky::Slime\)"),
                marker("one sticky side is enough",
                       r"!slime_honey_clash && \(front\.sticks\(\) \|\| back\.sticks\(\)\)"),
            ),
            tests=("p4b_parity_piston_slime_honey_non_stickiness",
                   "memory_sticky_piston_pulls_back_and_slime_ignores_honey"),
        ),),
    ),
    Invariant(
        key="piston.immovable_blocks",
        area="piston",
        rule="PistonBaseBlock.isPushable refuses, by name, the hard-coded immovable set "
             "(obsidian, crying obsidian, respawn anchor, reinforced deepslate) and the "
             "extended piston/sticky-piston body before any push-reaction check.",
        anchors=(Anchor(PISTON_BASE, "is_set", "isPushable"),),
        expected=(("crying_obsidian", "obsidian", "piston", "reinforced_deepslate",
                   "respawn_anchor", "sticky_piston"),),
        checks=(check(
            REDSTONE,
            (
                marker("hard-coded immovable set",
                       r'"obsidian" \| "crying_obsidian" \| "respawn_anchor" '
                       r'\| "reinforced_deepslate"'),
                marker("immovable short-circuits is_pushable",
                       r"if block\.immovable \{\s*return false;"),
            ),
            tests=("p4b_parity_piston_is_pushable_truth_table",
                   "memory_piston_pushes_registry_blocks_and_stops_at_immovables"),
        ),),
    ),
    Invariant(
        key="piston.retract_pull_vs_drop",
        area="piston",
        rule="PistonBaseBlock retraction: the event choice is sticky-independent in "
             "the bytecode (`dsv` reads isSticky only inside triggerEvent, never in "
             "the selection arm) — TRIGGER_CONTRACT (1) is the default and becomes "
             "TRIGGER_DROP (2) only when the two-out cell is still a mid-extension "
             "moving_piston; the sticky difference lives in the event handling.",
        anchors=(Anchor(PISTON_BASE, "field", "TRIGGER_CONTRACT"),
                 Anchor(PISTON_BASE, "field", "TRIGGER_DROP")),
        expected=(1, 2),
        checks=(check(
            REDSTONE,
            (
                marker("pull event id", r"const EVENT_PULL: u8 = (\d+);", 1),
                marker("drop event id", r"const EVENT_DROP: u8 = (\d+);", 2),
                marker("the mid-flight half-progress check",
                       r"moving\.progress < 0\.5"),
                marker("pull is the selection default",
                       r"_ => EVENT_PULL"),
            ),
            tests=("p4b_parity_sticky_piston_one_tick_drop",
                   "memory_sticky_piston_one_tick_pulse_drops_the_block"),
        ),),
    ),
    Invariant(
        key="redstone.wire_power_range",
        area="redstone",
        rule="BlockStateProperties.POWER is the 0..15 integer property a redstone wire "
             "reads, so no wire carries more than 15 and a line decays one level per "
             "block down to 0.",
        anchors=(Anchor(BLOCK_PROPERTIES, "property", "power"),),
        expected=((0, 15),),
        checks=(check(
            REDSTONE,
            (
                marker("source signal clamped to 15",
                       r"Self::Source \{ weak, strong \} => weak\.max\(strong\)\.min\(15\),"),
                marker("wire decay pinned 15 -> 0",
                       r"assert_eq!\(levels, \(0\.\.=15\)\.rev\(\)\.collect::<Vec<_>>\(\)\);"),
            ),
            tests=("wire_decays_to_zero_and_clears_after_source_removal",),
        ),),
    ),
    Invariant(
        key="redstone.repeater_delay",
        area="redstone",
        rule="RepeaterBlock.getDelay is the DELAY property (1..4) times two game ticks, "
             "so a repeater delays 2, 4, 6 or 8 game ticks.",
        anchors=(Anchor(REPEATER, "multiplier", "getDelay"),),
        expected=(2,),
        checks=(check(
            REDSTONE,
            (
                marker("delay is two ticks per step",
                       r"(\d) \* u64::from\(self\.delay\.clamp\(1, 4\)\)", 2),
            ),
            tests=("repeater_delay_and_pulse_extension_cover_all_settings",),
        ),),
    ),
    Invariant(
        key="redstone.comparator_delay_and_modes",
        area="redstone",
        rule="ComparatorBlock.getDelay is 2 game ticks; COMPARE emits the rear signal "
             "when it is at least the side signal, SUBTRACT emits rear minus side.",
        anchors=(Anchor(COMPARATOR, "int_return", "getDelay"),),
        expected=(2,),
        checks=(check(
            REDSTONE,
            (
                marker("comparator delay", r"const DELAY_TICKS: u64 = (\d+);", 2),
                marker("compare mode", r"RsComparatorMode::Compare if rear >= side => rear,"),
                marker("subtract mode",
                       r"RsComparatorMode::Subtract => rear\.saturating_sub\(side\),"),
            ),
            tests=("comparator_modes_read_wire_sides_and_container_rear_through_one_solid",),
        ),),
    ),
    Invariant(
        key="redstone.observer_pulse",
        area="redstone",
        rule="ObserverBlock schedules every state flip through "
             "LevelAccessor.scheduleTick with 2 game ticks, which is also the width of "
             "the powered pulse it emits.",
        anchors=(Anchor(OBSERVER, "schedule", ""),),
        expected=(2,),
        checks=(check(
            REDSTONE,
            (
                marker("observer pulse width",
                       r"const RS_OBSERVER_PULSE_TICKS: u64 = (\d+);", 2),
            ),
            tests=("p4b_parity_observer_two_tick_pulse",),
        ),),
    ),
    Invariant(
        key="redstone.torch_burnout",
        area="redstone",
        rule="RedstoneTorchBlock burns out after 8 shutoffs inside RECENT_TOGGLE_TIMER "
             "(60 game ticks) and stays dark until RESTART_DELAY (160 game ticks).",
        anchors=(Anchor(TORCH, "field", "RECENT_TOGGLE_TIMER"),
                 Anchor(TORCH, "field", "MAX_RECENT_TOGGLES"),
                 Anchor(TORCH, "field", "RESTART_DELAY"),
                 Anchor(TORCH, "field", "TOGGLE_DELAY")),
        expected=(60, 8, 160, 2),
        checks=(check(
            REDSTONE,
            (
                marker("burnout window", r"const BURNOUT_WINDOW: u64 = (\d+);", 60),
                marker("burnout threshold", r"const BURNOUT_THRESHOLD: usize = (\d+);", 8),
                marker("restart delay", r"const COOLDOWN: u64 = (\d+);", 160),
                marker("toggle delay", r"const DELAY: u64 = (\d+);", 2),
            ),
            tests=("torch_wire_oscillator_burns_out_on_the_eighth_shutoff",
                   "torch_burnout_window_includes_tick_sixty_and_expires_afterward",
                   "floor_and_wall_torches_invert_the_attachment_after_two_ticks"),
        ),),
    ),
    Invariant(
        key="fluid.water_physics",
        area="fluid",
        rule="WaterFluid.getTickDelay is 5 game ticks in every dimension, "
             "WaterFluid.getDropOff is 1 and WaterFluid.getSlopeFindDistance is 4.",
        anchors=(Anchor(WATER, "int_return", "getTickDelay"),
                 Anchor(WATER, "int_return", "getDropOff"),
                 Anchor(WATER, "int_return", "getSlopeFindDistance")),
        expected=(5, 1, 4),
        checks=(check(
            (FLUID,),
            (
                marker("water tick delay",
                       r"match kind \{\s*Kind::Water => (\d+),", 5),
                marker("water drop-off and slope distance",
                       r"Kind::Water => \((\d+), (\d+)\),", 1, 4),
            ),
            tests=("p5b_parity_lava_tick_delay_and_drop_off_are_dimension_aware",
                   "slope_search_prefers_water_drop_reachable_at_four_but_not_lava_two"),
        ),),
    ),
    Invariant(
        key="fluid.lava_physics",
        area="fluid",
        rule="LavaFluid reads DimensionType.ultraWarm: an ultrawarm dimension ticks lava "
             "every 10 game ticks with drop-off 1 and slope distance 4, every other "
             "dimension ticks it every 30 with drop-off 2 and slope distance 2.",
        anchors=(Anchor(LAVA, "conditional", "getTickDelay"),
                 Anchor(LAVA, "conditional", "getDropOff"),
                 Anchor(LAVA, "conditional", "getSlopeFindDistance")),
        expected=((10, 30), (1, 2), (4, 2)),
        checks=(check(
            (FLUID,),
            (
                marker("lava tick delay",
                       r"fn lava_tick_delay\(ultra_warm: bool\) -> u32 \{\s*if ultra_warm \{"
                       r"\s*(\d+)\s*\} else \{\s*(\d+)\s*\}", 10, 30),
                marker("lava drop-off",
                       r"fn lava_drop_off\(ultra_warm: bool\) -> u8 \{\s*if ultra_warm \{"
                       r"\s*(\d+)\s*\} else \{\s*(\d+)\s*\}", 1, 2),
                marker("lava slope distance",
                       r"fn lava_slope_find_distance\(ultra_warm: bool\) -> u8 \{"
                       r"\s*if ultra_warm \{\s*(\d+)\s*\} else \{\s*(\d+)\s*\}", 4, 2),
            ),
            tests=("p5b_parity_lava_tick_delay_and_drop_off_are_dimension_aware",
                   "ultra_warm_switches_the_slope_find_distance"),
        ),),
    ),
    Invariant(
        key="fluid.source_conversion_gamerules",
        area="fluid",
        rule="WaterFluid.canConvertToSource reads the waterSourceConversion gamerule "
             "(default true) and LavaFluid's reads lavaSourceConversion (default "
             "false); the fluid tick takes the resolved flag, it does not assume it.",
        anchors=(),
        expected=(),
        checks=(check(
            (MAIN, MECHANISMS),
            (
                marker("water rule feeds the fluid tick",
                       r"Kind::Water => GR_WATER_SOURCE_CONVERSION\.load\(Ordering::Relaxed\) "
                       r"!= 0,"),
                marker("lava rule feeds the fluid tick",
                       r"Kind::Lava => GR_LAVA_SOURCE_CONVERSION\.load\(Ordering::Relaxed\) "
                       r"!= 0,"),
                marker("water rule name", r'"waterSourceConversion" => GR_WATER_SOURCE_CONVERSION'),
                marker("lava rule name", r'"lavaSourceConversion" => GR_LAVA_SOURCE_CONVERSION'),
                marker("the tick is given the rule",
                       r"source_conversion_enabled\(kind\),"),
            ),
            tests=("gamerule_random_tick_speed_and_damage_rules_take_effect_live",),
        ),),
    ),
    Invariant(
        key="portal.shape_bounds",
        area="portal",
        rule="PortalShape: an interior is at least MIN_WIDTH 2 by MIN_HEIGHT 3, at most "
             "MAX_WIDTH 21 by MAX_HEIGHT 21, and the four frame corners are never read.",
        anchors=(Anchor(PORTAL, "field", "MIN_WIDTH"),
                 Anchor(PORTAL, "field", "MIN_HEIGHT"),
                 Anchor(PORTAL, "field", "MAX_WIDTH"),
                 Anchor(PORTAL, "field", "MAX_HEIGHT")),
        expected=(2, 3, 21, 21),
        checks=(check(
            (PROTOCOL,),
            (
                marker("interior width bounds",
                       r"if hi - lo - 1 < (\d+) \|\| hi - lo - 1 > (\d+)", 2, 21),
                marker("interior height bounds",
                       r"if yhi - ylo - 1 < (\d+) \|\| yhi - ylo - 1 > (\d+)", 3, 21),
                marker("largest accepted portal", r"const NETHER_PORTAL_MAX_CELLS: usize = "
                       r"(\d+) \* (\d+);", 21, 21),
                marker("corners are skipped",
                       r"if \(off == lo \|\| off == hi\) && \(yy == ylo \|\| yy == yhi\)"),
            ),
            tests=("w1_live_wire_obsidian_frame_fire_ignites_nether_portal",),
        ),),
    ),
    Invariant(
        key="portal.horizontal_scale",
        area="portal",
        rule="the_nether.json declares coordinate_scale 8.0 against the Overworld's 1.0, "
             "so a Nether portal hop divides horizontal distance by 8 one way and "
             "multiplies it by 8 the other.",
        anchors=(Anchor("datapack:data/minecraft/dimension_type/the_nether.json",
                        "json", "coordinate_scale"),),
        expected=(8.0,),
        checks=(check(
            (PROTOCOL, WORLDGEN),
            (
                marker("the landing scales by the registered ratio",
                       r"\* policy\.scale_xz"),
                marker("Nether coordinate scale",
                       r"const NETHER_DIMENSION_FACTS: DimensionFacts = DimensionFacts \{"
                       r"[^}]*coordinate_scale: (\d+(?:\.\d+)?),", 8.0),
            ),
            tests=("portal_search_policy_matches_dimension_radii_scales_and_margins",),
        ),),
    ),
    Invariant(
        key="portal.collision_free_landing",
        area="portal",
        rule="PortalShape.findCollisionFreePosition nudges a landing position that "
             "collides with the destination: it searches SAFE_TRAVEL_MAX_ENTITY_XY (4.0) "
             "horizontally and SAFE_TRAVEL_MAX_VERTICAL_DELTA (1.0) vertically for a "
             "free spot before the traveller is placed.",
        anchors=(Anchor(PORTAL, "field", "SAFE_TRAVEL_MAX_ENTITY_XY"),
                 Anchor(PORTAL, "field", "SAFE_TRAVEL_MAX_VERTICAL_DELTA")),
        expected=(4.0, 1.0),
        checks=(check(
            (PROTOCOL,),
            (
                marker("horizontal search cap",
                       r"^const SAFE_TRAVEL_MAX_ENTITY_XY: f32 = (\d+(?:\.\d+)?);$", 4.0),
                marker("vertical search delta",
                       r"^const SAFE_TRAVEL_MAX_VERTICAL_DELTA: f64 = (\d+(?:\.\d+)?);$", 1.0),
                marker("the bytecode owner is cited",
                       r"`PortalShape\.findCollisionFreePosition` \(`eqe\.a\("),
                marker("the probe grows by the vertical delta",
                       r"\[0\.0, SAFE_TRAVEL_MAX_VERTICAL_DELTA, 0\.0\]"),
                marker("the cap short-circuits the search",
                       r"width as f32 > SAFE_TRAVEL_MAX_ENTITY_XY\s*\|\|\s*"
                       r"height as f32 > SAFE_TRAVEL_MAX_ENTITY_XY"),
                marker("each colliding shape grows by half the search radius",
                       r"radius\[0\] / 2\.0, radius\[1\] / 2\.0, radius\[2\] / 2\.0"),
                marker("the answer returns to the traveller's feet",
                       r"Some\(hit\) => \(hit\[0\], hit\[1\] - half, hit\[2\]\),\s*"
                       r"None => pos,"),
                marker("the Nether arrival runs the search",
                       r"let landing = portal_find_collision_free_position\("
                       r"ndim, landing, PLAYER_ENTITY_DIMENSIONS\);"),
            ),
            tests=("portal_collision_free_search_keeps_an_unobstructed_landing",
                   "portal_collision_free_search_nudges_an_obstructed_landing"),
        ),),
    ),
)

# The shrink-only ledger: every entry above that still carries a `gap` reason. A gap row
# passes only while Megu lacks the rule; if any of its absence markers starts matching,
# the row FAILs and the author has to delete the entry instead of leaving a closed gap
# recorded as open. It is empty: every rule in this table is implemented and guarded.
TRACKED_GAPS = tuple(invariant.key for invariant in INVARIANTS if invariant.gap)


# --- javap -------------------------------------------------------------------

PRIMITIVES = frozenset({"int", "boolean", "long", "float", "double", "byte", "short",
                        "char", "void"})
ICONST = {"iconst_m1": -1, "iconst_0": 0, "iconst_1": 1, "iconst_2": 2, "iconst_3": 3,
          "iconst_4": 4, "iconst_5": 5}
BRANCHES = frozenset({"ifeq", "ifne", "iflt", "ifge", "ifgt", "ifle"})
CLASS_CONSTANT = re.compile(r"^  (?P<decl>[^;]*?)\s(?P<name>[\w$]+)(?: = (?P<value>[^;]+))?;$")


def sha1_file(path):
    digest = hashlib.sha1()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def sha256_text(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


class Pinned:
    """The pinned server jar's class files plus the mappings that name them."""

    def __init__(self, jar, mappings_path):
        if not Path(jar).is_file():
            fail("no server jar at %s (--jar or MEGU_VANILLA_SERVER_JAR)" % jar)
        digest = sha1_file(jar)
        if digest != JAR_SHA1:
            fail("not the pinned 1.21.1 server jar: %s is %s, want %s"
                 % (jar, digest, JAR_SHA1))
        if not Path(mappings_path).is_file():
            fail("no official mappings at %s (--mappings or MEGU_VANILLA_MAPPINGS); "
                 "the class files in the jar are obfuscated" % mappings_path)
        self.jar_sha1 = digest
        mapping_text = Path(mappings_path).read_text(encoding="utf-8")
        self.mappings_sha256 = sha256_text(mapping_text)
        self.mappings = Mappings(mapping_text)
        self.reverse = {named: obf for obf, named in self.mappings.classes.items()}
        with zipfile.ZipFile(jar) as outer:
            self.archive = zipfile.ZipFile(io.BytesIO(outer.read(NESTED_JAR)))

    # -- names ------------------------------------------------------------
    def class_obf(self, named):
        found = sorted(obf for obf, name in self.mappings.classes.items() if name == named)
        if len(found) != 1:
            fail("pinned mappings do not name exactly one class %s: %s" % (named, found))
        return found[0]

    def field_obf(self, owner_obf, named):
        found = sorted(obf for obf in self.mappings.fields.get(owner_obf, {})
                       if self.mappings.try_named_field(owner_obf, obf) == named)
        if len(found) != 1:
            fail("pinned mappings do not name exactly one field %s on %s: %s"
                 % (named, owner_obf, found))
        return found[0]

    def javap_type(self, raw):
        raw = raw.strip()
        if raw in PRIMITIVES:
            return raw
        if raw.endswith("[]"):
            return self.javap_type(raw[:-2]) + "[]"
        obf = self.reverse.get(raw)
        if obf is None:
            fail("pinned mappings have no class for parameter type %s" % raw)
        return obf

    def javap_params(self, entry):
        """`int getTickDelay(net.minecraft...LevelReader)` -> `dcz`."""
        start = entry.find("(")
        end = entry.rfind(")")
        params = entry[start + 1:end].strip()
        if not params:
            return ""
        parts = []
        depth = 0
        current = ""
        for char in params:
            if char == "<":
                depth += 1
            elif char == ">":
                depth -= 1
            if char == "," and depth == 0:
                parts.append(current.strip())
                current = ""
            else:
                current += char
        parts.append(current.strip())
        return ", ".join(self.javap_type(part) for part in parts)

    def method(self, owner_named, named):
        """(obf name, javap parameter list) for the single member `named`."""
        owner_obf = self.class_obf(owner_named)
        found = sorted({(obf, self.javap_params(entry))
                        for obf, entries in self.mappings.methods.get(owner_obf, {}).items()
                        for entry in entries if method_name(entry) == named})
        if len(found) != 1:
            fail("pinned mappings do not name exactly one member %s.%s: %s"
                 % (owner_named, named, found))
        return found[0]

    def condition_name(self, owner_obf, operand):
        match = method_ref(operand, owner_obf)
        if match is None:
            return None
        resolved = self.mappings.try_overload_name(*match)
        if resolved is None:
            return None
        owner = self.mappings.named_class(match[0]) or match[0]
        return "%s.%s" % (owner, resolved)


class Disassembly:
    """javap output for the pinned jar's classes, one class at a time."""

    def __init__(self, pinned, work):
        self.pinned = pinned
        self.work = work
        self._text = {}
        self._methods = {}

    def text(self, owner_named):
        if owner_named not in self._text:
            self._text[owner_named] = self._run(owner_named, self.pinned.class_obf(owner_named))
        return self._text[owner_named]

    def _run(self, owner_named, obf):
        member = obf + ".class"
        try:
            payload = self.pinned.archive.read(member)
        except KeyError:
            fail("the pinned jar has no class %s (%s.class)" % (owner_named, obf))
        (self.work / member).write_bytes(payload)
        if shutil.which("javap") is None:
            raise OSError("javap is required for --extract: install a JDK")
        result = subprocess.run(["javap", "-p", "-c", "-constants", "-cp", str(self.work), obf],
                                capture_output=True, text=True, check=False, timeout=300)
        if result.returncode != 0:
            fail("javap over %s failed: %s" % (owner_named, result.stderr.strip()))
        return result.stdout

    def methods(self, owner_named):
        if owner_named not in self._methods:
            self._methods[owner_named] = parse_methods(self.text(owner_named))
        return self._methods[owner_named]

    def constants(self, owner_named):
        """{obf field: value} for the class-level compile-time constants javap printed."""
        values = {}
        for line in self.text(owner_named).splitlines():
            match = CLASS_CONSTANT.match(line)
            if not match or match.group("value") is None:
                continue
            raw = match.group("value").strip()
            try:
                values[match.group("name")] = int(raw)
            except ValueError:
                try:
                    values[match.group("name")] = float(raw.rstrip("fFdD"))
                except ValueError:
                    continue
        return values

    def body(self, owner_named, named):
        """The javap body of the one member `named`, whatever its overloads."""
        return named_body(self.methods(owner_named), owner_named, named, self.pinned)


def named_body(methods, owner_named, named, pinned):
    """The one javap body of `owner_named.named`, matched by name and parameters."""
    obf, params = pinned.method(owner_named, named)
    found = []
    for signature, body in methods.items():
        paren = signature.find("(")
        if (signature[:paren].split()[-1] == obf
                and signature[paren + 1:signature.rfind(")")].strip() == params):
            found.append(body)
    if len(found) != 1:
        fail("%s.%s(%s) is not a single method in the disassembly"
             % (owner_named, obf, params))
    return found[0]


def push_int(instruction):
    """The int a single instruction pushes, or None when it pushes anything else."""
    opcode, operand = instruction
    if opcode in ICONST:
        return ICONST[opcode]
    if opcode in ("bipush", "sipush"):
        return int(operand.strip())
    if opcode in ("ldc", "ldc_w"):
        return int_comment(operand)
    return None


def int_return(body, what):
    if len(body) != 2 or body[1][0] != "ireturn":
        fail("%s is not a constant-returning int method: %s" % (what, body))
    value = push_int(body[0])
    if value is None:
        fail("%s does not push one int constant: %s" % (what, body[0]))
    return value


def conditional_int(body, what, pinned, owner_obf):
    """The (when-true, when-false) pair across the method's only branch."""
    index = next((i for i, (opcode, _) in enumerate(body) if opcode in BRANCHES), None)
    if index is None or len(body) != index + 5:
        fail("%s is not the two-armed int branch javap shape: %s" % (what, body))
    when_true = push_int(body[index + 1])
    when_false = push_int(body[index + 3])
    if (when_true is None or body[index + 2][0] != "goto"
            or when_false is None or body[index + 4][0] != "ireturn"):
        fail("%s is not `<branch>, int, goto, int, ireturn`: %s" % (what, body[index:]))
    condition = None
    for opcode, operand in reversed(body[:index]):
        if opcode in ("invokeinterface", "invokevirtual", "invokestatic"):
            condition = pinned.condition_name(owner_obf, operand)
            if condition is not None:
                break
    if condition is None:
        fail("%s branches on no resolvable member" % what)
    return [when_true, when_false], condition


def int_multiplier(body, what):
    if len(body) < 3 or body[-2][0] != "imul" or body[-1][0] != "ireturn":
        fail("%s does not return `property * N`: %s" % (what, body[-3:]))
    value = push_int(body[-3])
    if value is None:
        fail("%s multiplies by no int constant: %s" % (what, body[-3]))
    return value


def property_range(methods, name, pinned):
    body = methods.get("static {}")
    if body is None:
        fail("no static initializer to read the %r property from" % name)
    for index, (opcode, operand) in enumerate(body):
        if opcode not in ("ldc", "ldc_w") or string_comment(operand) != name:
            continue
        if index + 3 >= len(body):
            fail("the %r property declaration runs past the initializer" % name)
        low = push_int(body[index + 1])
        high = push_int(body[index + 2])
        match = method_ref(body[index + 3][1], None)
        if low is None or high is None or match is None:
            fail("the %r property is not `IntegerProperty.create(name, min, max)`" % name)
        owner = pinned.mappings.named_class(match[0])
        if owner != "net.minecraft.world.level.block.state.properties.IntegerProperty":
            fail("the %r property is created by %s, not IntegerProperty" % (name, owner))
        if not match[2].startswith("(Ljava/lang/String;II)L"):
            fail("the %r property is created with %s" % (name, match[2]))
        return [low, high]
    fail("the pinned jar's static initializer declares no %r property" % name)


def schedule_delay(methods, owner_named, owner_obf, pinned):
    """The one constant delay this class passes to LevelAccessor.scheduleTick."""
    delays = set()
    for body in methods.values():
        for index, (opcode, operand) in enumerate(body):
            if opcode not in ("invokeinterface", "invokevirtual", "invokestatic"):
                continue
            match = method_ref(operand, owner_obf)
            if match is None or match[2] != "(Ljd;Ldfy;I)V":
                continue
            if pinned.mappings.try_overload_name(*match) != "scheduleTick":
                continue
            delay = push_int(body[index - 1]) if index else None
            if delay is not None:
                delays.add(delay)
    if len(delays) != 1:
        fail("%s schedules with %s game ticks, not one constant" % (owner_named, sorted(delays)))
    return delays.pop()


def is_set_blocks(methods, owner_named, member, owner_obf, pinned):
    """The block constants `member` tests through `BlockState.is(Block)`."""
    body = named_body(methods, owner_named, member, pinned)
    blocks = set()
    for index in range(len(body) - 1):
        if body[index][0] != "getstatic" or body[index + 1][0] != "invokevirtual":
            continue
        call = method_ref(body[index + 1][1], owner_obf)
        if call is None or call[2] != "(Ldfy;)Z":
            continue
        tested = field_ref(body[index][1], owner_obf)
        resolved = pinned.mappings.try_named_field(*tested) if tested else None
        if resolved is not None:
            blocks.add(resolved.lower())
    if not blocks:
        fail("%s.%s tests no block constant through BlockState.is" % (owner_named, member))
    return sorted(blocks)


def non_stick_pair(methods, owner_named, owner_obf, pinned):
    """The block pair `canStickToEachOther` refuses, read from its early-false arms."""
    body = named_body(methods, owner_named, "canStickToEachOther", pinned)
    blocks = set()
    for opcode, operand in body:
        if opcode != "getstatic":
            continue
        target = field_ref(operand, owner_obf)
        resolved = pinned.mappings.try_named_field(*target) if target else None
        if resolved is not None:
            blocks.add(resolved.lower())
    # The two refusals are the arms before the method's first `return true`; the
    # final `iconst_0` is the false answer of the trailing `||`, not a third refusal.
    first_true = next((index for index, (opcode, _) in enumerate(body)
                       if opcode == "iconst_1"), len(body))
    refusals = sum(1 for index in range(max(first_true - 1, 0))
                   if body[index][0] == "iconst_0" and body[index + 1][0] == "ireturn")
    if len(blocks) != 2 or refusals != 2:
        fail("%s.canStickToEachOther is not the two-arm refusal over two blocks: "
             "%s / %s refusals" % (owner_named, sorted(blocks), refusals))
    return sorted(blocks)


def read_anchor(anchor, disassembly, pinned):
    """The value one anchor produces, as JSON-friendly data."""
    owner = anchor.klass
    if anchor.reader == "field":
        owner_obf = pinned.class_obf(owner)
        wanted = pinned.field_obf(owner_obf, anchor.member)
        constants = disassembly.constants(owner)
        if wanted not in constants:
            fail("%s.%s is not a compile-time constant in the pinned jar"
                 % (owner, anchor.member))
        return [constants[wanted]]
    if anchor.reader == "int_return":
        body = disassembly.body(owner, anchor.member)
        return [int_return(body, "%s.%s" % (owner, anchor.member))]
    if anchor.reader == "multiplier":
        body = disassembly.body(owner, anchor.member)
        return [int_multiplier(body, "%s.%s" % (owner, anchor.member))]
    if anchor.reader == "conditional":
        body = disassembly.body(owner, anchor.member)
        values, condition = conditional_int(body, "%s.%s" % (owner, anchor.member),
                                            pinned, pinned.class_obf(owner))
        return [{"ultra_warm": values[0], "else": values[1], "condition": condition}]
    if anchor.reader == "schedule":
        return [schedule_delay(disassembly.methods(owner), owner,
                               pinned.class_obf(owner), pinned)]
    if anchor.reader == "property":
        return [property_range(disassembly.methods(owner), anchor.member, pinned)]
    if anchor.reader == "is_set":
        return [is_set_blocks(disassembly.methods(owner), owner, anchor.member,
                              pinned.class_obf(owner), pinned)]
    if anchor.reader == "non_stick":
        return [non_stick_pair(disassembly.methods(owner), owner,
                               pinned.class_obf(owner), pinned)]
    if anchor.reader == "json":
        member = anchor.klass.split(":", 1)[1]
        payload = json.loads(pinned.archive.read(member))
        if anchor.member not in payload:
            fail("%s in the pinned jar has no %r" % (member, anchor.member))
        return [payload[anchor.member]]
    fail("unknown anchor reader %r" % anchor.reader)


def same(left, right):
    if isinstance(left, str) or isinstance(right, str):
        return left == right
    return float(left) == float(right)


def extract(jar, mappings_path):
    """The deterministic bytecode spec JSON, plus every pin the bytecode disagrees with."""
    pinned = Pinned(jar, mappings_path)
    rows = {}
    drifted = []
    with tempfile.TemporaryDirectory(prefix="megu-rfspec-") as tmp:
        disassembly = Disassembly(pinned, Path(tmp))
        for invariant in INVARIANTS:
            anchors = []
            numbers = []
            pins = []
            for anchor, want in zip(invariant.anchors, invariant.expected):
                values = read_anchor(anchor, disassembly, pinned)
                anchors.append({"anchor": anchor.label(), "bytecode": values,
                                "pinned": _flat([want])})
                numbers.extend(_flat(values))
                pins.extend(_flat([want]))
            match = (len(numbers) == len(pins)
                     and all(same(left, right) for left, right in zip(numbers, pins)))
            if invariant.anchors and not match:
                drifted.append("%s: bytecode %s, pinned %s"
                               % (invariant.key, numbers, pins))
            rows[invariant.key] = {
                "area": invariant.area,
                "rule": invariant.rule,
                "anchors": anchors,
                "bytecode": numbers,
                "pinned": pins,
                "match": match,
                "tracked_gap": bool(invariant.gap),
            }
    payload = {
        "schema": SCHEMA,
        "minecraft": MINECRAFT,
        "jar_sha1": pinned.jar_sha1,
        "nested_jar": NESTED_JAR,
        "mappings_sha256": pinned.mappings_sha256,
        "tracked_gaps": list(TRACKED_GAPS),
        "invariants": rows,
    }
    return payload, drifted


def _flat(values):
    """Flatten one invariant's extracted or pinned values into a comparable list."""
    out = []
    for value in values:
        if isinstance(value, dict):
            out.extend([value["ultra_warm"], value["else"]])
        elif isinstance(value, (list, tuple)):
            out.extend(value)
        else:
            out.append(value)
    return out


# --- audit -------------------------------------------------------------------


def read_tree(root, patterns):
    """Concatenate every file `patterns` expands to under `root`.

    A matched `.rs` path is one *logical module*: `src/play_protocol.rs` also
    stands for its `include!` siblings and its `foo/**/*.rs` tree, so a marker
    that moves into a split file still counts as present (and an `absent`
    marker is still observed wherever it declares itself).
    """
    from rust_module_files import expand_rust_module

    chunks = []
    missing = []
    seen = set()
    for pattern in patterns:
        matches = sorted(glob.glob(str(Path(root) / pattern)))
        if not matches:
            missing.append(pattern)
        for path in matches:
            members = expand_rust_module(Path(path)) or [Path(path)]
            for member in members:
                if member in seen:
                    continue
                seen.add(member)
                chunks.append(member.read_text(encoding="utf-8", errors="replace"))
    return "\n".join(chunks), missing


def audit_invariant(root, invariant):
    """(status, detail) for one invariant: pass, fail or gap."""
    problems = []
    for source in invariant.checks:
        text, missing = read_tree(root, source.patterns)
        if missing:
            problems.append("no file matches %s" % ", ".join(missing))
            continue
        for item in source.markers:
            match = re.search(item.pattern, text, re.MULTILINE)
            if source.absent:
                if match:
                    problems.append("%s still carries %s" % (
                        "/".join(source.patterns), item.label))
                continue
            if match is None:
                problems.append("%s is missing %s" % ("/".join(source.patterns), item.label))
                continue
            got = [float(group) for group in match.groups()]
            if item.value and (len(got) != len(item.value)
                               or not all(same(a, b) for a, b in zip(got, item.value))):
                problems.append("%s %s is %s, not %s" % (
                    "/".join(source.patterns), item.label, _fmt(got), _fmt(item.value)))
        if source.absent:
            continue
        for name in source.tests:
            if not re.search(r"fn\s+" + re.escape(name) + r"\s*\(", text):
                problems.append("%s has no regression test %s()" % (
                    "/".join(source.patterns), name))
    if invariant.gap:
        if problems:
            return "fail", "the tracked gap looks implemented (%s); delete the ledger " \
                           "entry in TRACKED_GAPS" % "; ".join(problems)
        return "gap", invariant.gap
    if problems:
        return "fail", "; ".join(problems)
    return "pass", ""


def _fmt(values):
    return "(%s)" % ", ".join("%g" % value for value in values)


def describe(invariant):
    """The bytecode anchors an invariant reads, for the report's second column."""
    if not invariant.anchors:
        return "gamerule plumbing"
    return ", ".join(anchor.label() for anchor in invariant.anchors)


def audit(root):
    """Print one line per invariant; return True when nothing FAILed."""
    root = Path(root)
    if not (root / "src").is_dir():
        fail("%s has no src/ directory; --root must be the Megu checkout" % root)
    winners = 0
    failures = 0
    gaps = 0
    print("redstone-fluid spec gate: %d invariants (%d tracked gaps) under %s"
          % (len(INVARIANTS), len(TRACKED_GAPS), root))
    for invariant in INVARIANTS:
        status, detail = audit_invariant(root, invariant)
        if status == "pass":
            winners += 1
            print("PASS  %-38s %s" % (invariant.key, describe(invariant)))
        elif status == "gap":
            gaps += 1
            print("GAP   %-38s %s" % (invariant.key, detail))
        else:
            failures += 1
            print("FAIL  %-38s %s" % (invariant.key, detail))
    print("redstone-fluid spec gate: %d pass, %d tracked gap(s), %d fail"
          % (winners, gaps, failures))
    return failures == 0


def main(argv):
    parser = argparse.ArgumentParser(
        description="Bytecode-grounded 1.21.1 redstone, piston, fluid and portal spec gate.")
    parser.add_argument("--extract", action="store_true",
                        help="disassemble the pinned jar and print the spec JSON")
    parser.add_argument("--audit", action="store_true",
                        help="audit Megu's source and tests against the pinned spec")
    parser.add_argument("--jar", default=str(DEFAULT_JAR),
                        help="pinned 1.21.1 server.jar (default: %(default)s)")
    parser.add_argument("--mappings", default=str(DEFAULT_MAPPINGS),
                        help="pinned official mappings (default: %(default)s)")
    parser.add_argument("--root", default=str(ROOT),
                        help="Megu checkout to audit (default: %(default)s)")
    args = parser.parse_args(argv)
    if args.extract == args.audit:
        print("redstone-fluid spec gate: one of --extract or --audit is required",
              file=sys.stderr)
        return 2
    try:
        if args.extract:
            payload, drifted = extract(args.jar, args.mappings)
            print(json.dumps(payload, indent=2, sort_keys=True))
            if drifted:
                for line in drifted:
                    print("redstone-fluid spec gate: drifted pin - %s" % line,
                          file=sys.stderr)
                return 1
            return 0
        return 0 if audit(args.root) else 1
    except GateError as error:
        print("redstone-fluid spec gate: %s" % error, file=sys.stderr)
        return 2
    except OSError as error:
        print("redstone-fluid spec gate: %s" % error, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
