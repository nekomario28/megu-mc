#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Generate the pinned 1.21.1 world facts from the vanilla jar and the vanilla pack.

    vanilla_world_facts.py --write [--jar PATH] [--mappings PATH] [--pack DIR]
    vanilla_world_facts.py --verify [--allow-missing-oracle]
    vanilla_world_facts.py --dump SECTION

`--write` produces two things: the artifact
`assets/vanilla_world_facts_1211.json`, a local generator output that
`.gitignore` keeps out of the index exactly like every other `assets/**/*_1211*`
table, and `tools/vanilla_world_facts.pin.json`, the tracked digest manifest
with no content in it. The artifact is the data path for the world-dependent
visual facts, so production Rust never carries a hand-written table:

  biome_visuals        every `data/minecraft/worldgen/biome/*.json` biome with
                       the four effects colours, the optional grass/foliage
                       overrides and modifier, and the climate triple the
                       renderer's fog and precipitation path needs
  map_decorations      every `MapDecorationTypes` registration: registry id, the
                       `textures/map/decorations/` sprite it draws, and the
                       `MapDecorationType` record flags (`showOnItemFrame`,
                       `mapColor`, `trackCount`, `explorationMapElement`) in
                       `MapDecorationTypes.<clinit>` order
  entity_types         every `EntityType.<clinit>` registration: registry id,
                       `sized` width/height, `eyeHeight` where the builder sets
                       it, `MobCategory`, `fireImmune`, and `clientTrackingRange`
  mob_variants         wolf/cat/frog registry variants and the parrot, fox,
                       rabbit, axolotl, horse and boat variant enums, in the
                       order the jar registers them, with the asset each one
                       resolves to

Two derivation tiers, both reproducible from pinned inputs:

  resource  the jar's own JSON members (`worldgen/biome`, `wolf_variant`); no
            Java involved. When `datapacks/vanilla` is installed locally its
            biome files are read as a cross-check and must agree with the jar's,
            so a pack regenerated from another build cannot pass silently. The
            artifact itself never records the pack, because the pack is a
            gitignored local tree: `--verify` has to give the same answer with
            or without it.
  bytecode  `javap` over the jar's class files, resolved to official names with
            the pinned Mojang proguard mappings. The mappings are not
            redistributable, so they are a user-supplied input and only their
            sha256 is recorded. Member names are resolved the way javap prints
            them: an overloaded builder member (`EntityType.Builder.a`) is named
            by its descriptor, never by its position in the class.

The JVM disassembly and mappings machinery is `tools/vanilla_graphics_facts.py`'s,
imported rather than copied so the two artifact tiers cannot drift apart in how
they read a class file. This module owns only the world facts on top of it.

`--verify` regenerates in memory and compares against the pin, and against the
artifact when one is present, so a hand edit or a drifted jar/mappings fails the
run. Exit status: 0 match, 1 mismatch, 2 invalid input (including a missing
bytecode input, which is never reported as a pass).
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from vanilla_graphics_facts import (  # noqa: E402
    FCONST, ICONST, LOADS, Bytecode, FactsError, Jar, Mappings, class_ref,
    constant, fail, field_ref, sha256_file)

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/vanilla_world_facts_1211.json"
PIN = ROOT / "tools/vanilla_world_facts.pin.json"
PACK = ROOT / "datapacks/vanilla"
EXTRACTOR = "tools/vanilla_world_facts.py"
EXTRACTOR_VERSION = 1
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"

DEFAULT_JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
DEFAULT_MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))

ASSETS = "assets/minecraft/"
TEXTURES = ASSETS + "textures/"
BIOME_MEMBERS = "data/minecraft/worldgen/biome/"
BIOME_PACK = "data/minecraft/worldgen/biome"
WOLF_VARIANT_MEMBERS = "data/minecraft/wolf_variant/"

# The classes the bytecode tier reads, by the official name the mappings resolve.
# Nothing below pins an obfuscated name: `resolve_classes` inverts the pinned
# mappings, so a mapping change either resolves or fails closed.
CLASSES = {
    "map_decoration_types": "net.minecraft.world.level.saveddata.maps.MapDecorationTypes",
    "map_decoration_type": "net.minecraft.world.level.saveddata.maps.MapDecorationType",
    "map_color": "net.minecraft.world.level.material.MapColor",
    "entity_type": "net.minecraft.world.entity.EntityType",
    "entity_type_builder": "net.minecraft.world.entity.EntityType$Builder",
    "mob_category": "net.minecraft.world.entity.MobCategory",
    "blocks": "net.minecraft.world.level.block.Blocks",
    "registry": "net.minecraft.core.Registry",
    "bootstrap_context": "net.minecraft.data.worldgen.BootstrapContext",
    "wolf_variants": "net.minecraft.world.entity.animal.WolfVariants",
    "cat_variant": "net.minecraft.world.entity.animal.CatVariant",
    "frog_variant": "net.minecraft.world.entity.animal.FrogVariant",
    "parrot_variant": "net.minecraft.world.entity.animal.Parrot$Variant",
    "fox_type": "net.minecraft.world.entity.animal.Fox$Type",
    "rabbit_variant": "net.minecraft.world.entity.animal.Rabbit$Variant",
    "axolotl_variant": "net.minecraft.world.entity.animal.axolotl.Axolotl$Variant",
    "horse_variant": "net.minecraft.world.entity.animal.horse.Variant",
    "boat_type": "net.minecraft.world.entity.vehicle.Boat$Type",
}

# The variant tables the jar registers as a registry entry instead of an enum.
VARIANT_REGISTRIES = (
    ("wolf", "wolf_variants"),
    ("cat", "cat_variant"),
    ("frog", "frog_variant"),
)

# The variant tables that are an enum, and the enum whose rows carry the plank
# block that defines a boat's wood.
VARIANT_ENUMS = (
    ("parrot", "parrot_variant"),
    ("fox", "fox_type"),
    ("rabbit", "rabbit_variant"),
    ("axolotl", "axolotl_variant"),
    ("horse", "horse_variant"),
    ("boat", "boat_type"),
)

VARIANT_FAMILIES = VARIANT_REGISTRIES + VARIANT_ENUMS

# 1.21.1 sizes. A mismatch means the pinned inputs changed under the generator,
# so the run fails instead of shipping a table nobody re-derived.
EXPECTED = {
    "biomes": 64,
    "map_decorations": 35,
    "entity_types": 130,
    "variants": {"wolf": 9, "cat": 11, "frog": 3, "parrot": 5, "fox": 2,
                 "rabbit": 7, "axolotl": 5, "horse": 7, "boat": 9},
}

BIOME_CLIMATE_FIELDS = ("temperature", "downfall", "has_precipitation")
BIOME_EFFECT_FIELDS = ("sky_color", "fog_color", "water_color", "water_fog_color")

# What the extractor reads off `EntityType.Builder`. Every other builder member
# (attachment, feature flags, save/summon suppression) is irrelevant here, and a
# member that does not resolve leaves the row incomplete, which fails.
BUILDER_MEMBERS = ("of", "createNothing", "sized", "eyeHeight", "fireImmune",
                   "clientTrackingRange")

DERIVATION = {
    "biome_visuals": "resource: the jar's own data/minecraft/worldgen/biome/*.json, "
                     "cross-checked against datapacks/vanilla when that local pack "
                     "is installed",
    "map_decorations": "bytecode: MapDecorationTypes.<clinit>, each registration "
                       "resolved through its own helper into the MapDecorationType "
                       "record components the mappings name, with the sprite member "
                       "checked against the jar",
    "entity_types": "bytecode: EntityType.<clinit> and each entry's "
                    "EntityType.Builder calls, member names resolved by descriptor "
                    "through the pinned mappings",
    "mob_variants": "bytecode: CatVariant/FrogVariant/WolfVariants key order and "
                    "bootstrap asset strings, and every variant enum's static "
                    "initializer; resource: data/minecraft/wolf_variant/*.json",
}

# The sections that cannot be regenerated without the mappings input.
BYTECODE_SECTIONS = ("map_decorations", "entity_types", "mob_variants")

LOAD_KINDS = ("aload", "iload", "fload", "lload", "dload")
STORE_KINDS = ("astore", "istore", "fstore", "lstore", "dstore")
ARRAY_STORES = ("aastore", "fastore", "iastore", "bastore", "castore", "sastore",
                "lastore", "dastore")
DCONST = {"dconst_0": 0.0, "dconst_1": 1.0}
RETURN_OPCODES = ("return", "areturn", "ireturn", "lreturn", "freturn", "dreturn")


# --- pinned inputs ---------------------------------------------------------

def resolve_classes(mappings):
    """{role: obf} for every class this tier reads, from the mappings alone."""
    by_name = {named: obf for obf, named in mappings.classes.items()}
    resolved = {}
    for role, named in CLASSES.items():
        obf = by_name.get(named)
        if obf is None:
            fail(f"pinned mappings do not name {named}")
        resolved[role] = obf
    return resolved


# --- javap operand grammar -------------------------------------------------

def descriptor_arity(descriptor):
    """`(Ljava/lang/String;Z)V` -> 2: parameter types, not JVM slots."""
    end = descriptor.find(")")
    params = descriptor[1:end] if end > 0 else ""
    count = 0
    index = 0
    while index < len(params):
        char = params[index]
        if char == "L":
            index = params.find(";", index) + 1
        elif char == "[":
            index += 1
            while index < len(params) and params[index] == "[":
                index += 1
            if index < len(params) and params[index] == "L":
                index = params.find(";", index) + 1
            else:
                index += 1
        else:
            index += 1
        if index <= 0:
            fail(f"cannot read the parameter list of {descriptor}")
        count += 1
    return count


def param_count(signature):
    """javap parameter count for `... a(java.lang.String, boolean)`."""
    head = signature.split("(", 1)
    if len(head) != 2:
        return 0
    params = head[1].removesuffix(")")
    return 0 if not params.strip() else params.count(",") + 1


def erased_param(signature, index):
    """The unparameterised type of one javap parameter: `jz<cfi>` -> `jz`."""
    params = signature.split("(", 1)[1][:-1].split(",")
    return params[index].split("<")[0].strip() if index < len(params) else None


def pushed_value(instruction):
    """The constant one load pushes as ("string"|"int"|"float"|"double", value)."""
    opcode, operand = instruction
    if opcode in ICONST:
        return "int", ICONST[opcode]
    if opcode in ("bipush", "sipush"):
        digits = operand.split()[0] if operand else ""
        return ("int", int(digits)) if re.fullmatch(r"-?\d+", digits) else None
    if opcode in FCONST:
        return "float", FCONST[opcode]
    if opcode in DCONST:
        return "double", DCONST[opcode]
    if opcode == "ldc2_w":
        digits = re.search(r"// double (\S+)$", operand)
        return ("double", float(digits.group(1).rstrip("d"))) if digits else None
    if opcode in LOADS:
        kind, value = constant(operand)
        return None if kind is None else (kind, value)
    return None


def strings_in(body):
    """Every string constant a group pushes, in order."""
    values = []
    for instruction in body:
        value = pushed_value(instruction)
        if value is not None and value[0] == "string":
            values.append(value[1])
    return values


def argument_source(instruction, current):
    """The local variable or field one instruction pushes, else None.

    A derived value (an `invokestatic` that wraps the value already pushed) keeps
    the source it was built from, which is what a record constructor's argument
    list needs: `aload_1; invokestatic ResourceLocation.parse` is still the
    method's first parameter.
    """
    opcode, operand = instruction
    if opcode == "getstatic":
        return ("field", field_ref(operand, current))
    base = opcode.split("_")[0]
    if base in LOAD_KINDS:
        if "_" in opcode:
            return ("param", int(opcode.rsplit("_", 1)[1]))
        return ("param", int(operand)) if operand.isdigit() else None
    return None


def local_slot(source, where):
    """The parameter index a static helper's local slot names."""
    if source[0] != "param":
        fail(f"{where}: {source} is not a parameter slot")
    return source[1]


CALL_COMMENT = re.compile(
    r"// (?:Interface)?Method (?P<target>\S+?):(?P<descriptor>\([^)]*\S+)")


def call_ref(operand, current):
    """(owner, member, descriptor) for a javap invocation comment.

    `vanilla_graphics_facts.method_ref` only accepts an obfuscated owner, because
    the classes it reads are all printed without a namespace; an entity's builder
    chain also calls into `java/*` and `com/*`, which javap prints in full. The
    owner keeps its `/` form so a foreign class never compares equal to an obf
    name, and a quoted member name (`"<init>"`) is unquoted.
    """
    match = CALL_COMMENT.search(operand)
    if not match:
        return None
    owner, _, member = match.group("target").rpartition(".")
    if not owner:
        owner, member = current, match.group("target")
    if member.startswith('"') and member.endswith('"'):
        member = member[1:-1]
    return owner, member, match.group("descriptor")


def take(stack, count, where):
    if count == 0:
        return []
    if len(stack) < count:
        fail(f"{where}: {count} arguments from a stack of {len(stack)}")
    args = stack[-count:]
    del stack[-count:]
    return args


def simulate(body, current, where):
    """Evaluate one method body: every invocation with the values it consumes.

    Only the instruction set a registration group or registration helper actually
    contains is modelled, and anything else fails closed: a silently skipped
    instruction would hand the artifact a value the jar never pushed.
    """
    stack = []
    events = []
    for instruction in body:
        opcode, operand = instruction
        if opcode in RETURN_OPCODES:
            break
        value = pushed_value(instruction)
        if value is not None:
            stack.append(value)
            continue
        if opcode == "invokedynamic":
            stack.append(("lambda", None))
            continue
        if opcode == "new":
            stack.append(("new", class_ref(operand)))
            continue
        if opcode == "dup":
            if not stack:
                fail(f"{where}: dup on an empty stack")
            stack.append(stack[-1])
            continue
        if opcode in ("pop", "checkcast") or opcode.split("_")[0] in STORE_KINDS:
            continue
        if opcode in ("newarray", "anewarray"):
            take(stack, 1, where)
            stack.append(("array", operand))
            continue
        if opcode in ARRAY_STORES:
            take(stack, 3, where)
            continue
        if class_ref(operand) is not None:
            stack.append(("class", class_ref(operand)))
            continue
        if opcode == "getfield":
            if not stack:
                fail(f"{where}: getfield {operand} on an empty stack")
            base = stack.pop()
            stack.append(("member", base, field_ref(operand, current)))
            continue
        source = argument_source(instruction, current)
        if source is not None:
            stack.append(source)
            continue
        if opcode == "invokespecial":
            built = call_ref(operand, current)
            if built is None:
                fail(f"{where}: unmodelled invokespecial {operand}")
            args = take(stack, descriptor_arity(built[2]), where)
            stack.append(("constructed", built[0]))
            events.append((opcode, built, args))
            continue
        if opcode.startswith("invoke"):
            ref = call_ref(operand, current)
            if ref is None:
                fail(f"{where}: unmodelled {opcode} {operand}")
            args = take(stack, descriptor_arity(ref[2]), where)
            # A one-argument static call is how the jar wraps a value it was
            # handed (`ResourceLocation.parse(name)`), so it keeps that value's
            # origin. No other call shape is treated as an identity.
            if opcode == "invokestatic" and len(args) == 1:
                stack.append(args[0])
            else:
                stack.append(("call", ref))
            events.append((opcode, ref, args))
            continue
        fail(f"{where}: unmodelled instruction {opcode} {operand}".strip())
    return events


def putstatic_groups(body, current):
    """`<clinit>` split at every putstatic: (field ref, instructions since the last)."""
    groups = []
    pending = []
    for instruction in body:
        if instruction[0] == "putstatic":
            groups.append((field_ref(instruction[1], current), pending))
            pending = []
        else:
            pending.append(instruction)
    return groups


def static_body(bytecode, obf, named):
    body = bytecode.methods(obf).get("static {}")
    if body is None:
        fail(f"{named} has no static initializer")
    return body


def method_by_arity(bytecode, owner, name, arity, named):
    """The single javap method whose obf name and parameter count match."""
    bodies = [(signature, body) for signature, body in bytecode.methods(owner).items()
              if signature.split("(")[0].split()[-1] == name
              and param_count(signature) == arity]
    if len(bodies) != 1:
        fail(f"{named}.{name} is not a single {arity}-parameter method: "
             f"{[signature for signature, _ in bodies]}")
    return bodies[0][1]


# --- record shapes ---------------------------------------------------------

def record_components(bytecode, mappings, record, named):
    """{constructor parameter index: official record component name}.

    Read from the record's own constructor (`aload_0; aload_N; putfield f`), so
    the component order comes from the bytecode and the component names come from
    the mappings: neither is inferred from the other.
    """
    constructor = next((signature for signature in bytecode.methods(record)
                        if signature.endswith(")")
                        and signature.split("(")[0].split()[-1] == record), None)
    if constructor is None:
        fail(f"{named} declares no constructor")
    components = {}
    slot = None
    for instruction in bytecode.methods(record)[constructor]:
        source = argument_source(instruction, record)
        if source is not None:
            slot = source[1] if source[0] == "param" else None
            continue
        if instruction[0] != "putfield":
            continue
        ref = field_ref(instruction[1], record)
        if ref is None or slot is None or slot < 1:
            fail(f"{named} stores {instruction[1]} from something other than a "
                 "constructor parameter")
        components[slot - 1] = mappings.named_field(record, ref[1])
    if not components:
        fail(f"{named} stores no constructor parameter into a field")
    return components


def helper_binding(bytecode, mappings, owner, helper, descriptor, record, named, depth=0):
    """{record component name: argument source} for one registration helper.

    `MapDecorationTypes` registers some entries through a thin helper that
    forwards to the full one, so the binding follows the chain until it reaches
    the record constructor instead of assuming the first helper builds the record.
    """
    if depth > 4:
        fail(f"{named}.{helper} never reaches {record}.<init>")
    components = record_components(bytecode, mappings, record, named)
    body = method_by_arity(bytecode, owner, helper, descriptor_arity(descriptor), named)
    where = f"{named}.{helper}"
    events = simulate(body, owner, where)
    init = next((event for event in events
                 if event[1][0] == record and event[1][1] == "<init>"), None)
    if init is not None:
        values = init[2]
        if len(values) != len(components):
            fail(f"{where} feeds {len(values)} values into {len(components)} "
                 f"{record} components")
        return {components[index]: value for index, value in enumerate(values)}
    forward = next((event for event in events
                    if event[1][0] == owner and event[1][1] != "<init>"), None)
    if forward is None:
        fail(f"{where} neither builds {record} nor forwards to a helper")
    inner = helper_binding(bytecode, mappings, owner, forward[1][1], forward[1][2],
                           record, named, depth + 1)
    binding = {}
    for component, source in inner.items():
        if source[0] != "param":
            binding[component] = source
            continue
        index = local_slot(source, where)
        if index >= len(forward[2]):
            fail(f"{where} has no argument {index} to forward")
        binding[component] = forward[2][index]
    return binding


# --- map decorations -------------------------------------------------------

def map_color_table(bytecode, mappings, obf):
    """{MapColor field: {component name: int}} from `MapColor.<clinit>`.

    A decoration registration does not pass a literal colour: it reads
    `MapColor.<constant>.<component>` off a static field, so the value only
    exists once the colour's own constructor call is read. Which integer is
    which comes from the constructor (`putfield` per parameter) and the mappings.
    """
    owner = obf["map_color"]
    named = CLASSES["map_color"]
    components = record_components(bytecode, mappings, owner, named)
    table = {}
    current = None
    for instruction in static_body(bytecode, owner, named):
        opcode, operand = instruction
        if opcode == "new" and class_ref(operand) == owner:
            current = []
            continue
        if current is None:
            continue
        if opcode == "putstatic":
            field = field_ref(operand, owner)
            if len(current) != len(components):
                fail(f"{named} constant {field} has {len(current)} values for "
                     f"{len(components)} components")
            table[field[1]] = {components[index]: current[index]
                               for index in range(len(current))}
            current = None
            continue
        value = pushed_value(instruction)
        if value is not None and value[0] == "int":
            current.append(value[1])
    if not table:
        fail(f"{named} static initializer yielded no constants")
    return table


def map_color_value(source, mappings, obf, table, where):
    """The int a decoration registration passes as its `mapColor`."""
    if source[0] == "int":
        return source
    if source[0] != "member":
        fail(f"{where}: map color {source} is neither a constant nor a MapColor field")
    base, component = source[1], source[2]
    if base[0] != "field" or base[1][0] != obf["map_color"]:
        fail(f"{where}: map color reads {base} rather than a MapColor constant")
    if component is None or component[0] != obf["map_color"]:
        fail(f"{where}: map color reads {component}, not a MapColor member")
    name = mappings.named_field(obf["map_color"], component[1])
    values = table.get(base[1][1])
    if values is None:
        fail(f"{where}: MapColor.{base[1][1]} is not a registered colour")
    if name not in values:
        fail(f"{where}: MapColor.{base[1][1]} has no {name} "
             f"(carries {sorted(values)})")
    return ("int", values[name])


def map_decorations(bytecode, mappings, obf):
    """Every `MapDecorationTypes` registration, in declaration order."""
    owner = obf["map_decoration_types"]
    record = obf["map_decoration_type"]
    named = CLASSES["map_decoration_types"]
    colors = map_color_table(bytecode, mappings, obf)
    rows = []
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        constant_name = mappings.try_named_field(owner, field[1])
        events = simulate(pending, owner, f"{named}.{constant_name or field[1]}")
        call = next((event for event in events
                     if event[1][0] == owner and event[1][1] != "<init>"), None)
        if call is None:
            fail(f"{named} registers {field[1]} without a helper")
        helper, descriptor, args = call[1][1], call[1][2], call[2]
        binding = helper_binding(bytecode, mappings, owner, helper, descriptor,
                                 record, named)
        values = {}
        for component, source in binding.items():
            if source[0] != "param":
                values[component] = source
                continue
            index = local_slot(source, f"{named}.{helper}")
            if index >= len(args):
                fail(f"{named}.{helper} has no argument {index}")
            values[component] = args[index]
        missing = {"assetId", "showOnItemFrame", "mapColor", "trackCount"} - set(values)
        if missing:
            fail(f"{named} {constant_name} misses {sorted(missing)}")
        if not args or args[0][0] != "string":
            fail(f"{named} {constant_name} has no registry id argument")
        sprite = values["assetId"][1]
        row = {
            "constant": constant_name,
            "id": "minecraft:" + args[0][1],
            "sprite": sprite,
            "show_on_item_frame": flag(values["showOnItemFrame"], constant_name),
            "map_color": integer(map_color_value(values["mapColor"], mappings, obf,
                                                 colors, constant_name), constant_name),
            "track_count": flag(values["trackCount"], constant_name),
        }
        if "explorationMapElement" in values:
            row["exploration_map_element"] = flag(values["explorationMapElement"],
                                                  constant_name)
        if not bytecode.jar.has(TEXTURES + "map/decorations/" + sprite + ".png"):
            fail(f"{named} {constant_name} names a missing sprite: {sprite}")
        rows.append(row)
    return rows


def flag(value, where):
    if value[0] != "int" or value[1] not in (0, 1):
        fail(f"{where}: {value} is not a boolean constant")
    return bool(value[1])


def integer(value, where):
    if value[0] != "int":
        fail(f"{where}: {value} is not an int constant")
    return value[1]


def decimal(value, where):
    if value[0] != "float":
        fail(f"{where}: {value} is not a float constant")
    return value[1]


# --- entity types ----------------------------------------------------------

def builder_defaults(bytecode, mappings, owner, named):
    """The builder's own initial values, by mapped field name.

    An entry that never calls `clientTrackingRange` keeps the number the builder
    starts with, so that number is a fact of the jar too, not of the caller.
    """
    constructor = next((signature for signature in bytecode.methods(owner)
                        if signature.endswith(")")
                        and signature.split("(")[0].split()[-1] == owner), None)
    if constructor is None:
        fail(f"{named} declares no constructor")
    defaults = {}
    pending = None
    for instruction in bytecode.methods(owner)[constructor]:
        value = pushed_value(instruction)
        if value is not None:
            pending = value
            continue
        if instruction[0] != "putfield":
            continue
        field = field_ref(instruction[1], owner)
        if field is not None and pending is not None:
            defaults[mappings.try_named_field(owner, field[1]) or field[1]] = pending[1]
        pending = None
    return defaults


def entity_types(bytecode, mappings, obf):
    """Every `EntityType` registration with the builder values that define it."""
    owner = obf["entity_type"]
    builder = obf["entity_type_builder"]
    named = CLASSES["entity_type"]
    defaults = builder_defaults(bytecode, mappings, builder,
                                CLASSES["entity_type_builder"])
    if "clientTrackingRange" not in defaults:
        fail(f"{CLASSES['entity_type_builder']} starts without a tracking range")
    rows = []
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        where = f"{named}.{field[1]}"
        events = simulate(pending, owner, where)
        calls = {}
        unresolved = []
        for _, ref, args in events:
            if ref[0] != builder:
                continue
            member = mappings.try_overload_name(builder, ref[1], ref[2])
            if member is None:
                unresolved.append(ref[1] + ref[2])
                continue
            if member in calls:
                fail(f"{where} calls Builder.{member} twice")
            calls[member] = args
        if not calls:
            # EntityType.<clinit> also stores its logger; only an entry that went
            # through the builder is a registration.
            continue
        identifiers = strings_in(pending)
        if len(identifiers) != 1:
            fail(f"{where} has {len(identifiers)} string constants, expected one id")
        missing = [member for member in ("sized",)
                   if member not in calls]
        if not ({"of", "createNothing"} & set(calls)):
            missing.append("of/createNothing")
        if missing:
            fail(f"{where} is built without {missing}; read {sorted(calls)} "
                 f"and left {unresolved} unresolved")
        factory = "of" if "of" in calls else "createNothing"
        category = calls[factory][1] if factory == "of" else calls[factory][0]
        if category is None or category[0] != "field":
            fail(f"{where} does not name its MobCategory")
        tracking = (integer(calls["clientTrackingRange"][0], where)
                    if "clientTrackingRange" in calls
                    else defaults["clientTrackingRange"])
        row = {
            "id": "minecraft:" + identifiers[0],
            "width": decimal(calls["sized"][0], where),
            "height": decimal(calls["sized"][1], where),
            "category": mappings.named_field(obf["mob_category"], category[1][1]),
            "fire_immune": "fireImmune" in calls,
            "client_tracking_range": tracking,
        }
        if "eyeHeight" in calls:
            row["eye_height"] = decimal(calls["eyeHeight"][0], where)
        rows.append(row)
    return rows


# --- mob variants ----------------------------------------------------------

def enum_rows(bytecode, mappings, owner, named):
    """Ordered enum constants with the strings, ints and fields each one carries.

    `vanilla_graphics_facts.enum_constants` answers the string/int shape; this
    keeps the field references too, because `Boat.Type` stores the plank `Block`
    that decides the boat's wood and no string in the row identifies it.
    """
    rows = []
    current = None
    for instruction in static_body(bytecode, owner, named):
        opcode, operand = instruction
        if opcode == "new" and class_ref(operand) == owner:
            current = {"strings": [], "ints": [], "fields": []}
            continue
        if current is None:
            continue
        value = pushed_value(instruction)
        if value is not None:
            if value[0] == "string":
                current["strings"].append(value[1])
            elif value[0] == "int":
                current["ints"].append(value[1])
            continue
        if opcode == "getstatic":
            current["fields"].append(field_ref(operand, owner))
            continue
        if opcode != "putstatic":
            continue
        if not current["strings"]:
            fail(f"{named} has an enum constant without a name")
        rows.append({"constant": current["strings"][0],
                     "name": current["strings"][1] if len(current["strings"]) > 1 else None,
                     "ints": current["ints"],
                     "fields": current["fields"]})
        current = None
    if not rows:
        fail(f"{named} static initializer yielded no constants")
    return rows


def enum_variants(bytecode, mappings, obf, role, named, with_block):
    rows = enum_rows(bytecode, mappings, obf[role], named)
    variants = []
    for ordinal, row in enumerate(rows):
        serialized = row["name"] or row["constant"].lower()
        variant = {"ordinal": row["ints"][0] if row["ints"] else ordinal,
                   "constant": row["constant"],
                   "id": "minecraft:" + serialized}
        if with_block:
            if len(row["fields"]) != 1 or row["fields"][0][0] != obf["blocks"]:
                fail(f"{named} {row['constant']} does not name exactly one block")
            block = mappings.named_field(obf["blocks"], row["fields"][0][1])
            variant["plank_block"] = "minecraft:" + block.lower()
        elif row["fields"]:
            fail(f"{named} {row['constant']} carries an unmodelled field")
        variants.append(variant)
    return variants


def variant_keys(bytecode, mappings, owner, named):
    """([(registry id, mapping constant, field)], {alias field: aliased field}).

    A key is a `createKey(String)` store, so it carries exactly one id string. A
    key stored from another key of the same class is an alias, not a variant of
    its own: `WolfVariants.DEFAULT` is `WolfVariants.PALE`, and the spawn fallback
    is that same pale wolf.
    """
    rows = []
    aliases = {}
    for field, pending in putstatic_groups(static_body(bytecode, owner, named), owner):
        if field is None:
            continue
        constant_name = mappings.try_named_field(owner, field[1])
        if constant_name is None:
            continue
        identifiers = strings_in(pending)
        if len(identifiers) == 1:
            rows.append((identifiers[0], constant_name, field[1]))
            continue
        targets = []
        for instruction in pending:
            if instruction[0] != "getstatic":
                continue
            reference = field_ref(instruction[1], owner)
            if reference is not None and reference[0] == owner:
                targets.append(reference[1])
        if not identifiers and len(targets) == 1:
            aliases[field[1]] = targets[0]
    if not rows:
        fail(f"{named} registers no key")
    return rows, aliases


def bootstrap_assets(bytecode, mappings, obf, owner, named):
    """[(field, first string)] in bootstrap order: the asset each variant registers."""
    context = {obf["registry"], obf["bootstrap_context"]}
    candidates = [(signature, body) for signature, body in bytecode.methods(owner).items()
                  if param_count(signature) == 1
                  and erased_param(signature, 0) in context]
    if len(candidates) != 1:
        fail(f"{named} has {len(candidates)} registry bootstrap methods: "
             f"{[signature for signature, _ in candidates]}")
    rows = []
    current = None
    for instruction in candidates[0][1]:
        opcode, operand = instruction
        if opcode == "getstatic":
            ref = field_ref(operand, owner)
            if ref is not None and ref[0] == owner:
                current = {"field": ref[1], "strings": []}
                rows.append(current)
            continue
        value = pushed_value(instruction)
        if current is not None and value is not None and value[0] == "string":
            current["strings"].append(value[1])
    if not rows:
        fail(f"{named} bootstrap registers no variant")
    return rows


def registry_variants(bytecode, mappings, obf, role, named):
    """An asset-backed variant registry (cat, frog): id + texture, in order."""
    owner = obf[role]
    keys, _ = variant_keys(bytecode, mappings, owner, named)
    assets = bootstrap_assets(bytecode, mappings, obf, owner, named)
    id_by_field = {field: identifier for identifier, _, field in keys}
    textures = {}
    for row in assets:
        if row["field"] not in id_by_field:
            fail(f"{named} registers an unkeyed variant {row['field']}")
        if len(row["strings"]) != 1:
            fail(f"{named} {row['field']} has {len(row['strings'])} asset strings")
        textures[row["field"]] = row["strings"][0]
    if set(textures) != set(id_by_field):
        fail(f"{named} keyed {sorted(set(id_by_field) - set(textures))} but never "
             "registered them")
    variants = []
    for row in assets:
        texture = textures[row["field"]]
        member = texture.removesuffix(".png")
        if not bytecode.jar.has(ASSETS + member + ".png"):
            fail(f"{named} {id_by_field[row['field']]} names a missing texture: {texture}")
        variants.append({"id": "minecraft:" + id_by_field[row["field"]],
                         "constant": mappings.named_field(owner, row["field"]),
                         "texture": member[len("textures/"):]})
    return variants


def wolf_variants(bytecode, mappings, obf):
    """The data-driven wolf variants, in registration order, with their JSON."""
    owner = obf["wolf_variants"]
    named = CLASSES["wolf_variants"]
    jar = bytecode.jar
    keys, aliases = variant_keys(bytecode, mappings, owner, named)
    members = {name[len(WOLF_VARIANT_MEMBERS):-len(".json")]: name
               for name in jar.json_members(WOLF_VARIANT_MEMBERS)}
    id_by_field = {field: identifier for identifier, _, field in keys}
    fallback = []
    for target in aliases.values():
        if target not in id_by_field:
            fail(f"{named} aliases {target}, which is not a registered variant")
        fallback.append("minecraft:" + id_by_field[target])
    variants = []
    for identifier, constant_name, _ in keys:
        if identifier not in members:
            continue
        payload = jar.json(members[identifier])
        assets = {}
        for kind in ("wild", "tame", "angry"):
            raw = payload.get(kind + "_texture")
            if not isinstance(raw, str):
                fail(f"{named} {identifier} has no {kind} texture")
            path = raw.split(":", 1)[-1]
            if not jar.has(TEXTURES + path + ".png"):
                fail(f"{named} {identifier} names a missing {kind} texture: {raw}")
            assets[kind] = raw
        variants.append({"id": "minecraft:" + identifier,
                         "constant": constant_name,
                         "assets": assets,
                         "biomes": payload.get("biomes")})
    if not variants:
        fail(f"{named} resolved no data-driven variant")
    return variants, fallback


def mob_variants(bytecode, mappings, obf):
    variants = {}
    for family, role in VARIANT_REGISTRIES:
        named = CLASSES[role]
        if family == "wolf":
            rows, fallback = wolf_variants(bytecode, mappings, obf)
        else:
            rows = registry_variants(bytecode, mappings, obf, role, named)
            fallback = []
        variants[family] = {"class": named,
                            "kind": "registry",
                            "count": len(rows),
                            "spawn_fallback": fallback,
                            "entries": rows}
    for family, role in VARIANT_ENUMS:
        rows = enum_variants(bytecode, mappings, obf, role, CLASSES[role],
                             with_block=family == "boat")
        variants[family] = {"class": CLASSES[role],
                            "kind": "enum",
                            "count": len(rows),
                            "entries": rows}
    return variants


# --- biome visuals ---------------------------------------------------------

def biome_visuals(jar, pack):
    """Every biome's effects colours and climate, keyed by registry id."""
    entries = {}
    for member in jar.json_members(BIOME_MEMBERS):
        identifier = member[len(BIOME_MEMBERS):-len(".json")]
        payload = jar.json(member)
        effects = payload.get("effects")
        if not isinstance(effects, dict):
            fail(f"biome {identifier} has no effects block")
        entry = {}
        for field in BIOME_EFFECT_FIELDS:
            value = effects.get(field)
            if not isinstance(value, int):
                fail(f"biome {identifier} has no integer {field}")
            entry[field] = value
        entry["grass_color_override"] = effects.get("grass_color")
        entry["foliage_color_override"] = effects.get("foliage_color")
        entry["grass_color_modifier"] = effects.get("grass_color_modifier", "none")
        for field in BIOME_CLIMATE_FIELDS:
            if field not in payload:
                fail(f"biome {identifier} has no {field}")
            entry[field] = payload[field]
        if not isinstance(entry["has_precipitation"], bool):
            fail(f"biome {identifier} has a non-boolean has_precipitation")
        entries["minecraft:" + identifier] = entry
    if not entries:
        fail(f"the jar carries no {BIOME_MEMBERS} member")
    return {"count": len(entries), "entries": entries}, pack_cross_check(entries, pack)


def pack_cross_check(entries, pack):
    """Require the installed vanilla pack to agree with the pinned jar's biomes."""
    if pack is None:
        return "skipped"
    directory = Path(pack) / BIOME_PACK
    if not directory.is_dir():
        return "absent"
    differing = []
    seen = set()
    for path in sorted(directory.glob("*.json")):
        identifier = "minecraft:" + path.stem
        seen.add(identifier)
        if entries.get(identifier) != reduce_biome(json.loads(path.read_text())):
            differing.append(identifier)
    missing = sorted(set(entries) - seen)
    if differing or missing:
        fail(f"{directory} diverges from the pinned jar: {len(differing)} biomes "
             f"differ {differing[:4]}, {len(missing)} are absent {missing[:4]}; "
             "rerun tools/vanilla_pack_from_jar.sh")
    return "matches"


def reduce_biome(payload):
    """A pack's biome JSON, reduced the way the artifact reduces the jar's."""
    effects = payload.get("effects", {})
    entry = {field: effects.get(field) for field in BIOME_EFFECT_FIELDS}
    entry["grass_color_override"] = effects.get("grass_color")
    entry["foliage_color_override"] = effects.get("foliage_color")
    entry["grass_color_modifier"] = effects.get("grass_color_modifier", "none")
    for field in BIOME_CLIMATE_FIELDS:
        entry[field] = payload.get(field)
    return entry


# --- assembly --------------------------------------------------------------

def build(jar_path, mappings_path, pack=None):
    payload = Path(jar_path).read_bytes()
    jar = Jar(payload)
    facts = {
        "format": SCHEMA_FORMAT,
        "minecraft": MC_VERSION,
        "jar_sha1": CLIENT_JAR_SHA1,
        "generated_by": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "about": (
            "World facts the 1.21.1 jar itself carries: per-biome effects colours and "
            "climate, the map decoration table with its sprite and record flags, every "
            "entity type's dimensions, category, fire immunity and client tracking "
            "range, and the mob variant registries and enums in registration order. "
            "`derivation` names the tier of every section: `resource` reads jar members "
            "only, `bytecode` disassembles the jar's classes with javap and resolves "
            "them through the pinned official mappings. Nothing here is copied from "
            "another implementation or from memory."),
        "biome_visuals": None,
        "derivation": DERIVATION,
    }
    visuals, pack_state = biome_visuals(jar, pack)
    facts["biome_visuals"] = visuals
    if mappings_path is None:
        for section in BYTECODE_SECTIONS:
            facts[section] = {"unavailable": "bytecode tier skipped (--no-mappings)"}
        return facts, pack_state
    mappings = Mappings(Path(mappings_path).read_text())
    facts["mappings_sha256"] = sha256_file(mappings_path)
    facts["obf"] = resolve_classes(mappings)
    work = Path(tempfile.mkdtemp(prefix="mc-world-facts-",
                                 dir=os.environ.get("TMPDIR") or tempfile.gettempdir()))
    try:
        bytecode = Bytecode(payload, work)
        obf = facts["obf"]
        facts["map_decorations"] = map_decorations(bytecode, mappings, obf)
        facts["entity_types"] = entity_types(bytecode, mappings, obf)
        facts["mob_variants"] = mob_variants(bytecode, mappings, obf)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    return facts, pack_state


def render(facts):
    return json.dumps(facts, indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def pin_body(facts, rendered):
    """The tracked digest manifest: what the generator must reproduce."""
    return {
        "artifact": ASSET.relative_to(ROOT).as_posix(),
        "artifact_bytes": len(rendered.encode()),
        "artifact_sha256": hashlib.sha256(rendered.encode()).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": SCHEMA_FORMAT,
        "jar_sha1": facts["jar_sha1"],
        "mappings_sha256": facts.get("mappings_sha256"),
        "minecraft": facts["minecraft"],
        "note": ("Digests only: the generated artifact itself is a local output that "
                 ".gitignore keeps out of the index, the same as every other "
                 "assets/**/*_1211* table. tools/vanilla_world_facts.py --verify "
                 "regenerates from the pinned jar and fails when either the artifact "
                 "or this manifest no longer matches the generator."),
    }


def verify(tracked_text, facts, skip=()):
    """Compare regenerated facts with the tracked artifact, section by section."""
    tracked = json.loads(tracked_text)
    differing = [section for section in sorted(facts)
                 if section not in skip and tracked.get(section) != facts[section]]
    for section in differing:
        print(f"section {section} differs from the tracked artifact", file=sys.stderr)
    return 0 if not differing else 1


def validate(facts):
    """Invariants that must hold whatever the inputs were, so a hand edit fails."""
    if facts["jar_sha1"] != CLIENT_JAR_SHA1:
        fail("artifact jar_sha1 is not the pinned client jar")
    biomes = facts["biome_visuals"]
    if biomes["count"] != EXPECTED["biomes"] or len(biomes["entries"]) != EXPECTED["biomes"]:
        fail(f"artifact carries {len(biomes['entries'])} biomes, expected "
             f"{EXPECTED['biomes']}")
    for identifier, entry in biomes["entries"].items():
        for field in BIOME_EFFECT_FIELDS + BIOME_CLIMATE_FIELDS:
            if field not in entry:
                fail(f"artifact biome {identifier} misses {field}")
        for field in BIOME_EFFECT_FIELDS:
            if not isinstance(entry[field], int):
                fail(f"artifact biome {identifier} has a non-integer {field}")
        if not isinstance(entry["has_precipitation"], bool):
            fail(f"artifact biome {identifier} has a non-boolean has_precipitation")
    decorations = facts["map_decorations"]
    if len(decorations) != EXPECTED["map_decorations"]:
        fail(f"artifact carries {len(decorations)} map decorations, expected "
             f"{EXPECTED['map_decorations']}")
    seen = set()
    for row in decorations:
        if row["id"] in seen:
            fail(f"artifact map decoration {row['id']} is duplicated")
        seen.add(row["id"])
        if not row["sprite"] or "/" in row["sprite"]:
            fail(f"artifact map decoration {row['id']} has no bare sprite")
        for field in ("show_on_item_frame", "track_count"):
            if not isinstance(row[field], bool):
                fail(f"artifact map decoration {row['id']} has a non-boolean {field}")
        if not isinstance(row["map_color"], int):
            fail(f"artifact map decoration {row['id']} has a non-integer map_color")
        if not row["constant"]:
            fail(f"artifact map decoration {row['id']} carries no mapping constant")
    entities = facts["entity_types"]
    if len(entities) != EXPECTED["entity_types"]:
        fail(f"artifact carries {len(entities)} entity types, expected "
             f"{EXPECTED['entity_types']}")
    seen = set()
    for row in entities:
        if row["id"] in seen:
            fail(f"artifact entity type {row['id']} is duplicated")
        seen.add(row["id"])
        for field in ("width", "height"):
            # Zero is vanilla: markers, interaction boxes and the display
            # entities are deliberately sizeless.
            if not isinstance(row[field], (int, float)) or row[field] < 0:
                fail(f"artifact entity type {row['id']} has a negative or "
                     f"non-numeric {field}")
        if not row["category"]:
            fail(f"artifact entity type {row['id']} carries no category")
        if not isinstance(row["fire_immune"], bool):
            fail(f"artifact entity type {row['id']} has a non-boolean fire_immune")
        # Zero is vanilla: the marker is server-side only and never tracked.
        if not isinstance(row["client_tracking_range"], int) \
                or row["client_tracking_range"] < 0:
            fail(f"artifact entity type {row['id']} has no client tracking range")
        # Zero is vanilla here too: item frames and wind charges set it.
        if "eye_height" in row and not 0 <= row["eye_height"] <= row["height"]:
            fail(f"artifact entity type {row['id']} has an eye_height outside "
                 "its height")
    variants = facts["mob_variants"]
    for family, _ in VARIANT_FAMILIES:
        table = variants.get(family)
        if table is None:
            fail(f"artifact carries no {family} variants")
        expected = EXPECTED["variants"][family]
        if table["count"] != expected or len(table["entries"]) != expected:
            fail(f"artifact {family} variants are {table['count']}, expected {expected}")
        ids = [row["id"] for row in table["entries"]]
        if len(set(ids)) != len(ids):
            fail(f"artifact {family} variants are duplicated")
        ordinals = [row["ordinal"] for row in table["entries"] if "ordinal" in row]
        if ordinals and ordinals != list(range(len(ordinals))):
            fail(f"artifact {family} variant ordinals are not 0..n-1: {ordinals}")
        if not table["class"] or "." not in table["class"]:
            fail(f"artifact {family} variants carry no owning class")
    for row in variants["cat"]["entries"]:
        if not row["texture"].startswith("entity/cat/"):
            fail(f"artifact cat variant {row['id']} carries a foreign texture")
    for row in variants["frog"]["entries"]:
        if not row["texture"].startswith("entity/frog/"):
            fail(f"artifact frog variant {row['id']} carries a foreign texture")
    for row in variants["boat"]["entries"]:
        if not row["plank_block"].endswith("_planks"):
            fail(f"artifact boat type {row['id']} carries no plank block")
    for row in variants["wolf"]["entries"]:
        if sorted(row["assets"]) != ["angry", "tame", "wild"]:
            fail(f"artifact wolf variant {row['id']} misses an asset")
    return facts


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--mappings", type=Path, default=DEFAULT_MAPPINGS)
    parser.add_argument("--pack", type=Path, default=PACK,
                        help="installed vanilla datapack, used as a biome cross-check")
    parser.add_argument("--no-mappings", action="store_true",
                        help="resource tier only; only valid with --verify/--dump")
    parser.add_argument("--write", action="store_true",
                        help="regenerate the local artifact and the tracked pin")
    parser.add_argument("--verify", action="store_true",
                        help="regenerate in memory and compare with the tracked artifact")
    parser.add_argument("--allow-missing-oracle", action="store_true",
                        help="with --verify: pass when the bytecode tier could not run")
    parser.add_argument("--dump", metavar="SECTION", help="print one section and exit")
    args = parser.parse_args(argv)
    if not (args.write or args.verify or args.dump):
        parser.error("one of --write, --verify or --dump is required")
    try:
        if not args.jar.is_file():
            fail(f"missing client jar: {args.jar} (set MEGU_VANILLA_CLIENT_JAR)")
        mappings = None if args.no_mappings else args.mappings
        if mappings is not None and not Path(mappings).is_file():
            if args.write:
                fail(f"missing mappings: {mappings} (set MEGU_VANILLA_MAPPINGS)")
            mappings = None
        if args.write and mappings is None:
            fail("--write needs the bytecode tier: pass --mappings")
        facts, pack_state = build(args.jar, mappings, args.pack)
        if mappings is not None:
            validate(facts)
        rendered = render(facts)
        if args.dump:
            print(json.dumps(facts[args.dump], indent=2, sort_keys=True))
            return 0
        if args.write:
            for path, body in ((ASSET, rendered),
                               (PIN, json.dumps(pin_body(facts, rendered), indent=2,
                                                sort_keys=True) + "\n")):
                tmp = path.with_name(path.name + ".tmp")
                path.parent.mkdir(parents=True, exist_ok=True)
                tmp.write_text(body)
                os.replace(tmp, path)
            print(f"wrote {ASSET.relative_to(ROOT)} and {PIN.relative_to(ROOT)}")
            print(f"biomes: datapacks/vanilla {pack_state} the pinned jar")
            return 0
        if mappings is None:
            # The resource tier can still prove the sections it owns, but the
            # bytecode sections cannot be regenerated, so never call this a pass
            # silently. The pin covers the whole artifact, so it is not usable here.
            if ASSET.is_file() and verify(ASSET.read_text(), facts, skip=BYTECODE_SECTIONS):
                print("resource tier differs from the generated artifact", file=sys.stderr)
                return 1
            if args.allow_missing_oracle:
                print("bytecode tier unverified: no mappings input", file=sys.stderr)
                return 0
            print("bytecode tier unverified: pass --allow-missing-oracle to accept",
                  file=sys.stderr)
            return 2
        # The pin is tracked, so a full regeneration must reproduce it; otherwise
        # the generator changed without the version bump that records it.
        if not PIN.is_file():
            fail(f"missing {PIN.relative_to(ROOT)}; run --write once to pin the output")
        pinned = json.loads(PIN.read_text())
        if pinned.get("artifact_sha256") != hashlib.sha256(rendered.encode()).hexdigest():
            print(f"generator output differs from {PIN.relative_to(ROOT)}; rerun "
                  "--write and bump extractor_version if the change is intended",
                  file=sys.stderr)
            return 1
        if ASSET.is_file():
            status = verify(ASSET.read_text(), facts)
            if status:
                return status
            print(f"{ASSET.relative_to(ROOT)} and {PIN.relative_to(ROOT)} match the generator")
        else:
            print(f"{PIN.relative_to(ROOT)} matches the generator "
                  f"({ASSET.relative_to(ROOT)} is a local output and is not present)")
        return 0
    except FactsError as error:
        print(f"vanilla_world_facts: {error}", file=sys.stderr)
        return 2
    except OSError as error:
        print(f"vanilla_world_facts: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
