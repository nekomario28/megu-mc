#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Bytecode-enumerated Vanilla 1.21.1 hook-override completeness gate.

The defect class this gate exists for is "a vanilla per-type hook exists and
Megu silently runs the base-class behaviour instead": `VillageSiege` never
ticking, a mob whose `finalizeSpawn` roll is missing so a newborn keeps the
default variant, `Sheep.getOffspringColor` collapsing to "copy the mother",
`SpawnPlacements.register` entries that never gate a natural spawn, a mob that
ignores `thunderHit`, a `Shearable`/`Bucketable` implementor that cannot be
sheared or bucketed. Every one of those compiles cleanly, keeps its unit tests
green and is invisible to a hand-maintained checklist.

Nothing in this file lists vanilla content. The audited set is *enumerated from
the pinned server jar* and pinned into ``assets/vanilla_hook_inventory_1211.json``:

* class hierarchy, interfaces and declared methods come from a pure-stdlib
  classfile parser (``zipfile`` + ``struct``) over ``server-1.21.1.jar``;
* names come from the official Mojang ``server.txt`` mappings;
* ``SpawnPlacements``' registrations are decoded from the ``<clinit>``
  bytecode (``getstatic`` args + ``invokedynamic`` predicate bootstrap), not
  copied from a table.

The manifest carries the jar/mappings SHA-1s, so verification runs fully
offline and re-extraction is reproducible.

``assets/*_1211*`` is untracked: the enumeration is derived from Mojang's jar, so
a clean-room checkout cannot carry it. The gate therefore degrades the way
``tools/vanilla_graphics_facts_gate.py`` does instead of being red on a tree that
cannot hold its input — artifact absent *and* pinned jar absent is a NOTICE, the
artifact absent while the pinned jar *is* present is a failure naming the command
that generates it.

Verify (default), offline, against the pinned manifest::

    tools/vanilla_mechanics_completeness_audit.py [--strict] [--json] [--report]

Re-extract the vanilla side from the pinned jar + mappings (rewrites the
``families``/provenance block, preserves the authored ``wiring`` block)::

    tools/vanilla_mechanics_completeness_audit.py --extract \
        --jar ~/.cache/mc-spine-audit/load/vanilla/versions/1.21.1/server-1.21.1.jar \
        --mappings ~/.cache/megu-work/mc121/server.txt

Every extracted entry must be classified in ``wiring``:

* ``wired`` — an explicit live production owner (``owner`` file + ``pattern``
  regex). The proof is searched in the file's *production* code only:
  comments, literals, ``#[cfg(test)]`` items and ``#[test]`` functions are
  masked first, so deleting the Rust that implements the hook turns the entry
  red instead of leaving a false green.
* ``known_gap`` — a tracked missing hook with a factual ``reason``. Each
  family carries a ``ceiling``; the gap count may not exceed it, so the first
  unrecorded regression fails, and implementing a gap makes it *stale*
  (``--fail-on-stale``/``--strict``) so the ceiling can be ratcheted down.

Exit: 0 pass, or the artifact and its pinned input are both absent (reported as
a NOTICE); 1 gate failure, or a missing artifact while the pinned jar is present;
2 invalid input (corrupt manifest, missing jar/mappings under ``--extract``).
"""

import argparse
import hashlib
import importlib.util
import json
import re
import struct
import sys
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
SOURCE_ROOTS = (
    "src",
    "core/src",
    "sim/src",
    "state-store/src",
    "server-net/src",
    "server-files/src",
    "redstone/src",
    "command/src",
)
MANIFEST_REL = "assets/vanilla_hook_inventory_1211.json"
SCHEMA = "megu-vanilla-hook-inventory/1"
MC_VERSION = "1.21.1"
EXTRACTOR_REL = "tools/vanilla_mechanics_completeness_audit.py"
MANIFEST_ABOUT = (
    "Vanilla 1.21.1 gameplay/mob/event hook inventory, enumerated from the pinned "
    "server jar + official Mojang mappings by "
    f"{EXTRACTOR_REL}. The 'families' block is generated; the 'wiring' and "
    "'ceilings' blocks are the Megu-side claims maintained by hand (each wired "
    "entry names a live src/ owner + proof pattern, each known_gap names a reason "
    "and counts against its family ceiling)."
)

DEFAULT_JAR = Path(
    "~/.cache/mc-spine-audit/load/vanilla/versions/1.21.1/server-1.21.1.jar"
).expanduser()
DEFAULT_MAPPINGS = Path("~/.cache/megu-work/mc121/server.txt").expanduser()

# ---------------------------------------------------------------------------
# The seven audited hook families. Each entry names the *vanilla* hook (an
# interface, or a base-class method of an overriding hierarchy). Which classes
# implement or override it is extracted from the jar; only the hook identity is
# declared here, because that is the question this gate asks.
# ---------------------------------------------------------------------------
HOOKS = {
    "custom_spawners": {
        "kind": "interface",
        "vanilla": "net.minecraft.world.level.CustomSpawner",
    },
    "spawn_placements": {
        "kind": "clinit_register",
        "vanilla": "net.minecraft.world.entity.SpawnPlacements",
        "method": "register",
    },
    "finalize_spawn": {
        "kind": "override",
        "vanilla": "net.minecraft.world.entity.Mob",
        "method": "finalizeSpawn",
    },
    "breed_offspring": {
        "kind": "override",
        "vanilla": "net.minecraft.world.entity.AgeableMob",
        "method": "getBreedOffspring",
    },
    "thunder_hit": {
        "kind": "override",
        "vanilla": "net.minecraft.world.entity.Entity",
        "method": "thunderHit",
    },
    "shearable": {
        "kind": "interface",
        "vanilla": "net.minecraft.world.entity.Shearable",
    },
    "bucketable": {
        "kind": "interface",
        "vanilla": "net.minecraft.world.entity.animal.Bucketable",
    },
}
FAMILIES = tuple(sorted(HOOKS))

WIRED, GAP = "wired", "known_gap"


class InputError(Exception):
    """Invalid input: exit 2 (the tree is not being judged)."""


# ---------------------------------------------------------------------------
# Classfile parser: enough of JVMS ch.4 to read the hierarchy, the declared
# method tables and one ``<clinit>`` bytecode stream. Pure stdlib on purpose;
# the alternative (javap) is a JDK dependency the CI image does not guarantee.
# ---------------------------------------------------------------------------

CP_UTF8, CP_INTEGER, CP_FLOAT, CP_LONG, CP_DOUBLE = 1, 3, 4, 5, 6
CP_CLASS, CP_STRING, CP_FIELDREF, CP_METHODREF, CP_IFACEREF = 7, 8, 9, 10, 11
CP_NAMEANDTYPE, CP_METHODHANDLE, CP_METHODTYPE, CP_INVOKEDYNAMIC = 12, 15, 16, 18

ACC_INTERFACE = 0x0200
ACC_ABSTRACT = 0x0400

# Operand widths for the operand-carrying opcodes (JVMS ch.6). Everything not
# listed takes no operand. tableswitch/lookupswitch/wide are handled directly
# because their length is data dependent.
OPERAND = {
    0x10: 1, 0x11: 2, 0x12: 1, 0x13: 2, 0x14: 2,
    0x15: 1, 0x16: 1, 0x17: 1, 0x18: 1, 0x19: 1,
    0x36: 1, 0x37: 1, 0x38: 1, 0x39: 1, 0x3A: 1,
    0x84: 2, 0xA9: 1,
    0xB2: 2, 0xB3: 2, 0xB4: 2, 0xB5: 2,
    0xB6: 2, 0xB7: 2, 0xB8: 2, 0xB9: 4, 0xBA: 4,
    0xBB: 2, 0xBC: 1, 0xBD: 2, 0xC0: 2, 0xC1: 2,
    0xC5: 3, 0xC6: 2, 0xC7: 2, 0xC8: 4, 0xC9: 4,
}
OPERAND.update({opcode: 2 for opcode in range(0x99, 0xA9)})

OP_GETSTATIC, OP_PUTSTATIC, OP_INVOKESTATIC, OP_INVOKEDYNAMIC = 0xB2, 0xB3, 0xB8, 0xBA
OP_LDC, OP_LDC_W = 0x12, 0x13


class Reader:
    __slots__ = ("data", "pos")

    def __init__(self, data):
        self.data = data
        self.pos = 0

    def u1(self):
        value = self.data[self.pos]
        self.pos += 1
        return value

    def u2(self):
        value = struct.unpack_from(">H", self.data, self.pos)[0]
        self.pos += 2
        return value

    def u4(self):
        value = struct.unpack_from(">I", self.data, self.pos)[0]
        self.pos += 4
        return value

    def take(self, size):
        value = self.data[self.pos:self.pos + size]
        self.pos += size
        return value

    def skip(self, size):
        self.pos += size


def _parse_constant_pool(reader):
    count = reader.u2()
    pool = [None] * count
    index = 1
    while index < count:
        tag = reader.u1()
        if tag == CP_UTF8:
            pool[index] = (tag, reader.take(reader.u2()).decode("utf-8", "replace"))
        elif tag in (CP_INTEGER, CP_FLOAT):
            pool[index] = (tag, reader.u4())
        elif tag in (CP_LONG, CP_DOUBLE):
            pool[index] = (tag, reader.take(8))
            index += 1
        elif tag in (CP_CLASS, CP_STRING, CP_METHODTYPE):
            pool[index] = (tag, reader.u2())
        elif tag in (CP_FIELDREF, CP_METHODREF, CP_IFACEREF, CP_NAMEANDTYPE,
                     CP_INVOKEDYNAMIC):
            pool[index] = (tag, (reader.u2(), reader.u2()))
        elif tag == CP_METHODHANDLE:
            pool[index] = (tag, (reader.u1(), reader.u2()))
        else:
            raise InputError(f"classfile: unsupported constant-pool tag {tag}")
        index += 1
    return pool


def _utf(pool, index):
    entry = pool[index]
    if entry is None or entry[0] != CP_UTF8:
        raise InputError(f"classfile: constant #{index} is not a UTF-8 entry")
    return entry[1]


def _member_ref(pool, index):
    """``(owner, name, descriptor)`` for a Fieldref/Methodref/InterfaceMethodref."""
    payload = pool[index][1]
    class_index, nat_index = payload
    owner = _utf(pool, pool[class_index][1])
    name_index, descriptor_index = pool[nat_index][1]
    return owner, _utf(pool, name_index), _utf(pool, descriptor_index)


def _attributes(reader):
    attributes = {}
    for _ in range(reader.u2()):
        name_index = reader.u2()
        attributes.setdefault(name_index, []).append(reader.take(reader.u4()))
    return attributes


class ClassFile:
    """One parsed class: hierarchy, declared methods and optional bodies."""

    __slots__ = ("bootstrap", "flags", "interfaces", "internal", "methods",
                 "pool", "super")

    def __init__(self, data):
        reader = Reader(data)
        if reader.u4() != 0xCAFEBABE:
            raise InputError("classfile: bad magic")
        reader.u2()
        reader.u2()
        self.pool = _parse_constant_pool(reader)
        self.flags = reader.u2()
        self.internal = self._class_name(reader.u2())
        self.super = self._class_name(reader.u2())
        self.interfaces = [self._class_name(reader.u2())
                           for _ in range(reader.u2())]
        for _ in range(reader.u2()):
            reader.u2()
            reader.u2()
            reader.u2()
            _attributes(reader)
        self.methods = []
        for _ in range(reader.u2()):
            reader.u2()
            name = _utf(self.pool, reader.u2())
            descriptor = _utf(self.pool, reader.u2())
            self.methods.append((name, descriptor))
            _attributes(reader)
        attributes = _attributes(reader)
        self.bootstrap = self._bootstrap_methods(attributes)

    def _class_name(self, index):
        if not index:
            return None
        return _utf(self.pool, self.pool[index][1])

    def _bootstrap_methods(self, attributes):
        for key, values in attributes.items():
            if _utf(self.pool, key) != "BootstrapMethods":
                continue
            reader = Reader(values[0])
            methods = []
            for _ in range(reader.u2()):
                handle = reader.u2()
                args = [reader.u2() for _ in range(reader.u2())]
                methods.append((handle, args))
            return methods
        return []

    def read_from(self, data):
        """Parse only the method bodies + bootstrap table (second cheap pass)."""
        reader = Reader(data)
        reader.skip(8)
        pool = _parse_constant_pool(reader)
        flags = reader.u2()
        reader.u2()
        reader.u2()
        for _ in range(reader.u2()):
            reader.u2()
        for _ in range(reader.u2()):
            reader.u2()
            reader.u2()
            reader.u2()
            _attributes(reader)
        methods = []
        for _ in range(reader.u2()):
            reader.u2()
            name = _utf(pool, reader.u2())
            descriptor = _utf(pool, reader.u2())
            attributes = _attributes(reader)
            bodies = {}
            for key, values in attributes.items():
                if _utf(pool, key) != "Code":
                    continue
                code_reader = Reader(values[0])
                code_reader.u2()
                code_reader.u2()
                bodies["code"] = code_reader.take(code_reader.u4())
            methods.append((name, descriptor, bodies))
        attributes = _attributes(reader)
        self.flags = flags
        self.methods = methods
        self.bootstrap = self._bootstrap_methods(attributes)
        return self

    @property
    def abstract(self):
        return bool(self.flags & ACC_ABSTRACT)

    @property
    def interface(self):
        return bool(self.flags & ACC_INTERFACE)


def decode_bytecode(pool, code):
    """``[(offset, opcode, (tag, payload))]``; constant operand refs only."""
    instructions = []
    position = 0
    size = len(code)
    while position < size:
        opcode = code[position]
        if opcode == 0xAA:  # tableswitch
            base = (position + 4) & ~3
            low, high = struct.unpack_from(">ii", code, base + 4)
            position = base + 12 + 4 * (high - low + 1)
            instructions.append((position, opcode, None))
            continue
        if opcode == 0xAB:  # lookupswitch
            base = (position + 4) & ~3
            pairs = struct.unpack_from(">i", code, base + 4)[0]
            position = base + 8 + 8 * pairs
            instructions.append((position, opcode, None))
            continue
        if opcode == 0xC4:  # wide
            position += 4 if code[position + 1] == 0x84 else 2
            instructions.append((position, opcode, None))
            continue
        operand = OPERAND.get(opcode, 0)
        reference = None
        if opcode in (OP_GETSTATIC, OP_PUTSTATIC, 0xB4, 0xB5, 0xB6, 0xB7,
                      OP_INVOKESTATIC, 0xB9, OP_INVOKEDYNAMIC, OP_LDC_W,
                      0x13, 0xBB, 0xBD, 0xC0, 0xC1):
            index = struct.unpack_from(">H", code, position + 1)[0]
            reference = (index, pool[index])
        elif opcode == OP_LDC:
            index = code[position + 1]
            reference = (index, pool[index])
        instructions.append((position, opcode, reference))
        position += 1 + operand
    return instructions


# ---------------------------------------------------------------------------
# Mojang mappings (``server.txt``): ``named.Class -> obf:`` followed by member
# lines ``    <type> <NAME> -> <obf>`` / ``    <ret> <name>(<args>) -> <obf>``.
# ---------------------------------------------------------------------------

PRIMITIVE_DESCRIPTORS = {
    "void": "V", "boolean": "Z", "byte": "B", "char": "C", "short": "S",
    "int": "I", "long": "J", "float": "F", "double": "D",
}


class Mappings:
    """Obfuscated <-> named tables, descriptor-keyed where overloading exists.

    Obfuscated method names are reused for unrelated methods inside one class
    (`Sheep`: `shear`, `readyForShearing` and `getOffspringColor` are all `a`),
    so a method is only identified by ``(obf name, obf descriptor)``.
    """

    def __init__(self, path):
        self.named = {}      # obf internal name -> named dotted name
        self.methods = {}    # obf class -> {(obf method, descriptor) -> named}
        self.fields = {}     # obf class -> {obf field -> named field}
        try:
            lines = Path(path).read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as exc:
            raise InputError(f"mappings: cannot read {path}: {exc.strerror}") from exc
        for line in lines:
            if not line or line.startswith(("#", "    ")) or " -> " not in line:
                continue
            named, obf = line.split(" -> ", 1)
            self.named[obf.strip().rstrip(":")] = named.strip()
        if not self.named:
            raise InputError(f"mappings: {path} holds no class mappings")
        self.obf = {named: obf for obf, named in self.named.items()}
        current = None
        for line in lines:
            if not line.strip() or line.startswith("#"):
                continue
            if not line.startswith("    "):
                if " -> " in line:
                    current = line.split(" -> ", 1)[1].strip().rstrip(":")
                continue
            if current is None or "->" not in line:
                continue
            left, right = line.strip().rsplit("->", 1)
            left, right = left.strip(), right.strip()
            if "(" in left:
                head, tail = left.split("(", 1)
                parts = head.rsplit(" ", 1)
                if len(parts) != 2:
                    continue
                returns, name = parts[0], parts[1].split(":")[-1]
                params = [item for item in tail.rstrip(")").split(",") if item]
                descriptor = self._descriptor(returns, params)
                self.methods.setdefault(current, {})[(right, descriptor)] = name
                continue
            parts = left.rsplit(" ", 1)
            if len(parts) == 2:
                self.fields.setdefault(current, {})[right] = parts[1]

    def _descriptor(self, returns, params):
        return "(" + "".join(self._type(item) for item in params) + ")" \
            + self._type(returns)

    def _type(self, named):
        # Method lines carry a `firstLine:lastLine:` source-range prefix on each
        # type (`1:2:void`, `L92:105:int;` once converted), never part of a type.
        named = re.sub(r"^\d+:\d+:", "", named)
        if named.endswith("[]"):
            return "[" + self._type(named[:-2])
        if named in PRIMITIVE_DESCRIPTORS:
            return PRIMITIVE_DESCRIPTORS[named]
        internal = self.obf.get(named, named.replace(".", "/"))
        return "L" + internal + ";"

    def dotted(self, internal):
        return self.named.get(internal, internal.replace("/", "."))

    def method_name(self, internal, obf_method, descriptor):
        return self.methods.get(internal, {}).get((obf_method, descriptor),
                                                  obf_method)

    def field_name(self, internal, obf_field):
        return self.fields.get(internal, {}).get(obf_field, obf_field)

    def require(self, named):
        internal = self.obf.get(named)
        if internal is None:
            raise InputError(f"mappings: {named} is not in the mappings file")
        return internal


class VanillaJar:
    """The pinned server jar plus its mappings."""

    def __init__(self, jar_path, mappings_path):
        self.path = Path(jar_path)
        try:
            self.archive = zipfile.ZipFile(self.path)
        except OSError as exc:
            raise InputError(f"jar: cannot open {jar_path}: {exc.strerror}") from exc
        except zipfile.BadZipFile:
            raise InputError(f"jar: {jar_path} is not a zip archive") from None
        self.mappings = Mappings(Path(mappings_path))
        self._classes = {}

    @property
    def sha1(self):
        digest = hashlib.sha1()
        with self.path.open("rb") as handle:
            for block in iter(lambda: handle.read(1 << 20), b""):
                digest.update(block)
        return digest.hexdigest()

    def class_names(self):
        return [name[:-len(".class")] for name in self.archive.namelist()
                if name.endswith(".class")]

    def load(self, internal, bodies=False):
        key = (internal, bodies)
        if key in self._classes:
            return self._classes[key]
        try:
            data = self.archive.read(internal + ".class")
        except KeyError:
            raise InputError(f"jar: {internal}.class is missing") from None
        parsed = ClassFile(data)
        if bodies:
            parsed.read_from(data)
        self._classes[key] = parsed
        return parsed

    def index(self):
        """``{internal: (super, interfaces, flags, [(obf method, descriptor)])}``."""
        if "_index" in self.__dict__:
            return self._index
        table = {}
        for name in self.class_names():
            parsed = ClassFile(self.archive.read(name + ".class"))
            table[name] = (parsed.super, tuple(parsed.interfaces), parsed.flags,
                           parsed.methods)
        self._index = table
        return table

    def ancestry(self, internal):
        """Every superclass/interface internal name reachable from ``internal``."""
        index = self.index()
        seen = set()
        pending = [internal]
        while pending:
            current = pending.pop()
            entry = index.get(current)
            if not entry:
                continue
            parents = ([entry[0]] if entry[0] else []) + list(entry[1])
            for parent in parents:
                if parent in seen:
                    continue
                seen.add(parent)
                pending.append(parent)
        return seen

    def body(self, parsed, obf_name):
        """The ``Code`` bytes of the first method with ``obf_name``."""
        for name, _, bodies in parsed.methods:
            if name == obf_name:
                return bodies.get("code")
        return None


def _entry(jar, internal, entity_by_class):
    """One hook entry: the entity id Megu keys on, plus the vanilla class."""
    vanilla_class = jar.mappings.dotted(internal)
    entity = entity_by_class.get(vanilla_class)
    return {
        "id": f"minecraft:{entity}" if entity else vanilla_class,
        "class": vanilla_class,
    }


def _override_entries(jar, hook, entity_by_class):
    """Concrete subclasses of ``hook.vanilla`` declaring ``hook.method``."""
    owner = jar.mappings.require(hook["vanilla"])
    wanted = hook["method"]
    entries = []
    for internal, (_, _, flags, methods) in jar.index().items():
        if flags & (ACC_ABSTRACT | ACC_INTERFACE):
            continue
        if wanted not in [jar.mappings.method_name(internal, name, descriptor)
                          for name, descriptor in methods]:
            continue
        if owner not in jar.ancestry(internal):
            continue
        entries.append(_entry(jar, internal, entity_by_class))
    return entries


def _interface_entries(jar, hook, entity_by_class):
    """Every class implementing the hook interface, transitively."""
    owner = jar.mappings.require(hook["vanilla"])
    entries = []
    for internal in jar.index():
        if internal == owner:
            continue
        if owner in jar.ancestry(internal):
            entries.append(_entry(jar, internal, entity_by_class))
    return entries


def _entity_type_registry(jar):
    """``{EntityType field: id, by_class: {mob class: id}}`` from ``<clinit>``.

    Each ``EntityType`` field is assigned by ``register("<id>", Builder.of(X::new,
    ...))``, so the block between two ``putstatic``s holds both the registry id
    (a string literal) and the mob class (the constructor the factory handle
    names). Reading both out of the bytecode is what makes the entity-id and
    class-to-id pairing data instead of a name convention (`MushroomCow` ->
    ``mooshroom`` is exactly the pairing a snake_case derivation gets wrong).
    """
    internal = jar.mappings.require("net.minecraft.world.entity.EntityType")
    parsed = jar.load(internal, bodies=True)
    code = jar.body(parsed, "<clinit>")
    if code is None:
        raise InputError("EntityType: no <clinit> bytecode")
    by_field = {}
    by_class = {}
    pending_string = None
    pending_class = None
    for _, opcode, reference in decode_bytecode(parsed.pool, code):
        if reference is None:
            continue
        index, entry = reference
        if entry[0] == CP_STRING:
            pending_string = _utf(parsed.pool, entry[1])
            continue
        if opcode == OP_INVOKEDYNAMIC:
            implementation = _bootstrap_implementation(parsed, entry[1][0])
            if implementation is not None:
                owner, name, _ = _member_ref(parsed.pool, implementation)
                if name == "<init>":
                    pending_class = owner
            continue
        if opcode != OP_PUTSTATIC or entry[0] != CP_FIELDREF:
            continue
        owner, field, _ = _member_ref(parsed.pool, index)
        if owner != internal:
            continue
        if pending_string is not None:
            field_name = jar.mappings.field_name(internal, field)
            by_field[field_name] = pending_string
            if pending_class is not None:
                by_class[jar.mappings.dotted(pending_class)] = pending_string
        pending_string = None
        pending_class = None
    if not by_field:
        raise InputError("EntityType.<clinit>: no registrations decoded")
    return by_field, by_class


def _bootstrap_implementation(parsed, bootstrap_index):
    """The implementation handle's constant-pool index for one ``invokedynamic``.

    ``LambdaMetafactory``/``StringConcatFactory`` bootstrap arguments are
    ``(samMethodType, implMethod, instantiatedMethodType)``: the second handle is
    the lambda body or the constructor the factory names, which is the fact this
    gate needs (the bootstrap handle itself is only the metafactory).
    """
    if bootstrap_index >= len(parsed.bootstrap):
        return None
    _, arguments = parsed.bootstrap[bootstrap_index]
    for argument in arguments:
        entry = parsed.pool[argument]
        if entry is None or entry[0] != CP_METHODHANDLE:
            continue
        index = entry[1][1]
        target = parsed.pool[index]
        if target is not None and target[0] in (CP_METHODREF, CP_IFACEREF):
            return index
    return None


def _predicate_owner(jar, parsed, bootstrap_index):
    """The class a ``SpawnPlacements`` predicate lambda delegates to."""
    if bootstrap_index >= len(parsed.bootstrap):
        return None
    implementation = _bootstrap_implementation(parsed, bootstrap_index)
    if implementation is None:
        return None
    owner, obf_name, descriptor = _member_ref(parsed.pool, implementation)
    name = jar.mappings.method_name(owner, obf_name, descriptor)
    if not name.startswith("lambda$"):
        return jar.mappings.dotted(owner)
    # A synthetic lambda: name the class its body delegates to, which is the
    # vanilla owner of the predicate (`Animal`, `Monster`, ...). A lambda that
    # only closes over its own class keeps the SpawnPlacements identity.
    body = jar.body(parsed, obf_name)
    if body is None:
        return jar.mappings.dotted(owner)
    for _, _, reference in decode_bytecode(parsed.pool, body):
        if reference is None:
            continue
        _, entry = reference
        if entry[0] in (CP_METHODREF, CP_IFACEREF, CP_FIELDREF):
            target_owner, _, _ = _member_ref(parsed.pool, reference[0])
            if target_owner != owner:
                return jar.mappings.dotted(target_owner)
    return f"{jar.mappings.dotted(owner)}#{name}"


def _spawn_placement_entries(jar, hook, entity_class):
    """``SpawnPlacements.register(...)`` calls decoded from ``<clinit>``."""
    internal = jar.mappings.require(hook["vanilla"])
    register = hook["method"]
    parsed = jar.load(internal, bodies=True)
    code = jar.body(parsed, "<clinit>")
    if code is None:
        raise InputError("SpawnPlacements: no <clinit> bytecode")
    entity_fields, _ = _entity_type_registry(jar)
    pending = []
    entries = []
    for _, opcode, reference in decode_bytecode(parsed.pool, code):
        if reference is None:
            continue
        index, entry = reference
        if opcode == OP_GETSTATIC and entry[0] == CP_FIELDREF:
            owner, field, _ = _member_ref(parsed.pool, index)
            pending.append(("field", owner, field))
            continue
        if opcode == OP_INVOKEDYNAMIC:
            pending.append(("indy", entry[1][0], None))
            continue
        if opcode != OP_INVOKESTATIC or entry[0] != CP_METHODREF:
            continue
        owner, name, descriptor = _member_ref(parsed.pool, index)
        if owner != internal or jar.mappings.method_name(internal, name,
                                                         descriptor) != register:
            pending.clear()
            continue
        arguments = [item for item in pending if item[0] != "indy"
                     or len(item) == 3][-4:]
        entity = placement = heightmap = predicate = None
        for kind, first, second in arguments:
            if kind == "indy":
                predicate = _predicate_owner(jar, parsed, first)
                continue
            mapped = jar.mappings.dotted(first)
            if mapped == "net.minecraft.world.entity.EntityType":
                field = jar.mappings.field_name(first, second)
                entity = entity_fields.get(field, field.lower())
            elif mapped == "net.minecraft.world.entity.SpawnPlacementTypes":
                placement = jar.mappings.field_name(first, second)
            elif mapped == "net.minecraft.world.level.levelgen.Heightmap$Types":
                heightmap = jar.mappings.field_name(first, second)
        if entity is None:
            raise InputError(f"SpawnPlacements.register: could not decode {descriptor}")
        entries.append({
            "id": f"minecraft:{entity}",
            "class": entity_class.get(f"minecraft:{entity}", ""),
            "placement": placement,
            "heightmap": heightmap,
            "predicate": predicate,
        })
        pending.clear()
    if not entries:
        raise InputError("SpawnPlacements.<clinit>: no register calls decoded")
    return sorted(entries, key=lambda item: item["id"])


def extract_inventory(jar_path, mappings_path):
    """The seven hook families as sorted entry lists (vanilla facts only)."""
    jar = VanillaJar(jar_path, mappings_path)
    _, entity_by_class = _entity_type_registry(jar)
    entity_class = {f"minecraft:{entity}": vanilla_class
                    for vanilla_class, entity in entity_by_class.items()}
    families = {}
    for family in FAMILIES:
        hook = HOOKS[family]
        if hook["kind"] == "interface":
            entries = _interface_entries(jar, hook, entity_by_class)
        elif hook["kind"] == "override":
            entries = _override_entries(jar, hook, entity_by_class)
        else:
            entries = _spawn_placement_entries(jar, hook, entity_class)
        entries.sort(key=lambda item: item["id"])
        if not entries:
            raise InputError(f"{family}: extracted no entries from the jar")
        families[family] = entries
    return families, jar


# ---------------------------------------------------------------------------
# Rust production code (test-only code must never satisfy a hook).
# ---------------------------------------------------------------------------

def _guard_module():
    path = REPO_ROOT / "tools" / "hardcode_guard_audit.py"
    spec = importlib.util.spec_from_file_location("megu_hardcode_guard_audit", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


CFG_ATTRIBUTE = re.compile(r"#\s*\[\s*cfg\s*\(")
TEST_CONDITION = re.compile(r"\btest\b")


def _balanced(code, start, opening, closing):
    depth = 0
    for position in range(start, len(code)):
        if code[position] == opening:
            depth += 1
        elif code[position] == closing:
            depth -= 1
            if depth == 0:
                return position + 1
    return len(code)


def _mask(code, start, end):
    for index in range(start, min(end, len(code))):
        if code[index] != "\n":
            code[index] = " "


def production_code(text, guard):
    """Source with comments, literals, ``#[cfg(test)]`` items and tests masked.

    ``hardcode_guard_audit.production`` already removes test modules and
    ``#[test]`` functions; a ``#[cfg(test)]``-attributed item of any other kind
    (the shape a helper takes) survives it, so it is masked here. Offsets and
    newlines are preserved either way, so a proof regex can never match text
    that only exists in a test.
    """
    visible, _ = guard.production(text)
    code = list(visible)
    position = 0
    while position < len(code):
        match = CFG_ATTRIBUTE.search("".join(code), position)
        if match is None:
            break
        open_bracket = code.index("[", match.start())
        close_bracket = _balanced(code, open_bracket, "[", "]")
        condition = "".join(code[open_bracket:close_bracket])
        if not TEST_CONDITION.search(condition):
            position = close_bracket
            continue
        item_start = close_bracket
        while True:
            while item_start < len(code) and code[item_start].isspace():
                item_start += 1
            if item_start < len(code) and code[item_start] == "#":
                bracket = code.index("[", item_start)
                item_start = _balanced(code, bracket, "[", "]")
                continue
            break
        depth = 0
        item_end = len(code)
        for index in range(item_start, len(code)):
            char = code[index]
            if char in "([":
                depth += 1
            elif char in ")]":
                depth -= 1
            elif depth == 0 and char == "{":
                item_end = _balanced(code, index, "{", "}")
                break
            elif depth == 0 and char == ";":
                item_end = index + 1
                break
        _mask(code, match.start(), item_end)
        position = item_end
    return "".join(code)


class Sources:
    """Live production source text across workspace crates, keyed by repo-relative path."""

    def __init__(self, root, guard):
        self.root = Path(root)
        self.code = {}
        for relative in SOURCE_ROOTS:
            base = self.root / relative
            if not base.is_dir():
                continue
            for path in sorted(base.rglob("*.rs")):
                try:
                    raw = path.read_text(encoding="utf-8", errors="replace")
                except OSError:
                    continue
                self.code[path.relative_to(self.root).as_posix()] = \
                    production_code(raw, guard)

    def contains(self, owner, pattern, within=None):
        """Search ``pattern`` in ``owner``'s production text.

        ``within`` scopes the search to one function body, which is what makes a
        proof like ``"sheep" =>`` mean *the roll arm* rather than an arm of any
        other ``match`` in the same file. A ``within`` function that no longer
        exists is a proof failure, never a pass.
        """
        text = self.code.get(owner, "")
        if within is not None:
            body = self.function(owner, within)
            if body is None:
                return None
            text = body
        return re.search(pattern, text)

    def function(self, owner, name):
        """The masked body of ``fn name`` in ``owner``, or ``None``."""
        text = self.code.get(owner, "")
        head = re.search(rf"\bfn\s+{re.escape(name)}\s*[<(]", text)
        while head is not None:
            brace = text.find("{", head.end())
            if brace < 0:
                return None
            return text[brace:_balanced(text, brace, "{", "}")]
        return None


# ---------------------------------------------------------------------------
# Manifest verification.
# ---------------------------------------------------------------------------

class Report:
    def __init__(self):
        self.problems = []      # hard failures
        self.stale = []         # ratchet-down candidates
        self.rows = []          # (family, wired, total, gap ids)
        self.gaps = {}          # family -> [(id, reason)]

    def fail(self, message):
        self.problems.append(message)

    def covered(self):
        return sum(row[1] for row in self.rows)

    def total(self):
        return sum(row[2] for row in self.rows)


def load_manifest(path):
    try:
        raw = Path(path).read_text(encoding="utf-8")
    except OSError as exc:
        raise InputError(f"manifest: cannot read {path}: {exc.strerror}") from exc
    try:
        manifest = json.loads(raw)
    except ValueError as exc:
        raise InputError(f"manifest: {path} is not valid JSON: {exc}") from exc
    if not isinstance(manifest, dict):
        raise InputError(f"manifest: {path} is not a JSON object")
    return manifest


def check_provenance(manifest, path):
    problems = []
    if manifest.get("schema") != SCHEMA:
        problems.append(f"{path}: schema is {manifest.get('schema')!r}, expected {SCHEMA!r}")
    if manifest.get("mc_version") != MC_VERSION:
        problems.append(f"{path}: mc_version is {manifest.get('mc_version')!r}, "
                        f"expected {MC_VERSION!r}")
    for key in ("server_jar_sha1", "mappings_sha1"):
        value = manifest.get(key)
        if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{40}", value):
            problems.append(f"{path}: {key} is not a SHA-1 digest")
    if manifest.get("extractor") != EXTRACTOR_REL:
        problems.append(f"{path}: extractor is {manifest.get('extractor')!r}, "
                        f"expected {EXTRACTOR_REL!r}")
    return problems


def _family_entries(manifest, family):
    families = manifest.get("families")
    if not isinstance(families, dict):
        return None
    entries = families.get(family)
    if not isinstance(entries, list):
        return None
    ids = []
    for entry in entries:
        if not isinstance(entry, dict) or not isinstance(entry.get("id"), str):
            return None
        ids.append(entry["id"])
    return ids


def verify(manifest, manifest_path, root, fail_on_stale):
    report = Report()
    for problem in check_provenance(manifest, manifest_path):
        report.fail(problem)
    wiring = manifest.get("wiring")
    if not isinstance(wiring, dict):
        report.fail(f"{manifest_path}: no 'wiring' block; every entry must be classified")
        return report
    ceilings = manifest.get("ceilings")
    if not isinstance(ceilings, dict):
        report.fail(f"{manifest_path}: no 'ceilings' block; gap counts cannot ratchet")
        ceilings = {}
    guard = _guard_module()
    sources = Sources(root, guard)
    for family in FAMILIES:
        ids = _family_entries(manifest, family)
        if ids is None:
            report.fail(f"{manifest_path}: family {family!r} is missing or malformed")
            continue
        if not ids:
            report.fail(f"{manifest_path}: family {family!r} is empty")
            continue
        if len(set(ids)) != len(ids):
            duplicates = sorted({name for name in ids if ids.count(name) > 1})
            report.fail(f"{manifest_path}: family {family!r} repeats {duplicates[:5]}")
        records = wiring.get(family)
        if not isinstance(records, dict):
            records = {}
        wired = 0
        gaps = []
        for entry in ids:
            record = records.get(entry)
            if not isinstance(record, dict):
                report.fail(f"{family}: {entry} is in the vanilla inventory but has "
                            f"no wiring record (untracked hook)")
                continue
            status = record.get("status")
            owner = record.get("owner")
            pattern = record.get("pattern")
            reason = record.get("reason")
            within = record.get("within")
            if status == WIRED:
                if not isinstance(owner, str) or not isinstance(pattern, str):
                    report.fail(f"{family}: {entry} claims wired with no owner+pattern")
                    continue
                if owner not in sources.code:
                    report.fail(f"{family}: {entry} wired owner {owner} is not a live "
                                f"src/ file (proof cannot exist)")
                    continue
                if within is not None and not isinstance(within, str):
                    report.fail(f"{family}: {entry} has a non-string 'within' scope")
                    continue
                try:
                    matched = sources.contains(owner, pattern, within)
                except re.error as exc:
                    report.fail(f"{family}: {entry} wired proof pattern {pattern!r} is "
                                f"not a valid regex: {exc}")
                    continue
                if not matched:
                    scope = f" in fn {within}" if within else ""
                    report.fail(f"{family}: {entry} wired proof {owner} /{pattern}/"
                                f"{scope} no longer matches production code")
                    continue
                wired += 1
                continue
            if status != GAP:
                report.fail(f"{family}: {entry} has status {status!r}, expected "
                            f"{WIRED!r} or {GAP!r}")
                continue
            if not isinstance(reason, str) or not reason.strip():
                report.fail(f"{family}: {entry} is a known_gap with no reason")
                continue
            gaps.append((entry, reason))
            if isinstance(owner, str) and isinstance(pattern, str) and owner in sources.code:
                try:
                    stale = sources.contains(owner, pattern, within)
                except re.error:
                    stale = None
                if stale:
                    report.stale.append(
                        f"{family}: {entry} is recorded as a known_gap but "
                        f"{owner} /{pattern}/ is live")
        ceiling = ceilings.get(family)
        if not isinstance(ceiling, int) or ceiling < 0:
            report.fail(f"{family}: no integer ceiling for the gap count")
        elif len(gaps) > ceiling:
            report.fail(f"{family}: {len(gaps)} known gaps exceed the ceiling of "
                        f"{ceiling}: new gap(s) "
                        f"{[entry for entry, _ in gaps][ceiling:][:5]}")
        extra = sorted(set(records) - set(ids))
        if extra:
            report.fail(f"{family}: wiring records {extra[:5]} are not in the vanilla "
                        f"inventory (stale record)")
        report.rows.append((family, wired, len(ids), [entry for entry, _ in gaps]))
        report.gaps[family] = gaps
    if report.stale and fail_on_stale:
        for message in report.stale:
            report.fail(message + " (ratchet the ceiling down)")
    return report


def format_table(report, manifest):
    lines = [
        (f"Vanilla {manifest.get('mc_version')} hook completeness "
         f"(server jar sha1 {str(manifest.get('server_jar_sha1'))[:12]}, "
         f"mappings {str(manifest.get('mappings_sha1'))[:12]})"),
        f"{'family':22} {'wired/total':>11}  {'pct':>4}  gaps",
    ]
    for family, wired, total, gaps in report.rows:
        percent = 0.0 if not total else 100.0 * wired / total
        shown = ", ".join(gaps[:4]) + (", ..." if len(gaps) > 4 else "")
        lines.append(f"{family:22} {wired:>5}/{total:<5}  {percent:5.1f}%  {shown}")
    lines.append(f"{'TOTAL':22} {report.covered():>5}/{report.total():<5}  "
                 f"{0.0 if not report.total() else 100.0 * report.covered() / report.total():5.1f}%  "
                 f"{sum(len(value) for value in report.gaps.values())} gaps")
    return "\n".join(lines)


def format_census(report):
    lines = []
    for family, _, _, _ in report.rows:
        gaps = report.gaps.get(family, [])
        lines.append(f"\n{family} ({len(gaps)} gap{'s' if len(gaps) != 1 else ''})")
        if not gaps:
            lines.append("  (none)")
            continue
        for entry, reason in gaps:
            lines.append(f"  - {entry}: {reason}")
    return "\n".join(lines)


def missing_artifact(jar, mappings, manifest_path):
    """The absent-artifact verdict: NOTICE when the input is absent too.

    The inventory is a local artifact (``assets/*_1211*`` is untracked because it
    is derived from Mojang's jar). A tree that cannot hold the input must not be
    red, but a machine that *has* the pinned jar and still measures nothing is a
    preparation failure, not a pass.
    """
    command = f"python3 {EXTRACTOR_REL} --extract"
    if Path(jar).is_file() and Path(mappings).is_file():
        print(f"vanilla_hook_inventory: FAIL {manifest_path} is missing while the "
              f"pinned server jar and mappings are present; generate it with "
              f"`{command}`", file=sys.stderr)
        return 1
    print(f"vanilla_hook_inventory: NOTICE {manifest_path} is a local artifact and the "
          f"pinned server jar/mappings are not on this checkout, so the vanilla hook "
          f"inventory cannot be judged here; generate it with `{command}` on a machine "
          f"that has the jar")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=str(REPO_ROOT),
                        help="repository root to audit (hermetic fixtures)")
    parser.add_argument("--manifest", default=None,
                        help=f"hook inventory manifest (default {MANIFEST_REL})")
    parser.add_argument("--strict", action="store_true",
                        help="also fail on stale known_gap records")
    parser.add_argument("--fail-on-stale", action="store_true",
                        help="fail when a known_gap already has live wiring")
    parser.add_argument("--json", action="store_true", help="machine-readable summary")
    parser.add_argument("--report", action="store_true",
                        help="print the full per-entry gap census")
    parser.add_argument("--extract", action="store_true",
                        help="re-extract the vanilla inventory from the pinned jar")
    parser.add_argument("--jar", default=str(DEFAULT_JAR), help="pinned server jar")
    parser.add_argument("--mappings", default=str(DEFAULT_MAPPINGS),
                        help="official Mojang server.txt mappings")
    arguments = parser.parse_args(argv)
    root = Path(arguments.root)
    manifest_path = (Path(arguments.manifest) if arguments.manifest
                     else root / MANIFEST_REL)

    if arguments.extract:
        try:
            families, jar = extract_inventory(arguments.jar, arguments.mappings)
        except InputError as exc:
            print(f"vanilla_hook_inventory: {exc}", file=sys.stderr)
            return 2
        previous = {}
        if manifest_path.exists():
            try:
                previous = load_manifest(manifest_path)
            except InputError as exc:
                print(f"vanilla_hook_inventory: {exc}", file=sys.stderr)
                return 2
        counts = {family: len(entries) for family, entries in families.items()}
        manifest = {
            "schema": SCHEMA,
            "mc_version": MC_VERSION,
            "server_jar_sha1": jar.sha1,
            "mappings_sha1": _sha1(Path(arguments.mappings)),
            "extractor": EXTRACTOR_REL,
            "about": previous.get("about", MANIFEST_ABOUT),
            "families": families,
            "wiring": previous.get("wiring", {}),
            "ceilings": previous.get("ceilings", {}),
        }
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n",
                                 encoding="utf-8")
        print(f"wrote {manifest_path}")
        for family in FAMILIES:
            print(f"  {family:22} {counts[family]:3} entries")
        untracked = [f"{family}: {entry['id']}" for family in FAMILIES
                     for entry in families[family]
                     if entry["id"] not in manifest["wiring"].get(family, {})]
        if untracked:
            print(f"untracked (need a wiring record): {len(untracked)}", file=sys.stderr)
            for line in untracked:
                print(f"  {line}", file=sys.stderr)
        return 0

    if not manifest_path.is_file():
        return missing_artifact(arguments.jar, arguments.mappings, manifest_path)
    try:
        manifest = load_manifest(manifest_path)
    except InputError as exc:
        print(f"vanilla_hook_inventory: {exc}", file=sys.stderr)
        return 2
    report = verify(manifest, manifest_path, root,
                    arguments.strict or arguments.fail_on_stale)
    if arguments.json:
        print(json.dumps({
            "manifest": str(manifest_path),
            "mc_version": manifest.get("mc_version"),
            "families": {family: {"wired": wired, "total": total, "gaps": gaps}
                         for family, wired, total, gaps in report.rows},
            "coverage": {"wired": report.covered(), "total": report.total()},
            "stale": report.stale,
            "problems": report.problems,
        }, indent=2, sort_keys=True))
    else:
        print(format_table(report, manifest))
    if arguments.report and not arguments.json:
        print(format_census(report))
    elif arguments.report:
        print(format_census(report), file=sys.stderr)
    for problem in report.problems:
        print(f"FAIL {problem}", file=sys.stderr)
    for stale in report.stale:
        prefix = "FAIL" if arguments.strict or arguments.fail_on_stale else "STALE"
        print(f"{prefix} {stale}", file=sys.stderr)
    if report.problems:
        print(f"{len(report.problems)} problem(s)", file=sys.stderr)
        return 1
    return 0


def _sha1(path):
    digest = hashlib.sha1()
    with Path(path).open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


if __name__ == "__main__":
    raise SystemExit(main())
