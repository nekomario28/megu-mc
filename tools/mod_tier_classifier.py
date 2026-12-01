#!/usr/bin/env python3
"""Zero-JVM mod JAR tier classifier, minimal jlink module closure, and shim-surface diff.

Parses JVMS §4 `.class` binaries inside `.jar` archives in pure Python (no JVM
startup required) and partitions every class/method across Megu's 3 tiers:

- Tier 1 (`tier1_data_or_client_only`): data/resource-only mods, client-only
  classes (`net/minecraft/client/*`, `@OnlyIn(CLIENT)`), datafix/gametest
  classes, and pure marker interfaces/enums/annotations with no live gameplay
  bytecode.
- Tier 2 (`tier2_subset_wasm`): methods whose bytecode fits Megu's zero-JVM
  Rust/WASM subset (`bytecode_subset_vm` + `wasm-mod-runtime`), including
  `long`/`double`, `tableswitch`/`lookupswitch`, mod-owned `getfield`/`putfield`,
  allowlisted host calls, liftable Mixins, and GC-free per-hook bump-arena
  value objects (`BlockPos`, `Vec3`, `ItemStack`, `ResourceLocation`, `Component`).
- Tier 3 (`tier3_lazy_jvm`): methods that genuinely require the on-demand
  minimal JVM (reflection, I/O/network/process, `Unsafe`, non-trivial
  `invokedynamic`, `@Redirect`/`@Overwrite`, arbitrary foreign allocation,
  exception handlers, or unmapped MC/NeoForge/Fabric symbols).

Also computes:
- The minimal JPMS `jlink --add-modules` closure required by Tier-3 classes.
- The exact symbol closure diff against `compat/neoforge-events/shim-surface.json`.
"""

from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import dataclass, field
import json
from pathlib import Path
import struct
import sys
from typing import Any
import zipfile

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SURFACE = ROOT / "compat" / "neoforge-events" / "shim-surface.json"

# JVMS §4.4 constant pool tags
CP_UTF8 = 1
CP_INTEGER = 3
CP_FLOAT = 4
CP_LONG = 5
CP_DOUBLE = 6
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

# JVMS §4.1 class access flags
ACC_INTERFACE = 0x0200
ACC_ABSTRACT = 0x0400
ACC_ANNOTATION = 0x2000
ACC_ENUM = 0x4000
ACC_NATIVE = 0x0100

# Forbidden JDK/security package prefixes (always force Tier 3 + security flag)
REFLECTION_PREFIXES = (
    "java/lang/reflect/",
    "java/lang/invoke/",
)
REFLECTION_EXACT = {"java/lang/Class"}
IO_NET_PROCESS_PREFIXES = (
    "java/io/",
    "java/nio/",
    "java/net/",
    "javax/net/",
    "javax/naming/",
)
IO_NET_PROCESS_EXACT = {
    "java/lang/Runtime",
    "java/lang/ProcessBuilder",
    "java/lang/Process",
    "java/lang/System",
}
UNSAFE_PREFIXES = ("sun/misc/", "jdk/internal/misc/")

# Ephemeral value objects eligible for Tier-2 GC-free per-hook bump-arena allocation
ARENA_VALUE_CLASSES = frozenset({
    "net/minecraft/core/BlockPos",
    "net/minecraft/world/phys/Vec3",
    "net/minecraft/world/item/ItemStack",
    "net/minecraft/resources/ResourceLocation",
    "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/MutableComponent",
    "java/lang/StringBuilder",
})

# Standard safe math/boxed/value host owners allowed directly in Tier 2
TIER2_SAFE_OWNERS = frozenset({
    "java/lang/Math",
    "java/lang/StrictMath",
    "java/lang/String",
    "java/lang/Object",
    "java/lang/Integer",
    "java/lang/Long",
    "java/lang/Float",
    "java/lang/Double",
    "java/lang/Boolean",
    "java/util/Objects",
    "net/minecraft/util/Mth",
    "net/minecraft/util/RandomSource",
    "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/Mob",
    "net/minecraft/world/entity/player/Player",
    "net/minecraft/server/level/ServerPlayer",
    "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor",
    "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/core/BlockPos",
    "net/minecraft/core/Direction",
    "net/minecraft/world/phys/Vec3",
    "net/minecraft/world/item/ItemStack",
    "net/minecraft/world/Container",
    "net/minecraft/resources/ResourceLocation",
    "net/minecraft/network/chat/Component",
    "net/neoforged/bus/api/ICancellableEvent",
    "net/neoforged/neoforge/event/level/BlockEvent",
    "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
    "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent",
    "net/neoforged/neoforge/event/level/BlockEvent$EntityPlaceEvent",
    "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
    "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
    "net/neoforged/neoforge/event/entity/living/LivingDeathEvent",
    "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
    "net/neoforged/neoforge/items/IItemHandler",
    "net/neoforged/neoforge/energy/IEnergyStorage",
    "net/neoforged/neoforge/fluids/capability/IFluidHandler",
})

# Mixin annotation descriptors
LIFTABLE_MIXIN_ANNOTATIONS = frozenset({
    "Lorg/spongepowered/asm/mixin/Mixin;",
    "Lorg/spongepowered/asm/mixin/Shadow;",
    "Lorg/spongepowered/asm/mixin/Unique;",
    "Lorg/spongepowered/asm/mixin/injection/Inject;",
    "Lorg/spongepowered/asm/mixin/gen/Accessor;",
    "Lorg/spongepowered/asm/mixin/gen/Invoker;",
    "Lcom/llamalad7/mixinextras/injector/ModifyReturnValue;",
})
UNLIFTABLE_MIXIN_ANNOTATIONS = {
    "Lorg/spongepowered/asm/mixin/Overwrite;": "Overwrite",
    "Lorg/spongepowered/asm/mixin/injection/Redirect;": "Redirect",
    "Lorg/spongepowered/asm/mixin/injection/ModifyVariable;": "ModifyVariable",
    "Lorg/spongepowered/asm/mixin/injection/ModifyArg;": "ModifyArg",
    "Lorg/spongepowered/asm/mixin/injection/ModifyArgs;": "ModifyArgs",
    "Lorg/spongepowered/asm/mixin/injection/ModifyConstant;": "ModifyConstant",
    "Lcom/llamalad7/mixinextras/injector/wrapoperation/WrapOperation;": "WrapOperation",
    "Lcom/llamalad7/mixinextras/injector/wrapmethod/WrapMethod;": "WrapMethod",
}

CLIENT_ONLY_ANNOTATIONS = frozenset({
    "Lnet/neoforged/api/distmarker/OnlyIn;",
    "Lnet/fabricmc/api/Environment;",
})

# Mapping from JDK internal package prefix -> JPMS module name for minimal jlink
JDK_PACKAGE_TO_MODULE: tuple[tuple[str, str], ...] = (
    ("java/util/logging/", "java.logging"),
    ("java/lang/management/", "java.management"),
    ("javax/management/", "java.management"),
    ("java/sql/", "java.sql"),
    ("javax/sql/", "java.sql"),
    ("java/naming/", "java.naming"),
    ("javax/naming/", "java.naming"),
    ("java/net/http/", "java.net.http"),
    ("javax/xml/", "java.xml"),
    ("org/w3c/dom/", "java.xml"),
    ("org/xml/sax/", "java.xml"),
    ("java/awt/", "java.desktop"),
    ("javax/swing/", "java.desktop"),
    ("javax/imageio/", "java.desktop"),
    ("javax/sound/", "java.desktop"),
    ("java/beans/", "java.desktop"),
    ("java/instrument/", "java.instrument"),
    ("javax/script/", "java.scripting"),
    ("java/rmi/", "java.rmi"),
    ("javax/tools/", "java.compiler"),
    ("jdk/unsupported/", "jdk.unsupported"),
    ("sun/misc/", "jdk.unsupported"),
)

# Opcode fixed operand lengths (excluding the 1-byte opcode itself) for JVMS §6.5
# Variable-length opcodes (tableswitch=0xaa, lookupswitch=0xab, wide=0xc4) handled explicitly.
OPCODE_OPERAND_LEN: dict[int, int] = {
    0x10: 1,  # bipush
    0x11: 2,  # sipush
    0x12: 1,  # ldc
    0x13: 2,  # ldc_w
    0x14: 2,  # ldc2_w
    0x15: 1, 0x16: 1, 0x17: 1, 0x18: 1, 0x19: 1,  # *load
    0x36: 1, 0x37: 1, 0x38: 1, 0x39: 1, 0x3a: 1,  # *store
    0x84: 2,  # iinc
    0x99: 2, 0x9a: 2, 0x9b: 2, 0x9c: 2, 0x9d: 2, 0x9e: 2,  # if<cond>
    0x9f: 2, 0xa0: 2, 0xa1: 2, 0xa2: 2, 0xa3: 2, 0xa4: 2,  # if_icmp*
    0xa5: 2, 0xa6: 2,  # if_acmp*
    0xa7: 2, 0xa8: 2,  # goto, jsr
    0xa9: 1,  # ret
    0xb2: 2, 0xb3: 2, 0xb4: 2, 0xb5: 2,  # get/put static/field
    0xb6: 2, 0xb7: 2, 0xb8: 2,  # invokevirtual, invokespecial, invokestatic
    0xb9: 4,  # invokeinterface
    0xba: 4,  # invokedynamic
    0xbb: 2,  # new
    0xbc: 1,  # newarray
    0xbd: 2,  # anewarray
    0xc0: 2, 0xc1: 2,  # checkcast, instanceof
    0xc5: 3,  # multianewarray
    0xc6: 2, 0xc7: 2,  # ifnull, ifnonnull
    0xc8: 4, 0xc9: 4,  # goto_w, jsr_w
}

# Tier-2 allowed opcodes (scalar/long/double/branch/switch/mod-fields/host-calls/arena-new)
TIER2_ALLOWED_OPCODES = frozenset({
    # Constants & pushes
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    0x10, 0x11, 0x12, 0x13, 0x14,
    # Loads
    0x15, 0x16, 0x17, 0x18, 0x19,
    0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21,
    0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29,
    0x2a, 0x2b, 0x2c, 0x2d,
    # Stores
    0x36, 0x37, 0x38, 0x39, 0x3a,
    0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a,
    0x4b, 0x4c, 0x4d, 0x4e,
    # Stack ops
    0x57, 0x58, 0x59, 0x5a, 0x5b, 0x5c, 0x5f,
    # Arithmetic & bitwise & conversions
    0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67,
    0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f,
    0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77,
    0x78, 0x79, 0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f,
    0x80, 0x81, 0x82, 0x83, 0x84,
    0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x8c,
    0x8d, 0x8e, 0x8f, 0x90, 0x91, 0x92, 0x93,
    # Comparisons & branches & switches
    0x94, 0x95, 0x96, 0x97, 0x98,
    0x99, 0x9a, 0x9b, 0x9c, 0x9d, 0x9e,
    0x9f, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xaa, 0xab,
    0xc6, 0xc7, 0xc8,
    # Returns
    0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1,
    # Fields & invokes & arena-eligible new (verified semantically per target!)
    0xb2, 0xb3, 0xb4, 0xb5,
    0xb6, 0xb7, 0xb8, 0xb9,
    0xbb,
})


class ClassParseError(Exception):
    """Raised when a `.class` file is malformed or truncated."""


class _Cursor:
    __slots__ = ("data", "pos", "end")

    def __init__(self, data: bytes) -> None:
        self.data = data
        self.pos = 0
        self.end = len(data)

    def take(self, n: int, what: str) -> bytes:
        if n < 0 or self.pos + n > self.end:
            raise ClassParseError(f"truncated {what} at offset {self.pos}")
        out = self.data[self.pos : self.pos + n]
        self.pos += n
        return out

    def u1(self, what: str) -> int:
        return self.take(1, what)[0]

    def u2(self, what: str) -> int:
        return struct.unpack(">H", self.take(2, what))[0]

    def u4(self, what: str) -> int:
        return struct.unpack(">I", self.take(4, what))[0]

    def skip(self, n: int, what: str) -> None:
        if n < 0 or self.pos + n > self.end:
            raise ClassParseError(f"truncated {what} at offset {self.pos}")
        self.pos += n


@dataclass
class ParsedMethod:
    name: str
    descriptor: str
    access_flags: int
    code: bytes | None = None
    exception_table_len: int = 0
    annotations: list[str] = field(default_factory=list)


@dataclass
class ParsedClass:
    this_class: str
    super_class: str
    access_flags: int
    cp: list[Any]
    annotations: list[str]
    methods: list[ParsedMethod]
    referenced_classes: set[str]
    referenced_methods: set[tuple[str, str, str]]
    referenced_fields: set[tuple[str, str, str]]


def _cp_utf8(cp: list[Any], idx: int) -> str:
    if idx <= 0 or idx >= len(cp) or cp[idx] is None or cp[idx][0] != CP_UTF8:
        raise ClassParseError(f"invalid UTF8 constant pool index {idx}")
    return cp[idx][1]


def _cp_class_name(cp: list[Any], idx: int) -> str:
    if idx <= 0 or idx >= len(cp) or cp[idx] is None or cp[idx][0] != CP_CLASS:
        raise ClassParseError(f"invalid Class constant pool index {idx}")
    return _cp_utf8(cp, cp[idx][1])


def _cp_member_ref(cp: list[Any], idx: int) -> tuple[str, str, str]:
    if idx <= 0 or idx >= len(cp) or cp[idx] is None:
        raise ClassParseError(f"invalid memberref index {idx}")
    tag, class_idx, nat_idx = cp[idx]
    if tag not in (CP_FIELDREF, CP_METHODREF, CP_INTERFACE_METHODREF):
        raise ClassParseError(f"unexpected tag {tag} for memberref at {idx}")
    if nat_idx <= 0 or nat_idx >= len(cp) or cp[nat_idx] is None or cp[nat_idx][0] != CP_NAME_AND_TYPE:
        raise ClassParseError(f"invalid NameAndType index {nat_idx}")
    _, name_idx, desc_idx = cp[nat_idx]
    return (_cp_class_name(cp, class_idx), _cp_utf8(cp, name_idx), _cp_utf8(cp, desc_idx))


def _skip_element_value(cur: _Cursor) -> None:
    tag = chr(cur.u1("element_value tag"))
    if tag in "BCDFIJSZs":
        cur.skip(2, "const_value_index")
    elif tag == "e":
        cur.skip(4, "enum_const_value")
    elif tag == "c":
        cur.skip(2, "class_info_index")
    elif tag == "@":
        _read_annotation_descriptor(cur, None)
    elif tag == "[":
        num = cur.u2("array_value num_values")
        for _ in range(num):
            _skip_element_value(cur)
    else:
        raise ClassParseError(f"unknown annotation element_value tag {tag!r}")


def _read_annotation_descriptor(cur: _Cursor, cp: list[Any] | None) -> str | None:
    type_idx = cur.u2("annotation type_index")
    num_pairs = cur.u2("annotation num_element_value_pairs")
    for _ in range(num_pairs):
        cur.skip(2, "element_name_index")
        _skip_element_value(cur)
    if cp is not None:
        return _cp_utf8(cp, type_idx)
    return None


def _parse_annotations_attr(payload: bytes, cp: list[Any]) -> list[str]:
    cur = _Cursor(payload)
    count = cur.u2("num_annotations")
    out: list[str] = []
    for _ in range(count):
        desc = _read_annotation_descriptor(cur, cp)
        if desc is not None:
            out.append(desc)
    return out


def parse_class_bytes(data: bytes) -> ParsedClass:
    """Parse JVMS §4 `.class` bytes with strict bounds checks."""
    cur = _Cursor(data)
    magic = cur.u4("magic")
    if magic != 0xCAFEBABE:
        raise ClassParseError(f"bad class magic 0x{magic:08x}")
    _minor = cur.u2("minor_version")
    _major = cur.u2("major_version")
    cp_count = cur.u2("constant_pool_count")
    if cp_count < 1:
        raise ClassParseError("constant_pool_count < 1")

    cp: list[Any] = [None] * cp_count
    i = 1
    while i < cp_count:
        tag = cur.u1("cp tag")
        if tag == CP_UTF8:
            length = cur.u2("utf8 length")
            raw = cur.take(length, "utf8 bytes")
            try:
                text = raw.decode("utf-8", errors="replace")
            except Exception as exc:
                raise ClassParseError(f"invalid utf8: {exc}") from exc
            cp[i] = (tag, text)
            i += 1
        elif tag in (CP_INTEGER, CP_FLOAT):
            cur.skip(4, "cp 4-byte numeric")
            cp[i] = (tag,)
            i += 1
        elif tag in (CP_LONG, CP_DOUBLE):
            cur.skip(8, "cp 8-byte numeric")
            cp[i] = (tag,)
            i += 2
        elif tag in (CP_CLASS, CP_STRING, CP_METHOD_TYPE, CP_MODULE, CP_PACKAGE):
            idx = cur.u2("cp u2 ref")
            cp[i] = (tag, idx)
            i += 1
        elif tag in (
            CP_FIELDREF,
            CP_METHODREF,
            CP_INTERFACE_METHODREF,
            CP_NAME_AND_TYPE,
            CP_DYNAMIC,
            CP_INVOKE_DYNAMIC,
        ):
            a = cur.u2("cp ref a")
            b = cur.u2("cp ref b")
            cp[i] = (tag, a, b)
            i += 1
        elif tag == CP_METHOD_HANDLE:
            kind = cur.u1("method_handle kind")
            ref = cur.u2("method_handle ref")
            cp[i] = (tag, kind, ref)
            i += 1
        else:
            raise ClassParseError(f"unsupported constant pool tag {tag} at index {i}")

    access_flags = cur.u2("access_flags")
    this_class = _cp_class_name(cp, cur.u2("this_class"))
    super_idx = cur.u2("super_class")
    super_class = _cp_class_name(cp, super_idx) if super_idx != 0 else ""

    interfaces_count = cur.u2("interfaces_count")
    cur.skip(interfaces_count * 2, "interfaces")

    fields_count = cur.u2("fields_count")
    for _ in range(fields_count):
        cur.skip(6, "field header")
        attr_count = cur.u2("field attributes_count")
        for _ in range(attr_count):
            cur.skip(2, "field attr name")
            attr_len = cur.u4("field attr length")
            cur.skip(attr_len, "field attr payload")

    methods_count = cur.u2("methods_count")
    methods: list[ParsedMethod] = []
    for _ in range(methods_count):
        m_flags = cur.u2("method access_flags")
        m_name = _cp_utf8(cp, cur.u2("method name_index"))
        m_desc = _cp_utf8(cp, cur.u2("method descriptor_index"))
        m_attrs = cur.u2("method attributes_count")
        code_bytes: bytes | None = None
        exc_len = 0
        m_annos: list[str] = []
        for _ in range(m_attrs):
            attr_name = _cp_utf8(cp, cur.u2("method attr name"))
            attr_len = cur.u4("method attr length")
            payload = cur.take(attr_len, "method attr payload")
            if attr_name == "Code":
                cc = _Cursor(payload)
                _max_stack = cc.u2("max_stack")
                _max_locals = cc.u2("max_locals")
                code_len = cc.u4("code_length")
                code_bytes = cc.take(code_len, "code bytes")
                exc_len = cc.u2("exception_table_length")
                cc.skip(exc_len * 8, "exception_table")
            elif attr_name in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
                m_annos.extend(_parse_annotations_attr(payload, cp))
        methods.append(
            ParsedMethod(
                name=m_name,
                descriptor=m_desc,
                access_flags=m_flags,
                code=code_bytes,
                exception_table_len=exc_len,
                annotations=m_annos,
            )
        )

    class_attrs = cur.u2("class attributes_count")
    class_annos: list[str] = []
    for _ in range(class_attrs):
        attr_name = _cp_utf8(cp, cur.u2("class attr name"))
        attr_len = cur.u4("class attr length")
        payload = cur.take(attr_len, "class attr payload")
        if attr_name in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
            class_annos.extend(_parse_annotations_attr(payload, cp))

    referenced_classes: set[str] = set()
    referenced_methods: set[tuple[str, str, str]] = set()
    referenced_fields: set[tuple[str, str, str]] = set()
    for entry in cp[1:]:
        if entry is None:
            continue
        tag = entry[0]
        if tag == CP_CLASS:
            cname = _cp_utf8(cp, entry[1])
            if not cname.startswith("["):
                referenced_classes.add(cname)
        elif tag in (CP_METHODREF, CP_INTERFACE_METHODREF):
            owner, name, desc = _cp_member_ref(cp, cp.index(entry))
            referenced_classes.add(owner)
            referenced_methods.add((owner, name, desc))
        elif tag == CP_FIELDREF:
            owner, name, desc = _cp_member_ref(cp, cp.index(entry))
            referenced_classes.add(owner)
            referenced_fields.add((owner, name, desc))

    return ParsedClass(
        this_class=this_class,
        super_class=super_class,
        access_flags=access_flags,
        cp=cp,
        annotations=class_annos,
        methods=methods,
        referenced_classes=referenced_classes,
        referenced_methods=referenced_methods,
        referenced_fields=referenced_fields,
    )


def _is_client_or_non_gameplay_class(parsed: ParsedClass) -> bool:
    name = parsed.this_class
    if (
        "/client/" in f"/{name}/"
        or name.startswith("net/minecraft/client/")
        or "/datafix/" in f"/{name}/"
        or "/gametest/" in f"/{name}/"
        or "/datagen/" in f"/{name}/"
    ):
        return True
    if any(anno in CLIENT_ONLY_ANNOTATIONS for anno in parsed.annotations):
        return True
    if (parsed.access_flags & ACC_ANNOTATION) != 0:
        return True
    if (parsed.access_flags & ACC_INTERFACE) != 0 and all(
        m.code is None for m in parsed.methods
    ):
        return True
    return False


def _classify_symbol_security(owner: str) -> str | None:
    if owner in REFLECTION_EXACT or any(owner.startswith(p) for p in REFLECTION_PREFIXES):
        return "reflection"
    if owner in IO_NET_PROCESS_EXACT or any(owner.startswith(p) for p in IO_NET_PROCESS_PREFIXES):
        return "io_net_process"
    if any(owner.startswith(p) for p in UNSAFE_PREFIXES):
        return "unsafe"
    return None


def _is_tier2_host_owner(owner: str, this_class: str, mod_classes: set[str]) -> bool:
    return owner == this_class or owner in mod_classes or owner in TIER2_SAFE_OWNERS


def _scan_method(
    parsed: ParsedClass,
    method: ParsedMethod,
    mod_classes: set[str],
) -> tuple[str, list[str], bool]:
    """Classify one method -> (tier, blockers, used_arena_value_object)."""
    blockers: list[str] = []
    used_arena = False

    for anno in method.annotations:
        if anno in UNLIFTABLE_MIXIN_ANNOTATIONS:
            blockers.append(f"unliftable_mixin:{UNLIFTABLE_MIXIN_ANNOTATIONS[anno]}")

    if (method.access_flags & ACC_NATIVE) != 0:
        blockers.append("native_method")
    if method.code is None:
        if blockers:
            return ("tier3_lazy_jvm", blockers, False)
        return ("tier1_data_or_client_only", [], False)

    if method.exception_table_len > 0:
        blockers.append("exception_handler")

    code = method.code
    n = len(code)
    pc = 0
    while pc < n:
        op = code[pc]
        if op not in TIER2_ALLOWED_OPCODES:
            if op == 0xba:  # invokedynamic
                blockers.append("invokedynamic_non_trivial")
            elif op == 0xbf:  # athrow
                blockers.append("exception_throw")
            elif op in (0xc2, 0xc3):
                blockers.append("monitor_synchronization")
            elif op in (0xbc, 0xbd, 0xc5):
                blockers.append("array_allocation")
            else:
                blockers.append(f"unsupported_opcode:0x{op:02x}")

        if op == 0xaa:  # tableswitch
            pad = (4 - ((pc + 1) % 4)) % 4
            off = pc + 1 + pad
            if off + 12 > n:
                raise ClassParseError(f"truncated tableswitch at {pc}")
            _default, low, high = struct.unpack(">iii", code[off : off + 12])
            if high < low or (high - low + 1) > 4096:
                raise ClassParseError(f"malformed tableswitch bounds {low}..{high}")
            pc = off + 12 + (high - low + 1) * 4
            continue
        if op == 0xab:  # lookupswitch
            pad = (4 - ((pc + 1) % 4)) % 4
            off = pc + 1 + pad
            if off + 8 > n:
                raise ClassParseError(f"truncated lookupswitch at {pc}")
            _default, npairs = struct.unpack(">ii", code[off : off + 8])
            if npairs < 0 or npairs > 4096:
                raise ClassParseError(f"malformed lookupswitch npairs {npairs}")
            pc = off + 8 + npairs * 8
            continue
        if op == 0xc4:  # wide
            if pc + 1 >= n:
                raise ClassParseError(f"truncated wide at {pc}")
            sub = code[pc + 1]
            pc += 6 if sub == 0x84 else 4
            continue

        oplen = OPCODE_OPERAND_LEN.get(op, 0)
        if pc + 1 + oplen > n:
            raise ClassParseError(f"truncated opcode 0x{op:02x} at {pc}")

        if op in (0xb2, 0xb3, 0xb4, 0xb5):  # field access
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner, fname, _fdesc = _cp_member_ref(parsed.cp, idx)
            sec = _classify_symbol_security(owner)
            if sec:
                blockers.append(sec)
            elif owner != parsed.this_class and owner not in mod_classes:
                # Allow reading well-known constant enums/statics (e.g., Direction, ItemStack.EMPTY)
                if not (op == 0xb2 and owner in TIER2_SAFE_OWNERS):
                    blockers.append(f"foreign_field_access:{owner}.{fname}")
        elif op in (0xb6, 0xb7, 0xb8, 0xb9):  # invoke*
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner, mname, _mdesc = _cp_member_ref(parsed.cp, idx)
            sec = _classify_symbol_security(owner)
            if sec:
                blockers.append(sec)
            elif owner in ARENA_VALUE_CLASSES and mname == "<init>":
                used_arena = True
            elif not _is_tier2_host_owner(owner, parsed.this_class, mod_classes):
                blockers.append(f"unmapped_symbol:{owner}.{mname}")
        elif op == 0xbb:  # new
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner = _cp_class_name(parsed.cp, idx)
            sec = _classify_symbol_security(owner)
            if sec:
                blockers.append(sec)
            elif owner in ARENA_VALUE_CLASSES:
                used_arena = True
            else:
                blockers.append(f"object_allocation:{owner}")

        pc += 1 + oplen

    if blockers:
        # Deduplicate preserving order
        seen: set[str] = set()
        unique = [b for b in blockers if not (b in seen or seen.add(b))]
        return ("tier3_lazy_jvm", unique, used_arena)
    return ("tier2_subset_wasm", [], used_arena)


def load_shim_surface(surface_path: Path) -> dict[str, dict[str, set[str]]]:
    """Load `shim-surface.json` into `{class_name: {"methods": set, "fields": set}}`."""
    raw = json.loads(surface_path.read_text(encoding="utf-8"))
    out: dict[str, dict[str, set[str]]] = {}
    for cls_name, spec in raw.get("classes", {}).items():
        out[cls_name] = {
            "methods": set(spec.get("methods", [])),
            "fields": set(spec.get("fields", [])),
        }
    return out


def compute_jlink_modules(referenced_classes: set[str]) -> list[str]:
    """Compute minimal JPMS module closure needed by Tier-3 classes."""
    modules = {"java.base"}
    for cls in referenced_classes:
        for prefix, mod_name in JDK_PACKAGE_TO_MODULE:
            if cls.startswith(prefix):
                modules.add(mod_name)
    return sorted(modules)


def classify_jar(
    jar_path: Path,
    shim_surface: dict[str, dict[str, set[str]]] | None = None,
) -> dict[str, Any]:
    """Classify one mod JAR without launching a JVM."""
    tier1_classes = 0
    tier2_classes = 0
    tier2_arena_promoted = 0
    tier3_classes = 0
    parse_errors: list[dict[str, str]] = []
    blocker_counts: Counter[str] = Counter()
    tier3_jdk_refs: set[str] = set()
    tier3_class_details: list[dict[str, Any]] = []
    covered_mc_symbols: Counter[str] = Counter()
    missing_mc_symbols: Counter[str] = Counter()

    parsed_classes: list[tuple[str, ParsedClass]] = []
    data_entries = 0
    asset_entries = 0
    has_neoforge_toml = False
    has_fabric_json = False

    with zipfile.ZipFile(jar_path, "r") as zf:
        for info in zf.infolist():
            name = info.filename
            if name.startswith("data/"):
                data_entries += 1
            elif name.startswith("assets/"):
                asset_entries += 1
            elif name in ("META-INF/neoforge.mods.toml", "META-INF/mods.toml"):
                has_neoforge_toml = True
            elif name == "fabric.mod.json":
                has_fabric_json = True
            if not name.endswith(".class") or name.startswith("META-INF/versions/"):
                continue
            raw_bytes = zf.read(info)
            try:
                parsed = parse_class_bytes(raw_bytes)
                parsed_classes.append((name, parsed))
            except ClassParseError as exc:
                parse_errors.append({"entry": name, "error": str(exc)})
                tier3_classes += 1
                blocker_counts["malformed_class"] += 1

    mod_class_names = {p.this_class for _, p in parsed_classes}

    for entry_name, parsed in parsed_classes:
        if _is_client_or_non_gameplay_class(parsed):
            tier1_classes += 1
            continue

        class_blockers: list[str] = []
        for anno in parsed.annotations:
            if anno in UNLIFTABLE_MIXIN_ANNOTATIONS:
                class_blockers.append(f"unliftable_mixin:{UNLIFTABLE_MIXIN_ANNOTATIONS[anno]}")

        class_used_arena = False
        has_live_code = False
        for method in parsed.methods:
            if method.name == "<init>" and method.descriptor == "()V" and method.code is not None and len(method.code) <= 5:
                continue
            m_tier, m_blockers, m_arena = _scan_method(parsed, method, mod_class_names)
            if method.code is not None:
                has_live_code = True
            if m_arena:
                class_used_arena = True
            if m_tier == "tier3_lazy_jvm":
                class_blockers.extend(m_blockers)

        if not has_live_code and not class_blockers:
            tier1_classes += 1
            continue

        if not class_blockers:
            tier2_classes += 1
            if class_used_arena:
                tier2_arena_promoted += 1
            continue

        tier3_classes += 1
        seen: set[str] = set()
        unique_blockers = [b for b in class_blockers if not (b in seen or seen.add(b))]
        for b in unique_blockers:
            blocker_counts[b] += 1
        tier3_jdk_refs.update(parsed.referenced_classes)
        tier3_class_details.append({
            "class": parsed.this_class,
            "entry": entry_name,
            "blockers": unique_blockers[:12],
        })

        if shim_surface is not None:
            for owner, mname, mdesc in parsed.referenced_methods:
                if not owner.startswith(("net/minecraft/", "net/neoforged/", "net/fabricmc/")):
                    continue
                sig = f"{mname}{mdesc}"
                spec = shim_surface.get(owner)
                if spec is not None and sig in spec["methods"]:
                    covered_mc_symbols[f"{owner}.{sig}"] += 1
                else:
                    missing_mc_symbols[f"{owner}.{sig}"] += 1
            for owner, fname, fdesc in parsed.referenced_fields:
                if not owner.startswith(("net/minecraft/", "net/neoforged/", "net/fabricmc/")):
                    continue
                sig = f"{fname}:{fdesc}"
                spec = shim_surface.get(owner)
                if spec is not None and sig in spec["fields"]:
                    covered_mc_symbols[f"{owner}.{sig}"] += 1
                else:
                    missing_mc_symbols[f"{owner}.{sig}"] += 1

    total_classes = tier1_classes + tier2_classes + tier3_classes
    avoiding_jvm = tier1_classes + tier2_classes
    avoid_pct = 100.0 if total_classes == 0 else round((avoiding_jvm / total_classes) * 100.0, 2)
    needs_jvm = tier3_classes > 0
    jlink_modules = compute_jlink_modules(tier3_jdk_refs) if needs_jvm else []

    return {
        "jar": str(jar_path),
        "loader_hints": {
            "neoforge_toml": has_neoforge_toml,
            "fabric_json": has_fabric_json,
            "data_entries": data_entries,
            "asset_entries": asset_entries,
        },
        "needs_jvm": needs_jvm,
        "total_classes": total_classes,
        "tier1_data_or_client_only": tier1_classes,
        "tier2_subset_wasm": tier2_classes,
        "tier2_arena_value_objects_promoted": tier2_arena_promoted,
        "tier3_lazy_jvm": tier3_classes,
        "jvm_avoidance_percent": avoid_pct,
        "jlink_modules": jlink_modules,
        "top_blockers": blocker_counts.most_common(20),
        "parse_errors": parse_errors,
        "tier3_classes": tier3_class_details[:50],
        "shim_surface_diff": {
            "covered_symbol_refs": sum(covered_mc_symbols.values()),
            "missing_symbol_refs": sum(missing_mc_symbols.values()),
            "missing_unique_symbols": len(missing_mc_symbols),
            "top_missing_symbols": missing_mc_symbols.most_common(30),
        },
    }


def classify_paths(
    inputs: list[Path],
    surface_path: Path | None = DEFAULT_SURFACE,
) -> dict[str, Any]:
    """Classify one or more JAR files or directories of JARs."""
    shim_surface = (
        load_shim_surface(surface_path)
        if surface_path is not None and surface_path.is_file()
        else None
    )
    jars: list[Path] = []
    for item in inputs:
        if item.is_dir():
            jars.extend(sorted(p for p in item.rglob("*.jar") if p.is_file()))
        elif item.is_file():
            jars.append(item)
        else:
            raise FileNotFoundError(f"path not found: {item}")

    reports = [classify_jar(jar, shim_surface) for jar in jars]
    total_classes = sum(r["total_classes"] for r in reports)
    tier1 = sum(r["tier1_data_or_client_only"] for r in reports)
    tier2 = sum(r["tier2_subset_wasm"] for r in reports)
    tier2_arena = sum(r["tier2_arena_value_objects_promoted"] for r in reports)
    tier3 = sum(r["tier3_lazy_jvm"] for r in reports)
    mods_avoiding_jvm = sum(1 for r in reports if not r["needs_jvm"])
    needs_jvm = any(r["needs_jvm"] for r in reports)

    agg_modules: set[str] = set()
    agg_blockers: Counter[str] = Counter()
    agg_missing: Counter[str] = Counter()
    for r in reports:
        agg_modules.update(r["jlink_modules"])
        for k, v in r["top_blockers"]:
            agg_blockers[k] += v
        for k, v in r["shim_surface_diff"]["top_missing_symbols"]:
            agg_missing[k] += v

    avoid_pct = 100.0 if total_classes == 0 else round(((tier1 + tier2) / total_classes) * 100.0, 2)
    return {
        "schema": "megu-mod-tier-audit-v1",
        "jars_scanned": len(reports),
        "mods_avoiding_jvm": mods_avoiding_jvm,
        "mods_requiring_lazy_jvm": len(reports) - mods_avoiding_jvm,
        "needs_jvm": needs_jvm,
        "total_classes": total_classes,
        "tier1_data_or_client_only": tier1,
        "tier2_subset_wasm": tier2,
        "tier2_arena_value_objects_promoted": tier2_arena,
        "tier3_lazy_jvm": tier3,
        "jvm_avoidance_percent": avoid_pct,
        "minimal_jlink_modules": sorted(agg_modules),
        "top_blockers": agg_blockers.most_common(25),
        "top_missing_shim_symbols": agg_missing.most_common(40),
        "jars": reports,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Zero-JVM mod JAR tier classifier, jlink module closure, and shim-surface diff"
    )
    parser.add_argument("--json", action="store_true", help="emit deterministic JSON report")
    parser.add_argument(
        "--surface",
        type=Path,
        default=DEFAULT_SURFACE,
        help="path to shim-surface.json (default: compat/neoforge-events/shim-surface.json)",
    )
    parser.add_argument("inputs", nargs="+", type=Path, metavar="jar-or-dir")
    args = parser.parse_args(argv)

    try:
        report = classify_paths(args.inputs, args.surface)
    except (FileNotFoundError, zipfile.BadZipFile, OSError) as exc:
        print(f"mod_tier_classifier: {exc}", file=sys.stderr)
        return 1

    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
        return 0

    print(
        f"Scanned {report['jars_scanned']} JAR(s): "
        f"{report['mods_avoiding_jvm']} zero-JVM / "
        f"{report['mods_requiring_lazy_jvm']} lazy-JVM"
    )
    print(
        f"Classes: total={report['total_classes']} "
        f"tier1={report['tier1_data_or_client_only']} "
        f"tier2={report['tier2_subset_wasm']} (arena={report['tier2_arena_value_objects_promoted']}) "
        f"tier3={report['tier3_lazy_jvm']} "
        f"-> {report['jvm_avoidance_percent']}% avoid JVM"
    )
    if report["needs_jvm"]:
        print(f"Minimal jlink modules: {', '.join(report['minimal_jlink_modules'])}")
        if report["top_blockers"]:
            print("Top Tier-3 blockers:")
            for reason, count in report["top_blockers"][:10]:
                print(f"  {count:4d}  {reason}")
    else:
        print("Result: ZERO JVM needed for this mod set.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
