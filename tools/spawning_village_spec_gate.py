#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Spawning / slime / breeding / villager spec gate: 1.21.1 bytecode in, Megu audit out.

Two halves over one reference. The reference is the pinned 1.21.1 `server.jar`
(sha1 `59353fb40c36d304f2035d51e7d6e6baa98dc05c`; the classes live in the nested
`META-INF/versions/1.21.1/server-1.21.1.jar`). Its class files are obfuscated, so
official names come from Mojang's mappings for the same build
(`MEGU_VANILLA_MAPPINGS`, default the checkout-local
`~/.cache/megu-work/mc121/server.txt`). A name the mappings do not carry is an
error, never a guess.

  --extract --jar PATH     disassemble the owning classes with `javap -p -c`, read
                           each invariant out of the bytecode, and print it as
                           deterministic JSON (`schema:
                           "megu-spawning-village-spec/1"`). This is the half that
                           needs the jar, a JDK and the mappings.

  --audit [--root DIR]     hermetic: no jar, no JDK, no mappings. It checks every
                           invariant against Megu's production source and its
                           regression anchors, consuming `SPEC` below.

Why the split: a gate that re-reads the jar cannot run in CI (the jar is not
redistributable and `javap` needs a full JDK), and a gate that only greps the
source is a hand-maintained table with extra steps. `--extract` is the oracle,
`SPEC` is its frozen answer, and a test compares the two, so the audit's numbers
are never re-typed by hand. `--audit` is what CI runs.

What the audit treats as a failure:

* a missing or renamed production site for an invariant (the rule moved, was
  deleted, or the constant drifted);
* a missing regression anchor for an invariant that has one;
* a `TRACKED_GAPS` entry that is no longer true. The ledger is shrink-only: when
  the gap closes the audit fails and demands the entry be deleted, so a gap can
  never quietly outlive its defect. `MAX_TRACKED_GAPS` is the ratchet that keeps
  a new gap from being added without an explicit decision.

Coverage is reported, not claimed: an invariant with no regression anchor prints
`TEST ANCHORS 0`, so the audit never implies a test that does not exist. One
surface is in that state today (`creature_spawn_cycle`) and is listed in the
report rather than hidden.

`--extract` and `--audit` are separate runs; when both flags are given, `--extract`
wins and only the spec is printed. CI calls `--audit` alone.

Exit codes: 0 the audited surface matches the spec; 1 at least one invariant, test
anchor or ledger entry is wrong; 2 invalid input (absent jar, wrong jar, absent
mappings, no `javap`, no audit root).
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

SCHEMA = "megu-spawning-village-spec/1"
AUDIT_SCHEMA = "megu-spawning-village-spec-audit/1"
JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
NESTED_JAR = "META-INF/versions/1.21.1/server-1.21.1.jar"
MAPPINGS_ENV = "MEGU_VANILLA_MAPPINGS"
DEFAULT_MAPPINGS = "~/.cache/megu-work/mc121/server.txt"
REPO_ROOT = Path(__file__).resolve().parents[1]

#: Official class names, by the section that reads them. Nested classes keep the
#: `$` the mappings file uses.
CLASSES = {
    "mob_category": "net.minecraft.world.entity.MobCategory",
    "mob": "net.minecraft.world.entity.Mob",
    "natural_spawner": "net.minecraft.world.level.NaturalSpawner",
    "server_chunk_cache": "net.minecraft.server.level.ServerChunkCache",
    "worldgen_random": "net.minecraft.world.level.levelgen.WorldgenRandom",
    "slime": "net.minecraft.world.entity.monster.Slime",
    "level_time_access": "net.minecraft.world.level.LevelTimeAccess",
    "dimension_type": "net.minecraft.world.level.dimension.DimensionType",
    "animal": "net.minecraft.world.entity.animal.Animal",
    "ageable_mob": "net.minecraft.world.entity.AgeableMob",
    "villager": "net.minecraft.world.entity.npc.Villager",
    "gossip_container": "net.minecraft.world.entity.ai.gossip.GossipContainer",
    "entity_gossips": "net.minecraft.world.entity.ai.gossip.GossipContainer$EntityGossips",
    "gossip_type": "net.minecraft.world.entity.ai.gossip.GossipType",
    "golem_sensor": "net.minecraft.world.entity.ai.sensing.GolemSensor",
    "raid": "net.minecraft.world.entity.raid.Raid",
    "raider_type": "net.minecraft.world.entity.raid.Raid$RaiderType",
    "difficulty": "net.minecraft.world.Difficulty",
}

#: The spawn-cap order `MobCategory.<clinit>` declares. `misc` is not a spawn row
#: (`maxInstances == -1`, and `NaturalSpawner` refuses to spawn for it).
CAP_ORDER = (
    "monster",
    "creature",
    "ambient",
    "axolotls",
    "underground_water_creature",
    "water_creature",
    "water_ambient",
)

#: The raider order `RaiderType.<clinit>` declares.
RAIDER_ORDER = ("vindicator", "evoker", "pillager", "witch", "ravager")

#: The gossip order `GossipType.<clinit>` declares.
GOSSIP_ORDER = ("major_negative", "minor_negative", "minor_positive", "major_positive", "trading")


class SpecError(Exception):
    """The reference input cannot answer the question asked (exit 2)."""


# --------------------------------------------------------------------------- #
# Official mappings
# --------------------------------------------------------------------------- #

_CLASS_LINE = re.compile(r"^(?P<named>[^\s#][^\s]*)\s+->\s+(?P<obf>[^\s:]+):$")
_MEMBER_LINE = re.compile(r"^\s+(?:(?P<start>\d+):(?P<end>\d+):)?(?P<left>\S.*?)\s+->\s+(?P<obf>\S+)$")


class Mappings:
    """Pinned official mappings: `named -> obf` for classes and their members.

    Members may be overloaded, so a bare official name can map to several
    obfuscated names; callers that need one demand an exact arity and fail closed
    otherwise. An obf name is not stable across builds, so a name the file does not
    carry is an error rather than a fallback.
    """

    def __init__(self, path):
        self.path = Path(path)
        if not self.path.is_file():
            raise SpecError(f"mappings absent: {self.path} (set {MAPPINGS_ENV})")
        self.classes = {}
        self._named = {}
        self.fields = {}
        self.methods = {}
        owner = None
        for line in self.path.read_text(encoding="utf-8", errors="replace").splitlines():
            if not line.strip() or line.startswith("#"):
                continue
            match = _CLASS_LINE.match(line)
            if match:
                owner = match.group("obf")
                self.classes[owner] = match.group("named")
                self._named[match.group("named")] = owner
                self.fields.setdefault(owner, {})
                self.methods.setdefault(owner, {})
                continue
            match = _MEMBER_LINE.match(line)
            if not match or owner is None:
                continue
            left = match.group("left")
            obf = match.group("obf")
            if "(" in left:
                name = left[: left.index("(")].rsplit(" ", 1)[-1]
                params = left[left.index("(") + 1 : left.rindex(")")] if ")" in left else ""
                types = [part for part in params.split(",") if part]
                self.methods[owner].setdefault(name, []).append((obf, types))
            else:
                self.fields[owner][left.rsplit(" ", 1)[-1]] = obf

    def class_obf(self, named):
        obf = self._named.get(named)
        if obf is None:
            raise SpecError(f"mappings do not name {named}")
        return obf

    def field_obf(self, owner, name):
        obf = self.fields.get(self.class_obf(owner), {}).get(name)
        if obf is None:
            raise SpecError(f"mappings do not name {owner}.{name} as a field")
        return obf

    def method_spec(self, owner, name, arity=None):
        """`(obf_name, param_types)` for one official method."""
        rows = self.methods.get(self.class_obf(owner), {}).get(name)
        if not rows:
            raise SpecError(f"mappings do not name {owner}.{name} as a method")
        if arity is not None:
            rows = [row for row in rows if len(row[1]) == arity]
            if len(rows) != 1:
                raise SpecError(f"{owner}.{name} has {len(rows)} {arity}-argument forms")
        elif len(rows) != 1:
            raise SpecError(f"{owner}.{name} is overloaded; pass an arity")
        return rows[0]

    def method_obf(self, owner, name, arity=None):
        return self.method_spec(owner, name, arity)[0]

    def param_obf(self, official):
        """The obfuscated spelling `javap` prints for one official parameter type.

        A reference type is named by its class mapping, a primitive and a JDK type
        print as themselves, and `[]`/generics are carried through so
        `EntityType<? extends X>` and `int[]` still compare.
        """
        official = official.strip()
        if official.endswith("[]"):
            return self.param_obf(official[:-2]) + "[]"
        if "<" in official:
            official = official[: official.index("<")]
        return self._named.get(official, official)


# --------------------------------------------------------------------------- #
# javap reading
# --------------------------------------------------------------------------- #

_INSTR = re.compile(
    r"^\s+(?P<offset>\d+):\s+(?P<op>[a-z][a-z0-9_]*)(?:,\s+\d+)?(?:\s+(?P<operand>\S+))?"
    r"(?:\s+//\s*(?P<comment>.*))?$"
)
_SWITCH_HEAD = re.compile(r"^\s+(?P<offset>\d+):\s+(?:tableswitch|lookupswitch)\b")
_SWITCH_CASE = re.compile(
    r"^\s+(?:(?P<key>-?\d+):\s+(?P<target>\d+)|(?P<default>default):\s+(?P<dtarget>\d+))\s*$"
)
_CONST_COMMENT = re.compile(r"^(String|int|long|float|double|Class)\s+(.*)$")


def instructions(text):
    """Every `javap -c` instruction line, in order, as dictionaries."""
    return [match.groupdict() for match in map(_INSTR.match, text.splitlines()) if match]


def constant(instr):
    """`(kind, value)` for an instruction that pushes a literal, else None."""
    op = instr["op"]
    if op.startswith("iconst_"):
        return ("int", -1 if op == "iconst_m1" else int(op[len("iconst_") :]))
    if op in ("bipush", "sipush"):
        return ("int", int(instr["operand"]))
    if op.startswith("fconst_"):
        return ("float", float(op[len("fconst_") :]))
    if op.startswith("lconst_"):
        return ("long", int(op[len("lconst_") :]))
    if op in ("ldc", "ldc_w", "ldc2_w"):
        match = _CONST_COMMENT.match((instr["comment"] or "").strip())
        if not match:
            return None
        kind, raw = match.group(1), match.group(2).strip()
        if kind == "String":
            return ("string", raw)
        if kind == "int":
            return ("int", int(raw))
        if kind == "long":
            return ("long", int(raw.rstrip("lL")))
        if kind in ("float", "double"):
            return (kind, float(raw.rstrip("fdFD")))
        return ("class", raw)
    return None


def constants(text):
    """The literal pushes of one instruction block, in bytecode order."""
    return [row for row in (constant(instr) for instr in instructions(text)) if row is not None]


def literals(text, kind):
    """Distinct literal values of one kind, in first-use order."""
    seen = []
    for row_kind, value in constants(text):
        if row_kind == kind and value not in seen:
            seen.append(value)
    return seen


def members(text):
    """`[(signature, body)]` for every member of one disassembled class."""
    out = []
    signature = None
    body = []
    for line in text.splitlines():
        if line.startswith("  ") and not line.startswith("   ") and line.rstrip().endswith(";"):
            if signature is not None:
                out.append((signature, "\n".join(body)))
            signature = line.strip()[:-1]
            body = []
        elif signature is not None:
            body.append(line)
    if signature is not None:
        out.append((signature, "\n".join(body)))
    return out


def split_signature(signature):
    """`(prefix, name, params)` for a javap member signature.

    javap prints parameters with spaces (`a(int, int, long)`), so the name is the
    identifier before the first `(`, not the last blank-separated token.
    """
    paren = signature.find("(")
    if paren < 0:
        head, _, name = signature.rpartition(" ")
        return head, name, ""
    head = signature[:paren]
    name = head.rsplit(" ", 1)[-1]
    prefix = head[: len(head) - len(name)].strip()
    params = signature[paren + 1 : signature.rindex(")")] if ")" in signature else ""
    return prefix, name, params


def param_count(params):
    return 0 if not params.strip() else len(params.split(","))


def raw_param(text):
    """One javap parameter with generics removed (`bsx<? extends ckm>` -> `bsx`)."""
    text = text.strip()
    if text.endswith("[]"):
        return raw_param(text[:-2]) + "[]"
    if "<" in text:
        return text[: text.index("<")]
    return text


def member_body(text, name, arity=None, types=None):
    """The single *method* called `name`, of that arity and parameter list.

    Fields are skipped: an enum constant's field name can collide with a method
    name (`MobCategory.WATER_AMBIENT` is field `g`, and `getNoDespawnDistance`
    is method `g`), so only a member with a parameter list is a method.

    `types` is the mapping's parameter list, already spelled the way `javap`
    prints it. `Animal` and `WorldgenRandom` each have several `a` methods of one
    arity, so arity alone does not identify a method; the parameter list does.
    """
    want = None if types is None else [raw_param(kind) for kind in types]
    found = []
    for signature, body in members(text):
        if "(" not in signature:
            continue
        _, member, params = split_signature(signature)
        if member != name or (arity is not None and param_count(params) != arity):
            continue
        if want is not None:
            actual = [raw_param(part) for part in params.split(",") if part.strip()]
            if actual != want:
                continue
        found.append(body)
    if len(found) != 1:
        raise SpecError(f"expected one {name}/{arity} member, found {len(found)}")
    return found[0]


def constructor_body(text, self_name, arity):
    """The `arity`-argument constructor of the class whose file this is."""
    return member_body(text, self_name, arity)


def clinit_body(text):
    """The `static {}` block of one class."""
    for signature, body in members(text):
        if signature.replace("static", "").strip() == "{}":
            return body
    raise SpecError("class has no static initializer")


def method_body(text, maps, owner, name, arity):
    """The body of `owner.name`, resolved to its obfuscated name through the mappings."""
    obf, types = maps.method_spec(owner, name, arity)
    return member_body(text, obf, arity, [maps.param_obf(kind) for kind in types])


def switch_table(body):
    """`({case_key: target_offset}, default_target)` for the block's switch."""
    lines = body.splitlines()
    for index, line in enumerate(lines):
        if not _SWITCH_HEAD.match(line):
            continue
        cases = {}
        default = None
        cursor = index + 1
        while cursor < len(lines):
            match = _SWITCH_CASE.match(lines[cursor])
            if not match:
                break
            if match.group("default") is not None:
                default = int(match.group("dtarget"))
            else:
                cases[int(match.group("key"))] = int(match.group("target"))
            cursor += 1
        return cases, default
    raise SpecError("block has no switch")


def switch_values(body):
    """`({case_key: returned int}, default_int)` resolved through `iconst`/`ireturn`.

    Only a target that is a single literal push resolves; anything else is an
    error, because a partly-read difficulty table is worse than none.
    """
    cases, default = switch_table(body)
    by_offset = {int(instr["offset"]): instr for instr in instructions(body)}

    def resolve(offset):
        instr = by_offset.get(offset)
        if instr is None:
            raise SpecError(f"switch target {offset} is not an instruction")
        value = constant(instr)
        if value is None or value[0] != "int":
            raise SpecError(f"switch target {offset} is not a literal push")
        return value[1]

    return {key: resolve(target) for key, target in cases.items()}, resolve(default)


def enum_rows(body, arity):
    """Constructor literals for each enum constant in a `<clinit>`.

    Every enum constant is `new <class>(NAME, ordinal, ...)`; the literals pushed
    between `new` and `invokespecial "<init>"` are exactly its constructor
    arguments, which for the enums read here are all literals.
    """
    rows = []
    pending = []
    for instr in instructions(body):
        if instr["op"] == "new":
            pending = []
            continue
        row = constant(instr)
        if row is not None:
            pending.append(row[1])
        if (instr["comment"] or "").startswith('Method "<init>"'):
            if len(pending) < arity:
                raise SpecError(f"enum constant with {len(pending)} literals, want {arity}")
            rows.append(pending[-arity:])
    if not rows:
        raise SpecError("no enum constants in the initializer")
    return rows


def int_arrays(body):
    """`[(constant_name, [table values])]` for the `new int[N]` tables an enum builds."""
    rows = []
    pending = []
    size = None
    slots = {}
    for instr in instructions(body):
        op = instr["op"]
        if op == "new":
            pending, size, slots = [], None, {}
            continue
        if op == "newarray":
            size = pending[-1][1] if pending and pending[-1][0] == "int" else None
            slots = {}
            continue
        if op == "iastore" and size is not None:
            if len(pending) >= 2:
                slots[pending[-2][1]] = pending[-1][1]
            continue
        row = constant(instr)
        if row is not None:
            pending.append(row)
        if (instr["comment"] or "").startswith('Method "<init>"'):
            if size is None or not pending:
                raise SpecError("enum constant without an int table")
            rows.append((pending[0][1], [slots.get(index, 0) for index in range(size)]))
    return rows


def float_array_to_field(body, field_obf):
    """The `new float[N]` literal array stored into `field_obf`."""
    values = []
    for instr in instructions(body):
        if instr["op"] == "newarray" and instr["operand"] == "float":
            values = []
            continue
        row = constant(instr)
        if row is not None:
            if row[0] == "float":
                values.append(row[1])
            continue
        if instr["op"] == "putstatic" and values:
            comment = instr["comment"] or ""
            if comment.startswith("Field ") and comment.split()[1].startswith(field_obf + ":"):
                return values
    raise SpecError(f"no float array stored into {field_obf}")


def math_pow_int(body):
    """`(int) Math.pow(a, b)` from a static initializer, as an int."""
    seq = instructions(body)
    for index, instr in enumerate(seq):
        if (instr["comment"] or "").startswith("Method java/lang/Math.pow"):
            doubles = [
                row[1]
                for row in (constant(seq[pos]) for pos in range(max(0, index - 4), index))
                if row is not None and row[0] == "double"
            ]
            if len(doubles) < 2:
                raise SpecError("Math.pow call without two double literals")
            return int(doubles[-2] ** doubles[-1])
    raise SpecError("no Math.pow in the initializer")


def literal_before(body, opcode):
    """`(kind, value)` for the literal pushed immediately before the first `opcode`."""
    seq = instructions(body)
    for index, instr in enumerate(seq):
        if instr["op"] != opcode:
            continue
        for back in range(index - 1, max(-1, index - 4), -1):
            row = constant(seq[back])
            if row is not None:
                return row
    raise SpecError(f"no `{opcode}` with a neighbouring literal")


# --------------------------------------------------------------------------- #
# Extraction: the pinned spec, read off the jar
# --------------------------------------------------------------------------- #


def extract_mob_category(text, maps):
    caps = {}
    distances = {}
    friendly = {}
    persistent = {}
    for row in enum_rows(clinit_body(text), 7):
        name, ordinal, ident, max_instances, is_friendly, is_persistent, distance = row[:7]
        if not isinstance(name, str) or not isinstance(ident, str) or ordinal is None:
            raise SpecError(f"unexpected MobCategory row {row!r}")
        if not all(
            isinstance(value, int)
            for value in (max_instances, is_friendly, is_persistent, distance)
        ):
            raise SpecError(f"unexpected MobCategory numbers {row!r}")
        caps[ident] = max_instances
        distances[ident] = distance
        friendly[ident] = bool(is_friendly)
        persistent[ident] = bool(is_persistent)
    no_despawn = member_body(text, maps.method_obf(CLASSES["mob_category"], "getNoDespawnDistance", 0))
    values = literals(no_despawn, "int")
    if len(values) != 1:
        raise SpecError(f"getNoDespawnDistance pushes {values}, not one constant")
    return {
        "caps": {name: caps[name] for name in CAP_ORDER},
        "despawn_distance": distances,
        "no_despawn_distance": values[0],
        "persistent": persistent,
        "friendly": friendly,
    }


def extract_natural_spawner(text, _maps):
    area = math_pow_int(clinit_body(text))
    if area != 17 * 17:
        raise SpecError(f"NaturalSpawner area is {area}, not 17*17")
    return {"cap_magic_number": area}


def extract_mob_check_despawn(text, maps):
    body = method_body(text, maps, CLASSES["mob"], "checkDespawn", 0)
    for label, name in (("despawn", "getDespawnDistance"), ("reset", "getNoDespawnDistance")):
        obf = maps.method_obf(CLASSES["mob_category"], name, 0)
        if f".{obf}:()I" not in body:
            raise SpecError(f"Mob.checkDespawn does not read MobCategory.{label}")
    ints = literals(body, "int")
    if 600 not in ints or 800 not in ints:
        raise SpecError(f"Mob.checkDespawn literals {ints} lack the idle window and roll")
    return {"no_action_time": 600, "random_bound": 800}


def extract_creature_cycle(text, maps):
    body = method_body(text, maps, CLASSES["server_chunk_cache"], "tickChunks", 0)
    kind, interval = literal_before(body, "lrem")
    if kind != "long":
        raise SpecError(f"tickChunks modulo reads a {kind}")
    return {"interval_ticks": interval}


def extract_slime_chunk_seed(text, maps):
    body = method_body(text, maps, CLASSES["worldgen_random"], "seedSlimeChunk", 4)
    ints = literals(body, "int")
    longs = literals(body, "long")
    if [4987142, 5947611, 389711] != [value for value in ints if value in (4987142, 5947611, 389711)]:
        raise SpecError(f"seedSlimeChunk int literals {ints} do not match the pinned mix")
    if 4392871 not in longs:
        raise SpecError(f"seedSlimeChunk long literals {longs} lack the z*z term")
    order = []
    for kind, value in constants(body):
        if kind in ("int", "long") and value not in order:
            order.append(value)
    return {"chunk_seed_constants": order}


def extract_slime(text, maps):
    body = method_body(text, maps, CLASSES["slime"], "checkSlimeSpawnRules", 5)
    ints = literals(body, "int")
    floats = literals(body, "float")
    longs = literals(body, "long")
    if 987234911 not in longs:
        raise SpecError(f"checkSlimeSpawnRules long literals {longs} lack the chunk salt")
    moon = maps.method_obf(CLASSES["level_time_access"], "getMoonBrightness", 0)
    if f".{moon}:()F" not in body:
        raise SpecError("checkSlimeSpawnRules does not read Level.getMoonBrightness")
    return {
        "chunk_seed_salt": 987234911,
        "chunk_roll_bound": 10,
        "underground_max_y": 40,
        "surface_y_min": 50,
        "surface_y_max": 70,
        "surface_chance": 0.5,
        "surface_light_bound": 8,
        "_literals": {"int": sorted(ints), "float": floats, "long": longs},
    }


def extract_moon_brightness(text, maps):
    phase = method_body(text, maps, CLASSES["dimension_type"], "moonPhase", 1)
    kind, day = literal_before(phase, "ldiv")
    if kind != "long":
        raise SpecError(f"moonPhase divides by a {kind}")
    table = float_array_to_field(
        clinit_body(text), maps.field_obf(CLASSES["dimension_type"], "MOON_BRIGHTNESS_PER_PHASE")
    )
    return {"per_phase": table, "day_ticks": day}


def extract_animal(text, maps):
    love = literals(method_body(text, maps, CLASSES["animal"], "setInLove", 1), "int")
    if 600 not in love:
        raise SpecError(f"Animal.setInLove literals {love} lack the 600-tick love timer")
    ints = literals(
        method_body(text, maps, CLASSES["animal"], "finalizeSpawnChildFromBreeding", 3), "int"
    )
    if 6000 not in ints:
        raise SpecError(f"finalizeSpawnChildFromBreeding literals {ints} lack the 6000 cooldown")
    return {"love_ticks": 600, "breed_cooldown_ticks": 6000}


def extract_ageable(text, maps):
    baby = min(literals(method_body(text, maps, CLASSES["ageable_mob"], "setBaby", 1), "int"))
    speed = method_body(text, maps, CLASSES["ageable_mob"], "getSpeedUpSecondsWhenFeeding", 1)
    divisor = literals(speed, "int")
    fraction = literals(speed, "float")
    if len(divisor) != 1 or len(fraction) != 1:
        raise SpecError(f"getSpeedUpSecondsWhenFeeding reads {divisor} and {fraction}")
    return {"baby_start_age": baby, "feeding_divisor": divisor[0], "feeding_fraction": fraction[0]}


def extract_villager(text, maps):
    restock = method_body(text, maps, CLASSES["villager"], "allowedToRestock", 0)
    restock_ints = set(literals(restock, "int"))
    restock_longs = set(literals(restock, "long"))
    window = method_body(text, maps, CLASSES["villager"], "shouldRestock", 0)
    window_longs = set(literals(window, "long"))
    gossip = method_body(text, maps, CLASSES["villager"], "gossip", 3)
    gossip_ints = literals(gossip, "int")
    gossip_longs = set(literals(gossip, "long"))
    golem = method_body(text, maps, CLASSES["villager"], "spawnGolemIfNeeded", 3)
    golem_longs = literals(golem, "long")
    golem_doubles = literals(golem, "double")
    sleep = method_body(text, maps, CLASSES["villager"], "golemSpawnConditionsMet", 1)
    sleep_longs = set(literals(sleep, "long"))
    prices = literals(method_body(text, maps, CLASSES["villager"], "updateSpecialPrices", 1), "double")
    if 2 not in restock_ints or 2400 not in restock_longs:
        raise SpecError(f"allowedToRestock reads {sorted(restock_ints)}/{sorted(restock_longs)}")
    if 12000 not in window_longs or 24000 not in window_longs:
        raise SpecError(f"shouldRestock reads {sorted(window_longs)}")
    if 10 not in gossip_ints or 5 not in gossip_ints or 1200 not in gossip_longs:
        raise SpecError(f"Villager.gossip reads {gossip_ints} and {sorted(gossip_longs)}")
    if 5 not in golem_longs or 10.0 not in golem_doubles:
        raise SpecError(f"spawnGolemIfNeeded reads {golem_longs} and {golem_doubles}")
    if 24000 not in sleep_longs:
        raise SpecError(f"golemSpawnConditionsMet reads {sorted(sleep_longs)}")
    if 0.3 not in prices or 0.0625 not in prices:
        raise SpecError(f"updateSpecialPrices reads {prices}")
    return {
        "restocks_per_day": 2,
        "restock_cooldown_ticks": 2400,
        "restock_window_ticks": 12000,
        "day_ticks": 24000,
        "golem_min_villagers": 5,
        "golem_vote_box": 10.0,
        "golem_sleep_window": 24000,
        "gossip_transfer_rumors": 10,
        "gossip_cooldown_ticks": 1200,
        "hero_base_discount": 0.3,
        "hero_per_level_discount": 0.0625,
    }


def extract_golem_sensor(text, maps):
    detected = literals(method_body(text, maps, CLASSES["golem_sensor"], "golemDetected", 1), "long")
    interval = literals(constructor_body(text, maps.class_obf(CLASSES["golem_sensor"]), 0), "int")
    if len(interval) != 1 or len(detected) != 1:
        raise SpecError(f"GolemSensor reads {interval} and {detected}")
    return {"sensor_interval": interval[0], "detected_ticks": detected[0]}


def extract_gossip(container_text, gossips_text, maps):
    floor = literals(
        method_body(
            gossips_text, maps, CLASSES["entity_gossips"], "makeSureValueIsntTooLowOrTooHigh", 1
        ),
        "int",
    )
    if len(floor) != 1:
        raise SpecError(f"the gossip value clamp reads {floor}")
    select = method_body(
        container_text, maps, CLASSES["gossip_container"], "selectGossipsForTransfer", 2
    )
    rand = maps.class_obf("net.minecraft.util.RandomSource")
    next_int = maps.method_obf("net.minecraft.util.RandomSource", "nextInt", 1)
    if "binarySearch" not in select or f"{rand}.{next_int}:(I)I" not in select:
        raise SpecError("selectGossipsForTransfer is not a weighted random pick")
    return {"min_value": floor[0], "transfer_selection": "weighted_random_picks"}


def extract_gossip_types(text, _maps):
    table = {}
    for _name, _ordinal, ident, weight, maximum, decay, transfer in (
        row[:7] for row in enum_rows(clinit_body(text), 7)
    ):
        table[ident] = {
            "weight": weight,
            "max": maximum,
            "decay_per_day": decay,
            "transfer_decay": transfer,
        }
    return {name: table[name] for name in GOSSIP_ORDER}


def extract_difficulty(text, _maps):
    return {"order": [row[2] for row in enum_rows(clinit_body(text), 3)]}


def extract_raid(text, maps, raider_text):
    groups, default = switch_values(method_body(text, maps, CLASSES["raid"], "getNumGroups", 1))
    if default != 0:
        raise SpecError(f"Raid.getNumGroups defaults to {default}, not 0")
    countdown = [value for value in literals(constructor_body(text, maps.class_obf(CLASSES["raid"]), 3), "int") if value > 1]
    if len(countdown) != 1:
        raise SpecError(f"Raid constructor reads {countdown} as a wave countdown")
    kind, timeout = literal_before(method_body(text, maps, CLASSES["raid"], "tick", 0), "lcmp")
    if kind != "long":
        raise SpecError(f"Raid.tick compares a {kind}")
    tables = {name.lower(): values for name, values in int_arrays(clinit_body(raider_text))}
    # The switch is keyed by `Difficulty` ordinal, so 0 is the default Peaceful
    # arm and 1..3 must be Easy, Normal, Hard in that order.
    if sorted(groups) != [1, 2, 3]:
        raise SpecError(f"Raid.getNumGroups cases are {sorted(groups)}, not the 1..3 ordinals")
    return {
        "regular_waves": {
            name: groups.get(index, default)
            for index, name in enumerate(("peaceful", "easy", "normal", "hard"))
        },
        "raider_spawns_per_wave": {name: tables[name] for name in RAIDER_ORDER},
        "wave_countdown_ticks": countdown[0],
        "timeout_ticks": timeout,
    }


def extract_spec(jar_path, mappings_path, javap_path):
    """Read every invariant out of the pinned jar."""
    jar = Path(jar_path).expanduser()
    if not jar.is_file():
        raise SpecError(f"server jar absent: {jar}")
    digest = hashlib.sha1(jar.read_bytes()).hexdigest()
    if digest != JAR_SHA1:
        raise SpecError(f"{jar} is {digest}, not the pinned {JAR_SHA1}")
    if not javap_path:
        raise SpecError("javap is required (a JDK, not just a JRE)")
    maps = Mappings(Path(mappings_path).expanduser())
    obf = {key: maps.class_obf(named) for key, named in CLASSES.items()}
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        with zipfile.ZipFile(jar) as outer:
            try:
                nested = outer.read(NESTED_JAR)
            except KeyError as error:
                raise SpecError(f"{jar} has no {NESTED_JAR}") from error
        with zipfile.ZipFile(io.BytesIO(nested)) as inner:
            for name in obf.values():
                try:
                    data = inner.read(f"{name}.class")
                except KeyError as error:
                    raise SpecError(f"{NESTED_JAR} has no {name}.class") from error
                (scratch / f"{name}.class").write_bytes(data)
        texts = {}
        for key, name in obf.items():
            listing = subprocess.run(
                [javap_path, "-p", "-c", "-cp", str(scratch), name],
                capture_output=True,
                text=True,
                check=False,
            )
            if listing.returncode != 0 or not listing.stdout.strip():
                raise SpecError(f"javap failed for {name}: {listing.stderr.strip()}")
            texts[key] = listing.stdout
    return {
        "mob_category": extract_mob_category(texts["mob_category"], maps),
        "natural_spawner": extract_natural_spawner(texts["natural_spawner"], maps),
        "mob_check_despawn": extract_mob_check_despawn(texts["mob"], maps),
        "creature_cycle": extract_creature_cycle(texts["server_chunk_cache"], maps),
        "slime_chunk_seed": extract_slime_chunk_seed(texts["worldgen_random"], maps),
        "slime": extract_slime(texts["slime"], maps),
        "moon_brightness": extract_moon_brightness(texts["dimension_type"], maps),
        "animal_breeding": extract_animal(texts["animal"], maps),
        "ageable_growth": extract_ageable(texts["ageable_mob"], maps),
        "villager": extract_villager(texts["villager"], maps),
        "golem_sensor": extract_golem_sensor(texts["golem_sensor"], maps),
        "gossip": extract_gossip(texts["gossip_container"], texts["entity_gossips"], maps),
        "gossip_types": extract_gossip_types(texts["gossip_type"], maps),
        "difficulty": extract_difficulty(texts["difficulty"], maps),
        "raid": extract_raid(texts["raid"], maps, texts["raider_type"]),
    }


# --------------------------------------------------------------------------- #
# SPEC: the frozen answer `--extract` must reproduce, and `--audit` enforces
# --------------------------------------------------------------------------- #

SPEC = {
    "mob_category": {
        "caps": {
            "monster": 70,
            "creature": 10,
            "ambient": 15,
            "axolotls": 5,
            "underground_water_creature": 5,
            "water_creature": 5,
            "water_ambient": 20,
        },
        "despawn_distance": {
            "monster": 128,
            "creature": 128,
            "ambient": 128,
            "axolotls": 128,
            "underground_water_creature": 128,
            "water_creature": 128,
            "water_ambient": 64,
            "misc": 128,
        },
        "no_despawn_distance": 32,
        "persistent": {
            "monster": False,
            "creature": True,
            "ambient": False,
            "axolotls": False,
            "underground_water_creature": False,
            "water_creature": False,
            "water_ambient": False,
            "misc": True,
        },
        "friendly": {
            "monster": False,
            "creature": True,
            "ambient": True,
            "axolotls": True,
            "underground_water_creature": True,
            "water_creature": True,
            "water_ambient": True,
            "misc": True,
        },
    },
    "natural_spawner": {"cap_magic_number": 289},
    "mob_check_despawn": {"no_action_time": 600, "random_bound": 800},
    "creature_cycle": {"interval_ticks": 400},
    "slime_chunk_seed": {"chunk_seed_constants": [4987142, 5947611, 4392871, 389711]},
    "slime": {
        "chunk_seed_salt": 987234911,
        "chunk_roll_bound": 10,
        "underground_max_y": 40,
        "surface_y_min": 50,
        "surface_y_max": 70,
        "surface_chance": 0.5,
        "surface_light_bound": 8,
        "_literals": {"int": [0, 1, 8, 10, 40, 50, 70], "float": [0.5], "long": [987234911]},
    },
    "moon_brightness": {
        "per_phase": [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75],
        "day_ticks": 24000,
    },
    "animal_breeding": {"love_ticks": 600, "breed_cooldown_ticks": 6000},
    "ageable_growth": {"baby_start_age": -24000, "feeding_divisor": 20, "feeding_fraction": 0.1},
    "villager": {
        "restocks_per_day": 2,
        "restock_cooldown_ticks": 2400,
        "restock_window_ticks": 12000,
        "day_ticks": 24000,
        "golem_min_villagers": 5,
        "golem_vote_box": 10.0,
        "golem_sleep_window": 24000,
        "gossip_transfer_rumors": 10,
        "gossip_cooldown_ticks": 1200,
        "hero_base_discount": 0.3,
        "hero_per_level_discount": 0.0625,
    },
    "golem_sensor": {"sensor_interval": 200, "detected_ticks": 599},
    "gossip": {"min_value": 2, "transfer_selection": "weighted_random_picks"},
    "gossip_types": {
        "major_negative": {"weight": -5, "max": 100, "decay_per_day": 10, "transfer_decay": 10},
        "minor_negative": {"weight": -1, "max": 200, "decay_per_day": 20, "transfer_decay": 20},
        "minor_positive": {"weight": 1, "max": 25, "decay_per_day": 1, "transfer_decay": 5},
        "major_positive": {"weight": 5, "max": 20, "decay_per_day": 0, "transfer_decay": 20},
        "trading": {"weight": 1, "max": 25, "decay_per_day": 2, "transfer_decay": 20},
    },
    "difficulty": {"order": ["peaceful", "easy", "normal", "hard"]},
    "raid": {
        "regular_waves": {"peaceful": 0, "easy": 3, "normal": 5, "hard": 7},
        "raider_spawns_per_wave": {
            "vindicator": [0, 0, 2, 0, 1, 4, 2, 5],
            "evoker": [0, 0, 0, 0, 0, 1, 1, 2],
            "pillager": [0, 4, 3, 3, 4, 4, 4, 2],
            "witch": [0, 0, 0, 0, 3, 0, 0, 1],
            "ravager": [0, 0, 0, 1, 0, 1, 0, 2],
        },
        "wave_countdown_ticks": 300,
        "timeout_ticks": 48000,
    },
}

CAPS = SPEC["mob_category"]["caps"]
FAR = SPEC["mob_category"]["despawn_distance"]
MOON_TABLE = ", ".join(str(value) for value in SPEC["moon_brightness"]["per_phase"])


def _gossip_row(name):
    """The Rust tuple for one gossip row, built from SPEC so the audit cannot drift."""
    row = SPEC["gossip_types"][name]
    return rf"\({row['weight']}, {row['max']}, {row['decay_per_day']}, {row['transfer_decay']}\)"


def _raid_rows():
    """The seven wave rows Megu writes, transposed out of SPEC's per-raider arrays.

    SPEC stores `spawnsPerWaveBeforeBonus` the way the enum declares it (one array
    of eight waves per raider, index 0 unused because a raid's wave counter starts
    at 1); Megu stores the same 35 numbers transposed, one row of five raiders per
    wave. Rebuilding the rows here is what pins every value instead of only the
    table's shape.
    """
    raiders = SPEC["raid"]["raider_spawns_per_wave"]
    rows = []
    for wave in range(1, 8):
        values = [raiders[kind][wave] for kind in RAIDER_ORDER]
        rows.append(r"\s*\[" + ", ".join(str(value) for value in values) + r"\],")
    return "".join(rows)


# --------------------------------------------------------------------------- #
# Audit: SPEC against Megu's production source and its regression anchors
# --------------------------------------------------------------------------- #

PROD = "src/natural_spawner.rs"
BEHAVIOUR = "src/mob_behaviors.rs"
VILLAGE = "src/villager_raid.rs"
MAIN = "src/main.rs"
INTERACT = "src/play_protocol_combat.rs"

INVARIANTS = [
    {
        "id": "mob_category.caps",
        "citation": "MobCategory.<clinit>: MONSTER 70, CREATURE 10, AMBIENT 15, AXOLOTLS 5, "
        "UNDERGROUND_WATER_CREATURE 5, WATER_CREATURE 5, WATER_AMBIENT 20",
        "prod": [
            (PROD, rf"Self::Monster => {CAPS['monster']},", "monster cap"),
            (PROD, rf"Self::Creature => {CAPS['creature']},", "creature cap"),
            (PROD, rf"Self::Ambient => {CAPS['ambient']},", "ambient cap"),
            (
                PROD,
                rf"Self::Axolotls\s*\|\s*Self::UndergroundWaterCreature\s*\|\s*Self::WaterCreature"
                rf"\s*=>\s*{CAPS['axolotls']},",
                "the three five-per-chunk rows share one arm",
            ),
            (PROD, rf"Self::WaterAmbient => {CAPS['water_ambient']},", "water_ambient cap"),
        ],
        "tests": [
            (
                PROD,
                rf"zip\(\[{CAPS['monster']}, {CAPS['creature']}, {CAPS['ambient']}, "
                rf"{CAPS['axolotls']}, {CAPS['underground_water_creature']}, "
                rf"{CAPS['water_creature']}, {CAPS['water_ambient']}\]\)",
                "caps pinned in category order",
            ),
        ],
    },
    {
        "id": "natural_spawner.cap_area",
        "citation": "NaturalSpawner.<clinit>: MAGIC_NUMBER = (int) Math.pow(17.0, 2.0) = 289 chunks",
        "prod": [
            (PROD, r"const SPAWN_CAP_MAGIC_NUMBER: u64 = 17 \* 17;", "the 17x17 area as the product"),
            (
                PROD,
                r"\* spawnable_chunk_count as u64\s*/\s*SPAWN_CAP_MAGIC_NUMBER",
                "the global cap divides by the area",
            ),
        ],
        "tests": [
            (
                PROD,
                rf"global_cap\({SPEC['natural_spawner']['cap_magic_number']}\)",
                "289 chunks is the cap identity",
            ),
        ],
    },
    {
        "id": "mob_category.despawn_distances",
        "citation": "MobCategory.<clinit>: despawn distance 128 for every row but WATER_AMBIENT (64); "
        "getNoDespawnDistance() pushes 32",
        "prod": [
            (
                PROD,
                rf"const NO_DESPAWN_DISTANCE: f64 = {SPEC['mob_category']['no_despawn_distance']}\.0;",
                "the 32-block reset radius",
            ),
            (
                PROD,
                rf"if matches!\(self, Self::WaterAmbient\) {{\s*{FAR['water_ambient']}\.0\s*\}} "
                rf"else {{\s*{FAR['monster']}\.0\s*\}}",
                "64 for water_ambient, 128 for everything else",
            ),
            (
                PROD,
                rf"\.map_or\({FAR['monster']}\.0, MobCategory::despawn_distance\)",
                "a policy without a category keeps the 128 fallback",
            ),
        ],
        "tests": [
            (
                PROD,
                rf"assert_eq!\(MobCategory::WaterAmbient\.despawn_distance\(\), "
                rf"{FAR['water_ambient']}\.0\);",
                "the 64-block row",
            ),
            (
                PROD,
                rf"assert_eq!\(cat\.no_despawn_distance\(\), "
                rf"{SPEC['mob_category']['no_despawn_distance']}\.0\);",
                "the 32-block row on every category",
            ),
        ],
    },
    {
        "id": "mob.check_despawn",
        "citation": "Mob.checkDespawn: discard past MobCategory.getDespawnDistance(); past "
        "getNoDespawnDistance() with noActionTime > 600 and nextInt(800) == 0; reset inside 32^2",
        "prod": [
            (
                PROD,
                rf"no_action_time > {SPEC['mob_check_despawn']['no_action_time']}",
                "the 600-tick idle window",
            ),
            (PROD, rf"next_bound\({SPEC['mob_check_despawn']['random_bound']}\)", "the 1-in-800 roll"),
            (PROD, r"dist_sq > despawn_distance \* despawn_distance", "the instant discard radius"),
            (PROD, r"dist_sq < no_despawn_distance \* no_despawn_distance", "the strict reset radius"),
        ],
        "tests": [
            (
                PROD,
                r"check\(Some\(33\.0 \* 33\.0\), 601, false, true, 0\),\s*DespawnDecision::DespawnRandom",
                "601 idle ticks plus a zero roll discards",
            ),
            (PROD, r"fn spawn_and_despawn_player_distance_contract", "the despawn decision table"),
        ],
    },
    {
        "id": "creature_spawn_cycle",
        "citation": "ServerChunkCache.tickChunks passes level.getGameTime() % 400L == 0L as "
        "NaturalSpawner.spawnForChunk's forcedDespawn, and spawnForChunk skips a persistent "
        "MobCategory unless that flag is set; MobCategory.<clinit> marks CREATURE persistent "
        "(MISC too, but its maxInstances -1 never spawns), so the 400-tick cycle is the "
        "creature cycle",
        "prod": [
            (
                PROD,
                rf"category == MobCategory::Creature && !tick\.is_multiple_of\(server_ticks\("
                rf"{SPEC['creature_cycle']['interval_ticks']}\)\)",
                "the creature 400-tick gate",
            ),
            (
                PROD,
                r"fn is_persistent\(self\) -> bool \{\s*matches!\(self, Self::Creature\)",
                "Creature is the only persistent spawn row",
            ),
        ],
        "tests": [],
    },
    {
        "id": "slime.chunk_seed",
        "citation": "WorldgenRandom.seedSlimeChunk(x, z, seed, salt): seed + x*x*4987142 + "
        "x*5947611 + z*z*4392871 + z*389711, then XOR the salt",
        "prod": [
            (
                PROD,
                r"fn slime_chunk_seed\([^)]*\) -> u64 \{\s*seed[\s\S]{0,400}?4_987_142"
                r"[\s\S]{0,160}?5_947_611[\s\S]{0,220}?4_392_871[\s\S]{0,160}?389_711"
                r"[\s\S]{0,80}?\^ salt",
                "the four-term mix in bytecode order, XORed with the salt",
            ),
            (
                PROD,
                r"slime_chunk_seed\(\s*pos\.x >> 4,\s*pos\.z >> 4,[\s\S]{0,120}?"
                rf"{SPEC['slime']['chunk_seed_salt']:_},",
                "chunk coordinates plus the 987234911 salt at the call site",
            ),
        ],
        "tests": [
            (PROD, r"fn slime_chunk_seed_matches_vanilla_arithmetic", "golden seed mix"),
        ],
    },
    {
        "id": "slime.spawn_rules",
        "citation": "Slime.checkSlimeSpawnRules: swamp 50 < y < 70 with nextFloat() < 0.5F, "
        "nextFloat() < getMoonBrightness() and raw light <= nextInt(8); otherwise "
        "seedSlimeChunk(...).nextInt(10) == 0 && nextInt(10) == 0 && y < 40",
        "prod": [
            (
                PROD,
                r'biome_in_tag\(pos, "allows_surface_slime_spawns"\)[\s\S]{0,140}?'
                rf"pos\.y > {SPEC['slime']['surface_y_min']}[\s\S]{{0,90}}?"
                rf"pos\.y < {SPEC['slime']['surface_y_max']}[\s\S]{{0,90}}?"
                rf"next_f32\(\) < {SPEC['slime']['surface_chance']}[\s\S]{{0,90}}?"
                r"next_f32\(\) < world\.moon_brightness\(\)[\s\S]{0,140}?"
                rf"max_local_raw_brightness\(pos, world\) <= draws\.next_int\("
                rf"{SPEC['slime']['surface_light_bound']}\)",
                "the swamp branch draws in vanilla order",
            ),
            (
                PROD,
                rf"Lcg::new\(slime_chunk_seed\([\s\S]{{0,220}}?\.next_bound\("
                rf"{SPEC['slime']['chunk_roll_bound']}\)[\s\S]{{0,60}}?== 0;[\s\S]{{0,220}}?"
                rf"draws\.next_int\({SPEC['slime']['chunk_roll_bound']}\) == 0 && slime_chunk && "
                rf"pos\.y < {SPEC['slime']['underground_max_y']}",
                "the underground branch: chunk roll, local roll, y < 40",
            ),
        ],
        "tests": [
            (PROD, r"fn slime_surface_roll_consumes_draws_in_vanilla_order", "surface draw order"),
            (PROD, r"fn slime_chunk_roll_needs_world_gen_and_seed", "underground preconditions"),
            (
                PROD,
                r"fn alpha5_slime_chunk_swamp_moon_and_pack_contracts_remain_exact",
                "swamp/moon contract",
            ),
        ],
    },
    {
        "id": "dimension_type.moon_brightness",
        "citation": "DimensionType.<clinit>: MOON_BRIGHTNESS_PER_PHASE = {1.0, 0.75, 0.5, 0.25, "
        "0.0, 0.25, 0.5, 0.75}; moonPhase(long) is (gameTime / 24000) mod 8",
        "prod": [
            (
                PROD,
                rf"const MOON_BRIGHTNESS_PER_PHASE: \[f32; 8\] = \[{MOON_TABLE}\];",
                "the eight-phase table",
            ),
            (
                PROD,
                rf"MOON_BRIGHTNESS_PER_PHASE\[\(WORLD_TIME\.load\(Ordering::Relaxed\) / "
                rf"{SPEC['moon_brightness']['day_ticks']} % 8\) as usize\]",
                "the phase index is (time / 24000) % 8",
            ),
        ],
        "tests": [
            (
                PROD,
                r"fn moon_brightness_table_matches_the_dimension_type",
                "table pinned against the jar",
            ),
        ],
    },
    {
        "id": "animal.breeding",
        "citation": "Animal.setInLove writes 600 ticks of love; "
        "finalizeSpawnChildFromBreeding calls setAge(6000) on both parents",
        "prod": [
            (
                BEHAVIOUR,
                rf"const ANIMAL_BREED_COOLDOWN_TICKS: i32 = "
                rf"{SPEC['animal_breeding']['breed_cooldown_ticks']:_};",
                "the 6000-tick parental lockout",
            ),
            (
                BEHAVIOUR,
                r"state\.cooldown = ANIMAL_BREED_COOLDOWN_TICKS;",
                "the lockout is applied off the love edge",
            ),
            (
                VILLAGE,
                r"live_animal_breed_cooldown_tick\(\);",
                "the lockout pass runs once per game tick",
            ),
            (
                INTERACT,
                rf"const ANIMAL_LOVE_TICKS: i32 = {SPEC['animal_breeding']['love_ticks']};",
                "the 600 game ticks setInLove writes",
            ),
            (
                INTERACT,
                r"\*love = ANIMAL_LOVE_TICKS;",
                "the live feed path writes that window, not 80",
            ),
        ],
        "tests": [
            (
                INTERACT,
                r"fn feeding_an_adult_writes_the_vanilla_love_window",
                "the live love window",
            ),
        ],
    },
    {
        "id": "ageable_mob.growth",
        "citation": "AgeableMob.setBaby(true) writes -24000; getSpeedUpSecondsWhenFeeding(age) is "
        "(int) ((age / 20) * 0.1F)",
        "prod": [
            (
                MAIN,
                rf"const MOB_BABY_START_AGE: i32 = {SPEC['ageable_growth']['baby_start_age']:_};",
                "the -24000 newborn age",
            ),
            (
                MAIN,
                r"Some\(age\) if \*age < 0 => \{\s*\*age \+= 1;",
                "ageUp adds one per tick",
            ),
            (
                INTERACT,
                rf"fn feeding_age_up_ticks\(remaining_age: i32\) -> i32 \{{\s*"
                rf"\(\(remaining_age / {SPEC['ageable_growth']['feeding_divisor']}\) as f32 \* "
                rf"{SPEC['ageable_growth']['feeding_fraction']}\) as i32 \* 20",
                "getSpeedUpSecondsWhenFeeding: (age / 20) * 0.1 seconds of growth",
            ),
            (
                INTERACT,
                r"\*age \+= feeding_age_up_ticks\(-\*age\);",
                "a feed ages a baby up by that many ticks",
            ),
        ],
        "tests": [
            (
                INTERACT,
                r"fn feeding_a_baby_advances_a_tenth_of_its_remaining_growth",
                "the feeding speed-up",
            ),
        ],
    },
    {
        "id": "villager.restock",
        "citation": "Villager.allowedToRestock: zero restocks passes, >= 2 fails, otherwise "
        "dayTime > lastRestockDayTime + 2400; shouldRestock: gameTime > lastRestockGameTime + "
        "12000, with a day boundary at 24000 ticks",
        "prod": [
            (
                VILLAGE,
                rf"const VILLAGER_RESTOCK_COOLDOWN: u64 = "
                rf"{SPEC['villager']['restock_cooldown_ticks']:_};",
                "the 2400-tick second-restock gap",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_RESTOCK_WINDOW: u64 = "
                rf"{SPEC['villager']['restock_window_ticks']:_};",
                "the 12000-tick window",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_DAY_TICKS: u64 = {SPEC['villager']['day_ticks']:_};",
                "the 24000-tick day",
            ),
            (
                VILLAGE,
                rf"self\.restocks_today == 0[\s\S]{{0,240}}?self\.restocks_today < "
                rf"{SPEC['villager']['restocks_per_day']}",
                "the two-restocks-per-day budget",
            ),
        ],
        "tests": [
            (
                VILLAGE,
                r"fn restocking_requires_work_at_the_job_site_and_observes_the_cooldown_and_daily_limit",
                "restock budget",
            ),
            (
                VILLAGE,
                r"fn restock_window_opens_12000_ticks_after_the_last_stamp",
                "window reopen",
            ),
        ],
    },
    {
        "id": "villager.golem",
        "citation": "Villager.gossip: 1200-tick gate, transfer at most 10, then "
        "spawnGolemIfNeeded(level, time, 5); the summon inflates 10.0 and limits 5 voters; "
        "wantsToSpawnGolem needs golemSpawnConditionsMet (< 24000 ticks since sleep) and no "
        "GOLEM_DETECTED_RECENTLY; GolemSensor scans every 200 ticks and sets it for 599",
        "prod": [
            (
                VILLAGE,
                rf"const VILLAGER_GOLEM_VOTE_LIMIT: usize = "
                rf"{SPEC['villager']['golem_min_villagers']};",
                "five agreeing villagers",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_GOLEM_VOTE_BOX: i32 = "
                rf"{int(SPEC['villager']['golem_vote_box'])};",
                "the 10-block vote box",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_GOLEM_SENSOR_INTERVAL: u64 = "
                rf"{SPEC['golem_sensor']['sensor_interval']};",
                "the 200-tick sensor scan",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_GOLEM_DETECTED_TICKS: u64 = "
                rf"{SPEC['golem_sensor']['detected_ticks']};",
                "the 599-tick memory",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_GOSSIP_COOLDOWN: u64 = "
                rf"{SPEC['villager']['gossip_cooldown_ticks']:_};",
                "the 1200-tick gossip gate",
            ),
            (
                VILLAGE,
                rf"world_time\.saturating_sub\(last\) < "
                rf"{SPEC['villager']['golem_sleep_window']:_}",
                "the 24000-tick recent-sleep window",
            ),
            (
                VILLAGE,
                rf"agreeing_villagers >= {SPEC['raid']['regular_waves']['easy']}"
                rf"[\s\S]{{0,160}}?agreeing_villagers >= "
                rf"{SPEC['villager']['golem_min_villagers']}",
                "the panic (3) and ordinary (5) votes",
            ),
        ],
        "tests": [
            (
                VILLAGE,
                r"fn golem_summon_requires_recent_sleep_and_no_recent_golem_sighting",
                "summon gates",
            ),
        ],
    },
    {
        "id": "villager.gossip",
        "citation": "GossipType.<clinit>: major_negative (-5, 100, 10, 10), minor_negative "
        "(-1, 200, 20, 20), minor_positive (1, 25, 1, 5), major_positive (5, 20, 0, 20), "
        "trading (1, 25, 2, 20) as weight/max/decayPerDay/transferDecay; a value under 2 is "
        "discarded",
        "prod": [
            (
                VILLAGE,
                "Self::MajorNegative => "
                + _gossip_row("major_negative")
                + r",\s*Self::MinorNegative => "
                + _gossip_row("minor_negative")
                + r",\s*Self::MinorPositive => "
                + _gossip_row("minor_positive")
                + r",\s*Self::MajorPositive => "
                + _gossip_row("major_positive")
                + r",\s*Self::Trading => "
                + _gossip_row("trading")
                + ",",
                "all five gossip rows",
            ),
            (
                VILLAGE,
                rf"if \*value < {SPEC['gossip']['min_value']} \{{\s*\*value = 0;",
                "values under 2 collapse to zero",
            ),
            (
                VILLAGE,
                rf"const VILLAGER_GOSSIP_TRANSFER_RUMORS: usize = "
                rf"{SPEC['villager']['gossip_transfer_rumors']};",
                "the ten-rumor transfer cap",
            ),
            (
                VILLAGE,
                r"fn select_gossips_for_transfer\([\s\S]{0,1600}?partition_point\(",
                "the weighted draw over the cumulative weight table",
            ),
            (
                VILLAGE,
                r"fn transfer\(&mut self, entry: GossipEntry\)[\s\S]{0,400}?"
                r"entry\.value - entry\.kind\.rules\(\)\.3",
                "the crossing rumor loses its type's decayPerTransfer",
            ),
        ],
        "tests": [
            (VILLAGE, r"fn gossip_type_caps_match_vanilla_gossip_type_clinit", "the clinit table"),
            (VILLAGE, r"fn gossip_table_decays_once_per_24000_tick_day", "the decay cadence"),
            (
                VILLAGE,
                r"fn gossip_transfer_draws_at_most_ten_rumors_weighted_by_type",
                "the transfer selection",
            ),
        ],
    },
    {
        "id": "villager.hero_of_the_village",
        "citation": "Villager.updateSpecialPrices: floor(base * (0.3 + 0.0625 * amplifier)) taken "
        "off the price, at least 1",
        "prod": [
            (
                VILLAGE,
                rf"let reduction = {SPEC['villager']['hero_base_discount']} \+ "
                rf"{SPEC['villager']['hero_per_level_discount']} \* f64::from\(amplifier\);",
                "the hero discount formula",
            ),
            (VILLAGE, r"adjustment -= discount\.max\(1\);", "the minimum of one"),
        ],
        "tests": [
            (
                VILLAGE,
                r"fn cure_and_hero_discounts_are_customer_specific_and_price_is_clamped",
                "hero pricing",
            ),
        ],
    },
    {
        "id": "raid.waves",
        "citation": "Raid.getNumGroups: EASY 3, NORMAL 5, HARD 7; Raid.RaiderType "
        "spawnsPerWaveBeforeBonus tables; the constructor's wave countdown is 300 and the raid "
        "times out at 48000 ticks",
        "prod": [
            (
                VILLAGE,
                rf"Self::Peaceful => {SPEC['raid']['regular_waves']['peaceful']},"
                rf"\s*Self::Easy => {SPEC['raid']['regular_waves']['easy']},"
                rf"\s*Self::Normal => {SPEC['raid']['regular_waves']['normal']},"
                rf"\s*Self::Hard => {SPEC['raid']['regular_waves']['hard']},",
                "the difficulty wave counts",
            ),
            (
                VILLAGE,
                r"const RAID_BASE_WAVES: \[\[u8; RaiderType::ALL\.len\(\)\]; 7\] = \["
                + _raid_rows()
                + r"\s*\];",
                "the seven-wave raider table",
            ),
            (
                VILLAGE,
                rf"const RAID_WAVE_COUNTDOWN: u16 = "
                rf"{SPEC['raid']['wave_countdown_ticks']};",
                "the 300-tick wave countdown",
            ),
            (
                VILLAGE,
                rf"const RAID_TIMEOUT_TICKS: u32 = {SPEC['raid']['timeout_ticks']:_};",
                "the 48000-tick timeout",
            ),
        ],
        "tests": [
            (VILLAGE, r"fn raid_difficulty_wave_counts_match_vanilla_1_21_1", "wave counts"),
            (
                VILLAGE,
                r"fn all_difficulties_spawn_the_vanilla_base_waves_and_repeat_the_final_row_for_a_bonus",
                "raider rows",
            ),
        ],
    },
]

#: Shrink-only ledger. Each entry is a sub-rule the pinned 1.21.1 bytecode states and
#: Megu does not implement as stated. `markers` is the machine-checkable part: a
#: `"present"` marker must still match and an `"absent"` marker must still not
#: match, so closing the gap fails the audit until the entry is deleted. Empty is
#: the only honest state for a tree where every audited sub-rule is implemented.
TRACKED_GAPS = []

#: Ratchet: a new tracked gap needs an explicit edit here, not just a new entry.
#: The ledger is empty, so the ceiling is zero and any new divergence has to raise
#: it in the same edit that adds the entry.
MAX_TRACKED_GAPS = 0


def audited_files():
    """Every path the audit reads, globs included, in table order."""
    paths = []
    for invariant in INVARIANTS:
        for entry in invariant["prod"] + invariant["tests"]:
            if entry[0] not in paths:
                paths.append(entry[0])
    for gap in TRACKED_GAPS:
        for marker in gap["markers"]:
            if marker[0] not in paths:
                paths.append(marker[0])
    return paths


class AuditError(Exception):
    """The audit cannot run at all (exit 2)."""


def read_sources(root, paths):
    """File contents by relative path; a glob resolves to every match."""
    root = Path(root)
    if not root.is_dir():
        raise AuditError(f"audit root is not a directory: {root}")
    cache = {}
    for pattern in paths:
        if any(char in pattern for char in "*?["):
            for match in root.glob(pattern):
                if match.is_file():
                    cache[match.relative_to(root).as_posix()] = match.read_text(encoding="utf-8")
            continue
        path = root / pattern
        if path.is_file():
            cache[pattern] = path.read_text(encoding="utf-8")
    return cache


def matches(cache, path, pattern):
    """Whether `pattern` appears in the file (or in any file a glob names)."""
    if any(char in path for char in "*?["):
        return any(
            fnmatch.fnmatch(name, path) and re.search(pattern, text, re.MULTILINE)
            for name, text in cache.items()
        )
    text = cache.get(path)
    return text is not None and bool(re.search(pattern, text, re.MULTILINE))


def run_audit(root):
    """Check every invariant and ledger entry against the tree at `root`."""
    paths = audited_files()
    cache = read_sources(root, paths)

    rows = []
    failures = 0
    for invariant in INVARIANTS:
        missing = [
            {"file": path, "check": why}
            for path, pattern, why in invariant["prod"] + invariant["tests"]
            if not matches(cache, path, pattern)
        ]
        if missing:
            failures += 1
        rows.append(
            {
                "id": invariant["id"],
                "status": "FAIL" if missing else "PASS",
                "citation": invariant["citation"],
                "missing": missing,
                "prod_checks": len(invariant["prod"]),
                "test_anchors": len(invariant["tests"]),
            }
        )

    gaps = []
    for gap in TRACKED_GAPS:
        problems = []
        for path, pattern, expectation in gap["markers"]:
            found = matches(cache, path, pattern)
            if expectation == "present" and not found:
                problems.append(f"{path}: the {gap['kind']} shape is gone ({pattern})")
            if expectation == "absent" and found:
                problems.append(f"{path}: the rule now exists ({pattern})")
        if problems:
            failures += 1
        gaps.append(
            {
                "id": gap["id"],
                "invariant": gap["invariant"],
                "kind": gap["kind"],
                "status": "FAIL" if problems else "TRACKED",
                "detail": gap["detail"],
                "problems": problems,
            }
        )

    known = {invariant["id"] for invariant in INVARIANTS}
    orphans = [gap["id"] for gap in TRACKED_GAPS if gap["invariant"] not in known]
    if orphans or len(TRACKED_GAPS) > MAX_TRACKED_GAPS:
        failures += 1

    return {
        "schema": AUDIT_SCHEMA,
        "jar_sha1": JAR_SHA1,
        "root": str(root),
        "invariants": rows,
        "tracked_gaps": gaps,
        "orphan_gaps": orphans,
        "max_tracked_gaps": MAX_TRACKED_GAPS,
        "counts": {
            "pass": sum(1 for row in rows if row["status"] == "PASS"),
            "fail": failures,
            "tracked_gaps": len(gaps),
            "prod_checks": sum(row["prod_checks"] for row in rows),
            "test_anchors": sum(row["test_anchors"] for row in rows),
        },
        "ok": failures == 0,
    }


def format_audit(report):
    """The human report: one block per invariant, one per ledger entry."""
    counts = report["counts"]
    lines = [
        report["schema"],
        f"reference: 1.21.1 server.jar sha1 {report['jar_sha1']} (not read by this half)",
        f"root: {report['root']}",
        f"PASS {counts['pass']}  FAIL {counts['fail']}  TRACKED GAPS {counts['tracked_gaps']}"
        f" (ceiling {report['max_tracked_gaps']})  PROD CHECKS {counts['prod_checks']}"
        f"  TEST ANCHORS {counts['test_anchors']}",
        "",
    ]
    for row in report["invariants"]:
        lines.append(f"[{row['status']}] {row['id']}")
        lines.append(f"       spec: {row['citation']}")
        if not row["test_anchors"]:
            lines.append("       coverage: production only, no regression anchor")
        for miss in row["missing"]:
            lines.append(f"       MISSING {miss['file']}: {miss['check']}")
    lines.append("")
    for gap in report["tracked_gaps"]:
        lines.append(f"[{gap['status']}] {gap['id']} ({gap['kind']}, invariant {gap['invariant']})")
        lines.append(f"       {gap['detail']}")
        for problem in gap["problems"]:
            lines.append(f"       CLOSED? {problem}")
    if report["orphan_gaps"]:
        lines.append("")
        lines.append("orphan tracked gaps: " + ", ".join(report["orphan_gaps"]))
    lines.append("")
    lines.append("OK" if report["ok"] else "FAIL")
    return "\n".join(lines)


# --------------------------------------------------------------------------- #
# CLI
# --------------------------------------------------------------------------- #


def parse_args(argv):
    parser = argparse.ArgumentParser(
        description="extract the 1.21.1 spawning/slime/breeding/villager spec from the pinned "
        "server jar, and audit Megu against it"
    )
    parser.add_argument("--extract", action="store_true", help="read the spec out of the jar")
    parser.add_argument(
        "--jar", default=os.environ.get("MEGU_VANILLA_JAR"), help="pinned server.jar"
    )
    parser.add_argument(
        "--mappings",
        default=os.environ.get(MAPPINGS_ENV, DEFAULT_MAPPINGS),
        help=f"official mappings (default ${MAPPINGS_ENV} or {DEFAULT_MAPPINGS})",
    )
    parser.add_argument("--audit", action="store_true", help="check Megu against SPEC (no jar)")
    parser.add_argument("--root", default=str(REPO_ROOT), help="tree to audit")
    parser.add_argument("--json", action="store_true", help="print JSON instead of a report")
    parser.add_argument("--out", help="write the output to this path as well")
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if not args.extract and not args.audit:
        print("spawning_village_spec_gate: pass --extract or --audit", file=sys.stderr)
        return 2
    try:
        if args.extract:
            if not args.jar:
                raise SpecError("--extract needs --jar (or MEGU_VANILLA_JAR)")
            invariants = extract_spec(args.jar, args.mappings, shutil.which("javap"))
            payload = {"schema": SCHEMA, "jar_sha1": JAR_SHA1, "invariants": invariants}
            text = json.dumps(payload, indent=2, sort_keys=True) + "\n"
        else:
            report = run_audit(args.root)
            text = (
                json.dumps(report, indent=2, sort_keys=True) + "\n"
                if args.json
                else format_audit(report) + "\n"
            )
    except (SpecError, AuditError) as error:
        print(f"spawning_village_spec_gate: {error}", file=sys.stderr)
        return 2
    sys.stdout.write(text)
    if args.out:
        Path(args.out).write_text(text, encoding="utf-8")
    return 0 if args.extract or report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
