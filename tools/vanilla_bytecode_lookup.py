#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""One-command lookup of Vanilla 1.21.1 bytecode by *Mojang* name.

Reading vanilla behaviour used to mean three manual steps: find the class in
``server.txt``, remember the obfuscated name, unpack the nested server jar and
disassemble it. Every engineer (and every parity agent) repeated those steps,
and every skipped step produced a claim nobody could check. This CLI collapses
them: it resolves the official name through Mojang's ProGuard mappings, runs
``javap -c -p`` against the pinned jar's classpath, and annotates every
constant-pool reference with the deobfuscated name, so a bytecode reading reads

    17: invokestatic  #66   // Method axy$b.b:(I)I /* Mth.clamp(int) -> int */

instead of an obfuscated soup.

Nothing here lists vanilla content. Class, field and method names come from the
mappings file; hierarchy and declared members come from the jar itself. The
constant-pool annotation and the hierarchy queries need no JDK beyond ``javap``
for the disassembly: ``--class``, ``--subclasses``, ``--implementors`` and
``--overrides`` parse the classfile headers with ``zipfile`` + ``struct``.

Usage::

    tools/vanilla_bytecode_lookup.py --class Sheep
    tools/vanilla_bytecode_lookup.py --class net.minecraft.world.entity.animal.Sheep
    tools/vanilla_bytecode_lookup.py --method Sheep.getRandomSheepColor
    tools/vanilla_bytecode_lookup.py --method Sheep.eat --raw
    tools/vanilla_bytecode_lookup.py --search 'sheepcolor|getoffspringcolor'
    tools/vanilla_bytecode_lookup.py --subclasses Mob
    tools/vanilla_bytecode_lookup.py --implementors CustomSpawner
    tools/vanilla_bytecode_lookup.py --overrides Mob.finalizeSpawn
    tools/vanilla_bytecode_lookup.py --implementors CustomSpawner --json

Inputs are discovered, or given explicitly with ``--jar`` / ``--mappings``.
Either the bundler ``server.jar`` (whose nested
``META-INF/versions/1.21.1/server-1.21.1.jar`` is unwrapped) or the inner jar
itself is accepted; the classpath handed to ``javap`` is the jar, so no class
is unpacked to disk.

Names in ``--class`` headers are fully qualified. Inline annotations use simple
names because they sit inside a disassembly, one per instruction.

Exit: 0 found, 1 the query matched nothing, 2 invalid input (no jar/mappings,
no ``javap``, unknown or ambiguous class/method).
"""

import argparse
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

MC_VERSION = "1.21.1"
NESTED_MEMBER = f"META-INF/versions/{MC_VERSION}/server-{MC_VERSION}.jar"

# Discovery order. Every entry is an input, never content: a checkout without the
# pinned jar fails closed with the list of paths it tried.
DEFAULT_MAPPINGS = (
    Path("~/.cache/megu-work/mc121/server.txt"),
    Path("~/.cache/mc-spine-audit/load/vanilla/server.txt"),
)
DEFAULT_JARS = (
    Path("~/.cache/mc-spine-audit/load/vanilla/versions/1.21.1/server-1.21.1.jar"),
    Path("~/.cache/mc-spine-audit/load/vanilla/server.jar"),
    Path("~/.cache/mc-spine-audit/load/vanilla/versions/1.21.1/server.jar"),
)
ENV_MAPPINGS = "MEGU_VANILLA_MAPPINGS"
ENV_JARS = ("MEGU_VANILLA_SERVER_JAR", "MEGU_VANILLA_JAR")


class InputError(Exception):
    """Invalid or missing input: exit 2, nothing was judged."""


# ---------------------------------------------------------------------------
# Descriptor vocabulary (JVMS ch.4): the structural half of an annotation, not
# vanilla content.
# ---------------------------------------------------------------------------

PRIMITIVE_DESCRIPTORS = {
    "void": "V", "boolean": "Z", "byte": "B", "char": "C", "short": "S",
    "int": "I", "long": "J", "float": "F", "double": "D",
}
PRIMITIVE_NAMES = {value: name for name, value in PRIMITIVE_DESCRIPTORS.items()}

ACC_PUBLIC, ACC_FINAL = 0x0001, 0x0010
ACC_INTERFACE, ACC_ABSTRACT, ACC_SYNTHETIC = 0x0200, 0x0400, 0x1000
ACC_ENUM, ACC_ANNOTATION = 0x4000, 0x2000

FLAG_NAMES = (
    (ACC_PUBLIC, "public"), (ACC_FINAL, "final"),
    (ACC_INTERFACE, "interface"), (ACC_ABSTRACT, "abstract"),
    (ACC_SYNTHETIC, "synthetic"), (ACC_ANNOTATION, "annotation"),
    (ACC_ENUM, "enum"),
)


def _type_at(token, index):
    char = token[index]
    if char == "[":
        inner, end = _type_at(token, index + 1)
        return inner + "[]", end
    if char == "L":
        end = token.index(";", index)
        return token[index + 1:end], end + 1
    return PRIMITIVE_NAMES.get(char, char), index + 1


def descriptor_parts(descriptor):
    """``(params, ret)`` as descriptor tokens; malformed input raises InputError."""
    if not descriptor.startswith("("):
        raise InputError(f"not a method descriptor: {descriptor}")
    params = []
    index = 1
    try:
        while descriptor[index] != ")":
            token, index = _type_at(descriptor, index)
            params.append(token)
        ret, _ = _type_at(descriptor, index + 1)
    except (IndexError, ValueError) as exc:
        raise InputError(f"malformed descriptor {descriptor}: {exc}") from None
    return params, ret


def simple_of(dotted):
    """``net.minecraft.world.item.DyeColor`` -> ``DyeColor`` (inner classes keep ``$``)."""
    return dotted.rsplit(".", 1)[-1]


# ---------------------------------------------------------------------------
# Classfile header parser: hierarchy, declared fields and methods, no javap.
# ---------------------------------------------------------------------------

CP_UTF8, CP_INTEGER, CP_FLOAT, CP_LONG, CP_DOUBLE = 1, 3, 4, 5, 6
CP_CLASS, CP_STRING, CP_FIELDREF, CP_METHODREF, CP_IFACEREF = 7, 8, 9, 10, 11
CP_NAMEANDTYPE, CP_METHODHANDLE, CP_METHODTYPE, CP_INVOKEDYNAMIC = 12, 15, 16, 18
CP_TWO_SLOTS = (CP_LONG, CP_DOUBLE)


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
        elif tag in CP_TWO_SLOTS:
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


def _skip_attributes(reader):
    for _ in range(reader.u2()):
        reader.u2()
        reader.skip(reader.u4())


class ClassFile:
    """One parsed class header: ``super_class``, ``interfaces``, declared members."""

    __slots__ = ("pool", "internal", "super", "interfaces", "flags", "fields",
                 "methods")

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
        self.fields = self._members(reader)
        self.methods = self._members(reader)
        _skip_attributes(reader)

    def _class_name(self, index):
        if not index:
            return None
        return _utf(self.pool, self.pool[index][1])

    def _members(self, reader):
        members = []
        for _ in range(reader.u2()):
            flags = reader.u2()
            name = _utf(self.pool, reader.u2())
            descriptor = _utf(self.pool, reader.u2())
            members.append((name, descriptor, flags))
            _skip_attributes(reader)
        return members

    @property
    def abstract(self):
        return bool(self.flags & ACC_ABSTRACT)

    @property
    def interface(self):
        return bool(self.flags & ACC_INTERFACE)

    def flags_text(self):
        return [label for bit, label in FLAG_NAMES if self.flags & bit]


# ---------------------------------------------------------------------------
# Mojang ProGuard mappings: ``server.txt``.
# ---------------------------------------------------------------------------


class ProguardMap:
    """Obfuscated <-> named tables for classes, fields and methods.

    Obfuscated names are reused inside one class (``Sheep``: ``shear``,
    ``readyForShearing`` and ``getOffspringColor`` are all ``a``), so a member
    is only identified by ``(obf name, descriptor)``. Field lines carry no
    descriptor, so it is derived from the declared type; ``(class, name, desc)``
    then keys the field like the method table does.
    """

    def __init__(self, path):
        self.path = Path(path)
        self.classes = {}        # obf internal name -> Mojang dotted name
        self.obf = {}            # Mojang dotted name -> obf internal name
        self.methods = {}        # obf class -> {(obf name, descriptor): named}
        self.fields = {}         # obf class -> {(obf name, descriptor): named}
        self.field_types = {}    # obf class -> {obf name: Mojang type}
        self._by_simple = None
        try:
            lines = self.path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError as exc:
            raise InputError(
                f"mappings: cannot read {self.path}: {exc.strerror} "
                f"(pass --mappings PATH or set {ENV_MAPPINGS})") from None
        # Pass 1: classes, so member types can be converted to obf descriptors.
        current = None
        for line in lines:
            if not line or line.startswith("#"):
                continue
            if line[0] == " ":
                continue
            if " -> " not in line:
                continue
            named, obf = line.split(" -> ", 1)
            current = obf.strip().rstrip(":")
            self.classes[current] = named.strip()
        if not self.classes:
            raise InputError(f"mappings: {self.path} holds no class mappings")
        self.obf = {named: obf for obf, named in self.classes.items()}
        # Pass 2: members, keyed by obf class.
        current = None
        for line in lines:
            if not line or line.startswith("#"):
                continue
            if line[0] != " ":
                current = line.split(" -> ", 1)[1].strip().rstrip(":") \
                    if " -> " in line else None
                continue
            if current is None or "->" not in line:
                continue
            left, right = line.strip().rsplit("->", 1)
            left, right = left.strip(), right.strip()
            if "(" in left:
                head, tail = left.split("(", 1)
                returns, _, name = head.rpartition(" ")
                if not returns or not name:
                    continue
                params = [item for item in tail.rstrip(")").split(",") if item]
                descriptor = self._descriptor(returns, params)
                self.methods.setdefault(current, {})[(right, descriptor)] = name
                continue
            declared, _, name = left.rpartition(" ")
            if not declared or not name:
                continue
            descriptor = self._type(declared)
            self.fields.setdefault(current, {})[(right, descriptor)] = name
            self.field_types.setdefault(current, {})[right] = declared

    # -- parsing helpers ---------------------------------------------------

    def _descriptor(self, returns, params):
        return "(" + "".join(self._type(item) for item in params) + ")" \
            + self._type(returns)

    def _type(self, named):
        # A method line prefixes each type with its source range (`321:337:`).
        named = re.sub(r"^\d+:\d+:", "", named.strip())
        if named.endswith("[]"):
            return "[" + self._type(named[:-2])
        if named in PRIMITIVE_DESCRIPTORS:
            return PRIMITIVE_DESCRIPTORS[named]
        return "L" + self.obf.get(named, named.replace(".", "/")) + ";"

    # -- lookups -----------------------------------------------------------

    def resolve(self, name):
        """Obf internal name for a Mojang FQCN or unambiguous simple name."""
        if not name:
            raise InputError("class name is empty")
        candidate = name.replace("/", ".")
        internal = self.obf.get(candidate)
        if internal is not None:
            return internal
        matches = self._simple_matches(candidate)
        if len(matches) == 1:
            return matches[0][1]
        if not matches:
            raise InputError(f"class {name} is not in {self.path.name}; "
                             "try --search to find its Mojang name")
        listed = "\n".join(f"  {dotted}" for dotted, _ in matches[:12])
        more = "\n  ..." if len(matches) > 12 else ""
        raise InputError(f"class name {name} is ambiguous ({len(matches)} matches); "
                         f"use a fully qualified name:\n{listed}{more}")

    def _simple_matches(self, name):
        if self._by_simple is None:
            table = {}
            for dotted, internal in self.obf.items():
                table.setdefault(simple_of(dotted), []).append((dotted, internal))
            self._by_simple = table
        if "." in name:
            wanted = name
            return sorted((dotted, internal) for dotted, internal in self.obf.items()
                          if dotted == wanted or dotted.endswith("." + wanted))
        return sorted(self._by_simple.get(name, []))

    def dotted(self, internal):
        return self.classes.get(internal) or (internal or "").replace("/", ".")

    def simple(self, internal):
        if internal in self.classes:
            return simple_of(self.classes[internal])
        return (internal or "").rsplit("/", 1)[-1]

    def is_mapped(self, internal):
        return internal in self.classes

    def method_name(self, internal, obf_name, descriptor):
        return self.methods.get(internal, {}).get((obf_name, descriptor), obf_name)

    def field_name(self, internal, obf_name, descriptor=None):
        table = self.fields.get(internal, {})
        if descriptor is not None:
            named = table.get((obf_name, descriptor))
            if named is not None:
                return named
        for (field, _), named in table.items():
            if field == obf_name:
                return named
        return obf_name

    def field_type(self, internal, obf_name):
        return self.field_types.get(internal, {}).get(obf_name)

    def methods_named(self, internal, name):
        """Every ``(obf name, descriptor)`` this class declares under ``name``."""
        return sorted((obf, descriptor)
                      for (obf, descriptor), declared in self.methods.get(internal, {}).items()
                      if declared == name)

    def search(self, pattern, limit):
        """Case-insensitive regex over every Mojang class, method and field name."""
        try:
            regex = re.compile(pattern, re.IGNORECASE)
        except re.error as exc:
            raise InputError(f"--search pattern is not a valid regex: {exc}") from None
        matches = []
        truncated = False
        for internal in sorted(self.classes, key=lambda item: self.classes[item]):
            dotted = self.classes[internal]
            entries = []
            if regex.search(dotted) or regex.search(simple_of(dotted)):
                entries.append(("classes", dotted))
            for (obf, descriptor), named in sorted(self.methods.get(internal,
                                                                   {}).items()):
                if regex.search(named):
                    entries.append(("methods", {
                        "owner": dotted, "name": named, "obf": obf,
                        "descriptor": descriptor,
                        "signature": describe_signature(self, descriptor),
                    }))
            for (obf, descriptor), named in sorted(self.fields.get(internal,
                                                                  {}).items()):
                if regex.search(named):
                    entries.append(("fields", {
                        "owner": dotted, "name": named, "obf": obf,
                        "descriptor": descriptor,
                        "signature": describe_type_name(self, descriptor),
                    }))
            for kind, payload in entries:
                if len(matches) >= limit:
                    truncated = True
                    break
                matches.append((kind, payload))
            if truncated:
                break
        found = {"classes": [], "methods": [], "fields": []}
        for kind, payload in matches:
            found[kind].append(payload)
        return found, truncated


# ---------------------------------------------------------------------------
# The jar: bundler or inner jar, class bytes and a javap classpath.
# ---------------------------------------------------------------------------


class VanillaJar:
    """Class bytes from the pinned jar, plus a classpath ``javap`` can read."""

    def __init__(self, path):
        self.path = Path(path)
        try:
            self._archive = zipfile.ZipFile(self.path)
        except OSError as exc:
            raise InputError(f"jar: cannot open {self.path}: {exc.strerror}") from None
        except zipfile.BadZipFile:
            raise InputError(f"jar: {self.path} is not a zip archive") from None
        names = set(self._archive.namelist())
        if NESTED_MEMBER in names:
            # The bundler: classes live one level down, in the nested server jar.
            self._bytes = self._archive.read(NESTED_MEMBER)
            try:
                self._inner = zipfile.ZipFile(io.BytesIO(self._bytes))
            except zipfile.BadZipFile:
                raise InputError(f"jar: {self.path} has a corrupt {NESTED_MEMBER}") from None
            self._classpath_path = None
        elif any(name.endswith(".class") for name in names):
            self._bytes = None
            self._inner = self._archive
            self._classpath_path = self.path
        else:
            nested = sorted(name for name in names
                            if name.startswith("META-INF/versions/") and name.endswith(".jar"))
            if not nested:
                raise InputError(
                    f"jar: {self.path} holds neither class files nor a nested "
                    f"{NESTED_MEMBER}")
            self._bytes = self._archive.read(nested[-1])
            try:
                self._inner = zipfile.ZipFile(io.BytesIO(self._bytes))
            except zipfile.BadZipFile:
                raise InputError(f"jar: {self.path} has a corrupt {nested[-1]}") from None
            self._classpath_path = None
        self._index = None
        self._parents = None

    # -- bytes -------------------------------------------------------------

    def class_internals(self):
        return sorted(name[:-len(".class")] for name in self._inner.namelist()
                      if name.endswith(".class"))

    def read(self, internal):
        try:
            return self._inner.read(internal + ".class")
        except KeyError:
            raise InputError(f"jar: {internal}.class is not in {self.path}") from None

    def parse(self, internal):
        return ClassFile(self.read(internal))

    def index(self):
        """``{internal: ClassFile}`` for every class in the jar."""
        if self._index is None:
            self._index = {name: ClassFile(self.read(name))
                           for name in self.class_internals()}
        return self._index

    def parents(self, internal):
        """``super`` plus ``interfaces`` of one class, read on demand."""
        if self._parents is None:
            self._parents = {}
        if internal not in self._parents:
            try:
                parsed = self.parse(internal)
            except InputError:
                self._parents[internal] = ()
            else:
                self._parents[internal] = tuple(
                    ([parsed.super] if parsed.super else []) + list(parsed.interfaces))
        return self._parents[internal]

    def ancestry(self, internal):
        """Every superclass and interface internal name reachable from ``internal``."""
        index = self.index()
        seen = set()
        pending = [internal]
        while pending:
            entry = index.get(pending.pop())
            if entry is None:
                continue
            for parent in ([entry.super] if entry.super else []) + list(entry.interfaces):
                if parent not in seen:
                    seen.add(parent)
                    pending.append(parent)
        return seen

    # -- javap -------------------------------------------------------------

    def javap_path(self):
        """A classpath entry for ``javap``; the nested jar is materialised once."""
        if self._classpath_path is not None:
            return self._classpath_path
        digest = hashlib.sha1(self._bytes).hexdigest()[:16]
        cache = Path(tempfile.gettempdir()) / "megu-vanilla-bytecode"
        target = cache / f"server-{MC_VERSION}-{digest}.jar"
        if not target.is_file() or target.stat().st_size != len(self._bytes):
            cache.mkdir(parents=True, exist_ok=True)
            handle, staged = tempfile.mkstemp(dir=str(cache), suffix=".jar")
            with os.fdopen(handle, "wb") as stream:
                stream.write(self._bytes)
            os.replace(staged, target)
        self._classpath_path = target
        return target

    def javap(self, internal):
        """``javap -c -p`` for one class, through the jar classpath (no unpacking)."""
        if shutil.which("javap") is None:
            raise InputError("--method needs a JDK (javap is not on PATH)")
        command = ["javap", "-c", "-p", "-cp", str(self.javap_path()),
                   internal.replace("/", ".")]
        try:
            result = subprocess.run(command, capture_output=True, text=True, timeout=180)
        except OSError as exc:
            raise InputError(f"javap: cannot run {command[0]}: {exc.strerror}") from None
        except subprocess.TimeoutExpired:
            raise InputError(f"javap: timed out on {internal}") from None
        if result.returncode != 0:
            detail = (result.stderr or result.stdout).strip().splitlines()
            raise InputError(f"javap failed for {internal}: "
                             f"{detail[0] if detail else 'no output'}")
        return result.stdout

    def sha1(self):
        digest = hashlib.sha1()
        with self.path.open("rb") as handle:
            for block in iter(lambda: handle.read(1 << 20), b""):
                digest.update(block)
        return digest.hexdigest()


def find_mappings(explicit):
    if explicit is not None:
        return Path(explicit).expanduser()
    env = os.environ.get(ENV_MAPPINGS)
    candidates = ([Path(env).expanduser()] if env else []) + \
        [path.expanduser() for path in DEFAULT_MAPPINGS]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    tried = "\n".join(f"  {path}" for path in candidates)
    raise InputError(f"mappings: no Mojang mappings found; tried\n{tried}\n"
                     f"pass --mappings PATH or set {ENV_MAPPINGS}")


def find_jar(explicit):
    if explicit is not None:
        return Path(explicit).expanduser()
    env = [Path(os.environ[name]).expanduser() for name in ENV_JARS
           if os.environ.get(name)]
    tmp_root = Path(os.environ.get("TMPDIR") or
                    ("/data/tmp" if Path("/data/tmp").is_dir() else tempfile.gettempdir()))
    candidates = env + [path.expanduser() for path in DEFAULT_JARS] + \
        [tmp_root / "carverfresh" / "server.jar"]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    tried = "\n".join(f"  {path}" for path in candidates)
    raise InputError(f"jar: no vanilla {MC_VERSION} server jar found; tried\n{tried}\n"
                     f"pass --jar PATH or set {ENV_JARS[0]}")


# ---------------------------------------------------------------------------
# javap reader: split into members, select methods, annotate constant-pool refs.
# ---------------------------------------------------------------------------

MEMBER_HEADER = re.compile(r"^  \S.*;$")
COMMENT = re.compile(r"^(?P<prefix>.*?)// (?P<body>.*)$")
ANNOTATED_KINDS = ("Method", "InterfaceMethod", "Field", "class")


def split_blocks(text):
    """``(preamble, [{'header': line, 'lines': [...]}])`` from ``javap -c -p``."""
    preamble = []
    blocks = []
    current = None
    for line in text.splitlines():
        if MEMBER_HEADER.match(line):
            current = {"header": line, "lines": []}
            blocks.append(current)
            continue
        if current is None:
            preamble.append(line)
        else:
            current["lines"].append(line)
    return preamble, blocks


def _strip_generics(text):
    """Remove balanced ``<...>`` groups (parameterised types and type parameters)."""
    out = []
    depth = 0
    for char in text:
        if char == "<":
            depth += 1
            continue
        if char == ">":
            depth = max(0, depth - 1)
            continue
        if depth == 0:
            out.append(char)
    return "".join(out)


def _split_params(text):
    params = []
    depth = 0
    token = []
    for char in text:
        if char == "<":
            depth += 1
        elif char == ">":
            depth = max(0, depth - 1)
        if char == "," and depth == 0:
            params.append("".join(token).strip())
            token = []
            continue
        token.append(char)
    tail = "".join(token).strip()
    if tail:
        params.append(tail)
    return params


def _declared_descriptor(token):
    token = _strip_generics(token).strip()
    if token.endswith("..."):
        token = token[:-3] + "[]"
    if token.endswith("[]"):
        return "[" + _declared_descriptor(token[:-2])
    if token in PRIMITIVE_DESCRIPTORS:
        return PRIMITIVE_DESCRIPTORS[token]
    if not token:
        raise InputError("empty type in a javap signature")
    return "L" + token.replace(".", "/") + ";"


MODIFIERS = frozenset((
    "public", "protected", "private", "static", "final", "abstract", "native",
    "synchronized", "strictfp", "default", "transient", "volatile", "sealed",
))


def declaration_key(header, class_simple=None):
    """``(name, descriptor)`` for a javap member header.

    javap prints declarations in Java form (``public cga(bsx<? extends cga>, dcw);``),
    so the descriptor is recovered by erasing generics. Constructors and the static
    initialiser carry no return type and are named ``<init>`` / ``<clinit>``.
    """
    text = header.strip()
    if text.endswith(";"):
        text = text[:-1]
    text = text.strip()
    if text.endswith("{}"):
        return "<clinit>", "()V"
    text = re.sub(r"\s+throws\s+.*$", "", text)
    open_index = text.find("(")
    if open_index < 0:
        return None
    close_index = text.rfind(")")
    if close_index < open_index:
        raise InputError(f"javap: unbalanced signature {header!r}")
    head = _strip_generics(text[:open_index]).strip()
    params = _split_params(text[open_index + 1:close_index])
    words = head.split()
    if not words:
        raise InputError(f"javap: no member name in {header!r}")
    name = words[-1]
    # A constructor header is modifiers plus the class name: no return type.
    if len(words) == 1 or words[-2] in MODIFIERS \
            or (class_simple and name == class_simple):
        return "<init>", "(" + "".join(_declared_descriptor(item)
                                       for item in params) + ")V"
    returns = words[-2]
    return name, "(" + "".join(_declared_descriptor(item) for item in params) + ")" \
        + _declared_descriptor(returns)


def _split_reference(reference):
    """``owner.name:desc`` -> ``(owner or None, name, desc)``."""
    paren = reference.find("(")
    cut = reference.rfind(":", 0, paren) if paren >= 0 else reference.rfind(":")
    if cut < 0:
        return None, reference, ""
    left, descriptor = reference[:cut], reference[cut + 1:]
    owner, _, name = left.rpartition(".")
    return (owner or None), name.strip('"'), descriptor


class MemberNames:
    """Mojang names for a constant-pool member, following the class hierarchy.

    ``javap`` prints the compile-time owner, which is often a subclass or a
    subinterface that does not declare the member itself (``DefaultedRegistry``
    inherits ``get`` from ``Registry``). The mappings only list declared
    members, so this walk - read per class from the jar on demand - is what
    turns those references into names instead of leaving them obfuscated.
    """

    def __init__(self, jar, mappings):
        self.jar = jar
        self.mappings = mappings
        self._cache = {}

    def hierarchy(self, internal):
        cached = self._cache.get(internal)
        if cached is not None:
            return cached
        order = []
        seen = set()
        pending = [internal]
        while pending:
            current = pending.pop(0)
            if current in seen or not self.mappings.is_mapped(current):
                continue
            seen.add(current)
            order.append(current)
            pending.extend(self.jar.parents(current))
        self._cache[internal] = order
        return order

    def method(self, internal, name, descriptor):
        for owner in self.hierarchy(internal):
            named = self.mappings.methods.get(owner, {}).get((name, descriptor))
            if named:
                return named
        return name

    def field(self, internal, name, descriptor):
        for owner in self.hierarchy(internal):
            named = self.mappings.fields.get(owner, {}).get((name, descriptor))
            if named:
                return named
        return self.mappings.field_name(internal, name, descriptor)


def describe_member(names, owner, name, descriptor):
    """Readable Mojang form of one constant-pool member reference."""
    mappings = names.mappings
    named_owner = mappings.dotted(owner) if owner else ""
    prefix = f"{simple_of(named_owner)}." if named_owner else ""
    if descriptor.startswith("("):
        obf = names.method(owner, name, descriptor) if owner else name
        params, ret = descriptor_parts(descriptor)
        rendered = ", ".join(_render_name(mappings, token) for token in params)
        return f"{prefix}{obf}({rendered}) -> {_render_name(mappings, ret)}"
    named = names.field(owner, name, descriptor) if owner else name
    return f"{prefix}{named} : {_render_name(mappings, descriptor)}"


def _render_name(mappings, token):
    """A type token in either descriptor form (``[Lfoo;``) or rendered form (``foo[]``)."""
    if token in PRIMITIVE_NAMES:
        return PRIMITIVE_NAMES[token]
    if token.startswith("["):
        return _render_name(mappings, token[1:]) + "[]"
    if token.endswith("[]"):
        return _render_name(mappings, token[:-2]) + "[]"
    internal = token[1:-1] if token.startswith("L") and token.endswith(";") else token
    return mappings.simple(internal)


def annotate_line(line, names, current_internal):
    """Append the deobfuscated name to one ``javap`` constant-pool comment."""
    mappings = names.mappings
    match = COMMENT.match(line)
    if not match:
        return line
    body = match.group("body")
    kind, _, reference = body.partition(" ")
    if kind not in ANNOTATED_KINDS or not reference:
        return line
    reference = reference.strip()
    if kind == "class":
        if not reference or reference.startswith("#"):
            return line
        try:
            # A class reference is an internal name, not a descriptor: check the
            # mapping first so a one-letter class is never mistaken for a primitive.
            named = mappings.simple(reference) if reference in mappings.classes \
                else _render_name(mappings, reference)
        except (IndexError, ValueError):
            return line
        return f"{line} /* {named} */"
    owner, name, descriptor = _split_reference(reference)
    if not name:
        return line
    owner = owner or current_internal
    try:
        described = describe_member(names, owner, name, descriptor)
    except (InputError, IndexError, ValueError):
        return line
    return f"{line} /* {described} */"


def method_keys(blocks, class_simple=None, declared=None):
    """``id(block) -> (name, descriptor)`` for every javap block that is a method.

    The descriptor is recovered from the printed signature, then replaced by the
    classfile's own descriptor when the blocks pair up with the declared methods
    in order (javap prints the declaration order): a method returning a type
    variable prints ``T``, which no signature erasure can turn back into the
    bound the mapping file keys it by. A misaligned or unparseable class keeps
    the recovered descriptor instead of guessing further.
    """
    keys = {}
    for block in blocks:
        key = declaration_key(block["header"], class_simple)
        if key is not None:
            keys[id(block)] = key
    if declared is None or len(declared) != len(keys):
        return keys
    aligned = {}
    for (block_id, key), (name, descriptor) in zip(keys.items(), declared):
        if key[0] != name:
            return keys
        aligned[block_id] = (name, descriptor)
    return aligned


def select_methods(blocks, targets, keys=None):
    """Blocks whose ``(name, descriptor)`` is one of ``targets``.

    Falls back to a name match when no descriptor matches, so an unusual
    signature still yields the requested method instead of silence.
    """
    keys = keys or {}
    wanted = set(targets)
    names = {name for name, _ in wanted}
    exact = [block for block in blocks if keys.get(id(block)) in wanted]
    if exact:
        return exact
    loose = []
    for block in blocks:
        key = keys.get(id(block))
        if key is not None:
            if key[0] in names:
                loose.append(block)
        elif any(f" {name}(" in block["header"] for name in names):
            loose.append(block)
    return loose


# ---------------------------------------------------------------------------
# Queries.
# ---------------------------------------------------------------------------


def describe_signature(mappings, descriptor):
    params, ret = descriptor_parts(descriptor)
    rendered = ", ".join(_render_name(mappings, token) for token in params)
    return f"({rendered}) -> {_render_name(mappings, ret)}"


def describe_type_name(mappings, token):
    return _render_name(mappings, token)


def class_report(jar, mappings, name):
    internal = mappings.resolve(name)
    parsed = jar.parse(internal)
    fields = []
    for obf_name, descriptor, _ in parsed.fields:
        _declared = mappings.field_type(internal, obf_name)
        fields.append({
            "name": mappings.field_name(internal, obf_name, descriptor),
            "obf": obf_name,
            "type": describe_type_name(mappings, descriptor),
            "descriptor": descriptor,
            "mapped": (obf_name, descriptor) in mappings.fields.get(internal, {}),
        })
    methods = []
    for obf_name, descriptor, _ in parsed.methods:
        methods.append({
            "name": mappings.method_name(internal, obf_name, descriptor),
            "obf": obf_name,
            "signature": describe_signature(mappings, descriptor),
            "descriptor": descriptor,
            "mapped": (obf_name, descriptor) in mappings.methods.get(internal, {}),
        })
    return {
        "class": mappings.dotted(internal),
        "obf": internal,
        "flags": parsed.flags_text(),
        "interface": parsed.interface,
        "abstract": parsed.abstract,
        "super": mappings.dotted(parsed.super) if parsed.super else None,
        "super_obf": parsed.super,
        "interfaces": [{"class": mappings.dotted(item), "obf": item}
                       for item in parsed.interfaces],
        "fields": fields,
        "methods": methods,
    }


def method_report(jar, mappings, spec, raw=False):
    class_name, method_name = split_member(spec)
    internal = mappings.resolve(class_name)
    targets = mappings.methods_named(internal, method_name)
    if not targets:
        raise InputError(f"{mappings.dotted(internal)} has no method {method_name} "
                         "in the official mappings (--search to find the name)")
    names = MemberNames(jar, mappings)
    text = jar.javap(internal)
    preamble, blocks = split_blocks(text)
    keys = method_keys(blocks, mappings.simple(internal),
                       [(name, descriptor) for name, descriptor, _ in
                        jar.parse(internal).methods])
    selected = select_methods(blocks, targets, keys)
    if not selected:
        raise InputError(f"javap printed no body for {mappings.dotted(internal)}."
                         f"{method_name}; targets {targets}")
    rendered = []
    for block in selected:
        lines = [block["header"]]
        lines.extend(block["lines"])
        body = "\n".join(lines)
        annotated = body if raw else annotate_text(body, names, internal)
        key = keys.get(id(block))
        rendered.append({
            "name": mappings.method_name(internal, *key) if key else None,
            "obf": key[0] if key else None,
            "descriptor": key[1] if key else None,
            "text": annotated,
            "raw": body,
        })
    return {
        "class": mappings.dotted(internal),
        "obf": internal,
        "method": method_name,
        "targets": [{"obf": obf, "descriptor": descriptor} for obf, descriptor in targets],
        "preamble": preamble,
        "methods": rendered,
    }


def annotate_text(text, names, internal):
    return "\n".join(annotate_line(line, names, internal) for line in text.splitlines())


def split_member(spec):
    separator = "#" if "#" in spec else "."
    class_name, _, member = spec.rpartition(separator)
    if not class_name or not member:
        raise InputError(f"--method/--overrides wants CLASS.METHOD, got {spec!r}")
    return class_name, member


def subclasses(jar, mappings, name, include_abstract=False):
    internal = mappings.resolve(name)
    found = []
    for candidate, parsed in sorted(jar.index().items()):
        if candidate == internal or parsed.interface:
            continue
        if not include_abstract and parsed.abstract:
            continue
        if internal in jar.ancestry(candidate):
            found.append(mappings.dotted(candidate))
    return internal, sorted(found)


def implementors(jar, mappings, name, include_abstract=False):
    internal = mappings.resolve(name)
    if not jar.parse(internal).interface:
        raise InputError(f"{mappings.dotted(internal)} is not an interface; "
                         "use --subclasses for a class")
    found = []
    for candidate, parsed in sorted(jar.index().items()):
        if candidate == internal:
            continue
        if not include_abstract and (parsed.abstract or parsed.interface):
            continue
        if internal in jar.ancestry(candidate):
            found.append(mappings.dotted(candidate))
    return internal, sorted(found)


def overrides(jar, mappings, spec, include_abstract=False):
    class_name, method_name = split_member(spec)
    base = mappings.resolve(class_name)
    found = []
    for candidate, parsed in sorted(jar.index().items()):
        if candidate == base:
            continue
        if not include_abstract and (parsed.abstract or parsed.interface):
            continue
        if base not in jar.ancestry(candidate):
            continue
        for obf_name, descriptor, _ in parsed.methods:
            if mappings.method_name(candidate, obf_name, descriptor) != method_name:
                continue
            found.append({
                "class": mappings.dotted(candidate),
                "obf": candidate,
                "method": method_name,
                "obf_method": obf_name,
                "descriptor": descriptor,
                "signature": describe_signature(mappings, descriptor),
            })
            break
    found.sort(key=lambda entry: entry["class"])
    return {
        "class": mappings.dotted(base),
        "method": method_name,
        "overrides": found,
    }


# ---------------------------------------------------------------------------
# Output.
# ---------------------------------------------------------------------------


def emit(text, stream=None):
    (stream or sys.stdout).write(text.rstrip("\n") + "\n")


def provenance(jar, mappings, stream=None):
    emit(f"# jar {jar.path} sha1 {jar.sha1()}", stream or sys.stderr)
    emit(f"# mappings {mappings.path}", stream or sys.stderr)


def print_class(report):
    superclass = report["super"] or "-"
    emit(f"{report['class']} -> {report['obf']}")
    emit(f"  flags:      {' '.join(report['flags']) or '-'}")
    emit(f"  super:      {superclass}")
    interfaces = ", ".join(f"{item['class']} ({item['obf']})"
                           for item in report["interfaces"]) or "-"
    emit(f"  interfaces: {interfaces}")
    emit(f"  fields ({len(report['fields'])}):")
    for field in report["fields"]:
        marker = "" if field["mapped"] else "  [unmapped]"
        emit(f"    {field['type']:<32} {field['name']:<28} [{field['obf']}"
             f" {field['descriptor']}]{marker}")
    emit(f"  methods ({len(report['methods'])}):")
    for method in report["methods"]:
        marker = "" if method["mapped"] else "  [unmapped]"
        emit(f"    {method['signature']:<44} {method['name']:<28} [{method['obf']}]"
             f"{marker}")


def print_methods(report):
    emit(f"# {report['class']} -> {report['obf']}.{report['method']} "
         f"({len(report['methods'])} match(es))")
    for entry in report["methods"]:
        emit("")
        emit(entry["text"])


def print_search(pattern, found, truncated):
    total = sum(len(found[key]) for key in found)
    if not total:
        emit(f"no Mojang class, method or field matches {pattern!r}")
        return
    for name in found["classes"]:
        emit(f"class   {name}")
    for method in found["methods"]:
        emit(f"method  {method['owner']}.{method['name']}{method['signature']} "
             f"[{method['obf']}]")
    for field in found["fields"]:
        emit(f"field   {field['owner']}.{field['name']} : {field['signature']} "
             f"[{field['obf']} {field['descriptor']}]")
    if truncated:
        emit("# truncated at the limit; raise --limit for more")


def print_members(label, base, names):
    emit(f"{label} of {base} ({len(names)}):")
    for name in names:
        emit(f"  {name}")


def print_overrides(report):
    emit(f"overrides of {report['class']}.{report['method']} "
         f"({len(report['overrides'])}):")
    for entry in report["overrides"]:
        emit(f"  {entry['class']}.{entry['method']}{entry['signature']} "
             f"[{entry['obf']}.{entry['obf_method']}]")


def run(args):
    if args.limit < 1:
        raise InputError(f"--limit must be positive, got {args.limit}")
    mappings = ProguardMap(find_mappings(args.mappings))
    if args.class_name is not None:
        jar = VanillaJar(find_jar(args.jar))
        report = class_report(jar, mappings, args.class_name)
        if args.json:
            emit(_json(report))
        else:
            provenance(jar, mappings)
            print_class(report)
        return 0

    if args.search is not None:
        found, truncated = mappings.search(args.search, args.limit)
        if args.json:
            emit(_json({"pattern": args.search, "limit": args.limit,
                        "truncated": truncated, **found}))
        else:
            print_search(args.search, found, truncated)
        return 0 if any(found[key] for key in found) else 1

    jar = VanillaJar(find_jar(args.jar))
    if args.method is not None:
        report = method_report(jar, mappings, args.method, raw=args.raw)
        if args.json:
            emit(_json(report))
        else:
            provenance(jar, mappings)
            print_methods(report)
        return 0

    if args.subclasses is not None:
        internal, found = subclasses(jar, mappings, args.subclasses, args.all)
        if args.json:
            emit(_json({"class": mappings.dotted(internal), "obf": internal,
                        "subclasses": found}))
        else:
            print_members("subclasses", mappings.dotted(internal), found)
        return 0 if found else 1

    if args.implementors is not None:
        internal, found = implementors(jar, mappings, args.implementors, args.all)
        if args.json:
            emit(_json({"interface": mappings.dotted(internal), "obf": internal,
                        "implementors": found}))
        else:
            print_members("implementors", mappings.dotted(internal), found)
        return 0 if found else 1

    report = overrides(jar, mappings, args.overrides, args.all)
    if args.json:
        emit(_json(report))
    else:
        print_overrides(report)
    return 0 if report["overrides"] else 1


def _json(payload):
    return json.dumps(payload, indent=2)


def build_parser():
    parser = argparse.ArgumentParser(
        prog="vanilla_bytecode_lookup.py",
        description="Look up Vanilla 1.21.1 bytecode by official Mojang name.",
        epilog="Names come from the Mojang mappings, hierarchy and members from the "
               "pinned jar; nothing is listed in this file.",
    )
    parser.add_argument("--mappings", type=Path, default=None,
                        help="Mojang server.txt for the pinned version "
                             f"(default: discovered, or ${ENV_MAPPINGS})")
    parser.add_argument("--jar", type=Path, default=None,
                        help="server jar, bundler or inner jar "
                             f"(default: discovered, or ${ENV_JARS[0]})")
    parser.add_argument("--json", action="store_true", help="machine-readable output")
    parser.add_argument("--limit", type=int, default=50,
                        help="maximum matches for --search (default 50)")
    parser.add_argument("--raw", action="store_true",
                        help="print javap output without the Mojang annotations")
    parser.add_argument("--all", action="store_true",
                        help="include abstract classes and interfaces in "
                             "--subclasses / --implementors / --overrides")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--class", dest="class_name", metavar="NAME",
                      help="resolve a class (simple or fully qualified) and list its "
                           "hierarchy and mapped members")
    mode.add_argument("--method", metavar="CLASS.METHOD",
                      help="disassemble one method (all overloads), annotated")
    mode.add_argument("--search", metavar="PATTERN",
                      help="case-insensitive regex over Mojang class/method/field names")
    mode.add_argument("--subclasses", metavar="CLASS",
                      help="every concrete subclass of CLASS")
    mode.add_argument("--implementors", metavar="INTERFACE",
                      help="every concrete implementor of INTERFACE")
    mode.add_argument("--overrides", metavar="CLASS.METHOD",
                      help="every concrete override of CLASS.METHOD")
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        return run(args)
    except InputError as exc:
        emit(f"bytecode lookup: {exc}", sys.stderr)
        return 2
    except BrokenPipeError:
        return 0


if __name__ == "__main__":
    sys.exit(main())
