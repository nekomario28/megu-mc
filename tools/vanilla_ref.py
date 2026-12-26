#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""vanilla_ref -- instant Vanilla 1.21.1 ground truth from *your* local files.

Answers the questions that otherwise cost an agent a turn of manual parsing:

    class   <Query>                        Mojang <-> obfuscated names, fields, methods
    method  <ClassQuery> <MethodQuery>     one method's bytecode, de-obfuscated inline
    lang    <Pattern> [--locale ja_jp]     matching translation "key = value" lines
    sprite  <Pattern>                      GUI sprite paths + PNG size + .mcmeta
    locales [--filter <substr>]            installed locale codes with display names
    --self-test                            offline unit tests (no Mojang files needed)

Every fact comes from the user's own client jar, ProGuard mappings and asset
index at run time; this repository stores nothing Mojang-derived. Run
`--show-paths` to see which inputs were found; override with --jar/--mappings/
--assets/--index or MEGU_VANILLA_JAR / MEGU_VANILLA_MAPPINGS / MEGU_ASSETS_DIR /
MEGU_ASSET_INDEX.

Stdlib only. Typical lookups answer in well under 0.2 s.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import unicodedata
import zipfile

# --- discovery ---------------------------------------------------------------

JAR_CANDIDATES = (
    "/data/mcaudit/1.21.1.jar",
    "~/.minecraft/versions/1.21.1/1.21.1.jar",
    "~/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar",
    "~/.var/app/com.mojang.Minecraft/.minecraft/versions/1.21.1/1.21.1.jar",
    "~/.var/app/com.mojang.Minecraft/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar",
)
MAPPINGS_CANDIDATES = (
    "~/.minecraft/megu-runtime/client-mappings-1.21.1.txt",
    "~/.var/app/com.mojang.Minecraft/.minecraft/megu-runtime/client-mappings-1.21.1.txt",
    "/data/mcaudit/client-mappings-1.21.1.txt",
)
ASSETS_CANDIDATES = (
    "~/.minecraft/assets",
    "~/.var/app/com.mojang.Minecraft/.minecraft/assets",
)
DEFAULT_INDEX = "17"
LANG_PREFIX = "assets/minecraft/lang/"
GUI_TEXTURE_PREFIX = "assets/minecraft/textures/gui/"


class RefError(Exception):
    """A user-facing failure: printed without a traceback."""


def _expand(path):
    return os.path.expanduser(path) if path else None


def _first_file(candidates):
    for candidate in candidates:
        path = _expand(candidate)
        if os.path.isfile(path):
            return path
    return None


def _first_dir(candidates):
    for candidate in candidates:
        path = _expand(candidate)
        if os.path.isdir(path):
            return path
    return None


class Paths:
    """Resolved local Mojang inputs; any field may be ``None``."""

    def __init__(self, jar=None, mappings=None, assets=None, index=None):
        self.jar = _expand(jar) or _expand(os.environ.get("MEGU_VANILLA_JAR")) or _first_file(JAR_CANDIDATES)
        self.mappings = (
            _expand(mappings)
            or _expand(os.environ.get("MEGU_VANILLA_MAPPINGS"))
            or _first_file(MAPPINGS_CANDIDATES)
        )
        self.assets = (
            _expand(assets) or _expand(os.environ.get("MEGU_ASSETS_DIR")) or _first_dir(ASSETS_CANDIDATES)
        )
        self.index = index or os.environ.get("MEGU_ASSET_INDEX") or DEFAULT_INDEX

    def require_jar(self):
        if not self.jar:
            raise RefError(
                "no Minecraft client jar found; pass --jar or set MEGU_VANILLA_JAR.\nsearched:\n  "
                + "\n  ".join(_expand(p) for p in JAR_CANDIDATES)
            )
        return self.jar

    def require_mappings(self):
        if not self.mappings:
            raise RefError(
                "no ProGuard client mappings found; pass --mappings or set MEGU_VANILLA_MAPPINGS.\n"
                "searched:\n  "
                + "\n  ".join(_expand(p) for p in MAPPINGS_CANDIDATES)
            )
        return self.mappings

    def describe(self):
        return "\n".join(
            (
                "jar      %s" % (self.jar or "-"),
                "mappings %s" % (self.mappings or "-"),
                "assets   %s" % (self.assets or "-"),
                "index    %s" % self.index,
            )
        )


# --- ProGuard mappings -------------------------------------------------------

PRIMITIVES = frozenset(
    ("boolean", "byte", "char", "short", "int", "long", "float", "double", "void")
)
DESCRIPTOR_PRIMITIVES = {
    "B": "byte",
    "C": "char",
    "D": "double",
    "F": "float",
    "I": "int",
    "J": "long",
    "S": "short",
    "V": "void",
    "Z": "boolean",
}

CLASS_LINE_RE = re.compile(rb"(?m)^([^ \t\n#][^\n]*?) -> (\S+):\s*$")
FIELD_LINE_RE = re.compile(r"^\s+([\w$.\[\]<>]+) ([^\s(]+) -> (\S+)$")
METHOD_LINE_RE = re.compile(r"^\s+(?:\d+:\d+:)?([\w$.\[\]<>]+) ([^\s(]+)\(([^)]*)\) -> (\S+)$")


def simple_class_name(mojang_name):
    """`a.b.Outer$Inner` -> `Outer$Inner`, the name javap and humans use."""
    return mojang_name.rsplit(".", 1)[-1]


def _jvm_type_list(text):
    tokens = []
    i = 0
    while i < len(text):
        dims = 0
        while i < len(text) and text[i] == "[":
            dims += 1
            i += 1
        if i >= len(text):
            return None
        ch = text[i]
        if ch == "L":
            end = text.find(";", i)
            if end < 0:
                return None
            token = text[i + 1 : end].replace("/", ".").rsplit(".", 1)[-1]
            i = end + 1
        elif ch in DESCRIPTOR_PRIMITIVES:
            token = DESCRIPTOR_PRIMITIVES[ch]
            i += 1
        else:
            return None
        tokens.append("[" * dims + token)
    return tokens


def descriptor_tokens(descriptor):
    """`(Lbtg;I)V` -> (['btg', 'int'], 'void'); ``None`` when unparsable.

    Produces the token shape the ProGuard side maps to, so an obfuscated
    signature can be matched exactly even when obf names repeat per overload.
    """
    text = (descriptor or "").strip()
    if not text.startswith("("):
        return None
    close = text.find(")", 1)
    if close < 0:
        return None
    args = _jvm_type_list(text[1:close])
    ret = _jvm_type_list(text[close + 1 :])
    if args is None or not ret or len(ret) != 1:
        return None
    return args, ret[0]


def signature_key(name, args, ret):
    return "%s(%s)%s" % (name, ",".join(args), ret)


class ClassDetail:
    """One ProGuard class block: its fields and methods."""

    __slots__ = (
        "mojang",
        "obf",
        "fields",
        "methods",
        "method_by_sig",
        "method_by_obf",
        "field_by_name",
    )

    def __init__(self, mojang, obf):
        self.mojang = mojang
        self.obf = obf
        self.fields = []  # (type_full, name, obf)
        self.methods = []  # (ret_full, name, args_list, obf)
        self.method_by_sig = {}  # (obf_name, signature_key) -> mojang name
        self.method_by_obf = {}  # obf_name -> mojang name
        self.field_by_name = {}  # obf_name -> mojang name


class MappingIndex:
    """ProGuard `client-mappings` reader.

    Only class headers are scanned up front (~25 ms for the 9.8 MB file); each
    member block is sliced from the buffer on demand.
    """

    def __init__(self, path=None, data=None):
        self.path = path
        self._data = data
        self._entries = None
        self._by_mojang = {}
        self._by_obf = {}
        self._by_simple = {}
        self._obf_token = {}
        self._detail = {}

    # -- loading ----------------------------------------------------------
    def data(self):
        if self._data is None:
            with open(self.path, "rb") as handle:
                self._data = handle.read()
        return self._data

    def entries(self):
        if self._entries is None:
            raw = self.data()
            found = []
            for match in CLASS_LINE_RE.finditer(raw):
                mojang = match.group(1).decode("utf-8", "replace").strip()
                obf = match.group(2).decode("utf-8", "replace").strip()
                found.append([mojang, obf, match.start(), match.end()])
            for index, entry in enumerate(found):
                entry[3] = found[index + 1][2] if index + 1 < len(found) else len(raw)
                self._by_mojang[entry[0]] = index
                self._by_obf[entry[1]] = index
                self._by_simple.setdefault(simple_class_name(entry[0]).lower(), []).append(index)
                self._obf_token[entry[0]] = entry[1]
            self._entries = [tuple(entry) for entry in found]
        return self._entries

    # -- lookups ----------------------------------------------------------
    def resolve(self, query):
        """Resolve a full Mojang name, obfuscated name, short name, or substring."""
        self.entries()
        text = (query or "").strip().strip('"')
        if not text:
            raise RefError("empty class query")
        lowered = text.lower()
        if text in self._by_mojang:
            return self._by_mojang[text]
        if text in self._by_obf:
            return self._by_obf[text]
        exact = self._by_simple.get(lowered)
        if exact:
            return self._unique(exact, text, "class short name")
        partial = [
            index
            for index, entry in enumerate(self._entries)
            if lowered in entry[0].lower() or lowered in entry[1].lower()
        ]
        if not partial:
            raise RefError(
                "no class matches %r (searched Mojang names, obfuscated names, short names)" % text
            )
        return self._unique(partial, text, "class substring")

    def _unique(self, indexes, text, what):
        if len(indexes) == 1:
            return indexes[0]
        shown = "\n  ".join(
            "%s -> %s" % (self._entries[i][0], self._entries[i][1]) for i in indexes[:15]
        )
        more = "\n  ... %d more" % (len(indexes) - 15) if len(indexes) > 15 else ""
        raise RefError("%s %r is ambiguous:\n  %s%s" % (what, text, shown, more))

    def name_of(self, index):
        return self._entries[index][0], self._entries[index][1]

    def by_obf(self, obf):
        self.entries()
        return self._by_obf.get(obf)

    def detail(self, index):
        detail = self._detail.get(index)
        if detail is not None:
            return detail
        mojang, obf, start, end = self._entries[index]
        lines = self.data()[start:end].decode("utf-8", "replace").splitlines()
        detail = ClassDetail(mojang, obf)
        for line in lines[1:]:
            stripped = line.strip()
            if not stripped or stripped.startswith("#"):
                continue
            method = METHOD_LINE_RE.match(line)
            if method:
                ret_full, name, args_full, obf_name = method.groups()
                args = [a.strip() for a in args_full.split(",")] if args_full.strip() else []
                detail.methods.append((ret_full, name, args, obf_name))
                sig = signature_key(
                    obf_name, [self.obf_token(a) for a in args], self.obf_token(ret_full)
                )
                detail.method_by_sig[(obf_name, sig)] = name
                detail.method_by_obf.setdefault(obf_name, name)
                continue
            field = FIELD_LINE_RE.match(line)
            if field:
                type_full, name, obf_name = field.groups()
                detail.fields.append((type_full, name, obf_name))
                detail.field_by_name.setdefault(obf_name, name)
        self._detail[index] = detail
        return detail

    def detail_for_obf(self, obf):
        index = self.by_obf(obf)
        return self.detail(index) if index is not None else None

    def obf_token(self, type_full):
        """Mojang Java type -> the short obfuscated token javap prints."""
        text = (type_full or "").strip()
        dims = 0
        while text.endswith("[]"):
            dims += 1
            text = text[:-2]
        if text in PRIMITIVES:
            token = text
        else:
            token = self._obf_token.get(text) or text.rsplit(".", 1)[-1]
        return "[" * dims + token

    def obf_display(self, type_full):
        """Same token as [`obf_token`], with javap's trailing `[]` array marks."""
        token = self.obf_token(type_full)
        dims = len(token) - len(token.lstrip("["))
        return token[dims:] + "[]" * dims


# --- javap -------------------------------------------------------------------

MEMBER_START_RE = re.compile(r"^  \S")
METHOD_HEADER_RE = re.compile(
    r"^  (?:(?P<mods>[^()]*?)\s+)?(?P<name>[\w$.]+)\((?P<args>[^)]*)\);\s*$"
)
CONSTRUCTOR_NAME = "<init>"
COMMENT_RE = re.compile(r"^(Method|InterfaceMethod|Field|class)\s+(\S+)$")


def split_members(text):
    """Split javap output into a preamble plus one block of lines per member."""
    preamble = []
    blocks = []
    current = None
    for line in text.splitlines():
        if line.startswith("}"):
            if current is not None:
                blocks.append(current)
                current = None
            preamble.append(line)
            continue
        if MEMBER_START_RE.match(line):
            if current is not None:
                blocks.append(current)
            current = [line]
        elif current is None:
            preamble.append(line)
        else:
            current.append(line)
    if current is not None:
        blocks.append(current)
    return preamble, blocks


def member_header(block):
    """(name, arg tokens) from a javap member header; (None, None) for a field."""
    if not block:
        return None, None
    method = METHOD_HEADER_RE.match(block[0])
    if not method:
        return None, None
    raw = method.group("args").strip()
    args = tuple(part.strip() for part in raw.split(",")) if raw else ()
    return method.group("name"), args


def member_name(block):
    """Method name from a member header; ``None`` for a field block."""
    return member_header(block)[0]


def class_file_identity(blob):
    """(this_class, super_class) internal names from a raw class file.

    Reads only the constant pool and the header, so the jar's own bytes answer
    "which class actually declares this member" without another javap run.
    """
    if len(blob) < 10 or blob[:4] != b"\xca\xfe\xba\xbe":
        return None
    count = int.from_bytes(blob[8:10], "big")
    position = 10
    utf8 = {}
    class_refs = {}
    index = 1
    while index < count:
        if position >= len(blob):
            return None
        tag = blob[position]
        position += 1
        if tag == 1:
            length = int.from_bytes(blob[position : position + 2], "big")
            position += 2
            utf8[index] = blob[position : position + length].decode("utf-8", "replace")
            position += length
        elif tag == 7:
            class_refs[index] = int.from_bytes(blob[position : position + 2], "big")
            position += 2
        elif tag in (8, 16, 19, 20):
            position += 2
        elif tag == 15:
            position += 3
        elif tag in (3, 4, 9, 10, 11, 12, 17, 18):
            position += 4
        elif tag in (5, 6):
            position += 8
            index += 1
        else:
            return None
        index += 1
    if position + 6 > len(blob):
        return None
    this_index = int.from_bytes(blob[position + 2 : position + 4], "big")
    super_index = int.from_bytes(blob[position + 4 : position + 6], "big")

    def name_of(cp_index):
        ref = class_refs.get(cp_index)
        name = utf8.get(ref) if ref is not None else None
        return name.rsplit("/", 1)[-1] if name else None

    return name_of(this_index), name_of(super_index)


class JarClassIndex:
    """Superclass chain straight from the obfuscated jar's class files."""

    def __init__(self, jar):
        self.jar = jar
        self._super = {}

    def super_of(self, obf):
        if obf not in self._super:
            super_name = None
            blob = jar_read(self.jar, obf + ".class")
            if blob:
                identity = class_file_identity(blob)
                if identity is not None:
                    super_name = identity[1]
            self._super[obf] = super_name
        return self._super[obf]

    def chain(self, obf):
        """`[self, super, super.super, ...]` up to an unmapped or missing class."""
        seen = []
        node = obf
        while node and node not in seen:
            seen.append(node)
            node = self.super_of(node)
        return seen


class Deobfuscator:
    """Turns javap's `// Method gev.a:(...)V` comments into readable owners."""

    def __init__(self, index, classes=None):
        self.index = index
        self.classes = classes
        self._cache = {}

    def translate(self, payload, current_obf):
        """`payload` is the text after `//`. ``None`` keeps the raw comment."""
        match = COMMENT_RE.match(payload.strip())
        if not match:
            return None
        keyword, ref = match.group(1), match.group(2)
        if keyword == "class":
            return self._class_name(ref)
        split = self._split_ref(ref)
        if split is None:
            return None
        class_obf, member_obf, descriptor = split
        found = self._resolve(class_obf or current_obf, keyword, member_obf, descriptor)
        if found is None:
            return None
        detail, name = found
        return "%s.%s" % (simple_class_name(detail.mojang), name)

    def _resolve(self, owner, keyword, member_obf, descriptor):
        """Find the declaring class along the superclass chain.

        Pass 1 walks the full hierarchy for an exact `(obf_name, descriptor)`
        match so an unrelated overload in a subclass (e.g. `LivingEntity.a`)
        never shadows an inherited method with the right signature (e.g.
        `Entity.hasPose` or `Entity.playSound`). Pass 2 falls back to
        name-only matching when no exact signature exists.
        """
        key = (owner, keyword, member_obf, descriptor)
        if key in self._cache:
            return self._cache[key]
        nodes = self.classes.chain(owner) if self.classes is not None else [owner]
        found = None
        for node in nodes:
            detail = self.index.detail_for_obf(node)
            if detail is None:
                continue
            name = self._member_exact(detail, keyword, member_obf, descriptor)
            if name is not None:
                found = (detail, name)
                break
        if found is None and keyword != "Field":
            for node in nodes:
                detail = self.index.detail_for_obf(node)
                if detail is None:
                    continue
                name = detail.method_by_obf.get(member_obf)
                if name is not None:
                    found = (detail, name)
                    break
        self._cache[key] = found
        return found

    @staticmethod
    def _member_exact(detail, keyword, member_obf, descriptor):
        if keyword == "Field":
            return detail.field_by_name.get(member_obf)
        desc = (descriptor or "").lstrip(":")
        if desc.startswith("("):
            parsed = descriptor_tokens(desc)
            if parsed is not None:
                args, ret = parsed
                return detail.method_by_sig.get(
                    (member_obf, signature_key(member_obf, args, ret))
                )
        return None

    def _class_name(self, ref):
        text = ref.strip().strip('"')
        while text.startswith("["):
            text = text[1:]
        if text.startswith("L") and text.endswith(";"):
            text = text[1:-1]
        index = self.index.by_obf(text.replace("/", ".").rsplit(".", 1)[-1])
        if index is None:
            return None
        mojang, _obf = self.index.name_of(index)
        return simple_class_name(mojang)

    @staticmethod
    def _split_ref(ref):
        """`cuq.e:()Z` -> ('cuq', 'e', ':()Z'); `aC:Lglh;` -> (None, 'aC', ':Lglh;')."""
        text = ref.strip()
        cut = len(text)
        for marker in ("(", ":"):
            found = text.find(marker)
            if 0 <= found < cut:
                cut = found
        head, descriptor = text[:cut], text[cut:]
        if "." in head:
            class_part, member = head.rsplit(".", 1)
        else:
            class_part, member = None, head
        class_obf = class_part.strip().strip('"') if class_part else None
        member_obf = member.strip().strip('"')
        if not member_obf:
            return None
        return class_obf, member_obf, descriptor


def annotate_bytecode(lines, deobf, current_obf):
    """Rewrite inline javap comments with de-obfuscated owner names."""
    out = []
    for line in lines:
        position = line.find("//")
        if position < 0:
            out.append(line)
            continue
        translated = deobf.translate(line[position + 2 :], current_obf)
        out.append(line if translated is None else "%s/* %s */" % (line[:position], translated))
    return out


# --- assets / jar ------------------------------------------------------------


class Assets:
    """`assets/indexes/<id>.json` + `assets/objects/<xx>/<hash>` reader."""

    def __init__(self, paths):
        self.paths = paths
        self._index = None

    def available(self):
        return bool(self.paths.assets) and os.path.isfile(
            os.path.join(self.paths.assets, "indexes", self.paths.index + ".json")
        )

    def index(self):
        if self._index is None:
            path = os.path.join(self.paths.assets, "indexes", self.paths.index + ".json")
            try:
                with open(path, "rb") as handle:
                    self._index = json.load(handle)
            except (OSError, ValueError) as exc:
                raise RefError("cannot read asset index %s: %s" % (path, exc)) from exc
        return self._index

    def objects(self):
        if not self.available():
            return {}
        return self.index().get("objects") or {}

    def keys(self, prefix):
        return [key for key in self.objects() if key.startswith(prefix)]

    def read(self, key):
        if not self.available():
            return None
        spec = self.objects().get(key)
        if not spec:
            return None
        digest = spec.get("hash", "")
        path = os.path.join(self.paths.assets, "objects", digest[:2], digest)
        try:
            with open(path, "rb") as handle:
                return handle.read()
        except OSError:
            return None


def open_jar(paths):
    jar_path = paths.require_jar()
    try:
        return zipfile.ZipFile(jar_path)
    except (OSError, zipfile.BadZipFile) as exc:
        raise RefError("cannot open client jar %s: %s" % (jar_path, exc)) from exc


def jar_read(jar, name):
    try:
        return jar.read(name)
    except (KeyError, OSError, RuntimeError):
        return None


def jar_lang_codes(jar):
    codes = set()
    for name in jar.namelist():
        if name.startswith(LANG_PREFIX) and name.endswith(".json"):
            codes.add(name[len(LANG_PREFIX) : -len(".json")])
    return codes


def load_lang_table(paths, jar, locale):
    """`en_us` from the jar; other locales from the asset index, then the jar."""
    if locale == "en_us":
        raw = jar_read(jar, LANG_PREFIX + "en_us.json")
        source = "jar"
    else:
        raw = Assets(paths).read("minecraft/lang/%s.json" % locale)
        source = "assets"
        if raw is None:
            raw = jar_read(jar, LANG_PREFIX + locale + ".json")
            source = "jar"
    if raw is None:
        raise RefError(
            "locale %r not found; check `locales --filter %s` for installed codes"
            % (locale, locale)
        )
    try:
        table = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as exc:
        raise RefError("cannot parse %s lang file: %s" % (locale, exc)) from exc
    if not isinstance(table, dict):
        raise RefError("unexpected %s lang file shape" % locale)
    return table, source


def png_size(blob):
    """(width, height) from a PNG IHDR chunk, or ``None``."""
    if len(blob) < 24 or blob[:8] != b"\x89PNG\r\n\x1a\n" or blob[12:16] != b"IHDR":
        return None
    return int.from_bytes(blob[16:20], "big"), int.from_bytes(blob[20:24], "big")


def display_width(text):
    """Terminal columns for `text`; CJK names would otherwise break the table."""
    width = 0
    for char in text:
        width += 2 if unicodedata.east_asian_width(char) in ("W", "F") else 1
    return width


def pad(text, width):
    return text + " " * max(0, width - display_width(text))


def make_matcher(pattern, use_regex):
    if use_regex:
        try:
            compiled = re.compile(pattern, re.IGNORECASE)
        except re.error as exc:
            raise RefError("bad --regex %r: %s" % (pattern, exc)) from exc
        return lambda text: compiled.search(text) is not None
    needle = pattern.lower()
    return lambda text: needle in text.lower()


# --- commands ----------------------------------------------------------------


def load_index(paths):
    return MappingIndex(paths.require_mappings())


def cmd_class(args, paths):
    index = load_index(paths)
    entry = index.resolve(args.query)
    mojang, obf = index.name_of(entry)
    detail = index.detail(entry)
    needle = (args.filter or "").lower()

    fields = [f for f in detail.fields if not needle or needle in f[1].lower() or needle in f[0].lower()]
    methods = [
        m
        for m in detail.methods
        if not needle
        or needle in m[1].lower()
        or needle in ",".join(m[2]).lower()
        or needle in m[0].lower()
    ]

    lines = ["%s -> %s" % (mojang, obf)]
    if paths.jar:
        lines.append("  javap -p -c -constants -cp %s %s" % (paths.jar, obf))
        parent = JarClassIndex(open_jar(paths)).super_of(obf)
        if parent:
            parent_entry = index.by_obf(parent)
            lines.append(
                "  extends %s"
                % (
                    "%s -> %s" % (index.name_of(parent_entry)[0], parent)
                    if parent_entry is not None
                    else parent
                )
            )
    lines.append("  fields (%d)" % len(fields))
    for type_full, name, obf_name in fields:
        lines.append("    %s %s -> %s" % (type_full, name, obf_name))
    lines.append("  methods (%d)" % len(methods))
    for ret_full, name, call_args, obf_name in methods:
        lines.append("    %s %s(%s) -> %s" % (ret_full, name, ",".join(call_args), obf_name))
    print("\n".join(lines))
    return 0


def javap_available():
    return shutil.which("javap")


def cmd_method(args, paths):
    index = load_index(paths)
    jar_path = paths.require_jar()
    entry = index.resolve(args.class_query)
    mojang, obf = index.name_of(entry)
    detail = index.detail(entry)

    needle = args.method_query.lower()
    matched = (
        [m for m in detail.methods if m[1].lower() == needle]
        or [m for m in detail.methods if m[3].lower() == needle]
        or [m for m in detail.methods if needle in m[1].lower()]
        or [
            m
            for m in detail.methods
            if needle in m[3].lower() or needle in ",".join(m[2]).lower()
        ]
    )
    if not matched:
        raise RefError(
            "no method in %s (%s) matches %r; try `class %s --filter %s`"
            % (mojang, obf, args.method_query, args.class_query, args.method_query)
        )

    expected = set()
    expected_sigs = set()
    for ret_full, name, call_args, obf_name in matched:
        args_display = tuple(index.obf_display(arg) for arg in call_args)
        expected.add((obf_name, args_display))
        sig = signature_key(
            obf_name, [index.obf_token(arg) for arg in call_args], index.obf_token(ret_full)
        )
        expected_sigs.add((obf_name, sig))
        if name == CONSTRUCTOR_NAME:
            expected.add((simple_class_name(obf), args_display))
            expected_sigs.add(
                (
                    simple_class_name(obf),
                    signature_key(
                        simple_class_name(obf),
                        [index.obf_token(arg) for arg in call_args],
                        index.obf_token(ret_full),
                    ),
                )
            )
    javap = javap_available()
    if not javap:
        raise RefError("javap not found on PATH; install a JDK 21+ to read bytecode")
    command = [javap, "-p", "-c", "-s", "-constants", "-cp", jar_path, obf]
    try:
        finished = subprocess.run(
            command, capture_output=True, text=True, timeout=args.timeout, check=False
        )
    except (OSError, subprocess.SubprocessError) as exc:
        raise RefError("javap failed: %s" % exc) from exc
    if finished.returncode != 0:
        raise RefError(
            "javap exited %d for %s\n%s" % (finished.returncode, obf, finished.stderr.strip()[:2000])
        )

    _preamble, blocks = split_members(finished.stdout)
    headers = [member_header(block) for block in blocks]
    def _block_sig(block, hdr):
        mname = hdr[0]
        if not mname:
            return None
        for line in block[1:4]:
            s = line.strip()
            if s.startswith("descriptor:"):
                parsed = descriptor_tokens(s[len("descriptor:") :].strip())
                if parsed is not None:
                    return (mname, signature_key(mname, parsed[0], parsed[1]))
        return None
    selected = [
        block
        for block, header in zip(blocks, headers)
        if header in expected or _block_sig(block, header) in expected_sigs
    ]
    if not selected:
        # javap can spell a signature differently from the mapping (varargs);
        # fall back to the obfuscated member name alone rather than failing.
        names = {key[0] for key in expected}
        selected = [block for block, header in zip(blocks, headers) if header[0] in names]
    if not selected:
        raise RefError(
            "javap printed no block for %s in %s"
            % (", ".join(sorted({key[0] for key in expected})), obf)
        )

    deobf = Deobfuscator(index, JarClassIndex(open_jar(paths)))
    print("# %s -> %s" % (mojang, obf))
    print("# %s" % " ".join(command))
    print(
        "# %d block(s) for %s"
        % (len(selected), ", ".join("%s -> %s" % (m[1], m[3]) for m in matched[:8]))
    )
    for block in selected:
        lines = list(block)
        while lines and not lines[-1].strip():
            lines.pop()
        print("")
        print("\n".join(annotate_bytecode(lines, deobf, obf)))
    return 0


def cmd_lang(args, paths):
    jar = open_jar(paths)
    locale = args.locale or "en_us"
    table, source = load_lang_table(paths, jar, locale)
    matcher = make_matcher(args.pattern, args.regex)
    hits = [(key, value) for key, value in table.items() if matcher(key) or matcher(str(value))]
    hits.sort(key=lambda pair: pair[0])
    print("# %s: %d/%d keys match %r (%s)" % (locale, len(hits), len(table), args.pattern, source))
    for key, value in hits[: args.limit]:
        print("%s = %s" % (key, str(value).replace("\n", "\\n")))
    if len(hits) > args.limit:
        print("# ... %d more (raise --limit)" % (len(hits) - args.limit))
    return 0


def cmd_sprite(args, paths):
    jar = open_jar(paths)
    matcher = make_matcher(args.pattern, args.regex)
    names = sorted(
        name
        for name in jar.namelist()
        if name.startswith(GUI_TEXTURE_PREFIX) and name.endswith(".png") and matcher(name)
    )
    print("# %d GUI sprite(s) match %r" % (len(names), args.pattern))
    for name in names[: args.limit]:
        size = png_size(jar.read(name))
        print("%s  %s" % (name, "%dx%d" % size if size else "unreadable PNG"))
        meta = jar_read(jar, name + ".mcmeta")
        if meta:
            try:
                compact = json.dumps(json.loads(meta.decode("utf-8")), separators=(",", ":"))
            except (UnicodeDecodeError, ValueError):
                compact = meta.decode("utf-8", "replace").strip()
            print("  mcmeta %s" % compact)
    if len(names) > args.limit:
        print("# ... %d more (raise --limit)" % (len(names) - args.limit))
    return 0


LOCALE_META_RE = re.compile(rb'"language\.(name|region|bidi)"\s*:\s*"((?:[^"\\]|\\.)*)"')


def locale_meta(blob):
    """Display name/region/bidi from a lang file's own `language.*` keys."""
    found = {}
    for match in LOCALE_META_RE.finditer(blob or b""):
        found[match.group(1).decode()] = match.group(2).decode("utf-8", "replace")
    return found


def cmd_locales(args, paths):
    jar = open_jar(paths)
    assets = Assets(paths)
    jar_codes = jar_lang_codes(jar)
    index_codes = {
        key[len("minecraft/lang/") : -len(".json")]
        for key in assets.keys("minecraft/lang/")
    }
    codes = sorted(jar_codes | index_codes)
    if not codes:
        raise RefError("no locales found in the asset index or the jar")

    rows = []
    for code in codes:
        blob = assets.read("minecraft/lang/%s.json" % code) or jar_read(jar, LANG_PREFIX + code + ".json")
        meta = locale_meta(blob)
        name = meta.get("name") or "-"
        region = meta.get("region")
        bidi = meta.get("bidi", "false")
        rows.append((code, name, region, bidi))

    needle = (args.filter or "").lower()
    if needle:
        rows = [row for row in rows if needle in row[0].lower() or needle in row[1].lower()]

    print(
        "# %d locale(s) installed (%d index objects + %d jar entries)%s"
        % (
            len(rows),
            len(index_codes),
            len(jar_codes - index_codes),
            "" if args.filter is None else " filtered by %r" % args.filter,
        )
    )
    code_width = max([display_width(row[0]) for row in rows] + [4])
    name_width = max(
        [display_width("%s (%s)" % (row[1], row[2]) if row[2] else row[1]) for row in rows] + [13]
    )
    print("%s | %s | %s" % (pad("code", code_width), pad("name (region)", name_width), "bidi"))
    for code, name, region, bidi in rows:
        label = "%s (%s)" % (name, region) if region else name
        print("%s | %s | %s" % (pad(code, code_width), pad(label, name_width), bidi))
    return 0


def cmd_consts(args, paths):
    """Print de-obfuscated `static final` constants and `<clinit>` of a class."""
    index = load_index(paths)
    jar_path = paths.require_jar()
    entry = index.resolve(args.class_query)
    mojang, obf = index.name_of(entry)
    detail = index.detail(entry)
    javap = javap_available()
    if not javap:
        raise RefError("javap not found on PATH; install a JDK 21+ to read constants")
    command = [javap, "-p", "-c", "-s", "-constants", "-cp", jar_path, obf]
    try:
        finished = subprocess.run(
            command, capture_output=True, text=True, timeout=args.timeout, check=False
        )
    except (OSError, subprocess.SubprocessError) as exc:
        raise RefError("javap failed: %s" % exc) from exc
    if finished.returncode != 0:
        raise RefError(
            "javap exited %d for %s\n%s" % (finished.returncode, obf, finished.stderr.strip()[:2000])
        )
    _preamble, blocks = split_members(finished.stdout)
    deobf = Deobfuscator(index, JarClassIndex(open_jar(paths)))
    needle = (args.filter or "").lower()
    print("# %s -> %s (constants & <clinit>)" % (mojang, obf))
    consts = []
    clinit = None
    for block in blocks:
        head = block[0].strip()
        if head.startswith("static {};"):
            clinit = block
            continue
        if "static" in head and "=" in head:
            lhs, rhs = head.split("=", 1)
            toks = lhs.strip().split()
            obf_field = toks[-1] if toks else ""
            mojang_field = detail.field_by_name.get(obf_field, obf_field)
            row = "  %s -> %s = %s" % (mojang_field, obf_field, rhs.strip().rstrip(";"))
            if not needle or needle in row.lower():
                consts.append(row)
    print("  static final constants (%d)" % len(consts))
    for row in consts:
        print(row)
    if clinit is not None and not args.no_clinit:
        print("")
        print("\n".join(annotate_bytecode(clinit, deobf, obf)))
    return 0


def cmd_paths(args, paths):
    print(paths.describe())
    return 0


# --- self-test ---------------------------------------------------------------

SELF_TEST_MAPPINGS = b"""# synthetic ProGuard mappings for --self-test
com.example.Baz -> xyz:
# {"fileName":"Baz.java","id":"sourceFile"}
    int value -> a
    1:2:int read() -> a
    3:4:void flagMethod(boolean) -> a
com.example.SubBaz -> sub:
    1:2:void unrelated() -> a
com.example.q.Outer$Inner -> xyz$b:
    java.lang.String label -> a
com.example.q.Outer -> abc:
# {"fileName":"Outer.java","id":"sourceFile"}
    java.lang.String name -> a
    com.example.Baz held -> b
    10:20:void run() -> a
    30:44:void bar(com.example.Baz) -> d
    50:60:boolean check(com.example.Baz,int) -> e
    70:80:boolean check(com.example.Baz) -> f
"""

SELF_TEST_JAVAP = """Compiled from "Outer.java"
public class abc {
  com.example.Baz b;

  public void d(xyz);

  public boolean e(xyz, int);
}
"""


def _expect(condition, label, failures):
    if condition:
        return True
    failures.append(label)
    return False


def _synth_class(this_name, super_name):
    """Minimal class file: constant pool, access flags, this/super indices."""
    entries = [(1, this_name), (7, 1), (1, super_name), (7, 3)]
    blob = bytearray(b"\xca\xfe\xba\xbe\x00\x00\x00\x41")
    blob += (len(entries) + 1).to_bytes(2, "big")
    for tag, payload in entries:
        blob.append(tag)
        if tag == 1:
            blob += len(payload).to_bytes(2, "big") + payload
        else:
            blob += payload.to_bytes(2, "big")
    blob += (0x0021).to_bytes(2, "big")
    blob += (2).to_bytes(2, "big")
    blob += (4).to_bytes(2, "big")
    return bytes(blob)


def run_self_test():
    """Offline unit tests: no Mojang files, no network, no javap."""
    failures = []
    index = MappingIndex(data=SELF_TEST_MAPPINGS)

    # ProGuard parsing: full, obfuscated and short-name lookups agree.
    _expect(index.name_of(index.resolve("com.example.q.Outer")) == (
        "com.example.q.Outer",
        "abc",
    ), "full-name lookup", failures)
    _expect(index.resolve("abc") == index.resolve("Outer"), "obfuscated lookup", failures)
    _expect(index.resolve("outer") == index.resolve("Outer"), "case-insensitive short name", failures)
    _expect(
        index.name_of(index.resolve("Outer$Inner"))[1] == "xyz$b",
        "inner-class short name",
        failures,
    )
    try:
        index.resolve("example.Thing")
        failures.append("missing class should raise")
    except RefError:
        pass

    outer = index.detail(index.resolve("Outer"))
    _expect(len(outer.fields) == 2, "field count", failures)
    _expect(len(outer.methods) == 4, "method count", failures)
    _expect(
        [m[1] for m in outer.methods] == ["run", "bar", "check", "check"],
        "method order and names",
        failures,
    )
    _expect(index.obf_token("com.example.Baz") == "xyz", "obf type token", failures)
    _expect(index.obf_token("int[]") == "[int", "array token", failures)

    # Signature matching must separate the two `check` overloads.
    _expect(
        outer.method_by_sig[("e", signature_key("e", ["xyz", "int"], "boolean"))] == "check",
        "overload A",
        failures,
    )
    _expect(
        outer.method_by_sig[("f", signature_key("f", ["xyz"], "boolean"))] == "check",
        "overload B",
        failures,
    )
    _expect(
        descriptor_tokens("(Lxyz;I)Z") == (["xyz", "int"], "boolean"),
        "descriptor tokens",
        failures,
    )
    _expect(descriptor_tokens("garbage") is None, "reject malformed descriptor", failures)

    # Bytecode comment de-obfuscation, including same-class and foreign refs.
    deobf = Deobfuscator(index)
    _expect(
        deobf.translate("Method xyz.nothing:()V", "abc") is None,
        "unknown member keeps raw comment",
        failures,
    )
    annotated = annotate_bytecode(
        [
            "         1: invokevirtual #7  // Method xyz.a:()I",
            "         4: invokevirtual #9  // Method abc.d:(Lxyz;)V",
            "         7: getfield      #11 // Field b:Lxyz;",
            "        10: ldc           #13 // String hello",
            "        13: checkcast     #15 // class xyz",
            "        16: invokestatic  #17 // Method java/lang/String.length:()I",
        ],
        deobf,
        "abc",
    )
    _expect("/* Baz.read */" in annotated[0], "annotate own-class method", failures)
    # Colon-prefixed descriptor overload disambiguation & superclass precedence.
    class _FakeClasses:
        def chain(self, obf):
            return ["sub", "xyz"] if obf == "sub" else [obf]
    deobf_hier = Deobfuscator(index, _FakeClasses())
    _expect(
        deobf_hier.translate("Method xyz.a:(Z)V", "abc") == "Baz.flagMethod",
        "colon-prefixed descriptor picks exact overload",
        failures,
    )
    _expect(
        deobf_hier.translate("Method sub.a:(Z)V", "abc") == "Baz.flagMethod",
        "superclass exact signature beats subclass same-obf-name overload",
        failures,
    )
    _expect("/* Outer.bar */" in annotated[1], "annotate method call", failures)
    _expect("/* Outer.held */" in annotated[2], "annotate field ref", failures)
    _expect("// String hello" in annotated[3], "keep non-symbol comments", failures)
    _expect("/* Baz */" in annotated[4], "annotate class ref", failures)
    _expect("// Method java/lang/String.length:()I" in annotated[5], "keep JDK comments", failures)

    # javap block splitting and member naming.
    preamble, blocks = split_members(SELF_TEST_JAVAP)
    _expect(len(blocks) == 3, "javap member split", failures)
    _expect([member_name(b) for b in blocks] == [None, "d", "e"], "member names", failures)
    _expect(any("public class abc" in line for line in preamble), "javap preamble kept", failures)

    # PNG IHDR parsing.
    png = b"\x89PNG\r\n\x1a\n" + (13).to_bytes(4, "big") + b"IHDR" + (256).to_bytes(
        4, "big"
    ) + (20).to_bytes(4, "big") + b"\x08\x06\x00\x00\x00"
    _expect(png_size(png) == (256, 20), "PNG IHDR size", failures)
    _expect(png_size(b"not a png") is None, "reject non-PNG", failures)

    # Locale metadata from a lang file's own keys.
    meta = locale_meta(b'{"language.name":"Japanese","language.region":"Japan"}')
    _expect(meta.get("name") == "Japanese", "locale name", failures)
    _expect(meta.get("region") == "Japan", "locale region", failures)

    # Class-file identity: the raw jar bytes carry the superclass chain.
    _expect(
        class_file_identity(_synth_class(b"abc", b"fed")) == ("abc", "fed"),
        "class file this/super",
        failures,
    )
    _expect(class_file_identity(b"not a class file") is None, "reject non-class", failures)

    # Case-insensitive substring / regex matchers.
    _expect(make_matcher("options.video", False)("options.videoTitle"), "substring matcher", failures)
    _expect(not make_matcher("zzz", False)("options.video"), "substring matcher reject", failures)
    _expect(make_matcher(r"^options\.video", True)("options.videoTitle"), "regex matcher", failures)

    if failures:
        print("SELF-TEST FAILED (%d)" % len(failures))
        for failure in failures:
            print("  - %s" % failure)
        return 1
    print(
        "SELF-TEST PASS (mappings, descriptors, bytecode annotation, javap split, "
        "PNG IHDR, class-file super, locales)"
    )
    return 0


# --- CLI ---------------------------------------------------------------------


def build_parser():
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--jar", help="Minecraft 1.21.1 client jar (or MEGU_VANILLA_JAR)")
    common.add_argument(
        "--mappings", help="ProGuard client-mappings-1.21.1.txt (or MEGU_VANILLA_MAPPINGS)"
    )
    common.add_argument("--assets", help="assets directory (or MEGU_ASSETS_DIR)")
    common.add_argument("--index", help="asset index id (default %s)" % DEFAULT_INDEX)

    parser = argparse.ArgumentParser(
        prog="vanilla_ref",
        description="Instant Vanilla 1.21.1 ground truth from your local client jar, mappings and assets.",
        epilog="examples: class ItemInHandRenderer | method ItemInHandRenderer renderArmWithItem | "
        "sprite widget/button | lang options.video | locales",
    )
    for flag in ("--jar", "--mappings", "--assets", "--index"):
        parser.add_argument(flag, help=argparse.SUPPRESS)
    parser.add_argument("--self-test", action="store_true", help="run offline unit tests and exit")
    parser.add_argument("--show-paths", action="store_true", help="print the resolved inputs and exit")

    subparsers = parser.add_subparsers(dest="command")

    klass = subparsers.add_parser(
        "class", parents=[common], help="Mojang/obfuscated names, fields and methods"
    )
    klass.add_argument("query", help="short name, full Mojang name, or obfuscated name")
    klass.add_argument("--filter", help="only rows whose name/type contains this substring")

    method = subparsers.add_parser(
        "method", parents=[common], help="one method's de-obfuscated javap bytecode"
    )
    method.add_argument("class_query")
    method.add_argument("method_query")
    method.add_argument("--timeout", type=int, default=120, help="javap timeout in seconds")

    consts = subparsers.add_parser(
        "consts", parents=[common], help="de-obfuscated static final constants and <clinit>"
    )
    consts.add_argument("class_query")
    consts.add_argument("--filter", help="only constant rows matching this substring")
    consts.add_argument("--no-clinit", action="store_true", help="skip <clinit> bytecode")
    consts.add_argument("--timeout", type=int, default=120, help="javap timeout in seconds")

    lang = subparsers.add_parser("lang", parents=[common], help="translation keys and values")
    lang.add_argument("pattern")
    lang.add_argument("--locale", default="en_us", help="locale code, e.g. en_us or ja_jp")
    lang.add_argument("--limit", type=int, default=40, help="max lines to print (default 40)")
    lang.add_argument("--regex", action="store_true", help="treat pattern as a regex")

    sprite = subparsers.add_parser("sprite", parents=[common], help="GUI sprite paths, sizes, mcmeta")
    sprite.add_argument("pattern")
    sprite.add_argument("--limit", type=int, default=50, help="max sprites to print (default 50)")
    sprite.add_argument("--regex", action="store_true", help="treat pattern as a regex")

    locales = subparsers.add_parser("locales", parents=[common], help="installed locale codes")
    locales.add_argument("--filter", help="only codes/names containing this substring")
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    paths = Paths(args.jar, args.mappings, args.assets, args.index)

    if args.command is None:
        if args.self_test:
            return run_self_test()
        if args.show_paths:
            return cmd_paths(args, paths)
        parser.print_help()
        return 0

    handlers = {
        "class": cmd_class,
        "method": cmd_method,
        "consts": cmd_consts,
        "lang": cmd_lang,
        "sprite": cmd_sprite,
        "locales": cmd_locales,
    }
    try:
        return handlers[args.command](args, paths)
    except RefError as error:
        print("vanilla_ref: %s" % error, file=sys.stderr)
        return 1
    except BrokenPipeError:
        return 0


if __name__ == "__main__":
    sys.exit(main())
