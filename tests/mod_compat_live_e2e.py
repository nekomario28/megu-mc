#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Real-binary mod compatibility E2E: `megu-mod-check` against a live server.

This harness proves one claim end to end: the *shipped* pre-flight checker
agrees with the Python reference classifier on real Modrinth/CurseForge pack
shapes, and the adapted output it produces actually boots the *shipped* server.

Vanilla reference owners (the behaviour under judgement) and the Megu owner of
each fact:

* Modrinth `modrinth.index.json` (formatVersion 1, `game: minecraft`,
  `dependencies.minecraft`, `files[].path`/`env`) and CurseForge
  `manifest.json` (manifestType `minecraftModpack`, `manifestVersion`,
  `minecraft.version`/`modLoaders`, `files[].projectID`/`fileID`). Megu owner:
  `modpack::ModpackManifest` in `mod-adapter-core/src/modpack.rs` and
  `tools/mod_launcher.py`'s ported `load_modpack`; both feed `analyze_modpack`
  and the `megu-modpack-preflight/1` schema this harness diffs field by field.
* Redundant optimisation mods (Sodium/Lithium/FerriteCore class). Vanilla has no
  such notion; the Megu owner is `fallback::BUILTIN_SUPERSEDED_PERF_MODS`,
  consulted before a byte of bytecode runs, so these JARs can never become
  Tier 3 blockers.
* Sponge Mixin annotations (`org/spongepowered/asm/mixin/Mixin`,
  `injection/Inject`, `injection/At`) and the vanilla 1.21.1 lifecycle methods
  they target. Megu owners: `class_mixin_scanner` (JVMS 4 parse),
  `mixin_lifter::STANDARD_TARGETS` (the verified target table), and
  `auto_adapter`'s tier synthesis.
* Loader manifests `fabric.mod.json` and `META-INF/neoforge.mods.toml`. Megu
  owner: `ecosystem_compat::scan_mod_jar_named`.
* The declarative `megu-mod-bundle/1` document and its live install path
  (`src/live_mod_bridge.rs::scan_bundles_dir`/`install_bundle`), which is what
  makes an adapted modpack observable in a running server log.

Tier vocabulary below is the repo's own (`tools/mod_launcher.py` `TIER_NAMES`
and `auto_adapter::AdaptationTier`):

* Tier 0 / Tier 1 -> `native_bundle`: pure-data and declarative/culinary JARs
  adapt to zero-JVM bundles.
* Tier 2 -> `tier2_lifted_shim`: every Mixin site lifts onto a standard hook.
* Tier 3 -> `tier3_fallback_required`: at least one named blocker.
* Tier -1 -> `auto_skipped`: a built-in superseded performance mod.

There is no `.wasm` tier witness: `wasm-mod-runtime` is reached through the
declarative bundle / spine host path, not through `megu-mod-check
--adapt-mods-dir`, so the exact Tier-2 witness the shipped binary can classify
is the Mixin-lifted one built here.

Two modes:

    python3 tests/mod_compat_live_e2e.py --self-test    # hermetic, no binaries
    MEGU_MOD_CHECK_BIN=... python3 tests/mod_compat_live_e2e.py

`--self-test` generates every fixture in a temp tree, proves each archive is
structurally what it claims (ZIP members, JVMS class layout, Mixin annotation
targets and injection points), drives `tools/mod_launcher.py --modpack` over the
clean and blocked Modrinth/CurseForge packs, and pins the skip/fail-closed entry
contract.

Live mode consumes prebuilt inputs and never builds anything (no cargo, no
rustc, no java, no downloader):

    MEGU_MOD_CHECK_BIN           prebuilt `megu-mod-check`
    MEGU_SERVER_BIN              optional prebuilt `megu` server
    MEGU_ZERO_SETUP_JAR          vanilla 1.21.1 server JAR (boot leg only)
    MEGU_ZERO_SETUP_BLOCKS_JSON  generated assets/blocks_1211.json (boot leg only)

A missing `MEGU_MOD_CHECK_BIN` skips observably; a provided-but-invalid input is
a failure, never a skip.

Exit status: 0 every executed check passed or the run skipped with a printed
reason; 1 on any FAIL; 2 on usage errors.
"""

import argparse
import io
import json
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MOD_LAUNCHER = ROOT / "tools" / "mod_launcher.py"

ENV_MOD_CHECK = "MEGU_MOD_CHECK_BIN"
ENV_SERVER = "MEGU_SERVER_BIN"
ENV_JAR = "MEGU_ZERO_SETUP_JAR"
ENV_BLOCKS = "MEGU_ZERO_SETUP_BLOCKS_JSON"

# Deterministic archive timestamps: two runs of a fixture are byte-identical.
FIXED_DATE = (2023, 6, 3, 12, 0, 0)

RUN_TIMEOUT = 180
BOOT_TIMEOUT = 120.0
SHUTDOWN_TIMEOUT = 20.0
STATUS_TIMEOUT = 10.0

# The Minecraft version pinned everywhere: server target, `--mc-version`, and
# every fixture's declared range.
TARGET_MC = "1.21.1"

FORBIDDEN_STDERR = re.compile(
    r"(?i)\b(?:panic(?:ked)?|assertion failed|segmentation fault|stack overflow)\b"
)
SERVER_PANIC = re.compile(r"(?i)panicked at|thread '.*' panicked")

# Adapted tiers the clean mixed directory must produce (see the module docstring).
CLEAN_TIER_TOTALS = {
    "auto_skipped": 3,
    "native_bundle": 4,
    "tier2_lifted_shim": 1,
    "tier3_fallback_required": 0,
}
SUPERSEDED_IDS = ("sodium", "lithium", "ferritecore")
ADAPTED_BUNDLE_IDS = ("example_t0", "example_t0fabric", "example_t1", "example_t1fabric")
TIER2_JAR = "example-t2-mixin-1.0.0.jar"

# Mixin annotation descriptors this harness emits and re-reads.
MIXIN_DESC = "Lorg/spongepowered/asm/mixin/Mixin;"
INJECT_DESC = "Lorg/spongepowered/asm/mixin/injection/Inject;"
AT_DESC = "Lorg/spongepowered/asm/mixin/injection/At;"
OVERWRITE_DESC = "Lorg/spongepowered/asm/mixin/Overwrite;"
# Verified 1.21.1 lifecycle target: `LivingEntity#hurt` at `HEAD` binds the
# `EntityDamagePre` hook in `mixin_lifter::STANDARD_TARGETS`.
LIFTABLE_TARGET = "net/minecraft/world/entity/LivingEntity"
LIFTABLE_METHOD = "hurt"


class HarnessError(RuntimeError):
    """A fixture or environment problem the harness reports as FAIL."""


# ---------------------------------------------------------------------------
# scratch space
# ---------------------------------------------------------------------------


def scratch_root():
    """Scratch root: TMPDIR always wins, then the disk-backed /data/tmp.

    Mirrors the shape `tools/tmp_hygiene.sh` documents, so a host whose /tmp is
    a small tmpfs does not get 8 mod JARs plus an adapted tree written into it.
    """
    override = os.environ.get("TMPDIR")
    if override:
        return Path(override)
    disk_backed = Path("/data/tmp")
    if disk_backed.is_dir():
        return disk_backed
    return Path(tempfile.gettempdir())


def scratch_dir(prefix):
    root = scratch_root()
    root.mkdir(parents=True, exist_ok=True)
    return Path(tempfile.mkdtemp(prefix=prefix, dir=root))


# ---------------------------------------------------------------------------
# deterministic archive builders
# ---------------------------------------------------------------------------


def as_bytes(payload):
    return payload.encode("utf-8") if isinstance(payload, str) else payload


def zip_bytes(entries):
    """Deterministic STORE zip from `{name: str|bytes}`."""
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", compression=zipfile.ZIP_STORED) as archive:
        for name, payload in sorted(entries.items()):
            info = zipfile.ZipInfo(name, date_time=FIXED_DATE)
            info.compress_type = zipfile.ZIP_STORED
            info.external_attr = 0o100644 << 16
            archive.writestr(info, as_bytes(payload))
    return buffer.getvalue()


def jar_members(path):
    """`{member name: bytes}` for one generated archive."""
    with zipfile.ZipFile(path) as archive:
        return {name: archive.read(name) for name in archive.namelist()}


def png_16x16(seed=0xC0):
    """Hand-rolled 16x16 RGBA PNG (zlib + crc32, no third-party deps)."""

    def chunk(tag, payload):
        return (len(payload).to_bytes(4, "big") + tag + payload
                + (zlib.crc32(tag + payload) & 0xFFFFFFFF).to_bytes(4, "big"))

    header = struct.pack(">2I5B", 16, 16, 8, 6, 0, 0, 0)
    rows = bytearray()
    for y in range(16):
        rows.append(0)
        for x in range(16):
            rows += bytes(((seed + x * 13) & 0xFF, (seed + y * 11) & 0xFF,
                           (seed + x * y) & 0xFF, 0xFF))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b""))


# ---------------------------------------------------------------------------
# JVM class-file construction (JVMS 4)
# ---------------------------------------------------------------------------


class ConstantPool:
    """Append-only JVMS constant pool holding only the tags this harness needs."""

    def __init__(self):
        self._entries = []

    def push(self, entry):
        self._entries.append(entry)
        return len(self._entries)

    def utf8(self, text):
        raw = text.encode("utf-8")
        return self.push(b"\x01" + struct.pack(">H", len(raw)) + raw)

    def klass(self, internal_name):
        return self.push(b"\x07" + struct.pack(">H", self.utf8(internal_name)))

    def attribute(self, name, payload):
        return (struct.pack(">H", self.utf8(name))
                + struct.pack(">I", len(payload)) + payload)

    def payload(self):
        return struct.pack(">H", len(self._entries) + 1) + b"".join(self._entries)


def element_string(pool, text):
    return b"s" + struct.pack(">H", pool.utf8(text))


def element_class(pool, descriptor):
    return b"c" + struct.pack(">H", pool.utf8(descriptor))


def element_nested(annotation):
    return b"@" + annotation


def element_array(values):
    return b"[" + struct.pack(">H", len(values)) + b"".join(values)


def annotation_bytes(pool, descriptor, elements=()):
    out = struct.pack(">H", pool.utf8(descriptor)) + struct.pack(">H", len(elements))
    for name, value in elements:
        out += struct.pack(">H", pool.utf8(name)) + value
    return out


def method_bytes(pool, name, descriptor, annotations=()):
    """One `public` method: annotations plus a `return` body."""
    attributes = []
    if annotations:
        attributes.append(pool.attribute(
            "RuntimeVisibleAnnotations",
            struct.pack(">H", len(annotations)) + b"".join(annotations)))
    attributes.append(pool.attribute(
        "Code",
        struct.pack(">HHI", 0, 1, 1) + b"\xb1" + struct.pack(">HH", 0, 0)))
    out = struct.pack(">HHHH", 0x0001, pool.utf8(name), pool.utf8(descriptor),
                      len(attributes))
    return out + b"".join(attributes)


def class_file(pool, this_index, super_index, methods, class_attributes=()):
    out = bytearray()
    out += b"\xca\xfe\xba\xbe" + struct.pack(">HH", 0, 61)
    out += pool.payload()
    out += struct.pack(">HHH", 0x0021, this_index, super_index)
    out += struct.pack(">H", 0)                    # interfaces
    out += struct.pack(">H", 0)                    # fields
    out += struct.pack(">H", len(methods)) + b"".join(methods)
    out += struct.pack(">H", len(class_attributes)) + b"".join(class_attributes)
    return bytes(out)


def mixin_class(member_name, target_class, handler_name, annotation, at_point=None,
                target_method=None):
    """A valid `.class` carrying `@Mixin(<target>)` plus one method annotation.

    `handler_name` is the mixin class's own method; `target_method` is the
    vanilla member the injector names (`method =`), defaulting to the handler.
    `at_point` adds Mixin's `at = @At("<point>")` element. Every pool entry is
    registered before the pool is serialised, so indices are final when the body
    is written.
    """
    pool = ConstantPool()
    this_index = pool.klass(member_name)
    super_index = pool.klass("java/lang/Object")

    if at_point is None:
        method_annotation = annotation_bytes(pool, annotation)
    else:
        at_annotation = annotation_bytes(
            pool, AT_DESC, [("value", element_string(pool, at_point))])
        method_annotation = annotation_bytes(pool, annotation, [
            ("method", element_string(pool, target_method or handler_name)),
            ("at", element_nested(at_annotation)),
        ])
    class_annotation = annotation_bytes(pool, MIXIN_DESC, [
        ("value", element_array([element_class(pool, f"L{target_class};")])),
    ])
    class_attributes = [pool.attribute(
        "RuntimeVisibleAnnotations", struct.pack(">H", 1) + class_annotation)]
    methods = [method_bytes(pool, handler_name, "()V", [method_annotation])]
    return class_file(pool, this_index, super_index, methods, class_attributes)


def plain_class(internal_name, marker):
    """A valid loader/entrypoint `.class` with no Mixin annotations.

    `marker` is a constant-pool string naming the loader API the mod is written
    against, so the class carries a realistic pool without being injectable.
    """
    pool = ConstantPool()
    this_index = pool.klass(internal_name)
    super_index = pool.klass("java/lang/Object")
    pool.utf8(marker)
    methods = [method_bytes(pool, "<init>", "()V")]
    return class_file(pool, this_index, super_index, methods)


# ---------------------------------------------------------------------------
# JVM class-file re-reading: the fixture's own structural proof
# ---------------------------------------------------------------------------


class _Reader:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def take(self, count):
        end = self.pos + count
        if end > len(self.data):
            raise HarnessError(f"truncated .class at byte {self.pos}")
        chunk = self.data[self.pos:end]
        self.pos = end
        return chunk

    def u1(self):
        return self.take(1)[0]

    def u2(self):
        return struct.unpack(">H", self.take(2))[0]

    def u4(self):
        return struct.unpack(">I", self.take(4))[0]


def _descriptor_name(descriptor):
    if descriptor.startswith("L") and descriptor.endswith(";"):
        return descriptor[1:-1]
    return descriptor


def parse_class_file(data):
    """Read a `.class` the way a JVM class reader does.

    Returns `{"this", "annotations", "methods"}` where an annotation is
    `{"type": descriptor, "elements": {name: value}}` and a value is a string, a
    class name, an `(type, const)` enum tuple, a list, or a nested annotation.
    Any malformed byte raises `HarnessError`, which is what makes this a
    fail-closed proof of the fixture rather than a description of it.
    """
    reader = _Reader(data)
    if reader.u4() != 0xCAFE_BABE:
        raise HarnessError("bad .class magic")
    reader.u2()                                   # minor version
    reader.u2()                                   # major version
    count = reader.u2()
    if count == 0:
        raise HarnessError("empty constant pool")
    pool = [None] * count
    index = 1
    while index < count:
        tag = reader.u1()
        if tag == 1:
            pool[index] = ("utf8", reader.take(reader.u2()).decode("utf-8"))
        elif tag == 3:
            pool[index] = ("int", struct.unpack(">i", reader.take(4))[0])
        elif tag == 7:
            pool[index] = ("class", reader.u2())
        else:
            raise HarnessError(f"unsupported constant pool tag {tag}")
        index += 1

    def utf8(slot):
        if not 0 < slot < count or pool[slot] is None or pool[slot][0] != "utf8":
            raise HarnessError(f"constant pool slot {slot} is not a Utf8")
        return pool[slot][1]

    def class_name(slot):
        if not 0 < slot < count or pool[slot] is None:
            raise HarnessError(f"constant pool slot {slot} is empty")
        kind, value = pool[slot]
        if kind == "class":
            return utf8(value)
        if kind == "utf8":
            return _descriptor_name(value)
        raise HarnessError(f"constant pool slot {slot} is not a class reference")

    def read_element_value(source):
        tag = chr(source.u1())
        if tag == "s":
            return utf8(source.u2())
        if tag == "c":
            return class_name(source.u2())
        if tag == "I":
            slot = source.u2()
            if pool[slot] is None or pool[slot][0] != "int":
                raise HarnessError("annotation int is not a constant")
            return pool[slot][1]
        if tag == "e":
            return (source.u2(), source.u2())
        if tag == "@":
            return read_annotation(source)
        if tag == "[":
            return [read_element_value(source) for _ in range(source.u2())]
        raise HarnessError(f"unsupported annotation element tag {tag!r}")

    def read_annotation(source):
        annotation = {"type": utf8(source.u2()), "elements": {}}
        for _ in range(source.u2()):
            name = utf8(source.u2())
            annotation["elements"][name] = read_element_value(source)
        return annotation

    def read_attributes():
        attributes = []
        for _ in range(reader.u2()):
            name = utf8(reader.u2())
            attributes.append((name, reader.take(reader.u4())))
        return attributes

    def annotations_of(attributes):
        found = []
        for name, payload in attributes:
            if name not in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
                continue
            sub = _Reader(payload)
            for _ in range(sub.u2()):
                found.append(read_annotation(sub))
            if sub.pos != len(payload):
                raise HarnessError("trailing bytes in an annotations attribute")
        return found

    reader.u2()                                   # access flags
    this_name = class_name(reader.u2())
    reader.u2()                                   # super class
    reader.take(2 * reader.u2())                  # interfaces
    for _ in range(reader.u2()):                  # fields
        reader.u2()
        reader.u2()
        reader.u2()
        read_attributes()
    methods = []
    for _ in range(reader.u2()):
        reader.u2()                               # access flags
        name = utf8(reader.u2())
        descriptor = utf8(reader.u2())
        methods.append({"name": name, "descriptor": descriptor,
                        "annotations": annotations_of(read_attributes())})
    class_annotations = annotations_of(read_attributes())
    if reader.pos != len(data):
        raise HarnessError("trailing bytes after the class body")
    return {"this": this_name, "annotations": class_annotations,
            "methods": methods}


# ---------------------------------------------------------------------------
# loader metadata and mod data helpers
# ---------------------------------------------------------------------------


def fabric_manifest(mod_id, *, mc_range=TARGET_MC, version="1.0.0", name=None,
                    mixins=None, entrypoints=None, extra_depends=None):
    """A realistic `fabric.mod.json` (schemaVersion 1)."""
    document = {
        "schemaVersion": 1,
        "id": mod_id,
        "version": version,
        "name": name or mod_id.replace("_", " ").title(),
        "description": "Synthetic compatibility fixture for the Megu E2E harness.",
        "authors": ["Megu CI"],
        "license": "LGPL-3.0-or-later",
        "environment": "*",
        "entrypoints": entrypoints or {},
        "depends": {"fabricloader": ">=0.16.0", "minecraft": mc_range},
    }
    if mixins:
        document["mixins"] = mixins
    if extra_depends:
        document["depends"].update(extra_depends)
    return json.dumps(document, indent=2, sort_keys=True)


def neoforge_manifest(mod_id, *, mc_range="[1.21.1,1.22)", version="1.0.0",
                      display_name=None):
    """A realistic `META-INF/neoforge.mods.toml`."""
    lines = [
        'modLoader="javafml"',
        'loaderVersion="[4,)"',
        'license="LGPL-3.0-or-later"',
        "",
        "[[mods]]",
        f'modId="{mod_id}"',
        f'version="{version}"',
        'displayName="%s"' % (display_name or mod_id.replace("_", " ").title()),
        'description="Synthetic compatibility fixture for the Megu E2E harness."',
        "",
        f"[[dependencies.{mod_id}]]",
        'modId="neoforge"',
        'type="required"',
        'versionRange="[21.1.93,)"',
        'ordering="NONE"',
        'side="BOTH"',
        "",
        f"[[dependencies.{mod_id}]]",
        'modId="minecraft"',
        'type="required"',
        f'versionRange="{mc_range}"',
        'ordering="NONE"',
        'side="BOTH"',
    ]
    return "\n".join(lines) + "\n"


def recipe_json(namespace, name, path, document):
    return {(f"data/{namespace}/{path}/{name}.json"): json.dumps(document, indent=2)}


def shapeless_recipe(namespace, name, ingredient, result_item, count=1):
    """A `minecraft:crafting_shapeless` recipe in the generic recipe schema."""
    return recipe_json(namespace, name, "recipe", {
        "type": "minecraft:crafting_shapeless",
        "category": "misc",
        "ingredients": [{"item": ingredient}],
        "result": {"id": result_item, "count": count},
    })


def cooking_recipe(namespace, name, ingredient, result_item, count=1):
    """A Farmer's-Delight-family cooking recipe (culinary discovery input)."""
    return recipe_json(namespace, name, "recipe", {
        "type": f"{namespace}:cooking",
        "ingredients": [{"item": ingredient}],
        "result": {"id": result_item, "count": count},
        "cookingtime": 200,
        "experience": 0.35,
        "container": {"item": "minecraft:bowl"},
    })


def cutting_recipe(namespace, name, ingredient, outputs):
    """A Farmer's-Delight-family cutting recipe (culinary discovery input)."""
    return recipe_json(namespace, name, "recipe", {
        "type": f"{namespace}:cutting",
        "ingredients": [{"item": ingredient}],
        "result": [{"item": item, "count": count} for item, count in outputs],
        "tool": {"tag": "c:knives"},
    })


def loot_modifier(namespace, name, item):
    return {(f"data/{namespace}/loot_modifiers/{name}.json"): json.dumps({
        "type": f"{namespace}:add_item",
        "conditions": [],
        "item": item,
    }, indent=2)}


def tag_json(namespace, domain, name, values):
    return {(f"data/{namespace}/tags/{domain}/{name}.json"): json.dumps({
        "replace": False,
        "values": list(values),
    }, indent=2)}


def loot_table(namespace, name, item):
    return {(f"data/{namespace}/loot_table/blocks/{name}.json"): json.dumps({
        "type": "minecraft:block",
        "pools": [{"rolls": 1,
                   "entries": [{"type": "minecraft:item", "name": item}]}],
    }, indent=2)}


def blockstate_json(namespace, name):
    return {(f"assets/{namespace}/blockstates/{name}.json"): json.dumps({
        "variants": {"": {"model": f"{namespace}:block/{name}"}},
    }, indent=2)}


def block_model_json(namespace, name):
    return {(f"assets/{namespace}/models/block/{name}.json"): json.dumps({
        "parent": "minecraft:block/cube_all",
        "textures": {"all": f"{namespace}:block/{name}"},
    }, indent=2)}


def texture_png(namespace, name):
    return {(f"assets/{namespace}/textures/block/{name}.png"): png_16x16()}


def lang_json(namespace, code, entries):
    return {(f"assets/{namespace}/lang/{code}.json"): json.dumps(
        entries, ensure_ascii=False, indent=2, sort_keys=True)}


# ---------------------------------------------------------------------------
# the fixture roster
# ---------------------------------------------------------------------------


def tier0_neoforge_jar():
    """Tier 0 content mod: NeoForge manifest, recipe, loot table, ja_jp lang."""
    namespace = "example_t0"
    entries = {"META-INF/neoforge.mods.toml": neoforge_manifest(
        namespace, display_name="Example T0 Content")}
    entries.update(shapeless_recipe(namespace, "steel_ingot",
                                    "minecraft:iron_ingot",
                                    "example_t0:steel_ingot", 2))
    entries.update(loot_table(namespace, "steel_block", "example_t0:steel_block"))
    entries.update(blockstate_json(namespace, "steel_block"))
    entries.update(block_model_json(namespace, "steel_block"))
    entries.update(texture_png(namespace, "steel_block"))
    entries.update(lang_json(namespace, "ja_jp", {
        "block.example_t0.steel_block": "鋼鉄ブロック",
        "item.example_t0.steel_ingot": "鋼鉄インゴット",
    }))
    entries.update(lang_json(namespace, "en_us", {
        "block.example_t0.steel_block": "Steel Block",
        "item.example_t0.steel_ingot": "Steel Ingot",
    }))
    return zip_bytes(entries)


def tier0_fabric_jar():
    """Tier 0 content mod: Fabric manifest, item tag, recipe and blockstate."""
    namespace = "example_t0fabric"
    entries = {"fabric.mod.json": fabric_manifest(namespace)}
    entries.update(shapeless_recipe(namespace, "alloy_plate",
                                   "minecraft:copper_ingot",
                                   "example_t0fabric:alloy_plate"))
    entries.update(tag_json(namespace, "item", "c/plates",
                            ["example_t0fabric:alloy_plate"]))
    entries.update(blockstate_json(namespace, "alloy_plate_block"))
    entries.update(block_model_json(namespace, "alloy_plate_block"))
    entries.update(texture_png(namespace, "alloy_plate_block"))
    entries.update(lang_json(namespace, "en_us", {
        "block.example_t0fabric.alloy_plate_block": "Alloy Plate Block",
    }))
    return zip_bytes(entries)


def tier1_neoforge_jar():
    """Tier 1 declarative/event mod: cooking data plus real bytecode surface.

    The `.class` names only NeoForge event-bus API classes, so this is a genuine
    event-driven mod whose *data* the adapter serves natively: the culinary
    discovery surface is non-zero, which is the adapter's Tier 1 reading.
    """
    namespace = "example_t1"
    entries = {
        "META-INF/neoforge.mods.toml": neoforge_manifest(
            namespace, display_name="Example T1 Kitchen"),
        "com/example/t1/ExampleMod.class": plain_class(
            "com/example/t1/ExampleMod",
            "net/neoforged/neoforge/event/EventBusSubscriber"),
    }
    entries.update(cooking_recipe(namespace, "hearth_stew",
                                  "minecraft:beef", "example_t1:hearth_stew"))
    entries.update(loot_modifier(namespace, "add_carrot", "minecraft:carrot"))
    entries.update(tag_json(namespace, "item", "c/foods",
                            ["example_t1:hearth_stew"]))
    return zip_bytes(entries)


def tier1_fabric_jar():
    """Tier 1 declarative/event mod: entrypoint class stub plus cutting data."""
    namespace = "example_t1fabric"
    entries = {
        "fabric.mod.json": fabric_manifest(
            namespace, entrypoints={"main": ["com.example.t1fabric.ExampleMod"]}),
        "com/example/t1fabric/ExampleMod.class": plain_class(
            "com/example/t1fabric/ExampleMod",
            "net/fabricmc/fabric/api/event/lifecycle/v1/ServerLifecycleEvents"),
    }
    entries.update(cutting_recipe(namespace, "sliced_apple", "minecraft:apple",
                                  [("example_t1fabric:sliced_apple", 2)]))
    entries.update(lang_json(namespace, "en_us", {
        "item.example_t1fabric.sliced_apple": "Sliced Apple",
    }))
    return zip_bytes(entries)


def tier2_mixin_jar():
    """The exact Tier 2 witness: one `@Inject` at `HEAD` on a liftable target."""
    namespace = "example_t2"
    return zip_bytes({
        "fabric.mod.json": fabric_manifest(namespace,
                                           mixins=["example_t2.mixins.json"]),
        "example_t2.mixins.json": json.dumps({
            "required": True,
            "minVersion": "0.8",
            "package": "com.example.t2.mixin",
            "compatibilityLevel": "JAVA_21",
            "mixins": ["LivingEntityHurtMixin"],
            "injectors": {"defaultRequire": 1},
        }, indent=2),
        "com/example/t2/mixin/LivingEntityHurtMixin.class": mixin_class(
            "com/example/t2/mixin/LivingEntityHurtMixin", LIFTABLE_TARGET,
            "onHurt", INJECT_DESC, "HEAD", target_method=LIFTABLE_METHOD),
        "assets/example_t2/lang/en_us.json": json.dumps(
            {"item.example_t2.trophy": "Trophy"}, indent=2),
    })


def superseded_jar(mod_id, display_name, mixin_target):
    """A plausible Sodium/Lithium/FerriteCore-class optimisation JAR.

    Its contents are deliberately heavy — a Mixin config and a Mixin class — to
    prove the catalog route resolves from the filename *before* any bytecode is
    judged, which is exactly the claim this fixture holds down.
    """
    return zip_bytes({
        "fabric.mod.json": fabric_manifest(
            mod_id, name=display_name, mixins=[f"{mod_id}.mixins.json"]),
        f"{mod_id}.mixins.json": json.dumps({
            "required": True,
            "package": f"com.example.{mod_id}.mixin",
            "compatibilityLevel": "JAVA_21",
            "mixins": ["ClientLevelMixin"],
            "injectors": {"defaultRequire": 1},
        }, indent=2),
        f"com/example/{mod_id}/mixin/ClientLevelMixin.class": mixin_class(
            f"com/example/{mod_id}/mixin/ClientLevelMixin", mixin_target,
            "onRenderLevel", INJECT_DESC, "HEAD"),
        f"assets/{mod_id}/lang/en_us.json": json.dumps(
            {f"modmenu.nameTranslation.{mod_id}": display_name}, indent=2),
    })


def blocked_overwrite_jar():
    """A Tier 3 witness: `@Overwrite` on a target the lifter must refuse."""
    return zip_bytes({
        "fabric.mod.json": fabric_manifest(
            "example_unsupported",
            mixins=["example_unsupported.mixins.json"]),
        "example_unsupported.mixins.json": json.dumps({
            "required": True,
            "package": "com.example.unsupported",
            "compatibilityLevel": "JAVA_21",
            "mixins": ["FarmlandOverwriteMixin"],
        }, indent=2),
        "com/example/unsupported/FarmlandOverwriteMixin.class": mixin_class(
            "com/example/unsupported/FarmlandOverwriteMixin",
            "net/minecraft/world/level/block/FarmlandBlock",
            "randomTick", OVERWRITE_DESC),
    })


def blocked_wrong_mc_jar():
    """A mod that declares a Minecraft range this server cannot run."""
    namespace = "example_wrongmc"
    entries = {"fabric.mod.json": fabric_manifest(namespace, mc_range="1.20.1")}
    entries.update(shapeless_recipe(namespace, "old_relic", "minecraft:gold_nugget",
                                    "example_wrongmc:old_relic"))
    entries.update(lang_json(namespace, "en_us", {
        "item.example_wrongmc.old_relic": "Old Relic",
    }))
    return zip_bytes(entries)


CLEAN_JARS = {
    "example-t0-neoforge-1.0.0.jar": tier0_neoforge_jar,
    "example-t0-fabric-1.0.0.jar": tier0_fabric_jar,
    "example-t1-neoforge-1.0.0.jar": tier1_neoforge_jar,
    "example-t1-fabric-1.0.0.jar": tier1_fabric_jar,
    TIER2_JAR: tier2_mixin_jar,
    "sodium-fabric-0.6.13+mc1.21.1.jar": lambda: superseded_jar(
        "sodium", "Sodium", "net/minecraft/client/renderer/LevelRenderer"),
    "lithium-fabric-0.14.5+mc1.21.1.jar": lambda: superseded_jar(
        "lithium", "Lithium", "net/minecraft/world/level/Level"),
    "ferritecore-7.0.1-neoforge.jar": lambda: superseded_jar(
        "ferritecore", "FerriteCore", "net/minecraft/world/level/Level"),
}

BLOCKED_JARS = {
    "example-unsupported-mixin-1.0.0.jar": blocked_overwrite_jar,
    "example-wrongmc-1.0.0.jar": blocked_wrong_mc_jar,
}


def write_mods_dir(target, roster):
    """Materialise one JAR roster into `target`; returns `{name: path}`."""
    target.mkdir(parents=True, exist_ok=True)
    written = {}
    for name, builder in sorted(roster.items()):
        path = target / name
        path.write_bytes(builder())
        written[name] = path
    return written


# ---------------------------------------------------------------------------
# modpack manifests
# ---------------------------------------------------------------------------


def modrinth_index(name, mc_version, files):
    """A `modrinth.index.json` document (formatVersion 1)."""
    return {
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": "1.0.0",
        "name": name,
        "summary": "Synthetic compatibility fixture for the Megu E2E harness.",
        "dependencies": {
            "minecraft": mc_version,
            "fabric-loader": "0.16.5",
            "neoforge": "21.1.93",
        },
        "files": files,
    }


def modrinth_entry(path, server="required"):
    """One `files[]` entry with the `env`/download shape real packs carry."""
    return {
        "path": path,
        "hashes": {"sha1": "0" * 40, "sha512": "0" * 128},
        "env": {"client": "required", "server": server},
        "downloads": ["https://example.invalid/{}".format(path.rsplit("/", 1)[-1])],
        "fileSize": 4096,
    }


def curseforge_manifest(name, mc_version, files):
    """A CurseForge `manifest.json` document (manifestType minecraftModpack)."""
    return {
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": name,
        "version": "1.0.0",
        "author": "Megu CI",
        "minecraft": {
            "version": mc_version,
            "modLoaders": [{"id": "neoforge-21.1.93", "primary": True}],
        },
        "files": files,
        "overrides": "overrides",
    }


def curseforge_entry(project_id, file_id, file_name, slug):
    return {"projectID": project_id, "fileID": file_id, "required": True,
            "fileName": file_name, "slug": slug}


# Jar paths the clean packs declare: Tier 0/1 content, the Tier 2 witness, the
# flagship adapter's mod id, three superseded perf mods, one client-only shader
# mod, and a datapack.
CLEAN_PACK_MODS = (
    "mods/example-t0-neoforge-1.0.0.jar",
    "mods/example-t0-fabric-1.0.0.jar",
    "mods/example-t1-neoforge-1.0.0.jar",
    "mods/example-t1-fabric-1.0.0.jar",
    "mods/example-t2-mixin-1.0.0.jar",
    "mods/create-1.21.1.jar",
    "mods/sodium-fabric-0.6.13+mc1.21.1.jar",
    "mods/lithium-fabric-0.14.5+mc1.21.1.jar",
    "mods/ferritecore-7.0.1-neoforge.jar",
    "mods/iris-fabric-1.8.0+mc1.21.1.jar",
    "datapacks/example_recipes-1.0.0.zip",
)
# `iris` is a shader-client-only mod: a dedicated server never installs it.
CLIENT_ONLY_PACK_MODS = ("mods/iris-fabric-1.8.0+mc1.21.1.jar",)
# CurseForge names a project by slug, independently of the downloaded file name.
# These carry the exact mod id each fixture JAR's loader manifest declares, so
# the CurseForge pack describes the same projects the Modrinth pack does.
CURSEFORGE_PROJECT_IDS = {
    "example-t0-neoforge-1.0.0.jar": "example_t0",
    "example-t0-fabric-1.0.0.jar": "example_t0fabric",
    "example-t1-neoforge-1.0.0.jar": "example_t1",
    "example-t1-fabric-1.0.0.jar": "example_t1fabric",
    "example-t2-mixin-1.0.0.jar": "example_t2",
    "create-1.21.1.jar": "create",
    "sodium-fabric-0.6.13+mc1.21.1.jar": "sodium",
    "lithium-fabric-0.14.5+mc1.21.1.jar": "lithium",
    "ferritecore-7.0.1-neoforge.jar": "ferritecore",
    "iris-fabric-1.8.0+mc1.21.1.jar": "iris",
}
# Java JARs whose bytecode a dedicated server still has to inspect. The
# reference classifier keys off `infer_candidate_mod_id`, which strips the
# loader token, so the NeoForge and Fabric variants of one mod share a
# candidate id — exactly what a real multi-loader pack looks like.
NEEDS_INSPECTION = ("example-t0", "example-t0", "example-t1", "example-t1",
                    "example-t2-mixin")


def clean_modrinth_pack(mc_version=TARGET_MC):
    files = [modrinth_entry(path,
                            server="unsupported"
                            if path in CLIENT_ONLY_PACK_MODS else "required")
             for path in CLEAN_PACK_MODS]
    return modrinth_index("Example NeoForge Fabric Pack", mc_version, files)


def clean_curseforge_pack(mc_version=TARGET_MC):
    entries = []
    for index, path in enumerate(CLEAN_PACK_MODS):
        if not path.startswith("mods/"):
            continue
        file_name = path.rsplit("/", 1)[-1]
        entries.append(curseforge_entry(1000 + index, 2000 + index, file_name,
                                        CURSEFORGE_PROJECT_IDS[file_name]))
    return curseforge_manifest("Example CurseForge Pack", mc_version, entries)


def write_pack(directory, name, document):
    """Write a standalone index plus the pack archive carrying the same JSON."""
    directory.mkdir(parents=True, exist_ok=True)
    standalone = directory / name
    standalone.write_text(json.dumps(document, indent=2), encoding="utf-8")
    member = "manifest.json" if "manifestType" in document else "modrinth.index.json"
    archive = standalone.with_suffix(
        ".mrpack" if member == "modrinth.index.json" else ".zip")
    archive.write_bytes(zip_bytes({member: json.dumps(document, indent=2)}))
    return standalone, archive


def malformed_traversal_pack():
    """A pack whose entry escapes `mods/`: both analyzers must refuse it (exit 1)."""
    return modrinth_index("Hostile Pack", TARGET_MC, [
        modrinth_entry("mods/../../../etc/passwd"),
        modrinth_entry("mods/example-t0-neoforge-1.0.0.jar"),
    ])


# ---------------------------------------------------------------------------
# reporting
# ---------------------------------------------------------------------------


class Report:
    """PASS/FAIL/SKIP rows with per-check detail, in installer_e2e's shape."""

    def __init__(self):
        self.rows = []

    def pass_(self, name):
        self.rows.append(("PASS", name, []))

    def skip(self, name, reason):
        self.rows.append(("SKIP", name, [str(reason)]))

    def fail(self, name, detail):
        details = detail if isinstance(detail, list) else [str(detail)]
        self.rows.append(("FAIL", name, details))

    def require(self, name, condition, detail):
        if condition:
            self.pass_(name)
            return True
        self.fail(name, detail)
        return False

    def failures(self):
        return sum(1 for status, _, _ in self.rows if status == "FAIL")

    def emit(self, label):
        for status, name, details in self.rows:
            print(f"{status:<4} {name}")
            for detail in details:
                for line in str(detail).splitlines():
                    print(f"      - {line}")
        passed = sum(1 for status, _, _ in self.rows if status == "PASS")
        skipped = sum(1 for status, _, _ in self.rows if status == "SKIP")
        print(f"{label}: {passed} passed, {skipped} skipped, "
              f"{self.failures()} failed")
        return 1 if self.failures() else 0


def check(report, name):
    """Register one self-test check: any exception becomes a FAIL row."""

    def register(function):
        try:
            function()
        except AssertionError as error:
            report.fail(name, str(error) or "assertion failed")
        except HarnessError as error:
            report.fail(name, str(error))
        except Exception as error:  # noqa: BLE001
            report.fail(name, f"{type(error).__name__}: {error}")
        else:
            report.pass_(name)
        return function

    return register


def expect(condition, message):
    if not condition:
        raise AssertionError(message)


# ---------------------------------------------------------------------------
# subprocess helpers
# ---------------------------------------------------------------------------


def fatal_stderr(text):
    """Lines that mean the child crashed rather than reported a verdict."""
    return [line for line in (text or "").splitlines()
            if FORBIDDEN_STDERR.search(line)]


def run_command(argv, *, env=None, cwd=None, timeout=RUN_TIMEOUT):
    return subprocess.run(
        [str(argument) for argument in argv],
        cwd=str(cwd) if cwd else None,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )


def require_binary(path, label):
    candidate = Path(path)
    if not candidate.is_file():
        raise HarnessError(f"missing {label} binary: {candidate}")
    if os.name != "nt" and not os.access(candidate, os.X_OK):
        raise HarnessError(f"{label} binary is not executable: {candidate}")
    return candidate.resolve()


def run_mod_launcher(pack, expected=None):
    """Drive the Python reference classifier; returns `(result, report)`."""
    result = run_command(
        [sys.executable, MOD_LAUNCHER, "--modpack", pack, "--format", "json",
         "--mc-version", TARGET_MC],
        cwd=ROOT,
    )
    crashes = fatal_stderr(result.stderr)
    if crashes:
        raise HarnessError(f"mod_launcher.py wrote fatal stderr: {crashes[0]}")
    if expected is not None and result.returncode != expected:
        raise HarnessError(
            f"mod_launcher.py exited {result.returncode}, expected {expected}"
            f"\nstdout:\n{result.stdout}\nstderr:\n{result.stderr}")
    text = result.stdout.strip()
    if not text:
        # A refused pack reports on stderr and exits non-zero with no report.
        if expected == 0:
            raise HarnessError(
                f"mod_launcher.py emitted no JSON report\nstderr:\n{result.stderr}")
        return result, None
    try:
        document = json.loads(text)
    except ValueError as error:
        raise HarnessError(f"mod_launcher.py did not emit JSON: {error}\n{text}") from error
    return result, document


def launcher_error(result):
    """The failure text of a `--modpack` run that refused the pack."""
    text = (result.stderr or "") + (result.stdout or "")
    lines = [line for line in text.splitlines() if line.strip()]
    return lines[0] if lines else "<no diagnostic>"


def run_mod_check(binary, arguments, expected=None, label="megu-mod-check"):
    """Drive the shipped checker; returns the completed process."""
    result = run_command([binary, *arguments], cwd=ROOT)
    crashes = fatal_stderr(result.stderr)
    if crashes:
        raise HarnessError(f"{label} wrote fatal stderr: {crashes[0]}\n{result.stderr}")
    if expected is not None and result.returncode != expected:
        raise HarnessError(
            f"{label} exited {result.returncode}, expected {expected}"
            f"\narguments: {list(arguments)}"
            f"\nstdout:\n{result.stdout[-4000:]}\nstderr:\n{result.stderr[-4000:]}")
    return result


def parse_json_stdout(result, label):
    try:
        return json.loads(result.stdout)
    except ValueError as error:
        raise HarnessError(
            f"{label} did not emit valid JSON: {error}\n{result.stdout[-2000:]}") from error


def diff_paths(left, right, path="report"):
    """First few structural differences between two decoded reports."""
    problems = []

    def walk(a, b, trail):
        if len(problems) >= 8:
            return
        if type(a) is not type(b):
            problems.append(f"{trail}: {type(a).__name__} vs {type(b).__name__}")
            return
        if isinstance(a, dict):
            for key in sorted(set(a) | set(b)):
                if key not in a:
                    problems.append(f"{trail}.{key}: missing from the checker")
                elif key not in b:
                    problems.append(f"{trail}.{key}: missing from the launcher")
                else:
                    walk(a[key], b[key], f"{trail}.{key}")
            return
        if isinstance(a, list):
            if len(a) != len(b):
                problems.append(f"{trail}: {len(a)} vs {len(b)} entries")
                return
            for index, (left_item, right_item) in enumerate(zip(a, b)):
                walk(left_item, right_item, f"{trail}[{index}]")
            return
        if a != b:
            problems.append(f"{trail}: {a!r} vs {b!r}")

    walk(left, right, path)
    return problems


# ---------------------------------------------------------------------------
# fixture verification
# ---------------------------------------------------------------------------


def verify_jar_structure(name, members):
    """Fail-closed structural check of one generated JAR."""
    names = sorted(members)
    expect(len(names) == len(set(names)), f"{name}: duplicate archive members")
    for member in names:
        expect(not member.startswith("/") and ".." not in member.split("/"),
               f"{name}: unsafe member {member!r}")
    expect("fabric.mod.json" in members or "META-INF/neoforge.mods.toml" in members,
           f"{name}: no loader manifest")
    for member in names:
        if not member.endswith(".class"):
            continue
        parsed = parse_class_file(members[member])
        expect(parsed["this"] == member[:-len(".class")],
               "{}: {} declares this_class {!r}".format(name, member, parsed["this"]))
        expect(parsed["methods"], f"{name}: {member} has no methods")


def verify_mixin_witness(name, members, *, injection, target_method=None,
                         at_point=None):
    """Prove one JAR carries the exact Mixin annotation shape the lifter judges.

    `injection` is the injector descriptor the fixture claims; `target_method`
    and `at_point` pin the elements a liftable `@Inject` site needs. Returns the
    `@Mixin` target list so a caller can assert the vanilla class it names.
    """
    configs = [member for member in sorted(members)
               if member.endswith(".mixins.json")]
    expect(len(configs) == 1, f"{name}: expected one mixin config, found {configs!r}")
    config = json.loads(members[configs[0]].decode("utf-8"))
    registered = config.get("mixins") or []
    expect(registered, f"{name}: the mixin config registers no classes")
    member = "{}/{}.class".format(config.get("package", "").replace(".", "/"),
                              registered[0])
    expect(member in members, f"{name}: registered mixin {member} is absent")
    parsed = parse_class_file(members[member])

    mixin = [annotation for annotation in parsed["annotations"]
             if annotation["type"] == MIXIN_DESC]
    expect(len(mixin) == 1,
           f"{name}: expected one @Mixin annotation, found {len(mixin)}")
    targets = mixin[0]["elements"].get("value")
    expect(isinstance(targets, list) and targets,
           f"{name}: @Mixin target is {targets!r}")

    annotations = parsed["methods"][0]["annotations"]
    expect(len(annotations) == 1,
           f"{name}: expected one method annotation, found {len(annotations)}")
    site = annotations[0]
    expect(site["type"] == injection,
           "{}: injection is {!r}, expected {!r}".format(
               name, site["type"], injection))
    if injection == OVERWRITE_DESC:
        expect(not site["elements"], f"{name}: @Overwrite carries elements")
        return targets
    expect(site["elements"].get("method") == target_method,
           "{}: target method is {!r}, expected {!r}".format(
               name, site["elements"].get("method"), target_method))
    at = site["elements"].get("at")
    expect(isinstance(at, dict) and at.get("type") == AT_DESC,
           f"{name}: @At annotation is {at!r}")
    expect(at["elements"].get("value") == at_point,
           "{}: injection point is {!r}, expected {!r}".format(
               name, at["elements"].get("value"), at_point))
    return targets


# ---------------------------------------------------------------------------
# self-test: fixtures, reference pack analysis, entry contract
# ---------------------------------------------------------------------------


def self_test():
    report = Report()
    root = scratch_dir("megu-mod-compat-self-")
    try:
        jars = write_mods_dir(root / "mods", CLEAN_JARS)
        blocked = write_mods_dir(root / "blocked", BLOCKED_JARS)
        packs = root / "packs"

        @check(report, "fixtures/every-jar-is-a-well-formed-archive")
        def _jar_structure():
            expect(sorted(jars) == sorted(CLEAN_JARS),
                   f"clean roster mismatch: {sorted(jars)!r}")
            expect(sorted(blocked) == sorted(BLOCKED_JARS),
                   f"blocked roster mismatch: {sorted(blocked)!r}")
            for path in list(jars.values()) + list(blocked.values()):
                verify_jar_structure(path.name, jar_members(path))

        @check(report, "fixtures/tier0-neoforge-carries-content-data")
        def _tier0_neoforge():
            members = jar_members(jars["example-t0-neoforge-1.0.0.jar"])
            for required in ("data/example_t0/recipe/steel_ingot.json",
                             "data/example_t0/loot_table/blocks/steel_block.json",
                             "assets/example_t0/blockstates/steel_block.json",
                             "assets/example_t0/lang/ja_jp.json",
                             "assets/example_t0/textures/block/steel_block.png"):
                expect(required in members, f"missing member {required}")
            manifest = members["META-INF/neoforge.mods.toml"].decode("utf-8")
            expect('modId="example_t0"' in manifest, "manifest lost the mod id")
            expect("[[dependencies.example_t0]]" in manifest,
                   "manifest lost the dependency table")
            expect("[1.21.1,1.22)" in manifest, "manifest lost the 1.21.1 range")
            lang = json.loads(members["assets/example_t0/lang/ja_jp.json"])
            expect(lang["block.example_t0.steel_block"] == "鋼鉄ブロック",
                   f"the ja_jp table lost its Japanese value: {lang!r}")
            recipe = json.loads(members["data/example_t0/recipe/steel_ingot.json"])
            expect(recipe["result"]["id"] == "example_t0:steel_ingot",
                   f"the recipe result drifted: {recipe!r}")

        @check(report, "fixtures/tier0-fabric-carries-tag-and-recipe")
        def _tier0_fabric():
            members = jar_members(jars["example-t0-fabric-1.0.0.jar"])
            manifest = json.loads(members["fabric.mod.json"])
            tag = json.loads(members["data/example_t0fabric/tags/item/c/plates.json"])
            expect(manifest["id"] == "example_t0fabric", "wrong fabric mod id")
            expect(manifest["schemaVersion"] == 1, "wrong fabric schemaVersion")
            expect(manifest["depends"]["minecraft"] == TARGET_MC,
                   f"fabric manifest does not pin {TARGET_MC}")
            expect("data/example_t0fabric/recipe/alloy_plate.json" in members,
                   "missing recipe member")
            expect(tag["values"] == ["example_t0fabric:alloy_plate"],
                   "unexpected tag values {!r}".format(tag["values"]))

        @check(report, "fixtures/tier2-witness-is-a-liftable-inject-site")
        def _tier2_witness():
            targets = verify_mixin_witness(
                TIER2_JAR, jar_members(jars[TIER2_JAR]), injection=INJECT_DESC,
                target_method=LIFTABLE_METHOD, at_point="HEAD")
            expect(targets == [LIFTABLE_TARGET],
                   f"the witness targets {targets!r}, expected the verified "
                   f"lifecycle class {LIFTABLE_TARGET!r}")

        @check(report, "fixtures/tier3-witness-is-an-unliftable-overwrite")
        def _tier3_witness():
            targets = verify_mixin_witness(
                "example-unsupported-mixin-1.0.0.jar",
                jar_members(blocked["example-unsupported-mixin-1.0.0.jar"]),
                injection=OVERWRITE_DESC)
            expect(targets, "the @Overwrite witness lost its @Mixin target")

        @check(report, "fixtures/superseded-jars-carry-heavy-mixins")
        def _superseded():
            for mod_id in SUPERSEDED_IDS:
                names = [name for name in jars
                         if name.startswith(mod_id) and name.endswith(".jar")]
                expect(len(names) == 1, f"{mod_id!r} matched {names!r}")
                # Their Mixin surface is what would force Tier 3 if the catalog
                # route did not resolve before the bytecode verdict, so it must
                # really be present in the fixture.
                verify_mixin_witness(names[0], jar_members(jars[names[0]]),
                                     injection=INJECT_DESC,
                                     target_method="onRenderLevel",
                                     at_point="HEAD")

        # -- reference pack analysis ----------------------------------------

        clean_index, clean_mrpack = write_pack(packs, "clean-modrinth.index.json",
                                              clean_modrinth_pack())
        blocked_index, blocked_mrpack = write_pack(packs, "blocked-modrinth.index.json",
                                                   clean_modrinth_pack("1.20.1"))
        cf_index, cf_zip = write_pack(packs, "clean-curseforge-manifest.json",
                                      clean_curseforge_pack())
        cf_blocked_index, cf_blocked_zip = write_pack(
            packs, "blocked-curseforge-manifest.json", clean_curseforge_pack("1.20.1"))
        hostile = packs / "hostile-modrinth.index.json"
        hostile.write_text(json.dumps(malformed_traversal_pack()), encoding="utf-8")

        @check(report, "packs/modrinth-archive-structure")
        def _mrpack_structure():
            for archive_path in (clean_mrpack, blocked_mrpack):
                expect(archive_path.suffix == ".mrpack",
                       f"unexpected suffix {archive_path.suffix!r}")
                members = jar_members(archive_path)
                expect(sorted(members) == ["modrinth.index.json"],
                       f"unexpected .mrpack members {sorted(members)!r}")
                document = json.loads(members["modrinth.index.json"])
                expect(document["formatVersion"] == 1, "wrong formatVersion")
                expect(document["game"] == "minecraft", "wrong game")
                expect(len(document["files"]) == len(CLEAN_PACK_MODS),
                       f"expected {len(CLEAN_PACK_MODS)} files, "
                       f"found {len(document['files'])}")
                expect(all("sha1" in entry["hashes"] for entry in document["files"]),
                       "a files[] entry lost its hashes")

        @check(report, "packs/curseforge-archive-structure")
        def _curseforge_structure():
            for archive_path in (cf_zip, cf_blocked_zip):
                members = jar_members(archive_path)
                expect(sorted(members) == ["manifest.json"],
                       f"unexpected CurseForge members {sorted(members)!r}")
                document = json.loads(members["manifest.json"])
                expect(document["manifestType"] == "minecraftModpack",
                       "wrong manifestType")
                expect(document["manifestVersion"] == 1, "wrong manifestVersion")
                expect(document["minecraft"]["modLoaders"][0]["id"] == "neoforge-21.1.93",
                       "wrong loader id")
                for entry in document["files"]:
                    for key in ("projectID", "fileID", "fileName"):
                        expect(key in entry, f"CurseForge entry lost {key!r}")

        @check(report, "packs/clean-modrinth-passes-with-auto-skips")
        def _clean_modrinth():
            result, document = run_mod_launcher(clean_mrpack, expected=0)
            expect(document["schema"] == "megu-modpack-preflight/1",
                   "unexpected schema {!r}".format(document.get("schema")))
            expect(document["format"] == "modrinth", "unexpected format")
            expect(document["target"] == TARGET_MC, "unexpected target")
            expect(document["version_verdict"]["kind"] == "compatible",
                   "clean pack misjudged: {!r}".format(document["version_verdict"]))
            expect(document["readiness"] == "needs_jar_inspection",
                   "unexpected readiness {!r}".format(document["readiness"]))
            expect(result.returncode == 0,
                   f"clean pack exited {result.returncode}")

        @check(report, "packs/clean-pack-skips-superseded-and-client-mods")
        def _clean_skips():
            _, document = run_mod_launcher(clean_mrpack, expected=0)
            expect(document["skipped_perf_mods"] == sorted(SUPERSEDED_IDS),
                   "superseded skip list {!r}".format(document["skipped_perf_mods"]))
            expect(document["client_only_mods"] == ["iris"],
                   "client-only list {!r}".format(document["client_only_mods"]))
            expect("create" in document["native_mods"],
                   "flagship create is not native: {!r}".format(document["native_mods"]))
            expect("example_recipes-1.0.0.zip" in document["native_mods"],
                   "the datapack is not native: {!r}".format(document["native_mods"]))
            expect(sorted(document["needs_inspection_mods"]) == sorted(NEEDS_INSPECTION),
                   "inspection list {!r}".format(document["needs_inspection_mods"]))
            for entry in document["entries"]:
                if entry["class"] != "superseded_perf_mod":
                    continue
                expect(entry["note"],
                       "the skipped mod {!r} carries no reason".format(entry["path"]))

        @check(report, "packs/standalone-index-agrees-with-the-archive")
        def _standalone_matches():
            _, archive_document = run_mod_launcher(clean_mrpack, expected=0)
            _, index_document = run_mod_launcher(clean_index, expected=0)
            problems = diff_paths(archive_document, index_document)
            expect(not problems,
                   f"the .mrpack and its index disagree: {problems}")

        @check(report, "packs/clean-curseforge-passes")
        def _clean_curseforge():
            for pack in (cf_zip, cf_index):
                result, document = run_mod_launcher(pack, expected=0)
                expect(document["format"] == "curseforge", "unexpected format")
                expect(document["readiness"] == "needs_jar_inspection",
                       "unexpected readiness {!r}".format(document["readiness"]))
                expect(document["skipped_perf_mods"] == sorted(SUPERSEDED_IDS + ("iris",)),
                       "superseded skip list {!r}".format(document["skipped_perf_mods"]))
                expect(document["native_mods"] == ["create"],
                       "flagship create is not the only native mod: {!r}"
                       .format(document["native_mods"]))
                # CurseForge `manifest.json` has no `env` block, so `iris` is
                # classified by BUILTIN_SUPERSEDED_PERF_MODS rather than
                # client-only — matching `megu-mod-check` 1:1.
                expect(document["client_only_mods"] == [],
                       "CurseForge reported client-only mods {!r}"
                       .format(document["client_only_mods"]))
                expect(sorted(document["needs_inspection_mods"]) == [
                    "example-t0", "example-t0fabric", "example-t1",
                    "example-t1fabric", "example-t2"],
                       "inspection list {!r}"
                       .format(document["needs_inspection_mods"]))
                expect(result.returncode == 0,
                       f"clean pack exited {result.returncode}")

        @check(report, "packs/blocked-version-mismatch-fails-closed")
        def _blocked_packs():
            for pack in (blocked_mrpack, blocked_index, cf_blocked_zip,
                         cf_blocked_index):
                result, document = run_mod_launcher(pack, expected=2)
                expect(document["readiness"] == "version_mismatch",
                       "{}: readiness {!r}".format(pack.name, document["readiness"]))
                expect(document["version_verdict"]["kind"] in ("major_mismatch",
                                                              "minor_mismatch"),
                       "{}: verdict {!r}".format(pack.name, document["version_verdict"]))
                expect(document["mc_version_declared"] == "1.20.1",
                       "{}: declared {!r}".format(pack.name, document["mc_version_declared"]))
                expect(result.returncode == 2,
                       f"{pack.name} exited {result.returncode}")

        @check(report, "packs/hostile-entry-and-unreadable-input-refused")
        def _fail_closed_pack():
            hostile_result, _ = run_mod_launcher(hostile, expected=1)
            message = launcher_error(hostile_result)
            expect("traversal" in message,
                   f"the traversal entry was not named: {message!r}")
            expect("mods/" in message,
                   f"the offending entry was not named: {message!r}")
            missing = packs / "does-not-exist.mrpack"
            missing_result, _ = run_mod_launcher(missing, expected=1)
            expect("does not exist" in launcher_error(missing_result),
                   f"an unreadable pack was not named: {launcher_error(missing_result)!r}")

        # -- entry point contract -------------------------------------------

        def scrubbed_environment():
            return {key: value for key, value in os.environ.items()
                    if key not in (ENV_MOD_CHECK, ENV_SERVER, ENV_JAR, ENV_BLOCKS)}

        @check(report, "entry/skips-when-env-is-unset")
        def _skip_when_unset():
            environment = scrubbed_environment()
            expect(ENV_MOD_CHECK not in environment,
                   "the environment still provides the checker")
            result = run_command([sys.executable, Path(__file__).resolve()],
                                 env=environment)
            expect(result.returncode == 0,
                   f"unset inputs exited {result.returncode}: "
                   f"{result.stderr[:400]}")
            expect(result.stdout.startswith(f"SKIP: {ENV_MOD_CHECK}"),
                   f"no observable SKIP reason: {result.stdout[:400]!r}")

        @check(report, "entry/fails-on-provided-but-invalid-bin")
        def _fail_on_invalid_bin():
            environment = scrubbed_environment()
            environment[ENV_MOD_CHECK] = str(
                scratch_root() / "no-such-megu-mod-check")
            result = run_command([sys.executable, Path(__file__).resolve()],
                                 env=environment)
            expect(result.returncode == 1,
                   f"an invalid checker path exited {result.returncode}, not 1")
            expect(result.stdout.startswith("FAIL:"),
                   f"an invalid checker was not a FAIL: {result.stdout[:400]!r}")
            expect("SKIP" not in result.stdout,
                   f"an invalid checker was skipped: {result.stdout[:400]!r}")
            expect(ENV_MOD_CHECK in result.stdout,
                   f"the invalid input was not named: {result.stdout[:400]!r}")

        @check(report, "entry/server-inputs-must-be-complete")
        def _server_inputs_complete():
            environment = scrubbed_environment()
            # A valid checker plus a server binary but no JAR/blocks JSON: the
            # boot leg's inputs are incomplete, which is a failure, not a skip.
            environment[ENV_MOD_CHECK] = str(Path(__file__).resolve())
            environment[ENV_SERVER] = str(Path(__file__).resolve())
            result = run_command([sys.executable, Path(__file__).resolve()],
                                 env=environment)
            expect(result.returncode == 1,
                   f"incomplete server inputs exited {result.returncode}, not 1")
            expect(ENV_JAR in result.stdout,
                   f"the missing input was not named: {result.stdout[:400]!r}")

        return report.emit("self-test")
    finally:
        shutil.rmtree(root, ignore_errors=True)


# ---------------------------------------------------------------------------
# live mode
# ---------------------------------------------------------------------------


def live_input_problems(checker, server, jar, blocks_json):
    """Name every unusable live input: a provided-but-invalid value is a FAIL."""
    problems = []
    if checker is None:
        problems.append(f"{ENV_MOD_CHECK} is not set")
    else:
        candidate = Path(checker)
        if not candidate.is_file():
            problems.append(f"{ENV_MOD_CHECK} does not exist or is not a file: {candidate}")
        elif os.name != "nt" and not os.access(candidate, os.X_OK):
            problems.append(f"{ENV_MOD_CHECK} is not executable: {candidate}")
    boot_inputs = ((ENV_SERVER, server), (ENV_JAR, jar), (ENV_BLOCKS, blocks_json))
    missing_names = [name for name, value in boot_inputs if not value]
    present = [(name, value) for name, value in boot_inputs if value]
    if present and missing_names:
        for name in missing_names:
            problems.append(f"{name} is required for the boot leg once {present[0][0]} is set")
    for name, value in present:
        if not Path(value).exists():
            problems.append(f"{name} does not exist: {value}")
    return problems


def verify_preflight(document):
    """Schema fields every `megu-modpack-preflight/1` report must carry."""
    problems = []
    for key in ("schema", "pack_name", "pack_version", "format",
                "mc_version_declared", "target", "loaders", "version_verdict",
                "entries", "readiness", "skipped_perf_mods", "client_only_mods",
                "native_mods", "needs_inspection_mods"):
        if key not in document:
            problems.append(f"missing key {key!r}")
    if problems:
        return problems
    if document["schema"] != "megu-modpack-preflight/1":
        problems.append("unexpected schema {!r}".format(document["schema"]))
    if document["target"] != TARGET_MC:
        problems.append("target is {!r}, expected {!r}".format(document["target"], TARGET_MC))
    for entry in document["entries"]:
        for key in ("path", "candidate_mod_id", "class", "note"):
            if key not in entry:
                problems.append("entry {!r} lost {!r}".format(entry.get("path"), key))
                break
    return problems


def verify_adaptation_report(document, jars_found):
    """Schema fields every `megu-mods-dir-adaptation/1` report must carry."""
    problems = []
    for key in ("schema", "dir", "jars_found", "non_jar_entries", "totals",
                "verdict", "audit_notes", "dependency_resolution", "jars"):
        if key not in document:
            problems.append(f"missing key {key!r}")
    if problems:
        return problems
    if document["schema"] != "megu-mods-dir-adaptation/1":
        problems.append("unexpected schema {!r}".format(document["schema"]))
    if document["jars_found"] != jars_found:
        problems.append(f"jars_found is {document['jars_found']!r}, "
                        f"expected {jars_found}")
    if len(document["jars"]) != jars_found:
        problems.append(
            f"the per-JAR array holds {len(document['jars'])} entries")
    for tier in CLEAN_TIER_TOTALS:
        if tier not in document["totals"]:
            problems.append(f"totals lost the {tier!r} tier")
    for jar in document["jars"]:
        for key in ("jar", "inferred_mod_id", "tier", "blockers", "data_bundle",
                    "mixin_scan"):
            if key not in jar:
                problems.append("per-JAR entry {!r} lost {!r}".format(jar.get("jar"), key))
                break
    return problems


def jars_in_tier(document, tier):
    return sorted(jar["jar"] for jar in document["jars"] if jar["tier"] == tier)


def live_pack_legs(report, checker, root):
    """Cross-check `--modpack` against `tools/mod_launcher.py` on both packs."""
    packs = root / "packs"
    packs.mkdir(parents=True, exist_ok=True)
    clean_mrpack = packs / "clean-modrinth.mrpack"
    clean_mrpack.write_bytes(zip_bytes({
        "modrinth.index.json": json.dumps(clean_modrinth_pack(), indent=2)}))
    blocked_mrpack = packs / "blocked-modrinth.mrpack"
    blocked_mrpack.write_bytes(zip_bytes({
        "modrinth.index.json": json.dumps(clean_modrinth_pack("1.20.1"), indent=2)}))
    clean_zip = packs / "clean-curseforge.zip"
    clean_zip.write_bytes(zip_bytes({
        "manifest.json": json.dumps(clean_curseforge_pack(), indent=2)}))
    blocked_zip = packs / "blocked-curseforge.zip"
    blocked_zip.write_bytes(zip_bytes({
        "manifest.json": json.dumps(clean_curseforge_pack("1.20.1"), indent=2)}))
    hostile = packs / "hostile-modrinth.index.json"
    hostile.write_text(json.dumps(malformed_traversal_pack()), encoding="utf-8")

    def agreement(name, pack, expected_exit, expected_readiness):
        result = run_mod_check(
            checker, ["--modpack", pack, "--mc-version", TARGET_MC, "--json"],
            expected=expected_exit,
            label=f"megu-mod-check --modpack {pack.name}")
        document = parse_json_stdout(result, "megu-mod-check --modpack")
        problems = verify_preflight(document)
        if document.get("readiness") != expected_readiness:
            problems.append("readiness {!r}, expected {!r}".format(
                document.get("readiness"), expected_readiness))
        report.require(f"{name}/schema", not problems, problems or "schema OK")
        reference_result, reference = run_mod_launcher(pack, expected=expected_exit)
        problems = diff_paths(document, reference)
        problems += diff_paths({"exit": result.returncode},
                               {"exit": reference_result.returncode})
        report.require(f"{name}/agrees-with-mod_launcher", not problems,
                       problems or "identical report and exit code")

    agreement("live/pack-clean-modrinth", clean_mrpack, 0, "needs_jar_inspection")
    agreement("live/pack-clean-curseforge", clean_zip, 0, "needs_jar_inspection")
    agreement("live/pack-blocked-modrinth", blocked_mrpack, 2, "version_mismatch")
    agreement("live/pack-blocked-curseforge", blocked_zip, 2, "version_mismatch")

    result = run_mod_check(checker, ["--modpack", hostile, "--mc-version", TARGET_MC,
                                     "--json"], expected=1,
                           label="megu-mod-check hostile pack")
    report.require("live/pack-hostile-entry-refused", result.returncode == 1,
                   f"hostile pack exited {result.returncode}"
                   f"\n{result.stderr}")
    reference, _ = run_mod_launcher(hostile, expected=1)
    report.require("live/pack-hostile-agrees-with-mod_launcher",
                   reference.returncode == 1, "the launcher disagreed")

    result = run_mod_check(checker, ["--modpack", packs / "does-not-exist.mrpack",
                                     "--json"], expected=1,
                           label="megu-mod-check missing pack")
    report.require("live/pack-unreadable-input-exit-1", result.returncode == 1,
                   f"missing pack exited {result.returncode}")


def live_adapt_legs(report, checker, root):
    """Adapt the mixed directory with the shipped checker; audit its output."""
    clean = root / "mods"
    write_mods_dir(clean, CLEAN_JARS)
    out = root / "adapted"
    result = run_mod_check(checker, ["--adapt-mods-dir", clean, "--out", out, "--json"],
                          expected=0, label="megu-mod-check --adapt-mods-dir (clean)")
    document = parse_json_stdout(result, "megu-mod-check --adapt-mods-dir (clean)")

    problems = verify_adaptation_report(document, len(CLEAN_JARS))
    report.require("live/adapt-schema", not problems, problems or "schema OK")

    problems = []
    if document.get("totals") != CLEAN_TIER_TOTALS:
        problems.append("totals {!r} != {!r}".format(
            document.get("totals"), CLEAN_TIER_TOTALS))
    if document.get("verdict") != "adapted":
        problems.append("verdict {!r} != 'adapted'".format(document.get("verdict")))
    if document.get("non_jar_entries") != 0:
        problems.append("non_jar_entries is {!r}".format(document.get("non_jar_entries")))
    report.require("live/adapt-tier-counts", not problems,
                   problems or "exact tier totals")

    problems = []
    superseded = jars_in_tier(document, "auto_skipped")
    for mod_id in SUPERSEDED_IDS:
        if not any(name.startswith(mod_id) for name in superseded):
            problems.append(f"{mod_id} was not auto-skipped: {superseded!r}")
    blockers = jars_in_tier(document, "tier3_fallback_required")
    if blockers:
        problems.append(f"a performance mod became a blocker: {blockers!r}")
    report.require("live/adapt-superseded-mods-never-block", not problems,
                   problems or "superseded mods skipped, no blockers")

    problems = []
    tier2 = jars_in_tier(document, "tier2_lifted_shim")
    if tier2 != [TIER2_JAR]:
        problems.append(f"the Mixin witness landed in {tier2!r}")
    else:
        entry = next(jar for jar in document["jars"] if jar["jar"] == TIER2_JAR)
        scan = entry.get("mixin_scan") or {}
        if scan.get("verdict") != "fully_liftable":
            problems.append("mixin verdict {!r}".format(scan.get("verdict")))
        if not [binding for binding in scan.get("lifted_hooks", [])]:
            problems.append("no lifted hook was reported")
        if entry.get("blockers"):
            problems.append("the Tier 2 witness carries blockers: {!r}".format(
                entry["blockers"]))
    report.require("live/adapt-tier2-witness", not problems,
                   problems or "one fully lifted shim")

    problems = []
    blockstates = set()
    recipes = set()
    for jar in document["jars"]:
        bundle = jar.get("data_bundle") or {}
        blockstates.update(bundle.get("blockstates", []))
        recipes.update(bundle.get("recipes", []))
    for wanted in ("example_t0:steel_block", "example_t0fabric:alloy_plate_block"):
        if wanted not in blockstates:
            problems.append(f"blockstate {wanted!r} missing from {sorted(blockstates)!r}")
    for wanted in ("example_t0:steel_ingot", "example_t0fabric:alloy_plate"):
        if wanted not in recipes:
            problems.append(f"recipe {wanted!r} missing from {sorted(recipes)!r}")
    report.require("live/adapt-data-output", not problems,
                   problems or "blockstates and recipes discovered")

    written = out / "adaptation-report.json"
    problems = []
    if not written.is_file():
        problems.append("adaptation-report.json was not written to --out")
    else:
        problems.extend(diff_paths(
            json.loads(written.read_text(encoding="utf-8")), document))
    report.require("live/adapt-report-file", not problems,
                   problems or "the written report matches stdout")

    problems = []
    bundles = sorted(path.name for path in out.glob("*.bundle.json"))
    expected = sorted(f"{mod_id}.bundle.json" for mod_id in ADAPTED_BUNDLE_IDS)
    if bundles != expected:
        problems.append(f"emitted bundles {bundles!r} != {expected!r}")
    for path in sorted(out.glob("*.bundle.json")):
        try:
            bundle = json.loads(path.read_text(encoding="utf-8"))
        except ValueError as error:
            problems.append(f"{path.name} is not JSON: {error}")
            continue
        if bundle.get("schema") != "megu-mod-bundle/1":
            problems.append("{} schema {!r}".format(path.name, bundle.get("schema")))
        if not bundle.get("mod_id"):
            problems.append(f"{path.name} carries no mod_id")
    report.require("live/adapt-bundles", not problems,
                   problems or f"{len(bundles)} validated bundles")

    # Determinism: the same directory adapted twice must report identically.
    second = root / "adapted-second"
    repeat = run_mod_check(checker, ["--adapt-mods-dir", clean, "--out", second,
                                     "--json"], expected=0,
                           label="megu-mod-check --adapt-mods-dir (repeat)")
    problems = diff_paths(parse_json_stdout(repeat, "adapt (repeat)"), document)
    problems += diff_paths(sorted(path.name for path in second.glob("*.bundle.json")),
                           bundles)
    report.require("live/adapt-deterministic", not problems,
                   problems or "two runs report identically")

    blocked_dir = root / "blocked"
    write_mods_dir(blocked_dir, BLOCKED_JARS)
    blocked_out = root / "blocked-adapted"
    result = run_mod_check(checker, ["--adapt-mods-dir", blocked_dir,
                                     "--out", blocked_out, "--json"], expected=2,
                           label="megu-mod-check --adapt-mods-dir (blocked)")
    document = parse_json_stdout(result, "megu-mod-check --adapt-mods-dir (blocked)")
    problems = verify_adaptation_report(document, len(BLOCKED_JARS))
    if document.get("verdict") != "requires_fallback":
        problems.append("verdict {!r} != 'requires_fallback'".format(document.get("verdict")))
    blockers = jars_in_tier(document, "tier3_fallback_required")
    if blockers != sorted(BLOCKED_JARS):
        problems.append(f"tier3 JARs {blockers!r} != {sorted(BLOCKED_JARS)!r}")
    for jar in document["jars"]:
        if not jar.get("blockers"):
            problems.append("{} produced no named blocker".format(jar.get("jar")))
    if sorted(path.name for path in blocked_out.glob("*.bundle.json")):
        problems.append("a blocked JAR still emitted a native bundle")
    report.require("live/adapt-blocked-is-a-blocker", not problems,
                   problems or "both JARs are named Tier 3 blockers (exit 2)")
    return out


def status_ping(game_port):
    """One bounded protocol-767 status ping against a loopback server."""
    def vint(value):
        out = bytearray()
        while True:
            byte = value & 0x7F
            value >>= 7
            out.append(byte | (0x80 if value else 0))
            if not value:
                return bytes(out)

    def frame(packet_id, content=b""):
        body = vint(packet_id) + content
        return vint(len(body)) + body

    def recv_exact(sock, count):
        out = bytearray()
        while len(out) < count:
            chunk = sock.recv(count - len(out))
            if not chunk:
                raise HarnessError("status ping: unexpected EOF")
            out.extend(chunk)
        return bytes(out)

    def recv_vint(sock):
        value = 0
        for shift in range(0, 35, 7):
            byte = recv_exact(sock, 1)[0]
            value |= (byte & 0x7F) << shift
            if not byte & 0x80:
                return value
        raise HarnessError("status ping: oversized VarInt")

    handshake = (vint(767) + vint(9) + b"localhost"
                 + struct.pack(">H", game_port) + vint(1))
    with socket.create_connection(("127.0.0.1", game_port),
                                  timeout=STATUS_TIMEOUT) as sock:
        sock.settimeout(STATUS_TIMEOUT)
        sock.sendall(frame(0, handshake) + frame(0))
        response = recv_exact(sock, recv_vint(sock))
    if b"megu" not in response or b"767" not in response:
        raise HarnessError(f"status ping: unexpected response {response[:160]!r}")


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def server_environment(game_port, jar, version_dir, world_dir, mods_dir):
    """Child environment for one boot: every inherited `MEGU_*` is dropped.

    The sandbox decides the whole configuration, so an ambient `MEGU_MODS_DIR`
    or `MEGU_VANILLA_JAR` cannot supply an input this harness believes it
    controls.
    """
    environment = {key: value for key, value in os.environ.items()
                   if not key.startswith("MEGU_")}
    environment.update({
        "MEGU_BIND_ADDR": "127.0.0.1",
        "MEGU_PORT": str(game_port),
        "MEGU_SEED": "12026",
        "MEGU_RESOURCE_PACK_URL": "",
        "MEGU_VANILLA_JAR": str(jar),
        "MEGU_VERSION_DIR": str(version_dir),
        "MEGU_WORLD_DIR": str(world_dir),
        "MEGU_MODS_DIR": str(mods_dir),
        "MEGU_ENABLE_QUERY": "0",
        "MEGU_ANTICHEAT": "off",
    })
    return environment


def live_boot_leg(report, server, jar, blocks_json, adapted_dir, root):
    """Boot the shipped server on the adapted output; shut it down cleanly."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from zero_setup_singleplayer_test import blocks_json_problems

    problems = blocks_json_problems(Path(blocks_json))
    if problems:
        report.fail("live/boot-blocks-json", problems)
        return
    report.pass_("live/boot-blocks-json")

    sandbox = root / "boot"
    assets = sandbox / "assets"
    world = sandbox / "world"
    mods = sandbox / "mods"
    for directory in (assets, world, mods):
        directory.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(blocks_json), assets / "blocks_1211.json")
    for path in sorted(adapted_dir.glob("*.bundle.json")):
        shutil.copyfile(path, mods / path.name)

    game_port = free_port()
    environment = server_environment(game_port, jar, assets, world, mods)
    log_path = sandbox / "server.log"
    exit_code = None
    timed_out = False
    with log_path.open("w", encoding="utf-8") as log:
        process = subprocess.Popen(
            [str(server)], cwd=str(sandbox), env=environment,
            stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + BOOT_TIMEOUT
            listening = False
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    break
                try:
                    status_ping(game_port)
                    listening = True
                    break
                except (OSError, HarnessError):
                    time.sleep(0.2)
            report.require(
                "live/boot-listens-on-the-adapted-modpack", listening,
                "the server never answered a status ping\n{}".format(
                    log_path.read_text(encoding="utf-8", errors="replace")[-3000:]))
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
            try:
                exit_code = process.wait(timeout=SHUTDOWN_TIMEOUT)
            except subprocess.TimeoutExpired:
                timed_out = True
                process.kill()
                exit_code = process.wait(timeout=SHUTDOWN_TIMEOUT)

    logs = log_path.read_text(encoding="utf-8", errors="replace")
    report.require("live/boot-clean-sigterm", not timed_out and exit_code == 0,
                   f"exit code {exit_code!r} after SIGTERM "
                   f"(timed out: {timed_out})\n{logs[-3000:]}")
    report.require("live/boot-no-panic", not SERVER_PANIC.search(logs),
                   f"the server log carries a panic\n{logs[-3000:]}")

    problems = []
    for mod_id in ADAPTED_BUNDLE_IDS:
        if f"native bundle {mod_id}" not in logs:
            problems.append(f"mods/{mod_id}.bundle.json was never installed")
    if "is not a directory" in logs:
        problems.append("the server rejected MEGU_MODS_DIR")
    rejected = [line for line in logs.splitlines()
                if "bundle" in line and "rejected" in line]
    if rejected:
        problems.append(f"a bundle was rejected: {rejected[0]}")
    report.require("live/boot-adapted-bundles-installed", not problems,
                   problems or f"{len(ADAPTED_BUNDLE_IDS)} adapted "
                   f"bundles installed")


# ---------------------------------------------------------------------------
# entry point
# ---------------------------------------------------------------------------


def run_live(checker, server, jar, blocks_json, keep=False):
    """Live proof: shipped checker vs. the Python reference, then a real boot."""
    if not checker:
        print(f"SKIP: {ENV_MOD_CHECK} is not set - this harness consumes a "
              f"prebuilt megu-mod-check and never builds one. Set "
              f"{ENV_MOD_CHECK}, and optionally {ENV_SERVER}, {ENV_JAR} and "
              f"{ENV_BLOCKS} for the live server boot leg.")
        return 0

    problems = live_input_problems(checker, server, jar, blocks_json)
    if problems:
        print("FAIL: the live run's inputs are incomplete:\n  "
              + "\n  ".join(problems))
        return 1

    report = Report()
    root = scratch_dir("megu-mod-compat-live-")
    try:
        binary = require_binary(checker, "megu-mod-check")
        report.pass_("live/checker-binary")
        live_pack_legs(report, binary, root)
        adapted = live_adapt_legs(report, binary, root)
        if server and jar and blocks_json:
            server_binary = require_binary(server, "megu")
            report.pass_("live/server-binary")
            live_boot_leg(report, server_binary, Path(jar), Path(blocks_json),
                          adapted, root)
        else:
            report.skip("live/boot-adapted-modpack",
                        f"{ENV_SERVER}, {ENV_JAR} and {ENV_BLOCKS} are not all set")
        return report.emit("mod-compat-live")
    except (HarnessError, OSError, subprocess.TimeoutExpired) as error:
        print(f"FAIL: {error}")
        return 1
    finally:
        if keep:
            print(f"kept sandbox: {root}")
        else:
            shutil.rmtree(root, ignore_errors=True)


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--self-test", action="store_true",
                        help="run the hermetic fixture and reference-analysis suite")
    parser.add_argument("--keep", action="store_true",
                        help="keep the sandbox directory for inspection")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    return run_live(
        os.environ.get(ENV_MOD_CHECK),
        os.environ.get(ENV_SERVER),
        os.environ.get(ENV_JAR),
        os.environ.get(ENV_BLOCKS),
        args.keep,
    )


if __name__ == "__main__":
    sys.exit(main())
