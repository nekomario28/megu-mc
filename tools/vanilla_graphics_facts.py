#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Generate the pinned 1.21.1 client graphics facts from the vanilla client jar.

    vanilla_graphics_facts.py --write [--jar PATH] [--mappings PATH]
    vanilla_graphics_facts.py --verify [--allow-missing-oracle]
    vanilla_graphics_facts.py --dump SECTION

`--write` produces two things: the artifact
`assets/vanilla_graphics_facts_1211.json`, a local generator output that
`.gitignore` keeps out of the index exactly like every other `assets/**/*_1211*`
table, and `tools/vanilla_graphics_facts.pin.json`, the tracked digest manifest
with no content in it. The artifact is the data path for the visual facts the
graphics lanes need, so production Rust never carries a hand-written table:

  atlas_sources        every `atlases/*.json` source and the sprite ids it
                       resolves to (the BER material slots live here: beds,
                       shulker boxes, chests, signs, decorated pots, banners)
  animated_sprites     every `textures/**/*.png.mcmeta`: frame list, frametime,
                       interpolate (water/lava and the rest)
  fluid_sprites        water/lava still+flow (+overlay) sprite ids and atlas
  mob_effects          effect id -> sprite, category, sRGB, in registry order
  dyes                 dye ordinal -> serialized name, sRGB, firework, text colour
  dyed_entity_textures dye id -> every dye-parameterised entity texture
  redstone_wire_tint   the 16 power colours, derived from the bytecode formula
  block_tint_providers BlockColors.createDefault() registrations: which blocks
                       take which colour provider, with the provider's derivable
                       kinds (grass/foliage/water/stem-age/redstone/constant)
  block_tint_models    per-block tintindex facts from the jar's own blockstate
                       and model JSON (pink_petals `tintindex: 1` lands here)
  item_use             `ItemStack.getUseDuration`/`getUseAnimation` per item:
                       every registry entry whose duration is not zero, with the
                       food `eat_seconds` it came from and the class method that
                       supplied it (honey bottle's own 40 beats its food's 32,
                       dried kelp's `fast()` food is 16), plus the crossbow's
                       charge seconds and charge tail. `stack_dependent` names
                       the items whose duration is the stack's own component
                       data (the goat horn's instrument) instead of inventing a
                       tick count for them
  crossbow_charge_enchantments
                       every vanilla enchantment effect carrying
                       `minecraft:crossbow_charge_time` (Quick Charge's per-level
                       reduction and operation)
  model_materials      every `ModelBakery` static `Material`: the atlas field and the
                       sprite name it wraps. These are the sheets the client's own
                       renderers sample outside the model JSON pipeline (the entity
                       flame billboards read `FIRE_0`/`FIRE_1` directly), so nothing
                       else can resolve them
  item_color_providers `ItemColors.createDefault()` registrations: which item ids take
                       which `ItemColor` provider, the `tintIndex` the provider owns,
                       the default colour it answers with no component (`leather`'s
                       `0xFFA06540`, the water potion colour, `MapItemColor`'s
                       default, the firework star fallback, `GrassColor`'s colormap
                       default) and, for spawn eggs, the background/highlight pair
                       that item's own `SpawnEggItem` construction carries. Vanilla's
                       item tint is a registry, so the id list is content and never
                       retyped by a consumer
  block_render_types   `ItemBlockRenderTypes`: which chunk pass every block and fluid
                       renders through (`TYPE_BY_BLOCK`/`TYPE_BY_FLUID`), the
                       `LeavesBlock` rule that answers `cutout_mipped` for fancy
                       graphics and `solid` otherwise, the default pass, and the
                       LeavesBlock family itself, which is a class fact rather than
                       a `*_leaves` naming convention

Two derivation tiers, both reproducible from pinned inputs:

  resource  the jar's own JSON/PNG/mcmeta members; no Java involved.
  bytecode  `javap` over the jar's class files, resolved to official names with
            the pinned Mojang proguard mappings. The mappings are not
            redistributable, so they are a user-supplied input and only their
            sha256 is recorded.

`--verify` regenerates in memory and compares against the pin, and against the
artifact when one is present, so a hand edit or a drifted jar/mappings fails the
run. Exit status: 0 match, 1 mismatch, 2 invalid input (including a missing
bytecode input, which is never reported as a pass).
"""

import argparse
import hashlib
import io
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/vanilla_graphics_facts_1211.json"
# `.gitignore` keeps every `assets/**/*_1211*` generator output out of the index,
# and `tools/provenance_check.py --strict-public` enforces that. The generated
# artifact therefore stays a local output, exactly like `block_states_1211.json`;
# this pin is the tracked half: a digest manifest with no Mojang content in it.
PIN = ROOT / "tools/vanilla_graphics_facts.pin.json"
BLOCKS_JSON = ROOT / "assets/blocks_1211.json"
EXTRACTOR = "tools/vanilla_graphics_facts.py"
# The reader's epoch. It moves when a section's *shape* changes, because the
# Rust side reads a fixed epoch and the installer's header gate pins it too.
# `block_render_types` is additive: a document without it still parses and the
# reader reports the gap (`block_render_types_present`), so the epoch stays 4
# rather than making every consumer of the epoch refuse the same artifact.
EXTRACTOR_VERSION = 4
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"

# Obfuscated owners the bytecode tier reads, pinned to the 1.21.1 client build.
OBF = {
    "MobEffectCategory": "bry",
    "BlockColors": "fhq",
    "Blocks": "dga",
    "DyeColor": "cti",
    "MobEffects": "bsb",
    "Mth": "ayo",
    "RedStoneWireBlock": "dmb",
    "Item": "cul",
    "Item$Properties": "cul$a",
    "ItemStack": "cuq",
    "Items": "cut",
    "UseAnim": "cwo",
    "FoodProperties": "cpr",
    "FoodProperties$Builder": "cpr$a",
    "Foods": "cps",
    "CrossbowItem": "ctc",
    "LivingEntity": "btn",
    "ModelBakery": "gss",
    "Material": "gsq",
    "ResourceLocation": "akr",
    "FireworkParticles$Starter": "gbx$e",
    "FireworkParticles$1": "gbx$1",
    "FireworkExplosion$Shape": "cxl$a",
    "FireworkExplosion": "cxl",
    "ItemColors": "fhu",
    "DyedItemColor": "cxk",
    "PotionContents": "cwu",
    "MapItemColor": "cxs",
    "SpawnEggItem": "cwa",
    "GrassColor": "dcu",
    "FoliageColor": "dcq",
    "FastColor$ARGB32": "axy$b",
    "GrassColorReloadListener": "grf",
    "FoliageColorReloadListener": "gre",
    "ItemBlockRenderTypes": "geu",
    "RenderType": "gfh",
    "Block": "dfy",
    "BlockState": "dtc",
    "Fluid": "epd",
    "Fluids": "epf",
    "LeavesBlock": "dki",
}

DEFAULT_JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
DEFAULT_MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))

ASSETS = "assets/minecraft/"
SPRITE_LIST_LIMIT = 512
# AnimationMetadataSection defaults: one tick per frame, no interpolation.
DEFAULT_FRAMETIME = 1


class FactsError(Exception):
    """A fail-closed input, extraction or verification error."""


def fail(message):
    raise FactsError(message)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def argb_hex(value):
    return "#%08X" % (value & 0xFFFFFFFF)


def rgb_hex(value):
    return "#%06X" % (value & 0xFFFFFF)


# --- pinned inputs ---------------------------------------------------------

def pinned_jar(payload):
    digest = hashlib.sha1(payload).hexdigest()
    if digest != CLIENT_JAR_SHA1:
        fail(f"not the pinned 1.21.1 client jar: sha1 {digest}, "
             f"expected {CLIENT_JAR_SHA1}")
    return zipfile.ZipFile(io.BytesIO(payload))


class Jar:
    """Read-only view of the client jar: members plus typed accessors."""

    def __init__(self, payload):
        self.archive = pinned_jar(payload)
        self.members = set(self.archive.namelist())

    def has(self, member):
        return member in self.members

    def read(self, member):
        return self.archive.read(member)

    def json(self, member):
        return json.loads(self.read(member))

    def json_members(self, prefix):
        return sorted(member for member in self.members
                      if member.startswith(prefix) and member.endswith(".json"))

    def texture_stems(self, folder):
        prefix = ASSETS + "textures/" + folder + "/"
        return sorted(member[len(prefix):-len(".png")] for member in self.members
                      if member.startswith(prefix) and member.endswith(".png"))


# --- Mojang proguard mappings ---------------------------------------------

CLASS_LINE = re.compile(r"^(?P<named>[^\s#]+) -> (?P<obf>[^\s:]+):$")
MEMBER_LINE = re.compile(
    r"^    (?:(?P<first>\d+):(?P<last>\d+):)?(?P<rest>.+) -> (?P<obf>\S+)$")
FIELD_TAIL = re.compile(r"^(?P<type>.+?) (?P<named>[A-Za-z_$][\w$]*)$")


def method_name(entry):
    """`int getColorForPower(int)` -> `getColorForPower`."""
    return entry.split("(")[0].split()[-1]


def simple(fqn):
    """`net.minecraft.client.renderer.BiomeColors` -> `BiomeColors`."""
    return (fqn or "?").rsplit(".", 1)[-1]


class Mappings:
    """Official 1.21.1 proguard mappings, obf -> named.

    Methods may be overloaded, so each obf name keeps every candidate and the
    accessors require a single distinct name; that is true for every member the
    extractor reads, and a collision fails closed instead of guessing.
    """

    def __init__(self, text):
        self.classes = {}
        self.fields = {}
        self.methods = {}
        self._descriptor_index = None
        owner = None
        for line in text.splitlines():
            if not line.strip() or line.startswith("#"):
                continue
            match = CLASS_LINE.match(line)
            if match:
                owner = match.group("obf")
                self.classes[owner] = match.group("named")
                self.fields.setdefault(owner, {})
                self.methods.setdefault(owner, {})
                continue
            match = MEMBER_LINE.match(line)
            if not match or owner is None:
                continue
            obf = match.group("obf")
            if match.group("first") is not None:
                self.methods[owner].setdefault(obf, []).append(match.group("rest"))
            else:
                tail = FIELD_TAIL.match(match.group("rest"))
                if tail:
                    self.fields[owner].setdefault(obf, []).append(tail.group("named"))

    def named_class(self, obf):
        return self.classes.get(obf)

    def named_field(self, owner, obf):
        names = sorted(set(self.fields.get(owner, {}).get(obf, [])))
        if len(names) != 1:
            fail(f"mapping has no unique field name for {owner}.{obf}: {names}")
        return names[0]

    def try_named_field(self, owner, obf):
        """The field's mapped name, or None when the mapping does not name it."""
        names = sorted(set(self.fields.get(owner, {}).get(obf, [])))
        return names[0] if len(names) == 1 else None

    def declared_methods(self, owner):
        """{named member: obf names} for the members `owner` itself declares."""
        out = {}
        for obf, entries in self.methods.get(owner, {}).items():
            for entry in entries:
                out.setdefault(method_name(entry), set()).add(obf)
        return out

    def method_obf(self, owner, named):
        found = sorted(obf for obf, entries in self.methods.get(owner, {}).items()
                       if any(method_name(entry) == named for entry in entries))
        if len(found) != 1:
            fail(f"mapping has no unique obf name for {owner}.{named}: {found}")
        return found[0]

    def overload_name(self, owner, obf, descriptor):
        """Resolve one overloaded member exactly, by its javap descriptor.

        `Mth.a` is 28 different methods, so a call site can only be named by
        matching the descriptor javap prints against the descriptor the mapping
        entry implies.
        """
        names = self.try_overload_name(owner, obf, descriptor)
        if names is None:
            fail(f"descriptor {descriptor} of {owner}.{obf} is not a single member: "
                 f"{sorted(self.descriptor_names(owner, obf, descriptor))}")
        return names

    def try_overload_name(self, owner, obf, descriptor):
        """The named member, or None when the descriptor does not resolve.

        Generic return types (`T getValue(Property)`) have no descriptor in the
        mappings, so evidence collection tolerates them instead of failing.
        """
        names = sorted(self.descriptor_names(owner, obf, descriptor))
        return names[0] if len(names) == 1 else None

    def descriptor_names(self, owner, obf, descriptor):
        """Every named member `(obf, descriptor)` can be; empty when unmapped."""
        return set(self._descriptors().get(owner, {}).get((obf, descriptor), []))

    def descriptor_obf(self, owner, named, descriptor):
        """The obf name of `named` at exactly `descriptor`."""
        for (obf, desc), names in self._descriptors().get(owner, {}).items():
            if desc == descriptor and named in names:
                return obf
        fail(f"{owner}.{named}{descriptor} is not in the mappings")

    def _descriptors(self):
        if self._descriptor_index is None:
            named_to_obf = {named: obf for obf, named in self.classes.items()}
            index = {}
            for owner, members in self.methods.items():
                for obf, entries in members.items():
                    for entry in entries:
                        descriptor = field_descriptor(entry, named_to_obf)
                        if descriptor is None:
                            continue
                        index.setdefault(owner, {}).setdefault(
                            (obf, descriptor), []).append(method_name(entry))
            self._descriptor_index = index
        return self._descriptor_index


PRIMITIVES = {"void": "V", "int": "I", "boolean": "Z", "byte": "B", "char": "C",
              "short": "S", "long": "J", "float": "F", "double": "D"}


def field_descriptor(entry, named_to_obf):
    """`int getColorForPower(int)` -> `(I)I`, or None when a type is unresolvable."""
    head, _, params = entry.partition("(")
    head = head.rstrip(")")
    name = head.split()[-1] if head.split() else ""
    returns = head[:len(head) - len(name)].strip() if name else head.strip()
    like = type_descriptor(returns, named_to_obf)
    if like is None:
        return None
    pieces = []
    for param in split_params(params.rstrip(")")):
        descriptor = type_descriptor(param, named_to_obf)
        if descriptor is None:
            return None
        pieces.append(descriptor)
    return "(" + "".join(pieces) + ")" + like


def split_params(text):
    text = re.sub(r"<[^<>]*>", "", text).strip()
    return [part.strip() for part in text.split(",")] if text else []


def type_descriptor(name, named_to_obf):
    if name.endswith("..."):
        name = name[:-3] + "[]"
    if name.endswith("[]"):
        inner = type_descriptor(name[:-2], named_to_obf)
        return None if inner is None else "[" + inner
    if name in PRIMITIVES:
        return PRIMITIVES[name]
    obf = named_to_obf.get(name)
    return None if obf is None else "L" + obf + ";"


# --- javap -----------------------------------------------------------------

METHOD_HEADER = re.compile(r"^  (?P<signature>\S[^;]*);$")
INSTRUCTION = re.compile(r"^\s+(?P<offset>\d+): (?P<opcode>\S+)(?: +(?P<operand>.*))?$")


class Bytecode:
    """javap output for the handful of classes the bytecode tier reads."""

    def __init__(self, payload, work):
        self.jar = Jar(payload)
        self.work = work
        self._text = {}
        self._methods = {}

    def text(self, obf):
        if obf not in self._text:
            self._text[obf] = self._run(["-p", "-c", "-constants"], obf)
        return self._text[obf]

    def verbose(self, obf):
        return self._run(["-v", "-p"], obf)

    def _run(self, flags, obf):
        member = obf + ".class"
        if not self.jar.has(member):
            fail(f"client jar has no class {member}")
        (self.work / member).write_bytes(self.jar.read(member))
        if shutil.which("javap") is None:
            raise OSError("javap is required for the bytecode tier: install a JDK")
        result = subprocess.run(
            ["javap", *flags, "-cp", str(self.work), obf],
            capture_output=True, text=True, check=False, timeout=300, cwd=self.work)
        if result.returncode != 0:
            fail(f"javap {' '.join(flags)} {obf} failed: {result.stderr.strip()}")
        return result.stdout

    def methods(self, obf):
        if obf not in self._methods:
            self._methods[obf] = parse_methods(self.text(obf))
        return self._methods[obf]

    def method(self, obf, obf_name, suffix=None):
        """The single javap method whose obf simple name is `obf_name`.

        `suffix` narrows an overloaded name to one parameter list, which the
        obf mapping shares across every overload.
        """
        bodies = [(signature, body) for signature, body in self.methods(obf).items()
                  if signature.split("(")[0].split()[-1] == obf_name
                  and (suffix is None or signature.endswith(suffix))]
        if len(bodies) != 1:
            fail(f"{obf}.{obf_name} is not a single method: "
                 f"{[signature for signature, _ in bodies]}")
        return bodies[0][1]


def parse_methods(text):
    """javap `-p -c` text -> {signature: [(opcode, operand), ...]}."""
    methods = {}
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        header = METHOD_HEADER.match(lines[index])
        if not header or index + 1 >= len(lines) or lines[index + 1].strip() != "Code:":
            index += 1
            continue
        signature = header.group("signature").strip()
        body = []
        index += 2
        while index < len(lines):
            match = INSTRUCTION.match(lines[index])
            if not match:
                if not lines[index].strip():
                    index += 1
                    continue
                break
            body.append((match.group("opcode"), (match.group("operand") or "").strip()))
            index += 1
        if signature in methods:
            fail(f"javap printed method {signature} twice")
        methods[signature] = body
    return methods


def opcodes(body):
    return [opcode for opcode, _ in body]


def string_comment(operand):
    match = re.search(r"// String (.+)$", operand)
    return match.group(1) if match else None


def field_ref(operand, current):
    """`// Field dga.iI:Ldfy;` -> ('dga', 'iI'). javap drops the owner when it
    is the class being disassembled, so `current` supplies it then."""
    match = re.search(r"// Field (?:([\w$]+)\.)?([\w$]+):", operand)
    if not match:
        return None
    return (match.group(1) or current, match.group(2))


def method_ref(operand, current):
    """`// Method gel.a:(Ldbz;Ljd;)I` -> ('gel', 'a', '(Ldbz;Ljd;)I')."""
    match = re.search(
        r"// (?:Interface)?Method (?:([\w$]+)\.)?([\w$]+):(\([^)]*\)\S+)", operand)
    if not match:
        return None
    return (match.group(1) or current, match.group(2), match.group(3))


def constructor_ref(operand, current):
    """`// Method cul."<init>":(Lcul$a;)V` -> ('cul', '(Lcul$a;)V').

    javap quotes constructor names, which `method_ref`'s member grammar does not
    allow, and the owner is the class the call allocates.
    """
    match = re.search(r'// (?:Interface)?Method (?:([\w$]+)\.)?"<init>":(\S+)', operand)
    if not match:
        return None
    return (match.group(1) or current, match.group(2))


def class_ref(operand):
    match = re.search(r"// class ([\w$/]+)$", operand)
    return match.group(1) if match else None


def int_comment(operand):
    match = re.search(r"// int (-?\d+)$", operand)
    return int(match.group(1)) if match else None


def float_comment(operand):
    match = re.search(r"// float (\S+)$", operand)
    return float(match.group(1).rstrip("f")) if match else None


# javap prints `ldc_w`/`ldc2_w` once a constant-pool index passes 255, so every
# constant load has to go through this one classifier.
LOADS = ("ldc", "ldc_w", "ldc2_w")
FCONST = {"fconst_0": 0.0, "fconst_1": 1.0, "fconst_2": 2.0}


def float_constant(instruction):
    """The float an instruction pushes, whether `ldc` or an `fconst_N`."""
    opcode, operand = instruction
    if opcode in FCONST:
        return FCONST[opcode]
    if opcode in LOADS:
        kind, value = constant(operand)
        return value if kind == "float" else None
    return None


def constant(operand):
    """Classify a constant-load operand: ("string"|"int"|"float", value)."""
    for kind, parse in (("string", string_comment), ("int", int_comment),
                        ("float", float_comment)):
        value = parse(operand)
        if value is not None:
            return kind, value
    return None, None


DCONST = {"dconst_0": 0.0, "dconst_1": 1.0}
ICONST = {f"iconst_{n}": n for n in range(6)}
ICONST["iconst_m1"] = -1


def double_comment(operand):
    match = re.search(r"// double (\S+)$", operand)
    return float(match.group(1).rstrip("d")) if match else None


def pushed_double(instruction):
    """The double one instruction pushes, whether `dconst_N` or `ldc2_w`."""
    opcode, operand = instruction
    if opcode in DCONST:
        return DCONST[opcode]
    if opcode in LOADS:
        return double_comment(operand)
    return None


def pushed_int(instruction):
    """The small int one instruction pushes (`iconst_N`/`bipush`/`sipush`)."""
    opcode, operand = instruction
    if opcode in ICONST:
        return ICONST[opcode]
    if opcode in ("bipush", "sipush"):
        digits = operand.split()[0] if operand else ""
        return int(digits) if re.fullmatch(r"-?\d+", digits) else None
    return None


# --- bytecode facts --------------------------------------------------------

def enum_constants(bytecode, obf, named):
    """Ordered enum rows from `static {}`: constant name, strings, ints."""
    body = bytecode.methods(obf).get("static {}")
    if body is None:
        fail(f"{named} has no static initializer")
    rows = []
    current = None
    for opcode, operand in body:
        if opcode == "new" and class_ref(operand) == obf:
            current = {"strings": [], "ints": []}
            continue
        if current is None:
            continue
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string":
                current["strings"].append(value)
            elif kind == "int":
                current["ints"].append(value)
        elif opcode == "putstatic":
            if not current["strings"]:
                fail(f"{named} constant without a name: {current}")
            rows.append({"constant": current["strings"][0],
                         "name": current["strings"][1] if len(current["strings"]) > 1 else None,
                         "ints": current["ints"]})
            current = None
    if not rows:
        fail(f"{named} static initializer yielded no constants")
    return rows


def mob_effect_entries(bytecode, mappings):
    """Ordered (id, category, argb) from `MobEffects.static {}`."""
    body = bytecode.methods(OBF["MobEffects"]).get("static {}")
    if body is None:
        fail("MobEffects has no static initializer")
    rows = []
    pending = None
    for opcode, operand in body:
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string" and re.fullmatch(r"[a-z0-9_]+", value):
                pending = value
            elif kind == "int" and isinstance(pending, tuple):
                rows.append((pending[0], pending[1], value))
                pending = None
            continue
        if opcode == "getstatic" and isinstance(pending, str):
            field = field_ref(operand, OBF["MobEffects"])
            if field and field[0] == OBF["MobEffectCategory"]:
                pending = (pending, mappings.named_field(*field))
    if not rows:
        fail("MobEffects static initializer yielded no effects")
    return rows


def field_type(operand):
    """`// Field a:Lgsq;` -> `Lgsq;`. javap always prints the descriptor."""
    match = re.search(r"// Field (?:[\w$]+\.)?[\w$]+:(\S+)$", operand)
    return match.group(1) if match else None


def model_materials(bytecode, mappings):
    """`ModelBakery`'s static `Material` fields -> {key: {atlas, sprite}}.

    These are the sheets the client's own renderers sample *outside* the model
    JSON pipeline, so nothing else can resolve them: `EntityRenderDispatcher`
    reads `FIRE_0`/`FIRE_1` directly to build an entity's flame billboards.
    Every field is built by the same three-instruction sequence
    (`getstatic` atlas, `ldc` sprite, `ResourceLocation.withDefaultNamespace`,
    `new Material(...)`, `putstatic`), so a shifted shape fails here instead of
    silently dropping a material.
    """
    owner = OBF["ModelBakery"]
    material = OBF["Material"]
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        fail("ModelBakery has no static initializer")
    factory = mappings.method_obf(OBF["ResourceLocation"], "withDefaultNamespace")
    descriptor = f"(L{OBF['ResourceLocation']};L{OBF['ResourceLocation']};)V"
    rows = {}
    atlas = None
    sprite = None
    factory_call = None
    built = None
    for opcode, operand in body:
        if opcode == "getstatic":
            atlas = field_ref(operand, owner)
        elif opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string":
                sprite = value
        elif opcode == "invokestatic":
            factory_call = method_ref(operand, owner)
        elif opcode == "invokespecial":
            build = constructor_ref(operand, owner)
            if build is not None and build[0] == material:
                if build[1] != descriptor:
                    fail(f"ModelBakery material constructor is {build[1]}, expected {descriptor}")
                if factory_call is None or factory_call[:2] != (OBF["ResourceLocation"], factory):
                    fail(f"ModelBakery material sprite is not built by "
                         f"ResourceLocation.withDefaultNamespace: {factory_call}")
                if atlas is None or sprite is None:
                    fail("ModelBakery material without an atlas and sprite pair")
                built = (atlas, sprite)
        elif opcode == "putstatic" and field_type(operand) == f"L{material};":
            field = field_ref(operand, owner)
            if field is None or field[0] != owner:
                continue
            if built is None:
                fail(f"ModelBakery.{field[1]} is a Material not built in place")
            atlas_owner, atlas_field = built[0]
            key = mappings.named_field(owner, field[1]).lower()
            rows[key] = {
                "atlas": f"{simple(mappings.named_class(atlas_owner))}"
                         f".{mappings.named_field(atlas_owner, atlas_field)}",
                "sprite": built[1],
            }
            atlas = sprite = factory_call = built = None
    if not rows:
        fail("ModelBakery static initializer yielded no materials")
    return rows


def bootstrap_lambdas(text):
    """`javap -v` -> {bootstrap index: obf method name} for REF_invokeStatic handles."""
    table = {}
    inside = False
    current = None
    for line in text.splitlines():
        if line.startswith("BootstrapMethods:"):
            inside = True
            continue
        if not inside:
            continue
        if line and not line.startswith(" "):
            break
        head = re.match(r"^  (\d+): ", line)
        if head:
            current = int(head.group(1))
        handle = re.search(r"REF_invokeStatic ([\w$]+)\.([\w$]+):", line)
        if handle and current is not None and current not in table:
            table[current] = handle.group(2)
    return table


def block_color_registrations(bytecode, mappings):
    """`BlockColors.createDefault()` -> [(lambda obf name, [Blocks field obf])]."""
    owner = OBF["BlockColors"]
    obf = mappings.method_obf(owner, "createDefault")
    body = bytecode.method(owner, obf, "()")
    lambdas = bootstrap_lambdas(bytecode.verbose(owner))
    registrations = []
    target = None
    fields = None
    for opcode, operand in body:
        if opcode == "invokedynamic":
            match = re.search(r"InvokeDynamic #(\d+)", operand)
            if match and "getColor" in operand:
                target = lambdas.get(int(match.group(1)))
                if target is None:
                    fail(f"bootstrap #{match.group(1)} has no static lambda")
                fields = []
            continue
        if target is None:
            continue
        if opcode == "getstatic":
            field = field_ref(operand, owner)
            if field and field[0] == OBF["Blocks"]:
                fields.append(field[1])
        elif opcode in ("invokevirtual", "invokeinterface"):
            ref = method_ref(operand, owner)
            if ref and ref[0] == owner:
                registrations.append((target, fields))
                target = None
                fields = None
    if not registrations:
        fail("BlockColors.createDefault() registered no block colours")
    return registrations


def lambda_evidence(body, mappings, current):
    """Describe one BlockColor lambda by its resolved callees, fields, constants."""
    calls = []
    unresolved = []
    fields = []
    constants = []
    tint_index_gate = False
    arm_uses_tint_index = False
    returns_missing = False
    for opcode, operand in body:
        if opcode in ("invokestatic", "invokevirtual", "invokeinterface"):
            ref = method_ref(operand, current)
            if not ref:
                continue
            owner, obf, descriptor = ref
            name = mappings.try_overload_name(owner, obf, descriptor)
            if name is None:
                unresolved.append(f"{simple(mappings.named_class(owner))}.{obf}{descriptor}")
            else:
                calls.append(f"{simple(mappings.named_class(owner))}.{name}")
        elif opcode == "getstatic":
            ref = field_ref(operand, current)
            if not ref:
                continue
            owner, obf = ref
            fields.append(f"{simple(mappings.named_class(owner))}.{mappings.named_field(owner, obf)}")
        elif opcode in LOADS:
            kind, value = constant(operand)
            if kind == "int":
                constants.append(argb_hex(value))
        elif opcode == "iload_3":
            arm_uses_tint_index = True
        elif opcode == "ifeq" and arm_uses_tint_index:
            tint_index_gate = True
            arm_uses_tint_index = False
        elif opcode == "iconst_m1":
            # A provider returning -1 means "no tint"; that is a fact about the
            # provider, so record it instead of letting it vanish.
            returns_missing = True
    return {"calls": calls, "fields": fields, "constants": constants,
            "tint_index_gate": tint_index_gate, "returns_missing": returns_missing,
            "unresolved": unresolved}


KIND_ORDER = ("constant", "grass", "grass_constant", "foliage", "foliage_constant",
              "foliage_evergreen_constant", "foliage_birch_constant", "water",
              "stem_age", "redstone_power", "tint_index_negative")

CALL_KINDS = {
    "BiomeColors.getAverageGrassColor": "grass",
    "BiomeColors.getAverageFoliageColor": "foliage",
    "BiomeColors.getAverageWaterColor": "water",
    "GrassColor.getDefaultColor": "grass_constant",
    "FoliageColor.getDefaultColor": "foliage_constant",
    "FoliageColor.getEvergreenColor": "foliage_evergreen_constant",
    "FoliageColor.getBirchColor": "foliage_birch_constant",
    "RedStoneWireBlock.getColorForPower": "redstone_power",
}


def classify(evidence):
    """Name a provider from resolved callee names; unknown shapes stay unclassified.

    The labels describe vanilla behaviour; every membership list still comes from
    the jar. An unrecognised shape is recorded as `unclassified` so a consumer has
    to notice it rather than guess.
    """
    kinds = {CALL_KINDS[call] for call in evidence["calls"] if call in CALL_KINDS}
    if "StemBlock.AGE" in evidence["fields"]:
        kinds.add("stem_age")
    if evidence["tint_index_gate"]:
        kinds.add("tint_index_negative")
    if evidence["constants"]:
        kinds.add("constant")
    ordered = [kind for kind in KIND_ORDER if kind in kinds]
    return ordered or ["unclassified"]


# The float operands `RedStoneWireBlock` hands to its 16-colour filler, in
# bytecode order. `--verify` fails if the jar's sequence moves.
WIRE_FORMULA_FLOATS = [15.0, 0.6, 0.0, 0.4, 0.3, 0.7, 0.5, 0.0, 1.0, 0.6, 0.7, 0.0, 1.0]


def wire_tint(bytecode, mappings):
    """Derive the 16 wire power colours from the jar's own colour filler."""
    owner = OBF["RedStoneWireBlock"]
    fillers = []
    for signature, body in bytecode.methods(owner).items():
        # javap prints parameter types in source form: `void a(exc[])`.
        if "static" not in signature or not signature.endswith("(exc[])"):
            continue
        floats = [value for value in map(float_constant, body) if value is not None]
        if floats:
            fillers.append((signature, body, floats))
    if len(fillers) != 1:
        fail(f"expected one wire colour filler, found {len(fillers)}")
    signature, body, floats = fillers[0]
    if floats != WIRE_FORMULA_FLOATS:
        fail(f"wire colour formula drifted: float operands {floats} != "
             f"{WIRE_FORMULA_FLOATS}")
    for required in ("fdiv", "fmul", "fadd", "fsub", "invokestatic"):
        if required not in opcodes(body):
            fail(f"wire colour formula lost the {required} step")
    getter_obf = mappings.descriptor_obf(owner, "getColorForPower", "(I)I")
    packer_obf = channel_packer(bytecode, mappings)
    references = {(ref[0], ref[1]) for opcode, operand in bytecode.method(owner, getter_obf, "(int)")
                  if opcode in ("invokestatic", "invokevirtual")
                  for ref in [method_ref(operand, owner)] if ref}
    if (OBF["Mth"], packer_obf) not in references:
        fail("the wire colour getter does not pack through Mth.color")
    getter = f"{owner}.{mappings.overload_name(owner, getter_obf, '(I)I')}"
    packer = f"{OBF['Mth']}.{mappings.overload_name(OBF['Mth'], packer_obf, '(FFF)I')}"
    colours = []
    for power in range(16):
        colours.append("#%06X" % wire_colour(power))
    return {
        "alpha": 0,
        "formula": {
            "factor": "power / 15",
            "red": "factor * 0.6 + (factor > 0 ? 0.4 : 0.3)",
            "green": "clamp(factor^2 * 0.7 - 0.5, 0, 1)",
            "blue": "clamp(factor^2 * 0.6 - 0.7, 0, 1)",
            "pack": "argb(0, floor(red*255), floor(green*255), floor(blue*255))",
            "floats": floats,
        },
        "getter": getter,
        "packer": packer,
        "rgb": colours,
    }


def channel_packer(bytecode, mappings):
    """The `float,float,float` colour packer in Mth; validated, not assumed.

    Mth.color(int,float,float,float) scales each channel by 255, floors it and
    ORs the three into an ARGB word behind alpha 0. Both of those steps are read
    out of the jar here, so a drifted packer fails the extractor instead of
    silently producing different 8-bit wire colours.
    """
    owner = OBF["Mth"]
    candidates = [signature for signature in bytecode.methods(owner)
                  if signature.endswith("(float, float, float)")
                  and mappings.descriptor_names(
                      owner, signature.split("(")[0].split()[-1], "(FFF)I") == {"color"}]
    if len(candidates) != 1:
        fail(f"Mth has {len(candidates)} color(float,float,float) members")
    body = bytecode.methods(owner)[candidates[0]]
    scaled = [value for value in map(float_constant, body) if value is not None]
    if scaled != [255.0, 255.0, 255.0]:
        fail(f"Mth.color channel scale drifted: {scaled}")
    calls = [ref for ref in (method_ref(operand, owner) for opcode, operand in body
                             if opcode == "invokestatic") if ref]
    floors = (OBF["Mth"], mappings.descriptor_obf(OBF["Mth"], "floor", "(F)I"))
    if [call[:2] for call in calls].count(floors) != 3:
        fail("Mth.color does not floor each channel through Mth.floor")
    if len(calls) != 4:
        fail(f"Mth.color no longer has four calls: {calls}")
    if opcodes(body)[0] != "iconst_0":
        fail("Mth.color no longer packs alpha 0")
    return candidates[0].split("(")[0].split()[-1]


def float32(value):
    """Round to the nearest IEEE-754 single, which is what the jar computes in."""
    return struct.unpack("<f", struct.pack("<f", value))[0]


def wire_colour(power):
    """One packed RGB word for a wire power level, in float arithmetic.

    The order and the single-precision rounding follow the bytecode: `i2f`,
    `fdiv 15.0f`, `fmul/fadd` for red, `fmul/fmul/fsub` + clamp for green and
    blue, then `f*255f` floored per channel by `Mth.color`. Computing in double
    precision shifts the last colour by one LSB, so every intermediate is
    rounded back to a single.
    """
    factor = float32(float32(power) / float32(15.0))
    red = float32(float32(factor * float32(0.6))
                  + (float32(0.4) if factor > 0.0 else float32(0.3)))
    square = float32(factor * factor)
    green = float32(min(max(float32(float32(square * float32(0.7)) - float32(0.5)),
                            float32(0.0)), float32(1.0)))
    blue = float32(min(max(float32(float32(square * float32(0.6)) - float32(0.7)),
                           float32(0.0)), float32(1.0)))
    return (channel(red) << 16) | (channel(green) << 8) | channel(blue)


def channel(component):
    """`Mth.color`: `Mth.floor(component * 255.0f)` for a non-negative channel."""
    return int(float32(component * float32(255.0)))


# --- item use facts --------------------------------------------------------

ICONST = {"iconst_m1": -1, "iconst_0": 0, "iconst_1": 1, "iconst_2": 2,
          "iconst_3": 3, "iconst_4": 4, "iconst_5": 5}

# `Item.getUseDuration(ItemStack, LivingEntity)` as the constant pool prints it,
# which is how a call site in another item class names that override.
USE_DURATION_DESCRIPTOR = ("(L" + OBF["ItemStack"] + ";L" + OBF["LivingEntity"] + ";)I")


def int_push(instruction):
    """The int an instruction pushes: `iconst_N`, `bipush`, `sipush` or an ldc."""
    opcode, operand = instruction
    if opcode in ICONST:
        return ICONST[opcode]
    if opcode in ("bipush", "sipush"):
        return int(operand.split()[0])
    if opcode in LOADS:
        kind, value = constant(operand)
        return value if kind == "int" else None
    return None


def stored_float(body, mappings, owner, named):
    """The float constant a method stores into the field called `named`."""
    for index, instruction in enumerate(body):
        if instruction[0] != "putfield" or index == 0:
            continue
        field = field_ref(instruction[1], owner)
        if field is None or mappings.try_named_field(*field) != named:
            continue
        value = float_constant(body[index - 1])
        if value is None:
            fail(f"{owner} stores a computed value into {named}, not a constant")
        return value
    return None


def food_eat_seconds(bytecode, mappings):
    """`(default, fast)` eat_seconds, read from the builder that writes them.

    `FoodProperties.Builder.<init>` seeds `eatSeconds` and `Builder.fast()`
    shortens it; both constants are read out of those bodies. `FoodProperties`
    reuses the same default for the `eat_seconds` codec field, so that pair is
    cross-checked and a jar that moved the default fails here.
    """
    builder = OBF["FoodProperties$Builder"]
    default = stored_float(bytecode.method(builder, builder, "()"), mappings, builder,
                           "eatSeconds")
    fast = stored_float(bytecode.method(builder, mappings.method_obf(builder, "fast"),
                                        "()"),
                        mappings, builder, "eatSeconds")
    if default is None or fast is None:
        fail("FoodProperties.Builder no longer initialises eatSeconds")
    # The record codec declares the same default for `eat_seconds`; it is built
    # inside the codec lambda rather than the initializer, so every method of
    # FoodProperties is searched for the string/float pair.
    codec_default = None
    for body in bytecode.methods(OBF["FoodProperties"]).values():
        for index, (opcode, operand) in enumerate(body):
            if opcode in LOADS and string_comment(operand) == "eat_seconds":
                for instruction in body[index + 1:index + 3]:
                    codec_default = float_constant(instruction)
                    if codec_default is not None:
                        break
    if codec_default != default:
        fail(f"FoodProperties eat_seconds codec default {codec_default} is not the "
             f"builder default {default}")
    return default, fast


def food_rows(bytecode, mappings, default_seconds, fast_seconds):
    """{`Foods` field: eat_seconds} for every food constant in the class.

    A food is either built inline in `Foods.<clinit>` or returned by one of its
    private helpers, so a helper's `fast()` call is inherited by the constants
    that call it. Any builder call the pinned builder does not name fails the
    extraction: an unrecognised setter could be a second eat_seconds writer.
    """
    owner = OBF["Foods"]
    builder = OBF["FoodProperties$Builder"]
    known = set(mappings.declared_methods(builder))
    helpers = {}
    for signature, body in bytecode.methods(owner).items():
        name = signature.split("(")[0].split()[-1]
        if name in ("static {}", "<init>"):
            continue
        fast = False
        for opcode, operand in body:
            if opcode != "invokevirtual":
                continue
            call = method_ref(operand, owner)
            if call and call[0] == builder and mappings.overload_name(*call) == "fast":
                fast = True
        helpers[name] = fast
    rows = {}
    pending = False
    for opcode, operand in bytecode.methods(owner)["static {}"]:
        if opcode == "new" and class_ref(operand) == builder:
            pending = False
            continue
        if opcode == "invokestatic":
            call = method_ref(operand, owner)
            if call and call[0] == owner and call[1] in helpers:
                pending = pending or helpers[call[1]]
            continue
        if opcode in ("invokevirtual", "invokespecial"):
            call = method_ref(operand, owner)
            if not call or call[0] != builder:
                continue
            name = mappings.overload_name(builder, call[1], call[2])
            if name not in known:
                fail(f"FoodProperties.Builder.{name} is not a mapped builder member")
            if name == "fast":
                pending = True
            continue
        if opcode != "putstatic":
            continue
        field = field_ref(operand, owner)
        if field is None or field[0] != owner:
            continue
        if field[1] in rows:
            fail(f"Foods.{field[1]} is initialised twice")
        rows[field[1]] = fast_seconds if pending else default_seconds
        pending = False
    if not rows:
        fail("Foods yielded no food constants")
    return rows


def item_classes(bytecode):
    """[(item field, registry path or None, item class, food field or None)].

    `Items.<clinit>` is straight-line: one `<field> = registerItem("name", new
    <class>(properties, ...))` sequence per registry entry, closed by that
    entry's `putstatic`. The item class is the owner of a constructor that takes
    `Item$Properties`, so a nested `new` for a component value cannot be mistaken
    for it and a class whose constructor carries extra arguments (the goat horn
    takes its instrument holder) is still found.
    """
    items = OBF["Items"]
    props = OBF["Item$Properties"]
    marker = "L" + props + ";"
    rows = []
    segment = {"names": [], "classes": [], "foods": []}
    for opcode, operand in bytecode.methods(items)["static {}"]:
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string" and re.fullmatch(r"[a-z0-9_.-]+", value or ""):
                segment["names"].append(value)
            continue
        if opcode == "invokespecial":
            call = constructor_ref(operand, items)
            if call and marker in call[1] and call[0] != props:
                segment["classes"].append(call[0])
            continue
        if opcode == "getstatic":
            field = field_ref(operand, items)
            if field and field[0] == OBF["Foods"]:
                segment["foods"].append(field[1])
            continue
        if opcode != "putstatic":
            continue
        field = field_ref(operand, items)
        if field is None or field[0] != items:
            continue
        if not re.search(r":L" + OBF["Item"] + ";$", operand):
            continue
        if len(segment["classes"]) > 1:
            fail(f"Items.{field[1]} constructs {segment['classes']}")
        if len(segment["foods"]) > 1:
            fail(f"Items.{field[1]} carries {segment['foods']} foods")
        rows.append((field[1],
                     segment["names"][0] if len(segment["names"]) == 1 else None,
                     segment["classes"][0] if segment["classes"] else None,
                     segment["foods"][0] if segment["foods"] else None))
        segment = {"names": [], "classes": [], "foods": []}
    if not rows:
        fail("Items yielded no registry entries")
    return rows


def class_chain(bytecode, item_class):
    """`[item_class, ..., Item]` read from the javap class headers.

    An item class that is not a direct `Item` subclass is fine as long as the
    intermediate classes declare neither member this extractor models; anything
    else would silently inherit a duration, so it fails closed.
    """
    chain = []
    current = item_class
    while True:
        if current in chain:
            fail(f"{item_class} has a cyclic superclass chain")
        chain.append(current)
        if current == OBF["Item"]:
            return chain
        header = bytecode.text(current).splitlines()
        line = next((text for text in header if text.startswith(("public ", "abstract ",
                                                                "final ", "class "))), None)
        if line is None:
            fail(f"{current} has no javap class header")
        # A generic item class prints its type-parameter bounds before the real
        # superclass (`class ctz<T extends bsr & btj> extends cul`), so the
        # signature is stripped first.
        bare = re.sub(r"<[^<>]*>", "", line)
        match = re.search(r" extends ([\w$]+)", bare)
        if match is None:
            fail(f"{current} has no superclass in its class header")
        current = match.group(1)


def declaring_class(bytecode, mappings, item_class, member):
    """The nearest class in the chain that declares `member`, or `None`.

    The nearest declaration is what the JVM dispatches to, so an item class that
    does not override inherits `Item`'s body and an intermediate class that
    overrides is the case this extractor refuses to model.
    """
    for owner in class_chain(bytecode, item_class):
        if member in mappings.declared_methods(owner):
            return owner
    return None


def use_duration_from_components(body):
    """`getUseDuration` that answers from the stack's component data.

    The goat horn is the one vanilla item: it maps the stack's instrument holder
    through `Instrument::useDuration` and falls back to 0, so the tick count is
    stack data this client does not carry. The shape is checked
    (`Optional.map` + `Optional.orElse(0)` + `ireturn`) rather than the item
    being named here, so any other body still fails the extraction. JDK call
    owners print with slashes (`java/util/Optional`), which `method_ref`'s
    member grammar does not parse, so the callee names are read directly.
    """
    called = [match.group(1) for opcode, operand in body if opcode == "invokevirtual"
              for match in [re.search(r"\.([\w$]+):\(", operand)] if match]
    return ("map" in called and "orElse" in called and body[-1][0] == "ireturn"
            and any(int_push(instruction) == 0 for instruction in body))


def item_use_duration(bytecode, mappings, item_class, rel):
    """`getUseDuration` for one item class, as a ticks fact.

    The nearest declaration in the class chain answers: `Item`'s own body reads
    the food component (`eatDurationTicks`), while a subclass returns a constant
    or, for the crossbow, its static charge duration plus a constant tail. Every
    other shape fails the extraction, so a drifted jar cannot silently
    contribute a wrong tick count.
    """
    item = OBF["Item"]
    if item_class == item:
        return None
    owner = declaring_class(bytecode, mappings, item_class, "getUseDuration")
    if owner is None or owner == item:
        return None
    signature = "(" + OBF["ItemStack"] + ", " + OBF["LivingEntity"] + ")"
    body = bytecode.method(owner, mappings.method_obf(owner, "getUseDuration"), signature)
    if len(body) == 2 and body[1][0] == "ireturn":
        ticks = int_push(body[0])
        if ticks is not None:
            return {"kind": "constant", "ticks": ticks,
                    "source": f"{rel(owner)}.getUseDuration -> {ticks}"}
    calls = [method_ref(operand, owner) for opcode, operand in body
             if opcode == "invokestatic"]
    calls = [call for call in calls if call]
    if (len(body) == 6 and body[0][0] == "aload_1" and body[1][0] == "aload_2"
            and body[-1][0] == "ireturn" and body[-2][0] == "iadd"
            and len(calls) == 1 and calls[0][0] == owner
            and calls[0][2] == USE_DURATION_DESCRIPTOR):
        extra = int_push(body[-3])
        if extra is not None:
            return {"kind": "charge_plus", "ticks": extra, "method": calls[0][1],
                    "source": f"{rel(owner)}.getUseDuration -> "
                              f"getChargeDuration + {extra}"}
    if use_duration_from_components(body):
        return {"kind": "stack_dependent",
                "source": f"{rel(owner)}.getUseDuration reads the stack's component "
                          f"data and defaults to 0 when it is absent"}
    fail(f"{rel(owner)}.getUseDuration has an unmodelled body: {body}")


def item_use_animation(bytecode, mappings, item_class, rel, has_food):
    """`getUseAnimation` for one item class.

    `Item`'s own body asks the food component; every other declaration returns
    one constant.
    """
    anim = OBF["UseAnim"]
    item = OBF["Item"]
    owner = item if item_class == item else declaring_class(
        bytecode, mappings, item_class, "getUseAnimation")
    if owner is None:
        return "NONE"
    body = bytecode.method(owner, mappings.method_obf(owner, "getUseAnimation"),
                           "(" + OBF["ItemStack"] + ")")
    if owner == item:
        names = {mappings.named_field(*ref)
                 for opcode, operand in body if opcode == "getstatic"
                 for ref in [field_ref(operand, item)] if ref and ref[0] == anim}
        components = [ref for opcode, operand in body if opcode == "getstatic"
                      for ref in [field_ref(operand, item)]
                      if ref and mappings.try_named_field(*ref) == "FOOD"]
        if names != {"EAT", "NONE"} or len(components) != 1:
            fail(f"{rel(item)}.getUseAnimation no longer asks the food component: "
                 f"{body}")
        return "EAT" if has_food else "NONE"
    refs = [field_ref(operand, owner) for opcode, operand in body
            if opcode == "getstatic"]
    names = [mappings.named_field(*ref) for ref in refs
             if ref and ref[0] == anim]
    if len(body) == 2 and body[1][0] == "areturn" and len(names) == 1:
        return names[0]
    fail(f"{rel(owner)}.getUseAnimation has an unmodelled body: {body}")


def crossbow_charge(bytecode, mappings, rel):
    """`CrossbowItem.getChargeDuration`: the charge seconds it multiplies."""
    owner = OBF["CrossbowItem"]
    body = bytecode.method(owner, mappings.method_obf(owner, "getChargeDuration"),
                           "(" + OBF["ItemStack"] + ", " + OBF["LivingEntity"] + ")")
    seconds = [value for value in map(float_constant, body) if value is not None]
    floors = [call for call in (method_ref(operand, owner) for opcode, operand in body
                                if opcode == "invokestatic")
              if call and call[0] == OBF["Mth"]
              and mappings.overload_name(*call) == "floor"]
    if len(seconds) != 2 or not floors or body[-1][0] != "ireturn":
        fail(f"CrossbowItem.getChargeDuration has an unmodelled body: {body}")
    modifier, scale = seconds
    return {"charge_seconds": modifier, "ticks_per_second": scale,
            "source": f"{rel(owner)}.getChargeDuration -> "
                      f"floor(modifyCrossbowChargingTime(stack, entity, "
                      f"{modifier}) * {scale})"}


def enchantment_charge_effects(jar):
    """Every vanilla enchantment effect that rewrites the crossbow charge time.

    Read from the jar's own datapack, so the per-level reduction and its
    operation are the shipped JSON rather than a constant in this file.
    """
    effect_id = "minecraft:crossbow_charge_time"
    rows = []
    for member in jar.json_members("data/minecraft/enchantment/"):
        payload = jar.json(member)
        effect = payload.get("effects", {}).get(effect_id)
        if effect is None:
            continue
        value = effect.get("value", {})
        rows.append({
            "enchantment": "minecraft:" + member.rsplit("/", 1)[-1][:-len(".json")],
            "effect": effect_id,
            "operation": effect.get("type"),
            "value_type": value.get("type") if isinstance(value, dict) else None,
            "base": value.get("base") if isinstance(value, dict) else value,
            "per_level_above_first": (value.get("per_level_above_first")
                                      if isinstance(value, dict) else None),
            "max_level": payload.get("max_level"),
        })
    if not rows:
        fail(f"the jar carries no {effect_id} enchantment effect")
    return rows


def item_use_facts(bytecode, mappings):
    """`getUseDuration`/`getUseAnimation` for every item that changes the hand.

    Vanilla answers `getUseDuration` from the food component for plain food and
    from a class override for the consumables and chargeable tools, so this walks
    the item registry once, resolves each entry's class and food, and keeps the
    entries that carry a real tick count. An item whose override reads the
    stack's own component data cannot be evaluated without that stack, so it is
    reported in `stack_dependent` with its derivation instead of being given a
    tick count this client would have made up.
    """
    def rel(obf):
        return simple(mappings.named_class(obf) or obf)

    default_seconds, fast_seconds = food_eat_seconds(bytecode, mappings)
    foods = food_rows(bytecode, mappings, default_seconds, fast_seconds)
    charge = crossbow_charge(bytecode, mappings, rel)
    charge_ticks = int(charge["charge_seconds"] * charge["ticks_per_second"])
    entries = []
    stack_dependent = []
    used_foods = set()
    extra_ticks = None
    for field, name, item_class, food in item_classes(bytecode):
        has_food = food is not None
        if has_food:
            if food not in foods:
                fail(f"Items.{field} names an unknown food {food}")
            used_foods.add(food)
        item_class = item_class or OBF["Item"]
        registered = name or mappings.named_field(OBF["Items"], field).lower()
        if name is not None and name != registered:
            fail(f"Items.{field} registers itself as {name}")
        duration = item_use_duration(bytecode, mappings, item_class, rel)
        if duration is not None and duration["kind"] == "stack_dependent":
            stack_dependent.append({"id": "minecraft:" + registered,
                                    "use_anim": item_use_animation(
                                        bytecode, mappings, item_class, rel, has_food),
                                    "source": duration["source"]})
            continue
        if duration is None:
            ticks = int(foods[food] * 20) if has_food else 0
            source = (f"Item.getUseDuration: minecraft:food eat_seconds="
                      f"{foods[food]} -> (int) ({foods[food]} * 20)" if has_food
                      else None)
        elif duration["kind"] == "constant":
            ticks, source = duration["ticks"], duration["source"]
        else:
            ticks = charge_ticks + duration["ticks"]
            extra_ticks = duration["ticks"]
            source = (f"{duration['source']}; floor({charge['charge_seconds']} * "
                      f"{charge['ticks_per_second']}) = {charge_ticks}")
        anim = item_use_animation(bytecode, mappings, item_class, rel, has_food)
        if ticks <= 0 and anim != "NONE":
            fail(f"Items.{field} animates {anim} with a zero use duration")
        if ticks <= 0:
            continue
        entries.append({"id": "minecraft:" + registered, "use_ticks": ticks,
                        "use_anim": anim, "source": source})
    orphans = sorted(set(foods) - used_foods)
    if orphans:
        fail(f"Foods constants no item uses: {orphans}")
    if len({row["id"] for row in entries}) != len(entries):
        fail("item use facts carry a duplicate item id")
    if extra_ticks is None:
        fail("no item carries the crossbow charge tail")
    entries.sort(key=lambda row: row["id"])
    for row in stack_dependent:
        if row["use_anim"] == "NONE":
            fail(f"{row['id']} depends on stack data but animates nothing")
    stack_dependent.sort(key=lambda row: row["id"])
    return {
        "food": {"default_eat_seconds": default_seconds,
                 "fast_eat_seconds": fast_seconds,
                 "ticks": "trunc(eat_seconds * 20)"},
        "crossbow": {
            "charge_seconds": charge["charge_seconds"],
            "charge_ticks": charge_ticks,
            "use_duration_extra_ticks": extra_ticks,
        },
        "entries": entries,
        "stack_dependent": stack_dependent,
    }


# --- `ItemColors.createDefault()` ------------------------------------------
#
# Vanilla's item tint provider (`fhu` = `client.color.item.ItemColors`) is a
# registry of `ItemColor` implementations looked up by item id, and
# `createDefault(BlockColors)` (`fhu.a(fhq)`) is the one place that decides
# *which* item uses *which* provider with *which* default colour. Both halves
# are content: the provider algorithms are vanilla behaviour, but the id list,
# the `tintIndex` gate and every default colour are literals in that method and
# in the lambdas it bootstraps, so this tier reads them instead of retyping
# them.
#
# A registration is `<invokedynamic #N:getColor>` followed by `anewarray` and
# N `getstatic` operands (`Items.*` or `Blocks.*`), then `ItemColors.register`.
# `Blocks.*` reaches `ItemColors.register` because `register` takes `ItemLike`
# and maps a block through `Block.asItem()`, whose registry id is the block's
# own name (`Items.<field> = register(Blocks.<field>)` in `Items.<clinit>`).

# The kind vocabulary the artifact and the Rust consumer share. A provider that
# does not match one of these markers fails the extraction instead of being
# written under a guess: the consumer switches on this name.
ITEM_COLOR_MARKERS = (
    ("dyed", "DyedItemColor"),
    ("potion", "PotionContents"),
    ("map", "MapItemColor"),
    ("firework", "FireworkExplosion"),
    ("spawn_egg", "SpawnEggItem"),
    ("block_tint", "BlockColors"),
    ("grass", "GrassColor"),
    ("foliage", "FoliageColor"),
)

ITEM_COLOR_MARKER_NOTES = {
    "dyed": "DyedItemColor.getOrDefault(stack, <default>) at tintIndex 0",
    "wolf_armor": "DyedItemColor.getOrDefault(stack, <default>) at tintIndex 1",
    "potion": "PotionContents.getColor() or its empty-contents default",
    "map": "MapItemColor.rgb() of the minecraft:map_color component",
    "firework": "FireworkExplosion.getColors() per-channel mean",
    "spawn_egg": "SpawnEggItem.getColor(tintIndex): background then highlight",
    "block_tint": "BlockColors.getColor(state, null, null, tintIndex)",
    "grass": "GrassColor.get(<temperature>, <downfall>) over the grass colormap",
    "foliage": "FoliageColor's own constant for the requested lane",
}

# 255.0 is the colormap coordinate scale in `GrassColor.get`/`FoliageColor.get`.
COLORMAP_SCALE = 255.0


def int_operand(instruction):
    """The int one instruction pushes, whether `iconst_N`, `bipush` or `ldc`."""
    value = pushed_int(instruction)
    if value is not None:
        return value
    if instruction[0] in LOADS:
        kind, value = constant(instruction[1])
        if kind == "int":
            return value
    return None


def png_rgb(payload):
    """(width, height, [0xRRGGBB]) for an 8-bit non-interlaced RGB(A) PNG.

    The colormaps are the only jar members this tier decodes; they are 8-bit
    truecolour, so the general PNG feature set (palettes, 16-bit channels,
    interlacing) is refused rather than half-supported.
    """
    if payload[:8] != b"\x89PNG\r\n\x1a\n":
        fail("colormap member is not a PNG")
    header = None
    compressed = bytearray()
    index = 8
    while index < len(payload):
        length = struct.unpack(">I", payload[index:index + 4])[0]
        kind = payload[index + 4:index + 8]
        data = payload[index + 8:index + 8 + length]
        index += 12 + length
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", data)
        elif kind == b"IDAT":
            compressed += data
        elif kind == b"IEND":
            break
    if header is None:
        fail("colormap PNG has no IHDR chunk")
    width, height, depth, color_type, compression, filter_method, interlace = header
    if depth != 8 or color_type not in (2, 6) or compression or filter_method or interlace:
        fail(f"colormap PNG is depth {depth} colour type {color_type} interlace "
             f"{interlace}; only 8-bit non-interlaced truecolour is supported")
    channels = 3 if color_type == 2 else 4
    raw = zlib.decompress(bytes(compressed))
    stride = width * channels
    if len(raw) != height * (stride + 1):
        fail("colormap PNG payload does not match its declared size")
    rows = []
    previous = bytearray(stride)
    offset = 0
    for _ in range(height):
        filter_type = raw[offset]
        offset += 1
        line = bytearray(raw[offset:offset + stride])
        offset += stride
        unfilter_png_row(filter_type, line, previous, channels)
        rows.append(bytes(line))
        previous = line
    pixels = []
    for line in rows:
        for column in range(0, stride, channels):
            pixels.append((line[column] << 16) | (line[column + 1] << 8) | line[column + 2])
    return width, height, pixels


def unfilter_png_row(filter_type, line, previous, channels):
    """Undo one PNG scanline filter in place (PNG spec 9.2)."""
    for index in range(len(line)):
        left = line[index - channels] if index >= channels else 0
        up = previous[index]
        upper_left = previous[index - channels] if index >= channels else 0
        if filter_type == 0:
            continue
        if filter_type == 1:
            line[index] = (line[index] + left) & 0xFF
        elif filter_type == 2:
            line[index] = (line[index] + up) & 0xFF
        elif filter_type == 3:
            line[index] = (line[index] + ((left + up) >> 1)) & 0xFF
        elif filter_type == 4:
            estimate = left + up - upper_left
            nearest = min((abs(estimate - left), abs(estimate - up),
                           abs(estimate - upper_left)))
            predictor = (left if nearest == abs(estimate - left)
                        else up if nearest == abs(estimate - up)
                        else upper_left)
            line[index] = (line[index] + predictor) & 0xFF
        else:
            fail(f"colormap PNG uses unknown scanline filter {filter_type}")


def colormap_texture(bytecode, color_obf):
    """The `textures/colormap/*.png` member a colour class is initialised from.

    The jar installs the colour array through a reload listener
    (`GrassColorReloadListener`) whose `apply` calls
    `<GrassColor>.init(int[])`; its `<clinit>` names the PNG. Both halves are
    read, so the path is the jar's, not a guess from the class name.
    """
    installer = re.compile(re.escape(color_obf) + r"\.\w+:\(\[I\)V")
    for named in ("GrassColorReloadListener", "FoliageColorReloadListener"):
        listener = OBF[named]
        text = bytecode.text(listener)
        if not installer.search(text):
            continue
        paths = re.findall(r"// String (textures/colormap/[\w/]+\.png)", text)
        if len(paths) != 1:
            fail(f"{named} names {paths} colormap textures")
        return paths[0]
    fail(f"no colormap reload listener installs into {color_obf}")


def colormap_formula(bytecode, color_obf):
    """Verify the colour class's `get(double, double)` shape, and return its body.

    The formula below is ported (AGENTS.md allows porting the algorithm, not the
    table it indexes), so the bytecode it was read from is checked here: two
    `255.0` scale pushes, the `dimension * temperature` product, the
    `row << 8 | column` packing and one `iaload`.
    """
    bodies = [body for signature, body in bytecode.methods(color_obf).items()
              if re.search(r"int \w+\(double, double\)$", signature)]
    if len(bodies) != 1:
        fail(f"{color_obf} has {len(bodies)} int(double, double) methods")
    body = bodies[0]
    opcodes_used = opcodes(body)
    required = {"dmul", "dconst_1", "dsub", "d2i", "ishl", "ior", "if_icmplt",
                "iaload", "ireturn"}
    missing = sorted(required - set(opcodes_used))
    if missing:
        fail(f"{color_obf} colormap lookup lost {missing}")
    if not any(opcode.startswith("dstore") for opcode in opcodes_used):
        fail(f"{color_obf} colormap lookup stores no double")
    scales = [step for step in body if pushed_double(step) == COLORMAP_SCALE]
    if len(scales) != 2:
        fail(f"{color_obf} colormap lookup scales by {len(scales)} pushes of "
             f"{COLORMAP_SCALE}, expected 2")
    return body


def colormap_color(pixels, width, temperature, downfall):
    """`GrassColor.get(temperature, downfall)` over a decoded colormap.

    Ported from the verified `int get(double, double)` body:
    `downfall *= temperature`, `column = (int) ((1 - temperature) * 255)`,
    `row = (int) ((1 - downfall) * 255)`, `pixels[row << 8 | column]`.
    """
    product = downfall * temperature
    column = int((1.0 - temperature) * COLORMAP_SCALE)
    row = int((1.0 - product) * COLORMAP_SCALE)
    index = (row << 8) | column
    if index < 0 or index >= len(pixels):
        fail(f"colormap index {index} is outside {len(pixels)} pixels")
    if width != 256:
        fail(f"colormap is {width} wide; the jar indexes it as 256")
    return 0xFF000000 | pixels[index]


def int_call_answer(bytecode, body, ref, colormap):
    """The colour a `GrassColor`/`FoliageColor` call answers, from its bytecode.

    Two shapes occur. A zero-argument constant (`FoliageColor.getMangroveColor`,
    `GrassColor.getDefaultColor`) answers a pushed int or delegates to the
    colormap lookup; the lookup itself (`int get(double, double)`) is evaluated
    at the temperatures the *caller* pushes, so `body` is the calling body.
    """
    owner, member, descriptor = ref
    if descriptor == "(DD)I":
        numbers = [pushed_double(step) for step in body]
        numbers = [value for value in numbers if value is not None]
        if len(numbers) != 2:
            fail(f"{owner}.{member}{descriptor} is asked with {numbers}")
        colormap_formula(bytecode, owner)
        entry = colormap(owner)
        return colormap_color(entry["pixels"], entry["width"], numbers[0], numbers[1])
    if descriptor != "()I":
        fail(f"{owner}.{member}{descriptor} is not a colour-provider call")
    answer = bytecode.method(owner, member, "()")
    if len(answer) == 2 and answer[1][0] == "ireturn":
        value = int_operand(answer[0])
        if value is not None:
            return value & 0xFFFFFFFF
    nested = [method_ref(operand, owner) for opcode, operand in answer
              if opcode == "invokestatic"]
    if len(nested) == 1 and nested[0] is not None and answer[-1][0] == "ireturn":
        return int_call_answer(bytecode, answer, nested[0], colormap)
    fail(f"{owner}.{member}{descriptor} answers {[step for step in answer]}")


def item_tint_gate(body):
    """The `tintIndex` values one provider owns, or `None` when it owns every one."""
    for index, (opcode, _operand) in enumerate(body):
        if opcode != "iload_1":
            continue
        following = [op for op, _ in body[index + 1:index + 3]]
        if following[:1] == ["ifne"]:
            # `tintIndex != 0` answers -1: only index 0 reaches the provider.
            return 0
        if following[:1] == ["ifle"]:
            # `tintIndex > 0` answers -1 (a negative index never occurs).
            return 0
        if following[:2] == ["iconst_1", "if_icmpeq"]:
            return 1
        fail(f"item colour lambda gates tintIndex with {following}, not a known shape")
    return None


def potion_empty_colour(bytecode):
    """`PotionContents.getColorFromEffects()`'s empty-effects constant."""
    owner = OBF["PotionContents"]
    found = []
    for signature, body in bytecode.methods(owner).items():
        for index, (_opcode, operand) in enumerate(body):
            if "OptionalInt.orElse:" not in operand:
                continue
            value = int_operand(body[index - 1]) if index else None
            if value is None:
                fail(f"{owner}.{signature} falls back to a non-constant colour")
            found.append(value)
    if len(found) != 1:
        fail(f"{owner} names {found} potion fallback colours")
    return found[0] & 0xFFFFFFFF


def record_int_default(bytecode, owner, named):
    """The int one record's `static {}` default instance is constructed with."""
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        fail(f"{named} has no static initializer")
    found = []
    for index, (opcode, operand) in enumerate(body):
        if opcode != "new" or class_ref(operand) != owner:
            continue
        for step in body[index + 1:index + 5]:
            value = int_operand(step)
            if value is not None:
                found.append(value)
                break
    if len(found) != 1:
        fail(f"{named} static initializer builds {found} int defaults")
    return found[0] & 0xFFFFFFFF


def null_world_answer(bytecode, lambda_obf, colormap):
    """The colour a `BlockColors` provider answers with no level or position.

    `ItemColors` asks `BlockColors.getColor(state, null, null, tintIndex)`, so the
    item icon's tint is the provider's *no-world* arm — the one the
    `if level == null` guard selects in every `BlockColors` lambda.
    """
    owner = OBF["BlockColors"]
    body = bytecode.method(owner, lambda_obf)
    arm = None
    for index, (opcode, _operand) in enumerate(body):
        if opcode != "ifnonnull":
            continue
        arm = []
        closed = False
        for opcode, operand in body[index + 1:]:
            if opcode == "ireturn":
                closed = True
                break
            arm.append((opcode, operand))
        if not closed:
            fail(f"{owner}.{lambda_obf} has no ireturn after its guards")
        break
    if arm is None:
        # A provider that ignores the world answers the same colour everywhere,
        # so its whole body is the answer: `spruce_leaves` returns
        # `FoliageColor.getEvergreenColor()` with no guard at all.
        if body[-1][0] != "ireturn":
            fail(f"{owner}.{lambda_obf} does not end in ireturn")
        arm = list(body[:-1])
    if not arm:
        fail(f"{owner}.{lambda_obf} has no no-world arm")
    if len(arm) == 1:
        value = int_operand(arm[0])
        if value is not None:
            return value & 0xFFFFFFFF
        if arm[0][0] == "invokestatic":
            ref = method_ref(arm[0][1], owner)
            if ref is None:
                fail(f"{owner}.{lambda_obf} no-world arm calls {arm[0][1]}")
            return int_call_answer(bytecode, arm, ref, colormap)
    fail(f"{owner}.{lambda_obf} no-world arm is {arm}")


def spawn_egg_colours(bytecode):
    """[(registry id, background, highlight)] for every `SpawnEggItem`.

    `Items.<clinit>` registers each egg as
    `<field> = registerItem("x_spawn_egg", new SpawnEggItem(EntityType.X,
    <background>, <highlight>, new Item$Properties()))`, and
    `SpawnEggItem.getColor(tintIndex)` answers those two ints.
    """
    items = OBF["Items"]
    eggs = OBF["SpawnEggItem"]
    body = bytecode.methods(items).get("static {}")
    if body is None:
        fail("Items has no static initializer")
    rows = []
    segment = {"names": [], "ints": [], "egg": False}
    for opcode, operand in body:
        if opcode in LOADS or opcode in ICONST or opcode in ("bipush", "sipush"):
            kind, value = constant(operand) if opcode in LOADS else (None, None)
            if kind == "string" and re.fullmatch(r"[a-z0-9_.-]+", value or ""):
                segment["names"].append(value)
            else:
                pushed = int_operand((opcode, operand))
                if pushed is not None:
                    segment["ints"].append(pushed)
            continue
        if opcode == "invokespecial":
            call = constructor_ref(operand, items)
            if call and call[0] == eggs:
                segment["egg"] = True
            continue
        if opcode != "putstatic":
            continue
        field = field_ref(operand, items)
        if field is None or field[0] != items:
            continue
        if not re.search(r":L" + OBF["Item"] + r";$", operand):
            continue
        if segment["egg"]:
            if len(segment["names"]) != 1 or len(segment["ints"]) != 2:
                fail(f"a SpawnEggItem entry names {segment['names']} with "
                     f"{segment['ints']}")
            rows.append((segment["names"][0], segment["ints"][0], segment["ints"][1]))
        segment = {"names": [], "ints": [], "egg": False}
    if not rows:
        fail("Items registered no SpawnEggItem")
    return rows


def item_color_lambda_body(bytecode, owner, lambda_obf, descriptor):
    """The `ItemColor` lambda one bootstrap entry installs.

    The bootstrap table only names the method (`a`, `b`, …), and `createDefault`
    bootstraps two different `a` lambdas — the spawn-egg one captures a
    `SpawnEggItem`, the block one a `BlockColors` — so the invokedynamic's own
    captured parameter list is what selects the method.
    """
    captured = re.findall(r"L([\w/$]+);", re.match(r"\([^)]*\)", descriptor).group(0))
    prefix = ", ".join([path.split("/")[-1] for path in captured]
                       + [OBF["ItemStack"], "int"])
    bodies = [body for signature, body in bytecode.methods(owner).items()
              if f"{lambda_obf}({prefix})" in signature]
    if len(bodies) != 1:
        fail(f"{owner}.{lambda_obf}({prefix}) is not a single lambda")
    return bodies[0]


def item_color_registrations(bytecode, mappings):
    """`ItemColors.createDefault()` -> [(lambda obf, body, [(owner, field)])]."""
    owner = OBF["ItemColors"]
    obf = mappings.method_obf(owner, "createDefault")
    body = bytecode.method(owner, obf, "(" + OBF["BlockColors"] + ")")
    lambdas = bootstrap_lambdas(bytecode.verbose(owner))
    registrations = []
    target = None
    fields = None
    for opcode, operand in body:
        if opcode == "invokedynamic":
            handle = re.search(r"InvokeDynamic #(\d+):\w+:(\([^)]*\)\S+)", operand)
            if handle:
                target = lambdas.get(int(handle.group(1)))
                if target is None:
                    fail(f"ItemColors bootstrap #{handle.group(1)} has no static lambda")
                target = (target, item_color_lambda_body(bytecode, owner, target,
                                                        handle.group(2)))
                fields = []
            continue
        if target is None:
            continue
        if opcode == "getstatic":
            field = field_ref(operand, owner)
            if field and field[0] in (OBF["Items"], OBF["Blocks"]):
                fields.append(field)
        elif opcode in ("invokevirtual", "invokeinterface"):
            ref = method_ref(operand, owner)
            if ref and ref[0] == owner:
                registrations.append((target, fields))
                target = None
                fields = None
    if not registrations:
        fail("ItemColors.createDefault() registered no item colours")
    return registrations


def item_color_provider(bytecode, lambda_obf, body):
    """Classify one `ItemColor` lambda: (marker kind, gate, default, highlight)."""
    owner = OBF["ItemColors"]
    owners = set()
    for opcode, operand in body:
        if opcode in ("invokestatic", "invokevirtual", "invokeinterface"):
            ref = method_ref(operand, owner)
            if ref:
                owners.add(ref[0])
        elif opcode == "getstatic":
            ref = field_ref(operand, owner)
            if ref:
                owners.add(ref[0])
    markers = [kind for kind, named in ITEM_COLOR_MARKERS if OBF[named] in owners]
    if len(markers) != 1:
        fail(f"ItemColors.{lambda_obf} touches providers {sorted(owners)}; "
             f"markers {markers}")
    kind = markers[0]
    gate = item_tint_gate(body)
    # `ItemColor` answers are passed through `ARGB32.opaque` where the lambda
    # does it (`MapItemColor.rgb()` and `SpawnEggItem.getColor` carry no alpha);
    # the layers that already are ARGB (leather's `DyedItemColor`, the foliage
    # constants) do not call it and keep their own alpha.
    opaque = OBF["FastColor$ARGB32"] in owners
    kind, gate, default, highlight = item_color_source(bytecode, lambda_obf, body,
                                                       kind, gate)
    if opaque and default is not None:
        default |= 0xFF000000
    return kind, gate, default, highlight


def item_color_source(bytecode, lambda_obf, body, kind, gate):
    """The marker kind's own default and highlight, from the lambda body."""
    owner = OBF["ItemColors"]
    if kind == "dyed":
        # The dyed layer's own default: `h` passes the leather colour, `g` passes 0.
        default = None
        for index, (opcode, operand) in enumerate(body):
            if opcode != "invokestatic":
                continue
            ref = method_ref(operand, owner)
            if ref is None or ref[0] != OBF["DyedItemColor"]:
                continue
            default = int_operand(body[index - 1])
        if default is None:
            fail(f"ItemColors.{lambda_obf} has no DyedItemColor default")
        # Wolf armour is the second dyed layer (`tintIndex == 1`); leather is the
        # first. The default is carried either way, so the name is cosmetic.
        kind = "wolf_armor" if gate == 1 else "dyed"
        return kind, gate, default & 0xFFFFFFFF, None
    if kind == "potion":
        return kind, gate, potion_empty_colour(bytecode), None
    if kind == "map":
        return kind, gate, record_int_default(bytecode, OBF["MapItemColor"],
                                             "MapItemColor"), None
    if kind == "firework":
        # `if (colors.size() == 0) return 0xFF8A8A8A;` — the only colour pushed
        # straight into an `ireturn` behind a branch.
        answers = []
        for index in range(1, len(body) - 1):
            if body[index + 1][0] != "ireturn":
                continue
            if not body[index - 1][0].startswith("if"):
                continue
            value = int_operand(body[index])
            if value is None or value == -1:
                continue
            answers.append(value)
        if len(answers) != 1:
            fail(f"ItemColors.{lambda_obf} carries empty-colour answers {answers}")
        return kind, gate, answers[0] & 0xFFFFFFFF, None
    if kind in ("grass", "foliage"):
        refs = []
        for opcode, operand in body:
            if opcode != "invokestatic":
                continue
            ref = method_ref(operand, owner)
            if ref and ref[0] == OBF["GrassColor" if kind == "grass" else "FoliageColor"]:
                refs.append(ref)
        if len(refs) != 1:
            fail(f"ItemColors.{lambda_obf} calls {refs} colour constants")
        colormap = lambda color: colormap_member(bytecode, color)
        return kind, gate, int_call_answer(bytecode, body, refs[0], colormap), None
    return kind, gate, None, None


def colormap_member(bytecode, color_obf):
    """The decoded colormap of one colour class, for [`static_int_answer`]."""
    path = colormap_texture(bytecode, color_obf)
    width, _height, pixels = png_rgb(bytecode.jar.read(ASSETS + path))
    return {"width": width, "pixels": pixels}


def item_color_providers(bytecode, mappings, block_registry, item_registry):
    """The `item_color_providers` section: one row per provider registration.

    Rows are grouped by `(kind, gate, default, highlight)` because the artifact
    is data, not a call trace: every item in a row takes the same tint answer.
    Spawn eggs are one row each, because each egg carries its own pair.
    """
    # Every registration first, so the block-tint rows know which blocks they
    # delegate to before any block provider is evaluated: only the providers the
    # item registry actually asks for have a no-world arm to read (redstone wire
    # and the stem age gradients have none, and nothing asks them for one).
    registrations = []
    for (lambda_name, body), fields in item_color_registrations(bytecode, mappings):
        kind, gate, default, highlight = item_color_provider(bytecode, lambda_name,
                                                            body)
        names = []
        for field_owner, field in fields:
            if field_owner == OBF["Items"]:
                name = mappings.named_field(OBF["Items"], field).lower()
                if name not in item_registry:
                    fail(f"ItemColors names an item the registry lacks: {name}")
            else:
                name = mappings.named_field(OBF["Blocks"], field).lower()
                if name not in block_registry:
                    fail(f"ItemColors names a block the registry lacks: {name}")
            names.append((field_owner, "minecraft:" + name))
        registrations.append((lambda_name, kind, gate, default, highlight, names))
    wanted = {name for _lambda, kind, _gate, _default, _highlight, names
              in registrations if kind == "block_tint" for _owner, name in names}
    block_defaults = {}
    for lambda_name, block_fields in block_color_registrations(bytecode, mappings):
        blocks = {"minecraft:" + mappings.named_field(OBF["Blocks"], field).lower()
                  for field in block_fields}
        if not blocks & wanted:
            continue
        answer = null_world_answer(bytecode, lambda_name,
                                   lambda color: colormap_member(bytecode, color))
        for block in blocks:
            block_defaults[block] = answer
    missing = sorted(wanted - set(block_defaults))
    if missing:
        fail(f"blocks with an item tint but no BlockColors default: {missing}")
    eggs = spawn_egg_colours(bytecode)
    egg_ids = {"minecraft:" + name: (background, highlight)
               for name, background, highlight in eggs}
    rows = {}
    for lambda_name, kind, gate, default, highlight, names in registrations:
        note = ITEM_COLOR_MARKER_NOTES[kind]
        if kind == "spawn_egg":
            for item, (background, other) in sorted(egg_ids.items()):
                source = (f"ItemColors.createDefault {OBF['ItemColors']}."
                          f"{lambda_name}: {note} = ({argb_hex(background)}, "
                          f"{argb_hex(other)})")
                key = (kind, gate, 0xFF000000 | background, 0xFF000000 | other, source)
                rows.setdefault(key, []).append(item)
            continue
        if kind == "block_tint":
            # One registration covers blocks whose own providers answer different
            # no-world colours (the leaf/grass/fern family, lily pad), and the
            # artifact carries the answer, so it is split per colour.
            by_answer = {}
            for _owner, item in names:
                by_answer.setdefault(block_defaults[item], []).append(item)
            for answer, covered in by_answer.items():
                source = (f"ItemColors.createDefault {OBF['ItemColors']}."
                          f"{lambda_name}: {note}; default is those blocks' own "
                          f"no-world arm")
                key = (kind, gate, answer, highlight, source)
                rows.setdefault(key, []).extend(covered)
            continue
        source = f"ItemColors.createDefault {OBF['ItemColors']}.{lambda_name}: {note}"
        key = (kind, gate, default, highlight, source)
        rows.setdefault(key, []).extend(item for _owner, item in names)
    for kind, _gate, default, _highlight, _source in rows:
        if default is None:
            fail(f"ItemColors {kind} registration carries no default colour")
    out = []
    for (kind, gate, default, highlight, source), items in rows.items():
        unique = sorted(set(items))
        if len(unique) != len(items):
            fail(f"item colour row {kind} names an item twice: {items}")
        row = {"items": unique, "kind": kind, "gate": gate,
               "default": argb_hex(default), "source": source}
        if highlight is not None:
            row["highlight"] = argb_hex(highlight)
        out.append(row)
    out.sort(key=lambda row: (row["kind"], -1 if row["gate"] is None else row["gate"],
                              row["default"], row["items"]))
    if len({item for row in out for item in row["items"]}) != sum(
            len(row["items"]) for row in out):
        fail("item colour rows name an item twice")
    return out


# --- resource facts --------------------------------------------------------

def resolve_source(jar, source):
    """(sprite ids or None, permutations) for one atlas source."""
    kind = source["type"]
    if kind == "single":
        resource = source["resource"]
        if not jar.has(ASSETS + "textures/" + resource + ".png"):
            fail(f"atlas single source {resource} has no texture")
        return [resource], []
    if kind == "directory":
        stems = jar.texture_stems(source["source"])
        if not stems:
            fail(f"atlas directory source {source['source']} resolved no textures")
        return [source["prefix"] + stem for stem in stems], []
    if kind == "paletted_permutations":
        # The permutation keys are palette names, not sprite ids: the atlas
        # generates one sprite per (texture, permutation) pair at load time.
        return None, sorted(source.get("permutations", {}))
    fail(f"unknown atlas source type {kind}")


def atlas_sources(jar):
    out = {}
    for member in jar.json_members(ASSETS + "atlases/"):
        atlas = member[len(ASSETS + "atlases/"):-len(".json")]
        sources = []
        total = 0
        for source in jar.json(member).get("sources", []):
            resolved, permutations = resolve_source(jar, source)
            entry = {"type": source["type"]}
            for key in ("prefix", "source", "resource"):
                if key in source:
                    entry[key] = source[key]
            if resolved is None:
                entry["permutations"] = permutations
                entry["sprite_count"] = None
            else:
                total += len(resolved)
                entry["sprite_count"] = len(resolved)
                # Keep the artifact reviewable: a huge directory source records
                # the count instead of 1,000+ sprite ids.
                if len(resolved) <= SPRITE_LIST_LIMIT:
                    entry["sprites"] = resolved
            sources.append(entry)
        out[atlas] = {"sprite_count": total, "sources": sources}
    if not out:
        fail("client jar has no atlases")
    return out


def png_size(payload):
    if payload[:8] != b"\x89PNG\r\n\x1a\n" or payload[12:16] != b"IHDR":
        fail("not a PNG")
    return int.from_bytes(payload[16:20], "big"), int.from_bytes(payload[20:24], "big")


def animated_sprites(jar):
    out = {}
    prefix = ASSETS + "textures/"
    for member in sorted(jar.members):
        if not member.startswith(prefix) or not member.endswith(".png.mcmeta"):
            continue
        sprite = member[len(prefix):-len(".png.mcmeta")]
        animation = jar.json(member).get("animation")
        if not isinstance(animation, dict):
            continue
        entry = {"frametime": animation.get("frametime", DEFAULT_FRAMETIME)}
        if animation.get("interpolate"):
            entry["interpolate"] = True
        for key in ("width", "height", "frames"):
            if key in animation:
                entry[key] = animation[key]
        if "frames" in animation:
            entry["frame_count"] = len(animation["frames"])
        else:
            width, image_height = png_size(jar.read(member[:-len(".mcmeta")]))
            # Without an explicit frame size vanilla uses the smaller sprite
            # dimension as a square frame, which is what makes 16x512 water a
            # 32-frame strip.
            default = min(width, image_height)
            frame_width = animation.get("width", default)
            frame_height = animation.get("height", default)
            if not frame_height or image_height % frame_height or width % frame_width:
                fail(f"{member}: {width}x{image_height} is not a whole number of "
                     f"{frame_width}x{frame_height} frames")
            entry["frame_count"] = image_height // frame_height
        out[sprite] = entry
    if not out:
        fail("client jar has no animated sprites")
    return out


def fluid_sprites(jar):
    """Fluid textures are the `block/<fluid>_{still,flow}` pairs the jar ships."""
    pairs = {}
    for stem in jar.texture_stems("block"):
        for suffix in ("still", "flow"):
            if stem.endswith("_" + suffix):
                pairs.setdefault(stem[:-len(suffix) - 1], set()).add(suffix)
    out = {}
    for fluid, found in sorted(pairs.items()):
        if found != {"still", "flow"}:
            continue
        sprites = {suffix: "block/" + fluid + "_" + suffix for suffix in ("still", "flow")}
        if jar.has(ASSETS + "textures/block/" + fluid + "_overlay.png"):
            sprites["overlay"] = "block/" + fluid + "_overlay"
        out[fluid] = {"atlas": "blocks", "sprites": sprites}
    if not out:
        fail("no fluid sprite pair found in the client jar")
    return out


def dyed_entity_textures(jar, dyes):
    """Discover dye-parameterised entity textures and their paths.

    Every `textures/entity/**` stem that contains a dye name as a whole token
    becomes a `{dye}` template; a template is kept only when it resolves for all
    sixteen dyes, so the family list is discovered, not declared.
    """
    families = {}
    prefix = ASSETS + "textures/"
    for stem in jar.texture_stems("entity"):
        folder, _, base = stem.rpartition("/")
        # Longest dye wins: `light_gray` must not resolve as `light_{gray}`.
        best = None
        for dye in dyes:
            if base == dye:
                candidate = "{dye}"
            elif base.startswith(dye + "_"):
                candidate = "{dye}_" + base[len(dye) + 1:]
            elif base.endswith("_" + dye):
                candidate = base[:-len(dye)] + "{dye}"
            else:
                continue
            if best is None or len(dye) > len(best[1]):
                best = (candidate, dye)
        if best is None:
            continue
        pattern = "entity/" + (folder + "/" + best[0] if folder else best[0])
        families.setdefault(pattern, set()).add(best[1])
    complete = {pattern: found for pattern, found in families.items()
                if found == set(dyes)}
    if not complete:
        fail("no dye-parameterised entity texture family resolved for all 16 dyes")
    out = {}
    for pattern in sorted(complete):
        folder = pattern.rpartition("/")[1]
        family = (pattern.split("/")[1] if pattern.count("/") > 1 else pattern)
        by_dye = {}
        for dye in dyes:
            sprite = pattern.replace("{dye}", dye)
            if not jar.has(prefix + sprite + ".png"):
                fail(f"dyed family {pattern} has no {sprite} texture")
            by_dye[dye] = sprite
        out[family] = {"pattern": pattern, "by_dye": by_dye}
    return out


def model_tint_blocks(jar, wanted):
    """Per-block tintindex facts from the jar's own blockstates and models."""
    models = {}
    for member in jar.json_members(ASSETS + "models/"):
        models["minecraft:" + member[len(ASSETS + "models/"):-len(".json")]] = jar.json(member)

    def tint_indexes(model):
        found = set()
        for element in model.get("elements", []):
            for face in element.get("faces", {}).values():
                if isinstance(face, dict) and isinstance(face.get("tintindex"), int) \
                        and face["tintindex"] >= 0:
                    found.add(face["tintindex"])
        return found

    def chain(name):
        seen = []
        while name and name in models and name not in seen:
            seen.append(name)
            name = models[name].get("parent")
        return seen

    out = {}
    for member in jar.json_members(ASSETS + "blockstates/"):
        block = member[len(ASSETS + "blockstates/"):-len(".json")]
        if block not in wanted:
            continue
        refs = set()
        collect_model_refs(jar.json(member), refs)
        indexes = set()
        chains = set()
        for ref in sorted(refs):
            for name in chain(ref):
                indexes |= tint_indexes(models[name])
                chains.add(name.split(":", 1)[-1])
        if indexes:
            out[block] = {"models": sorted(chains), "tintindexes": sorted(indexes)}
    return out


def collect_model_refs(node, out):
    if isinstance(node, dict):
        for key, value in node.items():
            if key in ("model", "parent") and isinstance(value, str):
                out.add(value)
            elif isinstance(value, (dict, list)):
                collect_model_refs(value, out)
    elif isinstance(node, list):
        for value in node:
            collect_model_refs(value, out)


# --- block render types ----------------------------------------------------

# The chunk passes `ItemBlockRenderTypes` can answer with. `RenderType.cutout()`
# is `return CUTOUT`, so the constant's own mapped name lowercased *is* the
# layer name; this tuple is the artifact schema's closed vocabulary (the Rust
# reader's enum), not a list of blocks.
CHUNK_RENDER_LAYERS = ("solid", "cutout_mipped", "cutout", "translucent", "tripwire")

# JVMS 4.1 constant-pool tag -> payload size after the tag byte. Long and double
# take two pool slots, which the reader below accounts for.
CONSTANT_POOL_SIZES = {3: 4, 4: 4, 5: 8, 6: 8, 7: 2, 8: 2, 9: 4, 10: 4, 11: 4,
                       12: 4, 15: 3, 16: 2, 17: 4, 18: 4, 19: 2, 20: 2}
CLASS_MAGIC = b"\xca\xfe\xba\xbe"
# `ItemBlockRenderTypes.getChunkRenderType(BlockState)`, as the jar compiles it:
# the `LeavesBlock` test, its two arms, then the `TYPE_BY_BLOCK` lookup and the
# default. Any other shape fails the reader instead of picking a plausible arm.
CHUNK_RENDER_TYPE_OPS = (
    "aload_0", "invokevirtual", "astore_1", "aload_1", "instanceof", "ifeq",
    "getstatic", "ifeq", "invokestatic", "goto", "invokestatic", "areturn",
    "getstatic", "aload_1", "invokeinterface", "checkcast", "astore_2", "aload_2",
    "ifnull", "aload_2", "areturn", "invokestatic", "areturn")

# `net.minecraft.references.Blocks`: the six `ResourceKey<Block>`s whose ids
# `Blocks.<clinit>` cannot spell itself (pumpkin/melon and their stems are
# registered through these because other block constructors need them first), so
# the id of such an entry comes from the key it registers with.
REFERENCE_BLOCKS = "akh"


def local_index(opcode, operand):
    """`aload_2` -> 2, `aload 5` -> 5."""
    suffix = opcode.split("_", 1)[1] if "_" in opcode else (operand.split() or ["?"])[0]
    if not re.fullmatch(r"\d+", suffix):
        fail(f"unreadable local variable reference: {opcode} {operand}")
    return int(suffix)


def javap_type(name):
    """`dnm` -> `Ldnm;`, `int` -> `I`, `dnm[]` -> `[Ldnm;` (javap prints obf names)."""
    if name.endswith("..."):
        name = name[:-3] + "[]"
    if name.endswith("[]"):
        return "[" + javap_type(name[:-2])
    if name in PRIMITIVES:
        return PRIMITIVES[name]
    return "L" + name + ";"


def javap_descriptor(signature):
    """`private static dfy a(dnm)` -> `(Ldnm;)Ldfy;`.

    `Bytecode.text` prints parameters in source form, while a call site in the
    disassembly names its exact descriptor, so `Blocks`' overloaded helpers can
    only be resolved by rebuilding the descriptor from the declaration.
    """
    head, _, params = signature.partition("(")
    name = head.split()[-1] if head.split() else ""
    returns = head[:len(head) - len(name)].strip() if name else head.strip()
    params = params.rstrip(")")
    pieces = "".join(javap_type(param) for param in split_params(params))
    return "(" + pieces + ")" + javap_type(returns.split()[-1])


def class_superclass(jar, obf):
    """The `super_class` name of one jar class, read from its class file.

    `javap` prints the same header (`class_chain` uses it for items), but the
    leaves rule needs the chain of every class `Blocks.<clinit>` constructs, and
    one `javap` per class would be a subprocess each. JVMS 4.1 fixes this layout,
    so the header is read directly and an unexpected tag fails closed.
    """
    member = obf + ".class"
    if not jar.has(member):
        # A JDK superclass (`java/lang/Record`): never a vanilla block.
        return None
    payload = jar.read(member)
    if payload[:4] != CLASS_MAGIC:
        fail(f"jar member {member} is not a class file")
    count = struct.unpack(">H", payload[8:10])[0]
    cursor = 10
    utf8 = {}
    class_names = {}
    index = 1
    while index < count:
        tag = payload[cursor]
        if tag == 1:
            length = struct.unpack(">H", payload[cursor + 1:cursor + 3])[0]
            utf8[index] = payload[cursor + 3:cursor + 3 + length].decode("utf-8", "replace")
            cursor += 3 + length
        elif tag in CONSTANT_POOL_SIZES:
            if tag == 7:
                class_names[index] = struct.unpack(">H", payload[cursor + 1:cursor + 3])[0]
            cursor += 1 + CONSTANT_POOL_SIZES[tag]
            if tag in (5, 6):
                index += 1
        else:
            fail(f"{member} has constant pool tag {tag}, which is not JVMS 4.1")
        index += 1
    super_index = struct.unpack(">H", payload[cursor + 4:cursor + 6])[0]
    if super_index == 0:
        return None
    name_index = class_names.get(super_index)
    if name_index is None:
        fail(f"{member} names superclass #{super_index}, which is not a Class entry")
    parent = utf8.get(name_index)
    if parent is None:
        fail(f"{member} superclass #{name_index} is not in the constant pool")
    return parent


def descends_from(jar, obf, ancestor, cache):
    """Whether one class's own superclass chain reaches `ancestor`."""
    chain = []
    current = obf
    while True:
        if current in cache:
            answer = cache[current]
            break
        if current in chain:
            fail(f"{obf} has a cyclic superclass chain at {current}")
        chain.append(current)
        if current == ancestor:
            answer = True
            break
        parent = class_superclass(jar, current)
        if parent is None:
            answer = False
            break
        current = parent
    for link in chain:
        cache[link] = answer
    return answer


def render_type_layer(bytecode, mappings, factory, cache):
    """The pass one no-arg `RenderType` factory answers with.

    `RenderType.cutoutMipped()` is literally `return CUTOUT_MIPPED`, so the
    constant the factory reads is the answer and the mapping names it; nothing
    here assumes which obf letter means which pass.
    """
    if factory in cache:
        return cache[factory]
    render_type = OBF["RenderType"]
    body = bytecode.method(render_type, factory, "()")
    if opcodes(body) != ["getstatic", "areturn"]:
        fail(f"RenderType.{factory} is not `return CONSTANT`: {opcodes(body)}")
    ref = field_ref(body[0][1], render_type)
    if ref is None or ref[0] != render_type:
        fail(f"RenderType.{factory} returns an unresolved field: {body[0][1]}")
    layer = mappings.named_field(render_type, ref[1]).lower()
    if layer not in CHUNK_RENDER_LAYERS:
        fail(f"RenderType.{factory} answers {layer}, which the artifact schema "
             f"cannot express ({', '.join(CHUNK_RENDER_LAYERS)})")
    cache[factory] = layer
    return layer


def render_type_maps(bytecode, mappings):
    """`ItemBlockRenderTypes.<clinit>` -> {`TYPE_BY_*`: filler method name}.

    Both maps are `Maps.newHashMap()` filled by one bootstrapped
    `Consumer`, so the filler of each map is the lambda its `putstatic` follows.
    """
    owner = OBF["ItemBlockRenderTypes"]
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        fail("ItemBlockRenderTypes has no static initializer")
    lambdas = bootstrap_lambdas(bytecode.verbose(owner))
    maps = {}
    target = None
    for opcode, operand in body:
        if opcode == "invokedynamic":
            match = re.search(r"InvokeDynamic #(\d+)", operand)
            if match is None or "accept" not in operand:
                fail(f"ItemBlockRenderTypes initializer bootstraps {operand}")
            target = lambdas.get(int(match.group(1)))
            if target is None:
                fail(f"bootstrap #{match.group(1)} has no static lambda")
            continue
        if opcode != "putstatic":
            continue
        field = field_ref(operand, owner)
        if field is None or field[0] != owner or target is None:
            fail(f"ItemBlockRenderTypes stores {operand} outside a bootstrapped map")
        maps[mappings.named_field(owner, field[1])] = target
        target = None
    if sorted(maps) != ["TYPE_BY_BLOCK", "TYPE_BY_FLUID"]:
        fail(f"ItemBlockRenderTypes initializer builds {sorted(maps)}")
    return maps


# `method_ref` resolves owners `field_ref` can also see; a filler's map call is
# `java/util/HashMap.put`, whose owner is a JDK class with slashes.
CALL_MEMBER = re.compile(r"// (?:Interface)?Method (?:[\w$/]+\.)?([\w$]+):")


def render_type_pairs(bytecode, mappings, filler, key_owner, key_base, layer_cache):
    """`[(key field obf, layer)]` for every `put` one map filler makes.

    The filler is straight-line: a factory result stored into a local, then
    `map, getstatic <key>, aload <local>, put`. The key field's owner and class
    are checked, so a filler that starts reading another registry fails instead
    of producing a table of the wrong ids. The declared type is the concrete
    class (`Fluids.WATER` is a `FlowingFluid`), so the check is ancestry, not
    equality.
    """
    owner = OBF["ItemBlockRenderTypes"]
    render_type = OBF["RenderType"]
    hierarchy = {}
    body = bytecode.method(owner, filler, "(java.util.HashMap)")
    allowed = {"aload", "aload_0", "aload_1", "aload_2", "aload_3", "astore", "astore_0",
               "astore_1", "astore_2", "astore_3", "getstatic", "invokestatic",
               "invokeinterface", "invokevirtual", "pop", "return"}
    layers = {}
    pending_layer = None
    pending_key = None
    loaded = None
    pairs = []
    for opcode, operand in body:
        if opcode not in allowed:
            fail(f"ItemBlockRenderTypes.{filler} carries an unmodelled {opcode}: {operand}")
        if opcode == "invokestatic":
            ref = method_ref(operand, owner)
            if ref is None or ref[0] != render_type or ref[2] != f"()L{render_type};":
                fail(f"ItemBlockRenderTypes.{filler} calls {operand}")
            pending_layer = render_type_layer(bytecode, mappings, ref[1], layer_cache)
        elif opcode.startswith("astore"):
            if pending_layer is None:
                fail(f"ItemBlockRenderTypes.{filler} stores an unclassified pass: {operand}")
            layers[local_index(opcode, operand)] = pending_layer
            pending_layer = None
        elif opcode.startswith("aload"):
            loaded = local_index(opcode, operand)
        elif opcode == "getstatic":
            ref = field_ref(operand, owner)
            declared = field_type(operand) or ""
            if (ref is None or ref[0] != key_owner
                    or not declared.startswith("L") or declared == "L;"
                    or not descends_from(bytecode.jar, declared[1:-1], key_base, hierarchy)):
                fail(f"ItemBlockRenderTypes.{filler} keys the map with {operand}")
            pending_key = ref[1]
        elif opcode in ("invokeinterface", "invokevirtual"):
            call = CALL_MEMBER.search(operand)
            if call is None or call.group(1) != "put":
                fail(f"ItemBlockRenderTypes.{filler} calls {operand}")
            if pending_key is None or loaded not in layers:
                fail(f"ItemBlockRenderTypes.{filler} puts an unclassified entry")
            pairs.append((pending_key, layers[loaded]))
            pending_key = None
        elif opcode in ("pop", "return"):
            continue
        else:
            fail(f"ItemBlockRenderTypes.{filler} carries an unmodelled {opcode}: {operand}")
    if not pairs:
        fail(f"ItemBlockRenderTypes.{filler} filled no entries")
    return pairs


def chunk_render_type_rule(bytecode, mappings, layer_cache):
    """`getChunkRenderType`: the leaves rule, the default pass, the leaves class."""
    owner = OBF["ItemBlockRenderTypes"]
    body = bytecode.method(owner, mappings.descriptor_obf(
        owner, "getChunkRenderType",
        f"(L{OBF['BlockState']};)L{OBF['RenderType']};"), f"({OBF['BlockState']})")
    if opcodes(body) != list(CHUNK_RENDER_TYPE_OPS):
        fail(f"getChunkRenderType is no longer the modelled shape: {opcodes(body)}")
    leaves = class_ref(body[4][1])
    named_leaves = mappings.named_class(leaves or "")
    if named_leaves != "net.minecraft.world.level.block.LeavesBlock":
        fail(f"getChunkRenderType tests {leaves} ({named_leaves}), not LeavesBlock")
    flag = field_ref(body[6][1], owner)
    if flag is None or mappings.named_field(owner, flag[1]) != "renderCutout":
        fail(f"getChunkRenderType reads {body[6][1]}, not the renderCutout flag")
    key = field_ref(body[12][1], owner)
    if key is None or mappings.named_field(owner, key[1]) != "TYPE_BY_BLOCK":
        fail(f"getChunkRenderType looks up {body[12][1]}, not TYPE_BY_BLOCK")
    passes = []
    for index in (8, 10, 21):
        ref = method_ref(body[index][1], owner)
        if ref is None or ref[0] != OBF["RenderType"] or ref[2] != f"()L{OBF['RenderType']};":
            fail(f"getChunkRenderType answers with {body[index][1]}")
        passes.append(render_type_layer(bytecode, mappings, ref[1], layer_cache))
    fancy, fast, default = passes
    return {"fancy": fancy, "fast": fast}, default


def reference_block_names(bytecode, mappings):
    """`net.minecraft.references.Blocks` -> {`ResourceKey` field: block id}."""
    named = mappings.named_class(REFERENCE_BLOCKS)
    if named != "net.minecraft.references.Blocks":
        fail(f"mappings resolve {REFERENCE_BLOCKS} to {named!r}, expected "
             "net.minecraft.references.Blocks")
    body = bytecode.methods(REFERENCE_BLOCKS).get("static {}")
    if body is None:
        fail("net.minecraft.references.Blocks has no static initializer")
    names = {}
    pending = None
    for opcode, operand in body:
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string" and re.fullmatch(r"[a-z0-9_]+", value or ""):
                pending = value
        elif opcode == "putstatic":
            ref = field_ref(operand, REFERENCE_BLOCKS)
            if ref is None or ref[0] != REFERENCE_BLOCKS or pending is None:
                fail(f"net.minecraft.references.Blocks stores {operand} without a name")
            names[ref[1]] = pending
            pending = None
    if not names:
        fail("net.minecraft.references.Blocks yielded no block ids")
    return names


def block_class_sets(bytecode, mappings):
    """`[{field, name, classes}]` for every `Blocks.<clinit>` registration.

    `Blocks` registers each block as `register(name, <value>)`, and the value is
    either constructed in the initializer itself or by one of the class's own
    private helpers (`createLeavesBlock(SoundType)` builds the nine common
    leaves), so the classes are collected over the helper call graph. Calls are
    resolved by their javap descriptor because `Blocks` overloads its helpers.

    `name` is the string the registration carries, which is the registry id —
    `POTTED_AZALEA` registers as `potted_azalea_bush`, so the field name is not
    the id and is never used as one here.
    """
    owner = OBF["Blocks"]
    methods = bytecode.methods(owner)
    descriptor = {signature: javap_descriptor(signature) for signature in methods}
    by_descriptor = {}
    for signature, desc in descriptor.items():
        key = (signature.split("(")[0].split()[-1], desc)
        if key in by_descriptor:
            fail(f"Blocks declares {key[0]}{desc} twice")
        by_descriptor[key] = signature

    constructed = {}
    callees = {}
    for signature, body in methods.items():
        built = []
        pending = None
        called = set()
        for opcode, operand in body:
            if opcode == "new":
                pending = class_ref(operand)
            elif opcode == "invokespecial":
                ref = constructor_ref(operand, owner)
                if ref is not None and pending is not None and ref[0] == pending:
                    built.append(pending)
                    pending = None
            elif opcode == "invokestatic":
                ref = method_ref(operand, owner)
                if ref is not None and ref[0] == owner:
                    target = by_descriptor.get((ref[1], ref[2]))
                    if target is not None:
                        called.add(target)
        constructed[signature] = set(built)
        callees[signature] = called
    # A helper that builds a block class through another helper still answers
    # with that class, so the sets are closed over `Blocks`' own call graph.
    reached = {signature: set(classes) for signature, classes in constructed.items()}
    changed = True
    while changed:
        changed = False
        for signature, called in callees.items():
            for callee in called:
                extra = reached[callee] - reached[signature]
                if extra:
                    reached[signature] |= extra
                    changed = True

    entries = []
    name = None
    key = None
    local = set()
    helpers = set()
    references = reference_block_names(bytecode, mappings)
    for opcode, operand in methods["static {}"]:
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string" and re.fullmatch(r"[a-z0-9_]+", value or ""):
                name = value
        elif opcode == "new":
            local.add(class_ref(operand))
        elif opcode == "getstatic":
            ref = field_ref(operand, owner)
            if ref is not None and ref[0] == REFERENCE_BLOCKS and key is None:
                key = ref[1]
        elif opcode == "invokestatic":
            ref = method_ref(operand, owner)
            if ref is not None and ref[0] == owner:
                helpers.add(by_descriptor.get((ref[1], ref[2])))
        elif opcode == "putstatic":
            ref = field_ref(operand, owner)
            if ref is None or ref[0] != owner or field_type(operand) != f"L{OBF['Block']};":
                continue
            classes = set(local)
            for helper in helpers:
                if helper is not None:
                    classes |= reached[helper]
            if name is None and key is not None:
                name = references.get(key)
            entries.append({"field": ref[1], "name": name,
                            "classes": sorted(classes)})
            name, key, local, helpers = None, None, set(), set()
    if not entries:
        fail("Blocks initializer yielded no registry entries")
    return entries


def leaves_blocks(entries, jar, registry):
    """Every registry block whose own class is a `LeavesBlock` subclass.

    `getChunkRenderType` tests `block instanceof LeavesBlock`, so the set is a
    class fact, not a naming convention: `blocks_1211.json` carries ids and
    shapes only, and `azalea_leaves`/`cherry_leaves`/`mangrove_leaves` do not
    share a name pattern with the rest of the family.
    """
    cache = {}
    found = []
    for entry in entries:
        if not any(descends_from(jar, obf, OBF["LeavesBlock"], cache) for obf in entry["classes"]):
            continue
        if entry["name"] is None:
            fail(f"LeavesBlock {entry['field']} is registered without a registry name")
        if entry["name"] not in registry:
            fail(f"LeavesBlock {entry['name']} is not in the pinned block registry")
        found.append(entry["name"])
    if not found:
        fail("Blocks initializer yielded no LeavesBlock")
    return sorted(set(found))


def block_render_types(bytecode, mappings, registry):
    """The jar's `ItemBlockRenderTypes`: which pass each block renders through."""
    owner = OBF["ItemBlockRenderTypes"]
    layer_cache = {}
    fillers = render_type_maps(bytecode, mappings)
    leaves_rule, default = chunk_render_type_rule(bytecode, mappings, layer_cache)
    entries = block_class_sets(bytecode, mappings)
    names = {}
    for entry in entries:
        if entry["name"] is not None:
            names[entry["field"]] = entry["name"]
    by_block = {}
    seen = {}
    for field, layer in render_type_pairs(bytecode, mappings, fillers["TYPE_BY_BLOCK"],
                                          OBF["Blocks"], OBF["Block"], layer_cache):
        name = names.get(field)
        if name is None:
            fail(f"ItemBlockRenderTypes names Blocks.{field}, which registers no id")
        if name not in registry:
            fail(f"ItemBlockRenderTypes names a block the registry lacks: {name}")
        if name in seen:
            fail(f"ItemBlockRenderTypes lists {name} as both {seen[name]} and {layer}")
        seen[name] = layer
        by_block.setdefault(layer, []).append(name)
    fluids = {}
    for field, layer in render_type_pairs(bytecode, mappings, fillers["TYPE_BY_FLUID"],
                                          OBF["Fluids"], OBF["Fluid"], layer_cache):
        name = mappings.named_field(OBF["Fluids"], field).lower()
        if name in fluids:
            fail(f"ItemBlockRenderTypes lists fluid {name} twice")
        fluids[name] = layer
    leaves = leaves_blocks(entries, bytecode.jar, registry)
    for name in leaves:
        if seen.get(name, leaves_rule["fancy"]) != leaves_rule["fancy"]:
            fail(f"LeavesBlock {name} is listed as {seen[name]} but the leaves rule "
                 f"answers {leaves_rule['fancy']}")
    return {
        "by_block": {layer: sorted(names) for layer, names in by_block.items()},
        "default": default,
        "fluid_render_types": fluids,
        "leaves_blocks": leaves,
        "leaves_rule": leaves_rule,
        "source": (
            f"bytecode: {owner} (ItemBlockRenderTypes) TYPE_BY_BLOCK/TYPE_BY_FLUID "
            f"filled by the bootstrapped lambdas of its static initializer, each pass "
            f"resolved through RenderType's `return CONSTANT` factory; the "
            f"{OBF['LeavesBlock']} (LeavesBlock) rule and the default pass from "
            f"getChunkRenderType's own arms; LeavesBlock membership from the class "
            f"each Blocks.<clinit> entry constructs over Blocks' helper call graph"),
    }


# --- assembly --------------------------------------------------------------

DERIVATION = {
    "atlas_sources": "resource: assets/minecraft/atlases/*.json resolved against "
                     "the jar's own texture members",
    "animated_sprites": "resource: assets/minecraft/textures/**/*.png.mcmeta",
    "fluid_sprites": "resource: block/<fluid>_{still,flow}.png pairs plus the "
                     "matching block/<fluid>_overlay.png when present",
    "mob_effects": "bytecode: MobEffects.<clinit> registration order, MobEffectCategory "
                   "field identity, and the jar's textures/mob_effect/ icon member",
    "dyes": "bytecode: DyeColor.<clinit> declaration order",
    "dyed_entity_textures": "resource: entity/bed, entity/shulker and block/wool texture "
                            "members intersected with the bytecode dye set",
    "redstone_wire_tint": "bytecode: the wire block's 16-colour filler and "
                          "Mth.color(float,float,float) channel packing, evaluated in "
                          "single precision because that is what the jar computes in",
    "block_tint_providers": "bytecode: BlockColors.createDefault() registrations and "
                            "their lambda bodies",
    "block_tint_models": "resource: blockstates/*.json -> models/**/*.json element "
                         "tintindex values",
    "item_use": "bytecode: Items.<clinit> registry entries, each entry's item class and "
                "minecraft:food reference, FoodProperties.Builder's eat_seconds "
                "defaults, Foods.<clinit> chains, and the per-class "
                "getUseDuration/getUseAnimation bodies",
    "crossbow_charge_enchantments": "resource: data/minecraft/enchantment/*.json effects "
                                    "carrying minecraft:crossbow_charge_time",
    "model_materials": "bytecode: ModelBakery.<clinit> static Material fields, each one's "
                       "atlas field and the ResourceLocation.withDefaultNamespace sprite "
                       "name it is constructed with",
    "item_color_providers": "bytecode: ItemColors.createDefault()'s invokedynamic registrations "
                            "and their lambda bodies, the Items/Blocks fields each one takes "
                            "as ItemLike, SpawnEggItem's per-entry constructor colours, the "
                            "colour classes' zero-argument constants, and the GrassColor/"
                            "FoliageColor colormap PNG the class's own reload listener installs",
    "firework": "bytecode: FireworkExplosion$Shape.<clinit> declaration order, ids and "
                "serialized names; FireworkParticles$1.<clinit>'s $SwitchMap case per "
                "shape; FireworkParticles$Starter.tick's per-case createParticle* "
                "arguments; and Starter.<clinit>'s static double[][] star/creeper outlines",
    "block_render_types": "bytecode: ItemBlockRenderTypes.<clinit>'s bootstrapped "
                          "TYPE_BY_BLOCK/TYPE_BY_FLUID fillers, each RenderType factory's "
                          "own `return CONSTANT`, getChunkRenderType's LeavesBlock rule and "
                          "default arm, and the class each Blocks.<clinit> entry constructs",
}


# Sections that need the bytecode tier and therefore the pinned mappings input.
BYTECODE_SECTIONS = ("mob_effects", "dyes", "dyed_entity_textures",
                     "redstone_wire_tint", "block_tint_providers", "block_tint_models",
                     "item_use", "model_materials", "firework", "item_color_providers",
                     "block_render_types")


def block_registry_names():
    """The registry ids the pinned block table already carries, for cross-checks."""
    if not BLOCKS_JSON.is_file():
        fail(f"missing {BLOCKS_JSON.relative_to(ROOT)}; generate it with "
             "tools/vanilla_data/export_block_registry_assets.py (it cross-checks "
             "the bytecode tier's block names against the pinned registry)")
    return {entry["name"].split(":", 1)[-1]
            for entry in json.loads(BLOCKS_JSON.read_text())}


FIREWORK_SPAWN_DESCRIPTORS = {
    "(DILit/unimi/dsi/fastutil/ints/IntList;Lit/unimi/dsi/fastutil/ints/IntList;ZZ)V": "ball",
    "(D[[DLit/unimi/dsi/fastutil/ints/IntList;Lit/unimi/dsi/fastutil/ints/IntList;ZZZ)V": "shape",
    "(Lit/unimi/dsi/fastutil/ints/IntList;Lit/unimi/dsi/fastutil/ints/IntList;ZZ)V": "burst",
}
CASE_END_OPCODES = {"goto", "return", "ireturn", "areturn", "athrow"}


def raw_instructions(bytecode, obf):
    """`[(offset, opcode, operand)]` for one class, straight from javap.

    `parse_methods` stops at the first line it cannot classify, and a
    `tableswitch` body is exactly such a run, so the firework reader walks the
    raw disassembly and picks case targets out of the switch printout itself.
    """
    rows = []
    for line in bytecode.text(obf).splitlines():
        match = INSTRUCTION.match(line)
        if not match:
            continue
        opcode = match.group("opcode")
        # A `tableswitch` body prints `    <case>: <offset>`, which the same
        # grammar would read as an instruction named after the offset.
        if opcode.isdigit():
            continue
        rows.append((int(match.group("offset")), opcode,
                     (match.group("operand") or "").strip()))
    return rows


def switch_targets(bytecode, obf, anchor):
    """`tableswitch` cases of the enum switch in `obf`.

    Returns `(case index, target offset)` pairs. `anchor` names the diagnostic
    context only: the switch is located by its `tableswitch` printout, and the
    preceding `iaload` (the `$SwitchMap[...]` read) is what proves it is the
    enum switch rather than some other table.
    """
    lines = bytecode.text(obf).splitlines()
    for index, line in enumerate(lines):
        if "tableswitch" not in line:
            continue
        window = lines[max(0, index - 8):index]
        if not any("iaload" in entry for entry in window):
            continue
        targets = {}
        for body_line in lines[index + 1:]:
            stripped = body_line.strip()
            if stripped.startswith("}"):
                break
            case = re.fullmatch(r"(\d+): (\d+)", stripped)
            if case:
                targets[int(case.group(1))] = int(case.group(2))
        if not targets:
            fail(f"{obf} tableswitch yielded no cases")
        return sorted(targets.items())
    fail(f"{obf} has no iastore/iaload tableswitch for {anchor}")


def case_body(rows, target):
    """Instructions from `target` up to the case's terminating branch."""
    body = []
    started = False
    for offset, opcode, operand in rows:
        if not started:
            if offset == target:
                started = True
            continue
        if opcode in CASE_END_OPCODES:
            break
        body.append((opcode, operand))
    if not started:
        fail(f"no instruction at switch target offset {target}")
    return body


def firework_shape_enum(bytecode):
    """`FireworkExplosion$Shape.<clinit>` -> [(static field, name, id), ...]."""
    owner = OBF["FireworkExplosion$Shape"]
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        fail("FireworkExplosion$Shape has no static initializer")
    rows = []
    current = None
    for opcode, operand in body:
        if opcode == "new" and class_ref(operand) == owner:
            current = {"strings": [], "ints": []}
            continue
        if current is None:
            continue
        # The enum's synthetic constructor is `(String name, int ordinal, int
        # id, String serialized)`, so the id arrives as an `iconst_N` rather
        # than an `ldc` constant.
        int_value = pushed_int((opcode, operand))
        if opcode in LOADS:
            kind, value = constant(operand)
            if kind == "string":
                current["strings"].append(value)
            elif kind == "int":
                current["ints"].append(value)
        elif int_value is not None:
            current["ints"].append(int_value)
        elif opcode == "putstatic":
            field = field_ref(operand, owner)
            if field is None or len(current["ints"]) < 2:
                fail(f"FireworkExplosion$Shape constant is not (id, name): {current}")
            if len(current["strings"]) < 2:
                fail(f"FireworkExplosion$Shape constant has no serialized name: {current}")
            rows.append((field[1], current["strings"][1], current["ints"][1]))
            current = None
    if not rows:
        fail("FireworkExplosion$Shape static initializer yielded no constants")
    return rows


def firework_switch_map(bytecode):
    """`FireworkParticles$1.<clinit>` -> {shape static field: case index}."""
    owner = OBF["FireworkParticles$1"]
    shape = OBF["FireworkExplosion$Shape"]
    body = bytecode.methods(owner).get("static {}")
    if body is None:
        fail("FireworkParticles$1 has no static initializer")
    rows = {}
    pending = None
    value = None
    for opcode, operand in body:
        if opcode == "getstatic":
            field = field_ref(operand, owner)
            if field is not None and field[0] == shape:
                pending = field[1]
                value = None
            continue
        if opcode == "iastore":
            if pending is not None and value is not None:
                rows[pending] = value
            pending = None
            value = None
            continue
        int_value = pushed_int((opcode, operand))
        if int_value is not None and pending is not None:
            value = int_value
    if not rows:
        fail("FireworkParticles$1 static initializer yielded no switch entries")
    return rows


def firework_coord_tables(bytecode, field_names, wanted):
    """`FireworkParticles$Starter.<clinit>` -> {field: [[x, y], ...]}.

    Each static `double[][]` is a run of `newarray double` rows whose
    `dconst_N`/`ldc2_w` values are `dastore`d in order, the rows `aastore`d into
    the outer array, and the result `putstatic`ed. Only the fields the switch
    cases actually read are returned.
    """
    owner = OBF["FireworkParticles$Starter"]
    tables = {}
    rows = []
    row = None
    for _, opcode, operand in raw_instructions(bytecode, owner):
        if opcode == "newarray" and operand.startswith("double"):
            row = []
            continue
        if row is not None:
            value = pushed_double((opcode, operand))
            if value is not None:
                row.append(value)
        if opcode == "aastore" and row is not None:
            rows.append(row)
            row = None
        elif opcode == "putstatic":
            field = field_ref(operand, owner)
            if field is None:
                continue
            name = field[1]
            if name in wanted:
                if not rows or any(len(entry) != 2 for entry in rows):
                    fail(f"Starter coordinate table {name} is not a [[x, y]] array")
                tables[name] = rows
            rows = []
    missing = sorted(wanted - set(tables))
    if missing:
        fail(f"Starter has no coordinate table for {missing}")
    return tables


def firework_shapes(bytecode, mappings):
    """The `FireworkExplosion$Shape` table and its per-shape spawn parameters.

    Three bytecode facts are joined: the enum's declaration order and ids
    (`cxl$a.<clinit>`), the `$SwitchMap` case each constant dispatches to
    (`gbx$1.<clinit>`), and the constants each `Starter.tick` case passes to
    `createParticleBall` / `createParticleShape` / `createParticleBurst`.
    """
    starter = OBF["FireworkParticles$Starter"]
    enum_rows = firework_shape_enum(bytecode)
    switch_map = firework_switch_map(bytecode)
    order = [field for field, _, _ in enum_rows]
    if sorted(switch_map) != sorted(order):
        fail(f"firework $SwitchMap fields {sorted(switch_map)} are not the shape enum {order}")
    for index, field in enumerate(order):
        if switch_map.get(field) != index + 1:
            fail(f"firework $SwitchMap assigns {field} case {switch_map.get(field)}, "
                 f"expected {index + 1}: the switch order is no longer the "
                 f"declaration order")
    rows = raw_instructions(bytecode, starter)
    cases = switch_targets(bytecode, starter, "$SwitchMap$net$minecraft$world$item$component$FireworkExplosion$Shape")
    by_case = dict(cases)
    wanted_tables = set()
    parsed = {}
    for field, name, shape_id in enum_rows:
        case = switch_map[field]
        target = by_case.get(case)
        if target is None:
            fail(f"firework switch has no case {case} for {name}")
        body = case_body(rows, target)
        doubles = [value for value in (pushed_double(op) for op in body)
                   if value is not None]
        ints = [value for value in (pushed_int(op) for op in body)
                if value is not None]
        call = None
        table = None
        for opcode, operand in body:
            if opcode == "getstatic":
                ref = field_ref(operand, starter)
                if ref is not None and "[[D" in operand:
                    table = ref[1]
                    wanted_tables.add(table)
            elif opcode == "invokevirtual":
                ref = method_ref(operand, starter)
                if ref is not None and ref[2] in FIREWORK_SPAWN_DESCRIPTORS:
                    call = ref[2]
        if call is None:
            fail(f"firework switch case {case} ({name}) calls no createParticle* method")
        family = FIREWORK_SPAWN_DESCRIPTORS[call]
        entry = {"id": shape_id, "name": name, "spawn": family}
        if family == "ball":
            if len(doubles) != 1 or len(ints) != 1:
                fail(f"firework ball case {name} is not (radius, steps): "
                     f"{doubles} {ints}")
            entry["radius"] = doubles[0]
            entry["steps"] = ints[0]
        elif family == "shape":
            if len(doubles) != 1 or len(ints) != 1 or table is None:
                fail(f"firework shape case {name} is not (scale, table, mirror): "
                     f"{doubles} {ints} {table}")
            entry["scale"] = doubles[0]
            entry["mirror"] = bool(ints[0])
            entry["coords_table"] = table
        parsed[name] = entry
    tables = firework_coord_tables(bytecode, mappings, wanted_tables)
    shapes = []
    for _field, name, _shape_id in enum_rows:
        entry = dict(parsed[name])
        table = entry.pop("coords_table", None)
        if table is not None:
            entry["coords"] = tables[table]
        shapes.append(entry)
    return sorted(shapes, key=lambda row: row["id"])


def build(jar_path, mappings_path):
    payload = Path(jar_path).read_bytes()
    jar = Jar(payload)
    facts = {
        "format": SCHEMA_FORMAT,
        "minecraft": MC_VERSION,
        "jar_sha1": CLIENT_JAR_SHA1,
        "generated_by": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "about": (
            "Visual facts the 1.21.1 client jar itself carries: atlas sources and the "
            "sprite ids they resolve to, sprite animations, fluid sprites, mob-effect "
            "icons, dye order, dyed entity textures, the redstone wire power tint, "
            "BlockColors registrations, per-block model tintindex data, the per-item "
            "use duration and use animation the hand reads, the enchantment "
            "effects that rewrite the crossbow charge time, the ModelBakery "
            "static Material sheets the client's own renderers sample outside the "
            "model pipeline, and `ItemBlockRenderTypes`: which chunk pass every "
            "block and fluid renders through, the `LeavesBlock` rule, and the "
            "LeavesBlock family itself. `derivation` names the "
            "tier of every section: `resource` reads jar members only, `bytecode` "
            "disassembles the jar's classes with javap and resolves them through the "
            "pinned official mappings. Nothing here is copied from another "
            "implementation or from memory."),
        "atlas_sources": atlas_sources(jar),
        "animated_sprites": animated_sprites(jar),
        "fluid_sprites": fluid_sprites(jar),
        "crossbow_charge_enchantments": enchantment_charge_effects(jar),
        "derivation": DERIVATION,
    }
    if mappings_path is None:
        for section in BYTECODE_SECTIONS:
            facts[section] = {"unavailable": "bytecode tier skipped (--no-mappings)"}
        return facts
    mappings = Mappings(Path(mappings_path).read_text())
    for named, obf in OBF.items():
        resolved = mappings.named_class(obf) or ""
        if not resolved.endswith("." + named):
            fail(f"mappings resolve {obf} to {resolved!r}, expected ...{named}")
    facts["mappings_sha256"] = sha256_file(mappings_path)
    work = Path(tempfile.mkdtemp(prefix="mc-graphics-facts-",
                                 dir=os.environ.get("TMPDIR") or tempfile.gettempdir()))
    try:
        facts.update(bytecode_sections(jar, payload, mappings, work))
    finally:
        shutil.rmtree(work, ignore_errors=True)
    return facts


def bytecode_sections(jar, payload, mappings, work):
    """The bytecode tier: everything that needs the jar's classes and mappings."""
    facts = {}
    bytecode = Bytecode(payload, work)
    dye_rows = enum_constants(bytecode, OBF["DyeColor"], "DyeColor")
    if len(dye_rows) != 16:
        fail(f"DyeColor yielded {len(dye_rows)} entries, expected 16")
    if not all(row["name"] for row in dye_rows):
        fail("DyeColor constants are missing their serialized names")
    dyes = [row["name"] for row in dye_rows]
    category_order = [row["constant"] for row in
                      enum_constants(bytecode, OBF["MobEffectCategory"], "MobEffectCategory")]
    icons = set(jar.texture_stems("mob_effect"))
    effects = mob_effect_entries(bytecode, mappings)
    missing = sorted({row[0] for row in effects} - icons)
    if missing:
        fail(f"effects without an icon texture: {missing}")
    facts["mob_effects"] = {
        "atlas": "mob_effects",
        "category_order": category_order,
        "entries": [{"id": effect, "sprite": effect, "category": category,
                     "rgb": rgb_hex(colour)}
                    for effect, category, colour in effects],
        "unused_icons": sorted(icons - {row[0] for row in effects}),
    }
    facts["dyes"] = {
        "order": dyes,
        "entries": [{"id": index, "name": row["name"],
                     "sRGB": rgb_hex(row["ints"][0]) if row["ints"] else None,
                     "firework": rgb_hex(row["ints"][1]) if len(row["ints"]) > 1 else None,
                     "text": rgb_hex(row["ints"][2]) if len(row["ints"]) > 2 else None}
                    for index, row in enumerate(dye_rows)],
    }
    facts["dyed_entity_textures"] = dyed_entity_textures(jar, dyes)
    facts["redstone_wire_tint"] = wire_tint(bytecode, mappings)
    registry = block_registry_names()
    providers = []
    for lambda_name, block_fields in block_color_registrations(bytecode, mappings):
        blocks = sorted(mappings.named_field(OBF["Blocks"], field).lower()
                        for field in block_fields)
        unknown = [block for block in blocks if block not in registry]
        if unknown:
            fail(f"BlockColors names blocks the registry lacks: {unknown}")
        evidence = lambda_evidence(bytecode.method(OBF["BlockColors"], lambda_name),
                                   mappings, OBF["BlockColors"])
        providers.append({"blocks": blocks, "kinds": classify(evidence), **evidence})
    facts["block_tint_providers"] = sorted(providers,
                                           key=lambda row: (row["kinds"], row["blocks"]))
    facts["block_tint_models"] = model_tint_blocks(
        jar, {block for row in providers for block in row["blocks"]})
    facts["item_use"] = item_use_facts(bytecode, mappings)
    facts["item_color_providers"] = item_color_providers(
        bytecode, mappings, registry,
        {name for _field, name, _class, _food in item_classes(bytecode) if name})
    facts["model_materials"] = model_materials(bytecode, mappings)
    facts["firework"] = {"shapes": firework_shapes(bytecode, mappings)}
    facts["block_render_types"] = block_render_types(bytecode, mappings, registry)
    return facts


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
                 "assets/**/*_1211* table. tools/vanilla_graphics_facts.py --verify "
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
    if len(facts["dyes"]["order"]) != 16:
        fail("artifact does not carry 16 dyes")
    if len(facts["mob_effects"]["entries"]) != 39:
        fail("artifact does not carry 39 mob-effect icons")
    if sorted(facts["mob_effects"]["category_order"]) != sorted(
            {"BENEFICIAL", "HARMFUL", "NEUTRAL"}):
        fail("artifact mob-effect categories are not the vanilla three")
    if len(facts["redstone_wire_tint"]["rgb"]) != 16:
        fail("artifact does not carry 16 wire power colours")
    if len(facts["block_tint_providers"]) != 12:
        fail("artifact does not carry the 12 BlockColors registrations")
    materials = facts["model_materials"]
    for key in ("fire_0", "fire_1"):
        if key not in materials:
            fail(f"artifact model materials miss {key}")
    for key, material in materials.items():
        if not material["sprite"] or not material["atlas"]:
            fail(f"artifact model material {key} carries no atlas/sprite pair")
    for sprite, animation in facts["animated_sprites"].items():
        if animation["frame_count"] < 1:
            fail(f"artifact animation {sprite} has no frames")
    for fluid, entry in facts["fluid_sprites"].items():
        if set(entry["sprites"]) < {"still", "flow"}:
            fail(f"artifact fluid {fluid} misses a sprite")
    use = facts["item_use"]
    if use["food"]["default_eat_seconds"] <= use["food"]["fast_eat_seconds"]:
        fail("artifact food defaults are not the plain and the fast one")
    if use["crossbow"]["charge_seconds"] <= 0 or use["crossbow"]["charge_ticks"] < 1:
        fail("artifact crossbow charge is not positive")
    ids = [row["id"] for row in use["entries"]]
    if not ids or ids != sorted(set(ids)):
        fail("artifact item use entries are empty, unsorted or duplicated")
    for row in use["entries"]:
        if row["use_ticks"] < 1:
            fail(f"artifact item use entry {row['id']} has no ticks")
        if not row["source"]:
            fail(f"artifact item use entry {row['id']} carries no derivation")
        if row["use_anim"] not in {"EAT", "DRINK", "BLOCK", "BOW", "SPEAR",
                                  "CROSSBOW", "SPYGLASS", "TOOT_HORN", "BRUSH"}:
            fail(f"artifact item use entry {row['id']} has an unknown use animation")
    if not facts["crossbow_charge_enchantments"]:
        fail("artifact carries no crossbow charge enchantment effect")
    dependent = facts["item_use"]["stack_dependent"]
    ids = [row["id"] for row in dependent]
    if ids != sorted(set(ids)):
        fail("artifact stack-dependent rows are unsorted or duplicated")
    for row in dependent:
        if not row["source"] or row["use_anim"] == "NONE":
            fail(f"artifact stack-dependent row {row['id']} carries no derivation")
    shapes = facts["firework"]["shapes"]
    if not shapes:
        fail("artifact carries no firework explosion shape")
    ids = [row["id"] for row in shapes]
    if ids != sorted(set(ids)):
        fail("artifact firework shapes are unsorted or duplicated")
    names = [row["name"] for row in shapes]
    if len(set(names)) != len(names):
        fail("artifact firework shape names are duplicated")
    for row in shapes:
        if row["spawn"] == "ball":
            if row["radius"] <= 0 or row["steps"] < 1:
                fail(f"artifact firework ball shape {row['name']} is degenerate")
        elif row["spawn"] == "shape":
            if row["scale"] <= 0 or len(row["coords"]) < 2:
                fail(f"artifact firework shape outline {row['name']} is degenerate")
            if any(len(point) != 2 for point in row["coords"]):
                fail(f"artifact firework outline {row['name']} is not [[x, y]]")
        elif row["spawn"] != "burst":
            fail(f"artifact firework shape {row['name']} has an unknown spawn family")
    kinds = set()
    items = []
    for row in facts["item_color_providers"]:
        kinds.add(row["kind"])
        if row["kind"] not in ITEM_COLOR_MARKER_NOTES:
            fail(f"artifact item colour row {row['kind']} is not a known provider kind")
        if row["gate"] not in (None, 0, 1):
            fail(f"artifact item colour row {row['kind']} gates tintIndex {row['gate']}")
        if not re.fullmatch(r"#[0-9A-F]{8}", row["default"] or ""):
            fail(f"artifact item colour row {row['kind']} has a malformed default")
        if "highlight" in row and not re.fullmatch(r"#[0-9A-F]{8}", row["highlight"]):
            fail(f"artifact item colour row {row['kind']} has a malformed highlight")
        if not row["source"] or not row["items"]:
            fail(f"artifact item colour row {row['kind']} carries no items or derivation")
        items.extend(row["items"])
    if len(items) != len(set(items)):
        fail("artifact item colour rows name an item twice")
    for required in ("dyed", "potion", "map", "firework", "spawn_egg", "block_tint"):
        if required not in kinds:
            fail(f"artifact item colour providers miss the {required} registration")
    render = facts["block_render_types"]
    by_block = render["by_block"]
    # The schema's vocabulary first, so a hand edit is named for what it is.
    for name in (render["default"], render["leaves_rule"]["fancy"],
                 render["leaves_rule"]["fast"], *render["fluid_render_types"].values(),
                 *by_block):
        if name not in CHUNK_RENDER_LAYERS:
            fail(f"artifact block_render_types names {name}, which the reader cannot read")
    if render["leaves_rule"]["fancy"] == render["leaves_rule"]["fast"]:
        fail("artifact leaves rule answers the same pass for fancy and fast")
    for layer in CHUNK_RENDER_LAYERS:
        if layer == render["default"]:
            continue
        if not by_block.get(layer):
            fail(f"artifact block_render_types carries no {layer} block")
    if not render["fluid_render_types"]:
        fail("artifact block_render_types carries no fluid pass")
    if not render["leaves_blocks"]:
        fail("artifact block_render_types carries no LeavesBlock")
    listed = set()
    for layer, names in by_block.items():
        if names != sorted(set(names)):
            fail(f"artifact block_render_types.{layer} is unsorted or repeated")
        if listed & set(names):
            fail(f"artifact block_render_types.{layer} repeats another pass's block")
        listed |= set(names)
    for name in render["leaves_blocks"]:
        for layer, names in by_block.items():
            if name in names and layer != render["leaves_rule"]["fancy"]:
                fail(f"artifact LeavesBlock {name} is listed as {layer}")
    return facts


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--jar", type=Path, default=DEFAULT_JAR)
    parser.add_argument("--mappings", type=Path, default=DEFAULT_MAPPINGS)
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
        facts = build(args.jar, mappings)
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
                tmp.write_text(body)
                os.replace(tmp, path)
            print(f"wrote {ASSET.relative_to(ROOT)} and {PIN.relative_to(ROOT)}")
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
        print(f"vanilla_graphics_facts: {error}", file=sys.stderr)
        return 2
    except OSError as error:
        print(f"vanilla_graphics_facts: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
