#!/usr/bin/env python3
"""Zero-JVM mod JAR tier classifier, minimal jlink module closure, and shim-surface diff.

Parses JVMS §4 `.class` binaries inside `.jar` archives in pure Python (no JVM
startup required) and partitions every class/method across Megu's three
canonical tiers:

- Tier 1 `tier1_data_driven`: data/resource-only mods, client-only classes
  (`net/minecraft/client/*`, `@OnlyIn(CLIENT)`), datafix/gametest classes, and
  pure marker interfaces/enums/annotations with no live gameplay bytecode.
- Tier 2 `tier2_zero_jvm_wasm`: methods whose bytecode fits Megu's zero-JVM
  Rust/WASM subset (`bytecode_subset_vm` + `wasm-mod-runtime`), including
  `long`/`double`, `tableswitch`/`lookupswitch`, mod-owned `getfield`/`putfield`,
  host-lowered calls, liftable Mixins, and GC-free per-hook bump-arena value
  objects (`BlockPos`, `Vec3`, `ItemStack`, `ResourceLocation`, `Component`).
- Tier 3 `tier3_minimal_jvm`: methods that genuinely require the on-demand
  minimal JVM (reflection, I/O/network/process, `Unsafe`, non-trivial
  `invokedynamic`, `@Redirect`/`@Overwrite`, arbitrary foreign allocation,
  exception handlers, or unmapped Minecraft/NeoForge/Fabric symbols).

Both Tier-2 allowlists are *read from their owner*, never restated here:

- the decodable opcode set comes from `decode_insn`'s `match opcode { .. }` in
  `mod-adapter-core/src/bytecode_subset_vm.rs`;
- the host-owner set comes from the extracted `compat/*/shim-surface.json`
  surfaces plus the VM's own host-allowlist class families.

`--check-vm-sync` proves the two sides still agree (audit P0-6) and that the
bytecode walker has an operand width for every opcode the VM decodes.

Report schema `megu-mod-tier-audit-v2` is the sole input to
`tools/jlink_minimal_jre.py --from-audit` (audit P1-8, P1-12): it names each
per-JAR tier, whether that JAR needs a JRE at all, and the exact
`required_jvm_modules` closure it needs.
"""

from __future__ import annotations

import argparse
from collections import Counter
from collections.abc import Iterable
from dataclasses import dataclass, field
from functools import lru_cache
import json
from pathlib import Path
import re
import struct
import sys
import tomllib
from typing import Any
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VM_SOURCE = ROOT / "mod-adapter-core" / "src" / "bytecode_subset_vm.rs"
SHIM_SURFACES: dict[str, Path] = {
    "fabric-probe": ROOT / "compat" / "fabric-probe" / "shim-surface.json",
    "neoforge-events": ROOT / "compat" / "neoforge-events" / "shim-surface.json",
}
DEFAULT_SURFACE = SHIM_SURFACES["neoforge-events"]

# Canonical tier vocabulary (audit P1-8). Rust `AdaptationTier` maps onto these
# three names; no other spelling of a tier may leave this tool.
REPORT_SCHEMA = "megu-mod-tier-audit-v2"
SCHEMA_VERSION = 2
TIER1_DATA_DRIVEN = "tier1_data_driven"
TIER2_ZERO_JVM_WASM = "tier2_zero_jvm_wasm"
TIER3_MINIMAL_JVM = "tier3_minimal_jvm"
TIER_VOCABULARY: dict[str, str] = {
    "tier1": TIER1_DATA_DRIVEN,
    "tier2": TIER2_ZERO_JVM_WASM,
    "tier3": TIER3_MINIMAL_JVM,
}
TIER_RANK: dict[str, int] = {
    TIER1_DATA_DRIVEN: 1,
    TIER2_ZERO_JVM_WASM: 2,
    TIER3_MINIMAL_JVM: 3,
}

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

# Pure, bounded JDK classes constructible inside a hook-local HookArena
# (exact mirror of `builtin_arena_constructible` in bytecode_subset_vm.rs).
_STD_THROWABLE_CTORS: frozenset[str] = frozenset({
    "()V",
    "(Ljava/lang/String;)V",
    "(Ljava/lang/Throwable;)V",
    "(Ljava/lang/String;Ljava/lang/Throwable;)V",
})
BUILTIN_ARENA_CONSTRUCTORS: dict[str, frozenset[str]] = {
    "java/util/ArrayList": frozenset({"()V", "(I)V", "(Ljava/util/Collection;)V"}),
    "java/util/LinkedList": frozenset({"()V", "(Ljava/util/Collection;)V"}),
    "java/util/HashMap": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Map;)V"}),
    "java/util/LinkedHashMap": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Map;)V"}),
    "java/util/HashSet": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"}),
    "java/util/LinkedHashSet": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"}),
    "java/lang/StringBuilder": frozenset({
        "()V",
        "(I)V",
        "(Ljava/lang/String;)V",
        "(Ljava/lang/CharSequence;)V",
    }),
    "java/lang/Throwable": _STD_THROWABLE_CTORS,
    "java/lang/Exception": _STD_THROWABLE_CTORS,
    "java/lang/RuntimeException": _STD_THROWABLE_CTORS,
    "java/lang/IllegalArgumentException": _STD_THROWABLE_CTORS,
    "java/lang/IllegalStateException": _STD_THROWABLE_CTORS,
    "java/lang/NullPointerException": _STD_THROWABLE_CTORS,
    "java/lang/UnsupportedOperationException": _STD_THROWABLE_CTORS,
    "java/lang/IndexOutOfBoundsException": _STD_THROWABLE_CTORS,
    "java/lang/ArithmeticException": _STD_THROWABLE_CTORS,
    "java/lang/ClassCastException": _STD_THROWABLE_CTORS,
    "java/lang/NumberFormatException": _STD_THROWABLE_CTORS,
    "java/lang/MatchException": _STD_THROWABLE_CTORS,
    "java/util/NoSuchElementException": _STD_THROWABLE_CTORS,
    "java/lang/AssertionError": frozenset({
        "()V",
        "(Ljava/lang/Object;)V",
        "(Ljava/lang/String;)V",
        "(Z)V",
        "(C)V",
        "(I)V",
        "(J)V",
        "(F)V",
        "(D)V",
        "(Ljava/lang/String;Ljava/lang/Throwable;)V",
    }),
    "org/spongepowered/asm/mixin/injection/callback/CallbackInfo": frozenset({
        "(Ljava/lang/String;Z)V",
    }),
    "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable": frozenset({
        "(Ljava/lang/String;Z)V",
        "(Ljava/lang/String;ZLjava/lang/Object;)V",
    }),
}

# Ephemeral value objects eligible for Tier-2 GC-free per-hook bump-arena allocation
ARENA_VALUE_CLASSES = frozenset({
    "net/minecraft/core/BlockPos",
    "net/minecraft/world/phys/Vec3",
    "net/minecraft/world/item/ItemStack",
    "net/minecraft/resources/ResourceLocation",
    "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/MutableComponent",
}) | frozenset(BUILTIN_ARENA_CONSTRUCTORS)

# ---------------------------------------------------------------------------
# Single source of truth for the Tier-2 contract (audit P0-6, P0-8, P1-9)
#
# This tool owns no opcode table and no host-owner table. Both facts are read
# from where they are implemented:
#
# - opcodes   <- `decode_insn`'s `match opcode { .. }` arms in
#               `mod-adapter-core/src/bytecode_subset_vm.rs`. Those arms are the
#               *widened* profile (`WidenProfile::Wide`), which is the profile
#               Tier 2 claims to compile: `long`/`double`, switches, mod-owned
#               field access, multi-subsystem host calls.
# - owners    <- the `classes` maps of the extracted `compat/*/shim-surface.json`
#               surfaces, plus the `classes:` families of the VM's own host
#               allowlists (`HostAllow` / `ModHostRule` rows), plus the JDK rows
#               documented in `JDK_TIER2_HOST_OWNERS`.
#
# A hand-maintained copy is exactly how 15 opcodes and ~40 owners came to be
# blessed without a Rust binding, so a literal restatement of either set is a
# test failure (`tests/mod_tier_classifier_test.py`).
# ---------------------------------------------------------------------------


class VmSyncError(Exception):
    """Raised when the Rust VM source cannot be read as the opcode/owner truth."""


# JDK owners the VM lowers as host calls. These stay explicit because each row
# is a hand-written Rust *binding* (`HostCallKind` / `ModHostCall` rows): there
# is no extractor that can decide intent from a class name. `check_vm_sync()`
# proves each row still exists in the VM source, so deleting a binding shows up
# as a divergence instead of staying a stale permission.
#
# Deliberately absent: `java/lang/Object` (only `invokespecial <init>()V` is
# accepted as a super-constructor no-op, not arbitrary `Object` methods),
# `java/lang/String`/boxed values (no broad host rows; `StringBuilder` is
# covered as an arena value object and `StringConcatFactory` via `0xBA`), and
# `net/minecraft/util/Mth`/`RandomSource` (Minecraft owners from VM host
# families and shim surfaces).
JDK_TIER2_HOST_OWNERS: dict[str, str] = {
    "java/lang/Math": "HOST_ALLOWLIST MATH_CLASSES rows (abs/min/max/floor/ceil/sqrt/sin/cos/clamp)",
    "java/util/Random": "MOD_HOST_ALLOWLIST MOD_RANDOM_CLASSES rows (nextInt/nextFloat/nextDouble)",
}

# Pure JDK functional-interface SAM signatures dispatchable on hook-local
# arena lambdas (mirroring `is_allowlisted_sam_method` in bytecode_subset_vm.rs).
ALLOWLISTED_SAM_METHODS: frozenset[tuple[str, str, str]] = frozenset({
    ("java/lang/Runnable", "run", "()V"),
    ("java/util/function/Supplier", "get", "()Ljava/lang/Object;"),
    ("java/util/function/IntSupplier", "getAsInt", "()I"),
    ("java/util/function/LongSupplier", "getAsLong", "()J"),
    ("java/util/function/DoubleSupplier", "getAsDouble", "()D"),
    ("java/util/function/BooleanSupplier", "getAsBoolean", "()Z"),
    ("java/util/function/Consumer", "accept", "(Ljava/lang/Object;)V"),
    ("java/util/function/IntConsumer", "accept", "(I)V"),
    ("java/util/function/LongConsumer", "accept", "(J)V"),
    ("java/util/function/DoubleConsumer", "accept", "(D)V"),
    ("java/util/function/Predicate", "test", "(Ljava/lang/Object;)Z"),
    ("java/util/function/IntPredicate", "test", "(I)Z"),
    ("java/util/function/LongPredicate", "test", "(J)Z"),
    ("java/util/function/DoublePredicate", "test", "(D)Z"),
    ("java/util/function/Function", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/function/UnaryOperator", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/function/IntUnaryOperator", "applyAsInt", "(I)I"),
    ("java/util/function/LongUnaryOperator", "applyAsLong", "(J)J"),
    ("java/util/function/DoubleUnaryOperator", "applyAsDouble", "(D)D"),
    ("java/util/function/IntBinaryOperator", "applyAsInt", "(II)I"),
    ("java/util/function/IntFunction", "apply", "(I)Ljava/lang/Object;"),
    ("java/util/function/ToIntFunction", "applyAsInt", "(Ljava/lang/Object;)I"),
    ("java/util/function/ToLongFunction", "applyAsLong", "(Ljava/lang/Object;)J"),
    ("java/util/function/ToDoubleFunction", "applyAsDouble", "(Ljava/lang/Object;)D"),
    ("java/util/function/BiConsumer", "accept", "(Ljava/lang/Object;Ljava/lang/Object;)V"),
    ("java/util/function/BiPredicate", "test", "(Ljava/lang/Object;Ljava/lang/Object;)Z"),
    ("java/util/function/BiFunction", "apply", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/function/BinaryOperator", "apply", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("java/util/Comparator", "compare", "(Ljava/lang/Object;Ljava/lang/Object;)I"),
})

_COLLECTION_OWNERS = frozenset({
    "java/util/List",
    "java/util/ArrayList",
    "java/util/LinkedList",
    "java/util/Set",
    "java/util/HashSet",
    "java/util/LinkedHashSet",
    "java/util/EnumSet",
    "java/util/Collection",
})
_LIST_OWNERS = frozenset({"java/util/List", "java/util/ArrayList", "java/util/LinkedList"})
_MAP_OWNERS = frozenset({"java/util/Map", "java/util/HashMap", "java/util/LinkedHashMap"})
_THROWABLE_OWNERS = frozenset({
    "java/lang/Throwable",
    "java/lang/Exception",
    "java/lang/RuntimeException",
    "java/lang/IllegalArgumentException",
    "java/lang/IllegalStateException",
    "java/lang/NullPointerException",
    "java/lang/UnsupportedOperationException",
    "java/lang/IndexOutOfBoundsException",
    "java/lang/ArithmeticException",
    "java/lang/ClassCastException",
    "java/lang/NumberFormatException",
    "java/lang/MatchException",
    "java/util/NoSuchElementException",
    "java/lang/Error",
    "java/lang/AssertionError",
})

_COLLECTION_INSTANCE_METHODS = frozenset({
    ("add", "(Ljava/lang/Object;)Z"),
    ("addAll", "(Ljava/util/Collection;)Z"),
    ("remove", "(Ljava/lang/Object;)Z"),
    ("size", "()I"),
    ("isEmpty", "()Z"),
    ("contains", "(Ljava/lang/Object;)Z"),
    ("clear", "()V"),
    ("iterator", "()Ljava/util/Iterator;"),
    ("stream", "()Ljava/util/stream/Stream;"),
    ("parallelStream", "()Ljava/util/stream/Stream;"),
    ("forEach", "(Ljava/util/function/Consumer;)V"),
    ("removeIf", "(Ljava/util/function/Predicate;)Z"),
    ("toArray", "()[Ljava/lang/Object;"),
    ("toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;"),
    ("equals", "(Ljava/lang/Object;)Z"),
    ("hashCode", "()I"),
    ("toString", "()Ljava/lang/String;"),
})
_LIST_INSTANCE_METHODS = frozenset({
    ("add", "(ILjava/lang/Object;)V"),
    ("get", "(I)Ljava/lang/Object;"),
    ("set", "(ILjava/lang/Object;)Ljava/lang/Object;"),
    ("remove", "(I)Ljava/lang/Object;"),
    ("indexOf", "(Ljava/lang/Object;)I"),
    ("lastIndexOf", "(Ljava/lang/Object;)I"),
    ("subList", "(II)Ljava/util/List;"),
    ("sort", "(Ljava/util/Comparator;)V"),
})
_MAP_INSTANCE_METHODS = frozenset({
    ("put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("putAll", "(Ljava/util/Map;)V"),
    ("get", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ("remove", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("containsKey", "(Ljava/lang/Object;)Z"),
    ("containsValue", "(Ljava/lang/Object;)Z"),
    ("size", "()I"),
    ("isEmpty", "()Z"),
    ("clear", "()V"),
    ("keySet", "()Ljava/util/Set;"),
    ("values", "()Ljava/util/Collection;"),
    ("entrySet", "()Ljava/util/Set;"),
    ("forEach", "(Ljava/util/function/BiConsumer;)V"),
    ("computeIfAbsent", "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;"),
    ("merge", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;"),
    ("equals", "(Ljava/lang/Object;)Z"),
    ("hashCode", "()I"),
    ("toString", "()Ljava/lang/String;"),
})
_THROWABLE_INSTANCE_METHODS = frozenset({
    ("getMessage", "()Ljava/lang/String;"),
    ("getCause", "()Ljava/lang/Throwable;"),
    ("toString", "()Ljava/lang/String;"),
})

# Method-level pure JDK/Kotlin intrinsics executed wholly inside the VM arena
# (mirroring `PureJdkOp::resolve` in bytecode_subset_vm.rs — exact `(is_static, owner, name, desc)`).
PURE_JDK_INTRINSICS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (True, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (True, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;"),
    (True, "java/util/Objects", "equals", "(Ljava/lang/Object;Ljava/lang/Object;)Z"),
    (True, "java/util/Objects", "isNull", "(Ljava/lang/Object;)Z"),
    (True, "java/util/Objects", "nonNull", "(Ljava/lang/Object;)Z"),
    (True, "java/util/Objects", "hashCode", "(Ljava/lang/Object;)I"),
    (True, "java/util/Objects", "toString", "(Ljava/lang/Object;)Ljava/lang/String;"),
    (True, "java/util/Objects", "toString", "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/String;"),
    (False, "java/lang/Object", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Object", "hashCode", "()I"),
    (False, "java/lang/Object", "toString", "()Ljava/lang/String;"),
    (True, "kotlin/jvm/internal/Intrinsics", "checkNotNullParameter", "(Ljava/lang/Object;Ljava/lang/String;)V"),
    (True, "kotlin/jvm/internal/Intrinsics", "checkNotNullExpressionValue", "(Ljava/lang/Object;Ljava/lang/String;)V"),
    (True, "kotlin/jvm/internal/Intrinsics", "checkNotNull", "(Ljava/lang/Object;Ljava/lang/String;)V"),
    (True, "kotlin/jvm/internal/Intrinsics", "checkNotNull", "(Ljava/lang/Object;)V"),
    (True, "kotlin/jvm/internal/Intrinsics", "areEqual", "(Ljava/lang/Object;Ljava/lang/Object;)Z"),
    (True, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;"),
    (False, "java/lang/Boolean", "booleanValue", "()Z"),
    (True, "java/lang/Boolean", "parseBoolean", "(Ljava/lang/String;)Z"),
    (True, "java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;"),
    (False, "java/lang/Byte", "byteValue", "()B"),
    (True, "java/lang/Short", "valueOf", "(S)Ljava/lang/Short;"),
    (False, "java/lang/Short", "shortValue", "()S"),
    (True, "java/lang/Character", "valueOf", "(C)Ljava/lang/Character;"),
    (False, "java/lang/Character", "charValue", "()C"),
    (True, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;"),
    (False, "java/lang/Integer", "intValue", "()I"),
    (True, "java/lang/Integer", "compare", "(II)I"),
    (True, "java/lang/Integer", "parseInt", "(Ljava/lang/String;)I"),
    (True, "java/lang/Integer", "toString", "(I)Ljava/lang/String;"),
    (True, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;"),
    (False, "java/lang/Long", "longValue", "()J"),
    (True, "java/lang/Long", "compare", "(JJ)I"),
    (True, "java/lang/Long", "parseLong", "(Ljava/lang/String;)J"),
    (True, "java/lang/Long", "toString", "(J)Ljava/lang/String;"),
    (True, "java/lang/Float", "valueOf", "(F)Ljava/lang/Float;"),
    (False, "java/lang/Float", "floatValue", "()F"),
    (True, "java/lang/Float", "isNaN", "(F)Z"),
    (True, "java/lang/Float", "isFinite", "(F)Z"),
    (True, "java/lang/Float", "compare", "(FF)I"),
    (True, "java/lang/Float", "parseFloat", "(Ljava/lang/String;)F"),
    (True, "java/lang/Double", "valueOf", "(D)Ljava/lang/Double;"),
    (False, "java/lang/Double", "doubleValue", "()D"),
    (True, "java/lang/Double", "isNaN", "(D)Z"),
    (True, "java/lang/Double", "isFinite", "(D)Z"),
    (True, "java/lang/Double", "compare", "(DD)I"),
    (True, "java/lang/Double", "parseDouble", "(Ljava/lang/String;)D"),
    (False, "java/lang/String", "length", "()I"),
    (False, "java/lang/CharSequence", "length", "()I"),
    (False, "java/lang/String", "isEmpty", "()Z"),
    (False, "java/lang/CharSequence", "isEmpty", "()Z"),
    (False, "java/lang/String", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z"),
    (False, "java/lang/String", "startsWith", "(Ljava/lang/String;)Z"),
    (False, "java/lang/String", "endsWith", "(Ljava/lang/String;)Z"),
    (False, "java/lang/String", "contains", "(Ljava/lang/CharSequence;)Z"),
    (False, "java/lang/String", "concat", "(Ljava/lang/String;)Ljava/lang/String;"),
    (False, "java/lang/String", "toLowerCase", "()Ljava/lang/String;"),
    (False, "java/lang/String", "toUpperCase", "()Ljava/lang/String;"),
    (False, "java/lang/String", "trim", "()Ljava/lang/String;"),
    (False, "java/lang/String", "strip", "()Ljava/lang/String;"),
    (False, "java/lang/String", "substring", "(I)Ljava/lang/String;"),
    (False, "java/lang/String", "substring", "(II)Ljava/lang/String;"),
    (False, "java/lang/String", "charAt", "(I)C"),
    (False, "java/lang/CharSequence", "charAt", "(I)C"),
    (False, "java/lang/String", "indexOf", "(I)I"),
    (False, "java/lang/String", "indexOf", "(Ljava/lang/String;)I"),
    (False, "java/lang/String", "lastIndexOf", "(I)I"),
    (False, "java/lang/String", "lastIndexOf", "(Ljava/lang/String;)I"),
    (False, "java/lang/String", "replace", "(CC)Ljava/lang/String;"),
    (False, "java/lang/String", "replace", "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/lang/String;"),
    (False, "java/lang/String", "compareTo", "(Ljava/lang/String;)I"),
    (False, "java/lang/String", "hashCode", "()I"),
    (False, "java/lang/String", "toString", "()Ljava/lang/String;"),
    (False, "java/lang/CharSequence", "toString", "()Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(Z)Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(C)Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(I)Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(J)Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(F)Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(D)Ljava/lang/String;"),
    (True, "java/lang/String", "valueOf", "(Ljava/lang/Object;)Ljava/lang/String;"),
    (False, "java/lang/Iterable", "iterator", "()Ljava/util/Iterator;"),
    (False, "java/util/Iterator", "hasNext", "()Z"),
    (False, "java/util/Iterator", "next", "()Ljava/lang/Object;"),
    (False, "java/util/Iterator", "remove", "()V"),
    (False, "java/util/Map$Entry", "getKey", "()Ljava/lang/Object;"),
    (False, "java/util/Map$Entry", "getValue", "()Ljava/lang/Object;"),
    (True, "java/util/List", "copyOf", "(Ljava/util/Collection;)Ljava/util/List;"),
    (True, "java/util/Set", "copyOf", "(Ljava/util/Collection;)Ljava/util/Set;"),
    (True, "java/util/Map", "copyOf", "(Ljava/util/Map;)Ljava/util/Map;"),
    (True, "java/util/Collections", "emptyList", "()Ljava/util/List;"),
    (True, "java/util/Collections", "emptySet", "()Ljava/util/Set;"),
    (True, "java/util/Collections", "emptyMap", "()Ljava/util/Map;"),
    (True, "java/util/Collections", "singletonList", "(Ljava/lang/Object;)Ljava/util/List;"),
    (True, "java/util/Collections", "singleton", "(Ljava/lang/Object;)Ljava/util/Set;"),
    (True, "java/util/Collections", "singletonMap", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
    (True, "java/util/Collections", "unmodifiableList", "(Ljava/util/List;)Ljava/util/List;"),
    (True, "java/util/Collections", "unmodifiableSet", "(Ljava/util/Set;)Ljava/util/Set;"),
    (True, "java/util/Collections", "unmodifiableMap", "(Ljava/util/Map;)Ljava/util/Map;"),
    (True, "java/util/Collections", "unmodifiableCollection", "(Ljava/util/Collection;)Ljava/util/Collection;"),
    (True, "java/util/Collections", "reverse", "(Ljava/util/List;)V"),
    (True, "java/util/Arrays", "asList", "([Ljava/lang/Object;)Ljava/util/List;"),
    (True, "java/util/Arrays", "copyOf", "([Ljava/lang/Object;I)[Ljava/lang/Object;"),
    (True, "java/util/Arrays", "copyOf", "([II)[I"),
    (True, "java/util/Arrays", "equals", "([I[I)Z"),
    (True, "java/util/Arrays", "equals", "([Ljava/lang/Object;[Ljava/lang/Object;)Z"),
    (True, "java/util/Arrays", "fill", "([II)V"),
    (True, "java/util/Arrays", "fill", "([Ljava/lang/Object;Ljava/lang/Object;)V"),
    (False, "java/lang/StringBuilder", "append", "(Ljava/lang/String;)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(Ljava/lang/Object;)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(Ljava/lang/CharSequence;)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(Z)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(C)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(I)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(J)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(F)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "append", "(D)Ljava/lang/StringBuilder;"),
    (False, "java/lang/StringBuilder", "toString", "()Ljava/lang/String;"),
    (False, "java/lang/StringBuilder", "length", "()I"),
    (False, "java/lang/StringBuilder", "isEmpty", "()Z"),
    (False, "java/lang/StringBuilder", "setLength", "(I)V"),
    (True, "java/util/Optional", "empty", "()Ljava/util/Optional;"),
    (True, "java/util/Optional", "of", "(Ljava/lang/Object;)Ljava/util/Optional;"),
    (True, "java/util/Optional", "ofNullable", "(Ljava/lang/Object;)Ljava/util/Optional;"),
    (False, "java/util/Optional", "isPresent", "()Z"),
    (False, "java/util/Optional", "isEmpty", "()Z"),
    (False, "java/util/Optional", "get", "()Ljava/lang/Object;"),
    (False, "java/util/Optional", "orElse", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/util/Optional", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Enum", "name", "()Ljava/lang/String;"),
    (False, "java/lang/Enum", "ordinal", "()I"),
    (False, "java/lang/Enum", "toString", "()Ljava/lang/String;"),
    (False, "java/lang/Enum", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Enum", "compareTo", "(Ljava/lang/Enum;)I"),
    # --- Non-reflective ClassToken / Enum.valueOf / EnumSet / String.format ---
    (False, "java/lang/Object", "getClass", "()Ljava/lang/Class;"),
    (False, "java/lang/Class", "getName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "isInstance", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z"),
    (False, "java/lang/Class", "isEnum", "()Z"),
    (False, "java/lang/Class", "isPrimitive", "()Z"),
    (False, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;"),
    (True, "java/lang/Enum", "valueOf", "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;"),
    (True, "java/util/EnumSet", "noneOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "allOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "of", "(Ljava/lang/Enum;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "of", "(Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "of", "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "of", "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "of", "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "of", "(Ljava/lang/Enum;[Ljava/lang/Enum;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "copyOf", "(Ljava/util/Collection;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "copyOf", "(Ljava/util/EnumSet;)Ljava/util/EnumSet;"),
    (True, "java/util/EnumSet", "complementOf", "(Ljava/util/EnumSet;)Ljava/util/EnumSet;"),
    (True, "java/lang/String", "format", "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;"),
    (True, "java/lang/String", "format", "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;"),
    (False, "java/lang/String", "formatted", "([Ljava/lang/Object;)Ljava/lang/String;"),
    (False, "java/lang/String", "toLowerCase", "(Ljava/util/Locale;)Ljava/lang/String;"),
    (False, "java/lang/String", "toUpperCase", "(Ljava/util/Locale;)Ljava/lang/String;"),
    # --- Hook-local bounded Stream / IntStream / Collectors / Comparator / Optional / Iterable ---
    (False, "java/lang/Iterable", "forEach", "(Ljava/util/function/Consumer;)V"),
    (True, "java/util/stream/Stream", "empty", "()Ljava/util/stream/Stream;"),
    (True, "java/util/stream/Stream", "of", "(Ljava/lang/Object;)Ljava/util/stream/Stream;"),
    (True, "java/util/stream/Stream", "of", "([Ljava/lang/Object;)Ljava/util/stream/Stream;"),
    (True, "java/util/stream/Stream", "ofNullable", "(Ljava/lang/Object;)Ljava/util/stream/Stream;"),
    (True, "java/util/stream/Stream", "concat", "(Ljava/util/stream/Stream;Ljava/util/stream/Stream;)Ljava/util/stream/Stream;"),
    (True, "java/util/Arrays", "stream", "([Ljava/lang/Object;)Ljava/util/stream/Stream;"),
    (True, "java/util/Arrays", "stream", "([I)Ljava/util/stream/IntStream;"),
    (True, "java/util/stream/IntStream", "empty", "()Ljava/util/stream/IntStream;"),
    (True, "java/util/stream/IntStream", "of", "([I)Ljava/util/stream/IntStream;"),
    (True, "java/util/stream/IntStream", "range", "(II)Ljava/util/stream/IntStream;"),
    (True, "java/util/stream/IntStream", "rangeClosed", "(II)Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/Stream", "map", "(Ljava/util/function/Function;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "filter", "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "flatMap", "(Ljava/util/function/Function;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "peek", "(Ljava/util/function/Consumer;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "distinct", "()Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "limit", "(J)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "skip", "(J)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "sorted", "()Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "sorted", "(Ljava/util/Comparator;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/Stream", "mapToInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/Stream", "toList", "()Ljava/util/List;"),
    (False, "java/util/stream/Stream", "collect", "(Ljava/util/stream/Collector;)Ljava/lang/Object;"),
    (False, "java/util/stream/Stream", "forEach", "(Ljava/util/function/Consumer;)V"),
    (False, "java/util/stream/Stream", "forEachOrdered", "(Ljava/util/function/Consumer;)V"),
    (False, "java/util/stream/Stream", "findFirst", "()Ljava/util/Optional;"),
    (False, "java/util/stream/Stream", "findAny", "()Ljava/util/Optional;"),
    (False, "java/util/stream/Stream", "anyMatch", "(Ljava/util/function/Predicate;)Z"),
    (False, "java/util/stream/Stream", "allMatch", "(Ljava/util/function/Predicate;)Z"),
    (False, "java/util/stream/Stream", "noneMatch", "(Ljava/util/function/Predicate;)Z"),
    (False, "java/util/stream/Stream", "count", "()J"),
    (False, "java/util/stream/Stream", "toArray", "()[Ljava/lang/Object;"),
    (False, "java/util/stream/Stream", "toArray", "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;"),
    (False, "java/util/stream/Stream", "reduce", "(Ljava/util/function/BinaryOperator;)Ljava/util/Optional;"),
    (False, "java/util/stream/Stream", "reduce", "(Ljava/lang/Object;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;"),
    (False, "java/util/stream/Stream", "min", "(Ljava/util/Comparator;)Ljava/util/Optional;"),
    (False, "java/util/stream/Stream", "max", "(Ljava/util/Comparator;)Ljava/util/Optional;"),
    (False, "java/util/stream/IntStream", "map", "(Ljava/util/function/IntUnaryOperator;)Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/IntStream", "filter", "(Ljava/util/function/IntPredicate;)Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/IntStream", "boxed", "()Ljava/util/stream/Stream;"),
    (False, "java/util/stream/IntStream", "mapToObj", "(Ljava/util/function/IntFunction;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/IntStream", "sum", "()I"),
    (False, "java/util/stream/IntStream", "count", "()J"),
    (False, "java/util/stream/IntStream", "toArray", "()[I"),
    (False, "java/util/stream/IntStream", "anyMatch", "(Ljava/util/function/IntPredicate;)Z"),
    (False, "java/util/stream/IntStream", "allMatch", "(Ljava/util/function/IntPredicate;)Z"),
    (False, "java/util/stream/IntStream", "noneMatch", "(Ljava/util/function/IntPredicate;)Z"),
    (False, "java/util/stream/IntStream", "forEach", "(Ljava/util/function/IntConsumer;)V"),
    (False, "java/util/stream/IntStream", "forEachOrdered", "(Ljava/util/function/IntConsumer;)V"),
    (True, "java/util/stream/Collectors", "toList", "()Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toUnmodifiableList", "()Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toSet", "()Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toUnmodifiableSet", "()Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "joining", "()Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "joining", "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "joining", "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toMap", "(Ljava/util/function/Function;Ljava/util/function/Function;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toMap", "(Ljava/util/function/Function;Ljava/util/function/Function;Ljava/util/function/BinaryOperator;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "counting", "()Ljava/util/stream/Collector;"),
    (True, "java/util/Comparator", "naturalOrder", "()Ljava/util/Comparator;"),
    (True, "java/util/Comparator", "reverseOrder", "()Ljava/util/Comparator;"),
    (True, "java/util/Comparator", "comparing", "(Ljava/util/function/Function;)Ljava/util/Comparator;"),
    (True, "java/util/Comparator", "comparingInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;"),
    (False, "java/util/Comparator", "reversed", "()Ljava/util/Comparator;"),
    (False, "java/util/Optional", "map", "(Ljava/util/function/Function;)Ljava/util/Optional;"),
    (False, "java/util/Optional", "filter", "(Ljava/util/function/Predicate;)Ljava/util/Optional;"),
    (False, "java/util/Optional", "flatMap", "(Ljava/util/function/Function;)Ljava/util/Optional;"),
    (False, "java/util/Optional", "ifPresent", "(Ljava/util/function/Consumer;)V"),
    (False, "java/util/Optional", "ifPresentOrElse", "(Ljava/util/function/Consumer;Ljava/lang/Runnable;)V"),
    (False, "java/util/Optional", "orElseGet", "(Ljava/util/function/Supplier;)Ljava/lang/Object;"),
    (False, "java/util/Optional", "orElseThrow", "()Ljava/lang/Object;"),
    (False, "java/util/Optional", "orElseThrow", "(Ljava/util/function/Supplier;)Ljava/lang/Object;"),
    (False, "java/util/Optional", "stream", "()Ljava/util/stream/Stream;"),
    # --- Hook-local pure Logger sink ---
    (True, "org/slf4j/LoggerFactory", "getLogger", "(Ljava/lang/String;)Lorg/slf4j/Logger;"),
    (True, "org/slf4j/LoggerFactory", "getLogger", "(Ljava/lang/Class;)Lorg/slf4j/Logger;"),
    (True, "org/apache/logging/log4j/LogManager", "getLogger", "()Lorg/apache/logging/log4j/Logger;"),
    (True, "org/apache/logging/log4j/LogManager", "getLogger", "(Ljava/lang/String;)Lorg/apache/logging/log4j/Logger;"),
    (True, "org/apache/logging/log4j/LogManager", "getLogger", "(Ljava/lang/Class;)Lorg/apache/logging/log4j/Logger;"),
    (True, "org/apache/logging/log4j/LogManager", "getLogger", "(Ljava/lang/Object;)Lorg/apache/logging/log4j/Logger;"),
    (True, "com/mojang/logging/LogUtils", "getLogger", "()Lorg/slf4j/Logger;"),
    *[
        (False, owner, lvl, desc)
        for owner in ("org/slf4j/Logger", "org/apache/logging/log4j/Logger")
        for lvl in ("info", "warn", "error", "debug", "trace", "fatal")
        for desc in (
            "(Ljava/lang/String;)V",
            "(Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;)V",
            "(Ljava/lang/String;[Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Ljava/lang/Object;Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
        )
    ],
    *[
        (False, "org/apache/logging/log4j/Logger", "log", desc)
        for desc in (
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;[Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Throwable;)V",
        )
    ],
    *[
        (False, owner, m, "()Z")
        for owner in ("org/slf4j/Logger", "org/apache/logging/log4j/Logger")
        for m in ("isDebugEnabled", "isTraceEnabled", "isInfoEnabled", "isWarnEnabled", "isErrorEnabled", "isFatalEnabled")
    ],
    # --- Hook-local Mixin CallbackInfo / CallbackInfoReturnable ---
    *[
        (False, owner, m, desc)
        for owner in (
            "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
            "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
        )
        for m, desc in (
            ("cancel", "()V"),
            ("isCancelled", "()Z"),
            ("isCancellable", "()Z"),
            ("getId", "()Ljava/lang/String;"),
        )
    ],
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "setReturnValue", "(Ljava/lang/Object;)V"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValue", "()Ljava/lang/Object;"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueZ", "()Z"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueI", "()I"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueB", "()B"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueC", "()C"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueS", "()S"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueJ", "()J"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueF", "()F"),
    (False, "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "getReturnValueD", "()D"),
    # --- Pure declarative DFU DataResult / Codec / MapCodec / RecordCodecBuilder ---
    (True, "com/mojang/serialization/DataResult", "success", "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;"),
    (True, "com/mojang/serialization/DataResult", "error", "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/DataResult;"),
    (False, "com/mojang/serialization/DataResult", "isSuccess", "()Z"),
    (False, "com/mojang/serialization/DataResult", "isError", "()Z"),
    (False, "com/mojang/serialization/DataResult", "result", "()Ljava/util/Optional;"),
    (False, "com/mojang/serialization/DataResult", "error", "()Ljava/util/Optional;"),
    (False, "com/mojang/serialization/DataResult", "getOrThrow", "()Ljava/lang/Object;"),
    (False, "com/mojang/serialization/DataResult", "orThrow", "()Ljava/lang/Object;"),
    (False, "com/mojang/serialization/DataResult", "getOrThrow", "(Ljava/util/function/Function;)Ljava/lang/Object;"),
    (False, "com/mojang/serialization/DataResult", "map", "(Ljava/util/function/Function;)Lcom/mojang/serialization/DataResult;"),
    (False, "com/mojang/serialization/DataResult", "flatMap", "(Ljava/util/function/Function;)Lcom/mojang/serialization/DataResult;"),
    (False, "com/mojang/serialization/DataResult", "promotePartial", "(Ljava/util/function/Consumer;)Lcom/mojang/serialization/DataResult;"),
    *[
        (False, owner, "fieldOf", "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;")
        for owner in (
            "com/mojang/serialization/Codec",
            "com/mojang/serialization/codecs/PrimitiveCodec",
            "com/mojang/serialization/Codec$ResultFunction",
        )
    ],
    *[
        (False, owner, "optionalFieldOf", desc)
        for owner in ("com/mojang/serialization/Codec", "com/mojang/serialization/codecs/PrimitiveCodec")
        for desc in (
            "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;",
            "(Ljava/lang/String;Ljava/lang/Object;)Lcom/mojang/serialization/MapCodec;",
        )
    ],
    (False, "com/mojang/serialization/MapCodec", "forGetter", "(Ljava/util/function/Function;)Lcom/mojang/serialization/codecs/RecordCodecBuilder;"),
    *[
        (False, owner, "listOf", "()Lcom/mojang/serialization/Codec;")
        for owner in ("com/mojang/serialization/Codec", "com/mojang/serialization/codecs/PrimitiveCodec")
    ],
    *[
        (False, owner, m, desc)
        for owner in (
            "com/mojang/serialization/Codec",
            "com/mojang/serialization/codecs/PrimitiveCodec",
            "com/mojang/serialization/MapCodec",
        )
        for m in ("xmap", "comapFlatMap", "flatXmap", "flatComapMap")
        for desc in (
            "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;",
            "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
        )
    ],
    *[
        (True, owner, "unit", desc)
        for owner in ("com/mojang/serialization/Codec", "com/mojang/serialization/MapCodec")
        for desc in (
            "(Ljava/lang/Object;)Lcom/mojang/serialization/Codec;",
            "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/Codec;",
            "(Ljava/lang/Object;)Lcom/mojang/serialization/MapCodec;",
            "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/MapCodec;",
        )
    ],
    (False, "com/mojang/serialization/MapCodec", "codec", "()Lcom/mojang/serialization/Codec;"),
    (True, "com/mojang/serialization/codecs/RecordCodecBuilder", "create", "(Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;"),
    (True, "com/mojang/serialization/codecs/RecordCodecBuilder", "mapCodec", "(Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;"),
    # --- Guava pure hook-local collection factories ---
    (True, "com/google/common/collect/Lists", "newArrayList", "()Ljava/util/ArrayList;"),
    (True, "com/google/common/collect/Lists", "newLinkedList", "()Ljava/util/LinkedList;"),
    (True, "com/google/common/collect/Lists", "newArrayListWithExpectedSize", "(I)Ljava/util/ArrayList;"),
    (True, "com/google/common/collect/Lists", "newArrayListWithCapacity", "(I)Ljava/util/ArrayList;"),
    (True, "com/google/common/collect/Lists", "newArrayList", "([Ljava/lang/Object;)Ljava/util/ArrayList;"),
    (True, "com/google/common/collect/Lists", "newArrayList", "(Ljava/lang/Iterable;)Ljava/util/ArrayList;"),
    (True, "com/google/common/collect/Sets", "newHashSet", "()Ljava/util/HashSet;"),
    (True, "com/google/common/collect/Sets", "newLinkedHashSet", "()Ljava/util/LinkedHashSet;"),
    (True, "com/google/common/collect/Sets", "newHashSet", "([Ljava/lang/Object;)Ljava/util/HashSet;"),
    (True, "com/google/common/collect/Sets", "newHashSet", "(Ljava/lang/Iterable;)Ljava/util/HashSet;"),
    (True, "com/google/common/collect/Maps", "newHashMap", "()Ljava/util/HashMap;"),
    (True, "com/google/common/collect/Maps", "newLinkedHashMap", "()Ljava/util/LinkedHashMap;"),
    (True, "com/google/common/collect/Maps", "newHashMapWithExpectedSize", "(I)Ljava/util/HashMap;"),
})

NON_REFLECTIVE_CLASS_METHODS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (False, "java/lang/Class", "getName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "isInstance", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z"),
    (False, "java/lang/Class", "isEnum", "()Z"),
    (False, "java/lang/Class", "isPrimitive", "()Z"),
    (False, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;"),
})


def _count_object_params(desc: str, ret: str) -> int | None:
    if not (desc.startswith("(") and desc.endswith(")" + ret)):
        return None
    params = desc[1 : len(desc) - len(ret) - 1]
    unit = "Ljava/lang/Object;"
    if len(params) % len(unit) != 0:
        return None
    count = len(params) // len(unit)
    if params == unit * count:
        return count
    return None


def _count_dfu_app_params(desc: str) -> int | None:
    if not desc.startswith("("):
        return None
    close = desc.find(")")
    if close < 0:
        return None
    params = desc[1:close]
    ret = desc[close + 1 :]
    unit = "Lcom/mojang/datafixers/kinds/App;"
    if not params or len(params) % len(unit) != 0:
        return None
    count = len(params) // len(unit)
    if 1 <= count <= 16 and params == unit * count and ret == f"Lcom/mojang/datafixers/Products$P{count};":
        return count
    return None


def _is_products_apply(owner: str, name: str, desc: str) -> bool:
    if name != "apply" or not owner.startswith("com/mojang/datafixers/Products$P"):
        return False
    suffix = owner[len("com/mojang/datafixers/Products$P") :]
    if not suffix.isdigit() or not (1 <= int(suffix) <= 16):
        return False
    n = int(suffix)
    if n == 1:
        fn_ty = "Ljava/util/function/Function;"
    elif n == 2:
        fn_ty = "Ljava/util/function/BiFunction;"
    else:
        fn_ty = f"Lcom/mojang/datafixers/util/Function{n};"
    return desc == (
        f"(Lcom/mojang/datafixers/kinds/Applicative;{fn_ty})"
        f"Lcom/mojang/datafixers/kinds/App;"
    )


def _is_pure_jdk_intrinsic(is_static: bool, owner: str, name: str, desc: str) -> bool:
    if (is_static, owner, name, desc) in PURE_JDK_INTRINSICS:
        return True
    if not is_static:
        if owner in _COLLECTION_OWNERS and (name, desc) in _COLLECTION_INSTANCE_METHODS:
            return True
        if owner in _LIST_OWNERS and (name, desc) in _LIST_INSTANCE_METHODS:
            return True
        if owner in _MAP_OWNERS and (name, desc) in _MAP_INSTANCE_METHODS:
            return True
        if owner in _THROWABLE_OWNERS and (name, desc) in _THROWABLE_INSTANCE_METHODS:
            return True
        if owner == "com/mojang/serialization/codecs/RecordCodecBuilder$Instance" and name == "group":
            return _count_dfu_app_params(desc) is not None
        if _is_products_apply(owner, name, desc):
            return True
        return False
    if owner == "java/util/List" and name == "of":
        if desc == "([Ljava/lang/Object;)Ljava/util/List;":
            return True
        n = _count_object_params(desc, "Ljava/util/List;")
        return n is not None and n <= 10
    if owner == "java/util/Set" and name == "of":
        if desc == "([Ljava/lang/Object;)Ljava/util/Set;":
            return True
        n = _count_object_params(desc, "Ljava/util/Set;")
        return n is not None and n <= 10
    if owner == "java/util/Map" and name == "of":
        n = _count_object_params(desc, "Ljava/util/Map;")
        return n is not None and n % 2 == 0 and n <= 20
    return False


# Read-only backed host value fields lowered directly by `decode_field` (0xB4).
HOST_READONLY_FIELDS: frozenset[tuple[str, str, str]] = frozenset({
    ("net/minecraft/world/level/Level", "isClientSide", "Z"),
    ("net/minecraft/server/level/ServerLevel", "isClientSide", "Z"),
    ("net/minecraft/world/level/LevelAccessor", "isClientSide", "Z"),
    ("net/minecraft/world/level/Level", "random", "Lnet/minecraft/util/RandomSource;"),
    ("net/minecraft/server/level/ServerLevel", "random", "Lnet/minecraft/util/RandomSource;"),
    ("net/minecraft/world/level/LevelAccessor", "random", "Lnet/minecraft/util/RandomSource;"),
    ("net/minecraft/world/entity/player/Abilities", "instabuild", "Z"),
    ("net/minecraft/world/phys/Vec3", "x", "D"),
    ("net/minecraft/world/phys/Vec3", "y", "D"),
    ("net/minecraft/world/phys/Vec3", "z", "D"),
    ("net/minecraft/world/phys/AABB", "minX", "D"),
    ("net/minecraft/world/phys/AABB", "minY", "D"),
    ("net/minecraft/world/phys/AABB", "minZ", "D"),
    ("net/minecraft/world/phys/AABB", "maxX", "D"),
    ("net/minecraft/world/phys/AABB", "maxY", "D"),
    ("net/minecraft/world/phys/AABB", "maxZ", "D"),
})

# Pure immutable static constant fields lowered by `decode_field` (0xB2 getstatic only).
PURE_STATIC_CONST_FIELDS: frozenset[tuple[str, str, str]] = frozenset({
    ("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;"),
    ("java/lang/Boolean", "FALSE", "Ljava/lang/Boolean;"),
    ("java/util/Locale", "ROOT", "Ljava/util/Locale;"),
    ("kotlin/Unit", "INSTANCE", "Lkotlin/Unit;"),
    ("java/util/Collections", "EMPTY_LIST", "Ljava/util/List;"),
    ("java/util/Collections", "EMPTY_SET", "Ljava/util/Set;"),
    ("java/util/Collections", "EMPTY_MAP", "Ljava/util/Map;"),
    ("com/mojang/serialization/Codec", "BOOL", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "BYTE", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "SHORT", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "INT", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "LONG", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "FLOAT", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "DOUBLE", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "STRING", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "BYTE_BUFFER", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "INT_STREAM", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    ("com/mojang/serialization/Codec", "LONG_STREAM", "Lcom/mojang/serialization/codecs/PrimitiveCodec;"),
    *[
        ("org/apache/logging/log4j/Level", lvl, "Lorg/apache/logging/log4j/Level;")
        for lvl in ("OFF", "FATAL", "ERROR", "WARN", "INFO", "DEBUG", "TRACE", "ALL")
    ],
})

VALID_SHIM_BACKINGS: frozenset[str] = frozenset({
    "backed_core",
    "generated_pure",
    "generated_delegating",
    "signature_only_unbacked",
})

_RUST_OPCODE = re.compile(r"0x[0-9A-Fa-f]{2}")
_RUST_STRING_LITERAL = re.compile(r'"([^"\n]*)"')
_RUST_CONST_STR_ARRAY = re.compile(
    r"\bconst\s+([A-Z_0-9]+)\s*:\s*&\[&str\]\s*=\s*&\[(.*?)\];",
    re.DOTALL,
)
_RUST_CLASS_FAMILY_REF = re.compile(r"\bclasses:\s*([A-Z_0-9]+)\s*,")


def _strip_rust_noise(source: str) -> str:
    """Drop Rust comments, keeping literals so braces stay balanced."""
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        ch = source[i]
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            end = source.find("\n", i)
            if end < 0:
                break
            i = end
        elif ch == "/" and i + 1 < n and source[i + 1] == "*":
            end = source.find("*/", i + 2)
            i = n if end < 0 else end + 2
        elif ch == '"':
            end = i + 1
            while end < n:
                if source[end] == "\\":
                    end += 2
                    continue
                if source[end] == '"':
                    break
                end += 1
            out.append(source[i : end + 1])
            i = end + 1
        elif ch == "'":
            # `'\n'` / `'x'` are char literals; `'static` and `'a` are lifetimes.
            if i + 3 < n and source[i + 1] == "\\" and source[i + 3] == "'":
                out.append(source[i : i + 4])
                i += 4
            elif i + 2 < n and source[i + 2] == "'":
                out.append(source[i : i + 3])
                i += 3
            else:
                out.append(ch)
                i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _expand_opcode_pattern(pattern: str) -> set[int]:
    """Expand one arm pattern (`0x02..=0x08 | 0x57`) into opcode bytes."""
    ops: set[int] = set()
    flat = pattern.replace(" ", "").replace("\n", "").replace("\t", "")
    for part in flat.split("|"):
        if not part:
            continue
        low_text, sep, high_text = part.partition("..=")
        if not _RUST_OPCODE.fullmatch(low_text) or (sep and not _RUST_OPCODE.fullmatch(high_text)):
            raise VmSyncError(f"unparsable opcode pattern: {part!r}")
        low = int(low_text, 16)
        high = int(high_text, 16) if sep else low
        if high < low:
            raise VmSyncError(f"descending opcode range: {part!r}")
        ops.update(range(low, high + 1))
    return ops


def _split_match_arms(text: str, start: int) -> list[tuple[str, str]]:
    """Split one `match` body into `(pattern, body)` pairs.

    An arm ends at the `,` after an expression body or at the `}` that closes a
    block body — Rust needs no trailing comma after `=> { .. }`, so both forms
    must terminate the arm or the following pattern is swallowed into the body.
    """
    arms: list[tuple[str, str]] = []
    depth = 1
    pattern: list[str] = []
    body: list[str] = []
    in_body = False

    def finish() -> None:
        arms.append(("".join(pattern).rstrip("=").strip(), "".join(body)))
        pattern.clear()
        body.clear()

    i = start
    while i < len(text):
        ch = text[i]
        if ch == "{":
            depth += 1
            if in_body:
                body.append(ch)
        elif ch == "}":
            depth -= 1
            if depth == 0:
                if in_body:
                    finish()
                break
            if in_body:
                body.append(ch)
                if depth == 1:
                    finish()
                    in_body = False
        elif depth > 1:
            if in_body:
                body.append(ch)
        elif in_body:
            if ch == ",":
                finish()
                in_body = False
            else:
                body.append(ch)
        elif ch == ">" and i > 0 and text[i - 1] == "=":
            in_body = True
            i += 1
            continue
        elif ch != ",":
            pattern.append(ch)
        i += 1
    if depth != 0:
        raise VmSyncError("unbalanced braces in match body")
    return arms


def _decode_insn_match_arms(source: str) -> list[tuple[str, str]]:
    """`(pattern, body)` pairs of `decode_insn`'s top-level `match opcode`."""
    text = _strip_rust_noise(source)
    fn = re.search(r"\bfn\s+decode_insn\s*\(", text)
    if fn is None:
        raise VmSyncError("fn decode_insn not found in the Rust VM source")
    opener = re.compile(r"\bmatch\s+opcode\s*\{").search(text, fn.end())
    if opener is None:
        raise VmSyncError("decode_insn has no `match opcode {`")
    arms = _split_match_arms(text, opener.end())
    if not arms:
        raise VmSyncError("decode_insn declares no match arms")
    return arms


def parse_vm_decoded_opcodes(source: str) -> frozenset[int]:
    """Opcode set `decode_insn` can decode (the Tier-2 claim's upper bound)."""
    ops: set[int] = set()
    for pattern, _body in _decode_insn_match_arms(source):
        # A guard (`0x00 if cond`) still names the opcode; a bare catch-all
        # (`_` / `other`) decodes nothing.
        label = pattern.split(" if ", 1)[0]
        if "0x" not in label:
            continue
        ops |= _expand_opcode_pattern(label)
    if not ops:
        raise VmSyncError("decode_insn arms yielded no opcodes")
    return frozenset(ops)


@dataclass(frozen=True)
class DecodedArm:
    """One `decode_insn` arm: the opcodes it accepts and its instruction width."""

    opcodes: frozenset[int]
    width: int | None
    text: str


def parse_vm_decoded_arms(source: str) -> list[DecodedArm]:
    """Every `decode_insn` arm with its declared instruction width, if inline."""
    arms: list[DecodedArm] = []
    for pattern, body in _decode_insn_match_arms(source):
        label = pattern.split(" if ", 1)[0]
        if "0x" not in label:
            continue
        widths = {int(w) for w in re.findall(r"\bwidth:\s*(\d+)", body)}
        arms.append(
            DecodedArm(
                opcodes=frozenset(_expand_opcode_pattern(label)),
                width=widths.pop() if len(widths) == 1 else None,
                text=label,
            )
        )
    return arms


def parse_vm_host_class_families(source: str) -> frozenset[str]:
    """Class names of every `classes:` family in the VM's host allowlists."""
    text = _strip_rust_noise(source)
    consts: dict[str, set[str]] = {}
    for name, body in _RUST_CONST_STR_ARRAY.findall(text):
        consts[name] = set(_RUST_STRING_LITERAL.findall(body))
    referenced = _RUST_CLASS_FAMILY_REF.findall(text)
    if not referenced and not consts:
        return frozenset()
    families: set[str] = set()
    for name in referenced:
        values = consts.get(name)
        if values is None:
            raise VmSyncError(f"host allowlist references unknown const {name}")
        families |= values
    return frozenset(families)


def load_shim_surface(
    surface_path: Path,
    *,
    include_unbacked: bool = False,
) -> dict[str, dict[str, set[str]]]:
    """Load one `shim-surface.json` into `{class: {"methods": set, "fields": set}}`.

    Fail-closed: rows marked `backing == "signature_only_unbacked"` carry
    hierarchy/signature metadata only and are excluded unless `include_unbacked`
    is explicitly requested.
    """
    raw = json.loads(surface_path.read_text(encoding="utf-8"))
    out: dict[str, dict[str, set[str]]] = {}
    for cls_name, spec in raw.get("classes", {}).items():
        backing = spec.get("backing", "backed_core")
        if backing not in VALID_SHIM_BACKINGS:
            raise ValueError(f"{surface_path}: class {cls_name} has invalid backing {backing!r}")
        if backing == "signature_only_unbacked" and not include_unbacked:
            continue
        out[cls_name] = {
            "methods": set(spec.get("methods", [])),
            "fields": set(spec.get("fields", [])),
        }
    return out


def load_tier2_host_surface(
    surface_paths: Iterable[Path] | None = None,
) -> dict[str, dict[str, set[str]]]:
    """Merge the extracted shim surfaces into one owner -> members map."""
    merged: dict[str, dict[str, set[str]]] = {}
    paths = list(surface_paths) if surface_paths is not None else list(SHIM_SURFACES.values())
    for path in paths:
        for owner, spec in load_shim_surface(Path(path)).items():
            slot = merged.setdefault(owner, {"methods": set(), "fields": set()})
            slot["methods"] |= spec["methods"]
            slot["fields"] |= spec["fields"]
    return merged


def _is_forbidden_owner(owner: str) -> bool:
    return _classify_symbol_security(owner) is not None


def tier2_safe_owners(
    vm_source: Path = VM_SOURCE,
    surface_paths: Iterable[Path] | None = None,
) -> frozenset[str]:
    """Host owners a Tier-2 method may call, read from the shim + VM data."""
    owners: set[str] = set(load_tier2_host_surface(surface_paths))
    owners |= parse_vm_host_class_families(vm_source.read_text(encoding="utf-8"))
    owners |= set(JDK_TIER2_HOST_OWNERS)
    return frozenset(o for o in owners if not _is_forbidden_owner(o))


@lru_cache(maxsize=1)
def tier2_allowed_opcodes(vm_source: Path = VM_SOURCE) -> frozenset[int]:
    """Opcodes a Tier-2 method may contain, read from the Rust VM decoder."""
    return parse_vm_decoded_opcodes(vm_source.read_text(encoding="utf-8"))


@lru_cache(maxsize=1)
def default_tier2_policy() -> Tier2Policy:
    return Tier2Policy.from_data()


@dataclass(frozen=True)
class Tier2Policy:
    """The Tier-2 contract this run classifies against."""

    allowed_opcodes: frozenset[int]
    safe_owners: frozenset[str]
    blocker_reasons: dict[int, str]
    vm_source: Path
    surface_paths: tuple[Path, ...]
    arena_constructible_classes: frozenset[str] = frozenset()

    @classmethod
    def from_data(
        cls,
        vm_source: Path = VM_SOURCE,
        surface_paths: Iterable[Path] | None = None,
    ) -> Tier2Policy:
        paths = tuple(surface_paths) if surface_paths is not None else tuple(SHIM_SURFACES.values())
        allowed = tier2_allowed_opcodes(vm_source)
        surface = load_tier2_host_surface(paths)
        surface_ctors = frozenset(
            owner
            for owner, spec in surface.items()
            if not _is_forbidden_owner(owner)
            and any(m.startswith("<init>") for m in spec["methods"])
        )
        return cls(
            allowed_opcodes=allowed,
            safe_owners=tier2_safe_owners(vm_source, paths),
            blocker_reasons={
                opcode: reason
                for opcode, reason in BLOCKER_REASON_BY_OPCODE.items()
                if opcode not in allowed
            },
            vm_source=vm_source,
            surface_paths=paths,
            arena_constructible_classes=ARENA_VALUE_CLASSES | surface_ctors,
        )

    def summary(self) -> dict[str, Any]:
        """Deterministic, self-describing policy block for the JSON report."""
        try:
            vm_source_label = str(self.vm_source.relative_to(ROOT))
        except ValueError:
            vm_source_label = str(self.vm_source)
        return {
            "vm_source": vm_source_label,
            "tier2_allowed_opcodes": [f"0x{o:02x}" for o in sorted(self.allowed_opcodes)],
            "tier2_safe_owner_count": len(self.safe_owners),
            "tier3_blocker_reasons": {
                f"0x{opcode:02x}": reason for opcode, reason in sorted(self.blocker_reasons.items())
            },
            "jdk_tier2_host_owners": sorted(JDK_TIER2_HOST_OWNERS),
            "host_surface_files": [
                str(p.relative_to(ROOT)) if p.is_relative_to(ROOT) else str(p)
                for p in self.surface_paths
            ],
        }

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

# Precise Tier-3 blocker labels instead of a generic `unsupported_opcode`.
# Labels only: `Tier2Policy` drops any entry the VM decoder accepts, so widening
# the decoder can never leave a stale "this is unsupported" reason behind.
BLOCKER_REASON_BY_OPCODE: dict[int, str] = {
    0xba: "invokedynamic_non_trivial",
    0xbf: "exception_throw",
    0xc2: "monitor_synchronization",
    0xc3: "monitor_synchronization",
    0xbc: "array_allocation",
    0xbd: "array_allocation",
    0xc5: "array_allocation",
}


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
    exception_table: list[tuple[int, int, int, str | None]] = field(default_factory=list)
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
    bootstrap_methods: list[tuple[int, list[int]]] = field(default_factory=list)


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
        elif tag == CP_INTEGER:
            val = struct.unpack(">i", cur.take(4, "cp int"))[0]
            cp[i] = (tag, val)
            i += 1
        elif tag == CP_FLOAT:
            cur.skip(4, "cp float")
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
        exc_table: list[tuple[int, int, int, str | None]] = []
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
                exc_table = []
                for _ in range(exc_len):
                    start_pc = cc.u2("exception start_pc")
                    end_pc = cc.u2("exception end_pc")
                    handler_pc = cc.u2("exception handler_pc")
                    catch_idx = cc.u2("exception catch_type")
                    catch_cls = _cp_class_name(cp, catch_idx) if catch_idx != 0 else None
                    exc_table.append((start_pc, end_pc, handler_pc, catch_cls))
            elif attr_name in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
                m_annos.extend(_parse_annotations_attr(payload, cp))
        methods.append(
            ParsedMethod(
                name=m_name,
                descriptor=m_desc,
                access_flags=m_flags,
                code=code_bytes,
                exception_table_len=exc_len,
                exception_table=exc_table,
                annotations=m_annos,
            )
        )

    class_attrs = cur.u2("class attributes_count")
    class_annos: list[str] = []
    bootstrap_methods: list[tuple[int, list[int]]] = []
    for _ in range(class_attrs):
        attr_name = _cp_utf8(cp, cur.u2("class attr name"))
        attr_len = cur.u4("class attr length")
        payload = cur.take(attr_len, "class attr payload")
        if attr_name in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
            class_annos.extend(_parse_annotations_attr(payload, cp))
        elif attr_name == "BootstrapMethods":
            bc = _Cursor(payload)
            num_bsm = bc.u2("num_bootstrap_methods")
            for _ in range(num_bsm):
                bsm_ref = bc.u2("bootstrap_method_ref")
                num_args = bc.u2("num_bootstrap_arguments")
                bsm_args = [bc.u2("bootstrap_argument") for _ in range(num_args)]
                bootstrap_methods.append((bsm_ref, bsm_args))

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
        bootstrap_methods=bootstrap_methods,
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
    outer = owner.split("$", 1)[0]
    if outer in REFLECTION_EXACT or any(owner.startswith(p) for p in REFLECTION_PREFIXES):
        return "reflection"
    if outer in IO_NET_PROCESS_EXACT or any(owner.startswith(p) for p in IO_NET_PROCESS_PREFIXES):
        return "io_net_process"
    if any(owner.startswith(p) for p in UNSAFE_PREFIXES):
        return "unsafe"
    return None


def _is_tier2_host_owner(owner: str, this_class: str, mod_classes: set[str], policy: Tier2Policy) -> bool:
    return owner == this_class or owner in mod_classes or owner in policy.safe_owners


def _strip_array_base_class(descriptor: str) -> str | None:
    stripped = descriptor.lstrip("[")
    if len(stripped) == len(descriptor):
        return descriptor
    if stripped.startswith("L") and stripped.endswith(";"):
        return stripped[1:-1]
    return None


def _validate_invokedynamic(
    parsed: ParsedClass,
    cp_idx: int,
    mod_classes: set[str],
    policy: Tier2Policy,
) -> str | None:
    """Validate one `0xBA invokedynamic` site against the VM's bounded allowlist.

    Returns `None` when the Rust VM (`decode_invoke_dynamic`) accepts the
    bootstrap factory, or a precise Tier-3 blocker label otherwise.
    """
    cp = parsed.cp
    if cp_idx <= 0 or cp_idx >= len(cp) or cp[cp_idx] is None or cp[cp_idx][0] != CP_INVOKE_DYNAMIC:
        return "invokedynamic_non_trivial"
    _, bsm_idx, nat_idx = cp[cp_idx]
    if bsm_idx < 0 or bsm_idx >= len(parsed.bootstrap_methods):
        return "invokedynamic_non_trivial"
    if nat_idx <= 0 or nat_idx >= len(cp) or cp[nat_idx] is None or cp[nat_idx][0] != CP_NAME_AND_TYPE:
        return "invokedynamic_non_trivial"
    _, cs_name_idx, _cs_desc_idx = cp[nat_idx]
    cs_name = _cp_utf8(cp, cs_name_idx)

    bsm_ref, bsm_args = parsed.bootstrap_methods[bsm_idx]
    if bsm_ref <= 0 or bsm_ref >= len(cp) or cp[bsm_ref] is None or cp[bsm_ref][0] != CP_METHOD_HANDLE:
        return "invokedynamic_non_trivial"
    _, ref_kind, ref_idx = cp[bsm_ref]
    if ref_kind != 6:  # REF_invokeStatic
        return "invokedynamic_non_trivial"
    try:
        bsm_owner, bsm_name, _bsm_desc = _cp_member_ref(cp, ref_idx)
    except ClassParseError:
        return "invokedynamic_non_trivial"

    if bsm_owner == "java/lang/invoke/StringConcatFactory" and bsm_name in (
        "makeConcatWithConstants",
        "makeConcat",
    ):
        return None

    if bsm_owner == "java/lang/runtime/ObjectMethods" and bsm_name == "bootstrap":
        if cs_name in ("toString", "hashCode", "equals") and len(bsm_args) >= 2:
            try:
                rec_cls = _cp_class_name(cp, bsm_args[0])
            except ClassParseError:
                return "invokedynamic_non_trivial"
            if rec_cls == parsed.this_class:
                return None
        return "invokedynamic_non_trivial"

    if bsm_owner == "java/lang/invoke/LambdaMetafactory" and bsm_name in (
        "metafactory",
        "altMetafactory",
    ):
        if len(bsm_args) < 3:
            return "invokedynamic_non_trivial"
        if bsm_name == "altMetafactory" and len(bsm_args) >= 4:
            flag_entry = cp[bsm_args[3]] if 0 < bsm_args[3] < len(cp) else None
            if flag_entry is not None and flag_entry[0] == CP_INTEGER and (flag_entry[1] & 1) != 0:
                return "invokedynamic_non_trivial"
        impl_mh = cp[bsm_args[1]] if 0 < bsm_args[1] < len(cp) else None
        if impl_mh is None or impl_mh[0] != CP_METHOD_HANDLE:
            return "invokedynamic_non_trivial"
        _, impl_kind, impl_ref = impl_mh
        if not (5 <= impl_kind <= 9):
            return "invokedynamic_non_trivial"
        try:
            impl_owner, impl_name, impl_desc = _cp_member_ref(cp, impl_ref)
        except ClassParseError:
            return "invokedynamic_non_trivial"
        impl_is_static = impl_kind == 6
        if (impl_is_static, impl_owner, impl_name, impl_desc) in NON_REFLECTIVE_CLASS_METHODS:
            return None
        sec = _classify_symbol_security(impl_owner)
        if sec:
            return sec
        if _is_pure_jdk_intrinsic(impl_is_static, impl_owner, impl_name, impl_desc):
            return None
        if impl_kind == 8 and impl_name == "<init>":
            if impl_owner in BUILTIN_ARENA_CONSTRUCTORS:
                if impl_desc in BUILTIN_ARENA_CONSTRUCTORS[impl_owner]:
                    return None
                return f"invokedynamic_lambda_target:{impl_owner}.{impl_name}"
            if impl_owner in (ARENA_VALUE_CLASSES | policy.arena_constructible_classes) or impl_owner in mod_classes:
                return None
        if _is_tier2_host_owner(impl_owner, parsed.this_class, mod_classes, policy):
            return None
        return f"invokedynamic_lambda_target:{impl_owner}.{impl_name}"

    return f"invokedynamic_non_trivial:{bsm_owner}.{bsm_name}"


def _scan_method(
    parsed: ParsedClass,
    method: ParsedMethod,
    mod_classes: set[str],
    policy: Tier2Policy,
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
            return (TIER3_MINIMAL_JVM, blockers, False)
        return (TIER1_DATA_DRIVEN, [], False)

    if method.exception_table_len > 0:
        if 0xbf not in policy.allowed_opcodes:
            blockers.append("exception_handler")
        elif method.exception_table_len > 64:
            blockers.append("exception_handler_limit")
        else:
            code_len = len(method.code)
            for start_pc, end_pc, handler_pc, catch_cls in method.exception_table:
                if start_pc >= end_pc or end_pc > code_len or handler_pc >= code_len:
                    blockers.append("exception_handler_malformed")
                    break
                if catch_cls is not None:
                    sec = _classify_symbol_security(catch_cls)
                    if sec:
                        blockers.append(sec)

    code = method.code
    n = len(code)
    pc = 0
    while pc < n:
        op = code[pc]
        if op not in policy.allowed_opcodes:
            reason = policy.blocker_reasons.get(op)
            blockers.append(reason or f"unsupported_opcode:0x{op:02x}")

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

        if op in (0x12, 0x13):  # ldc, ldc_w
            idx = code[pc + 1] if op == 0x12 else struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            if 0 < idx < len(parsed.cp) and parsed.cp[idx] is not None and parsed.cp[idx][0] == CP_CLASS:
                target = _cp_class_name(parsed.cp, idx)
                base = _strip_array_base_class(target)
                if base is not None:
                    sec = _classify_symbol_security(base)
                    if sec:
                        blockers.append(sec)
        elif op in (0xb2, 0xb3, 0xb4, 0xb5):  # field access
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner, fname, fdesc = _cp_member_ref(parsed.cp, idx)
            sec = _classify_symbol_security(owner)
            if sec:
                blockers.append(sec)
            elif owner != parsed.this_class and owner not in mod_classes:
                # Reading a well-known static (`Direction.NORTH`, `ItemStack.EMPTY`,
                # `Boolean.TRUE`, `Codec.INT`, `Locale.ROOT`, `kotlin.Unit.INSTANCE`)
                # or a backed read-only value field (`Level.isClientSide`, `Level.random`,
                # `Abilities.instabuild`, `Vec3.*`, `AABB.*`) is allowed; writing is not.
                if not (
                    (op == 0xb2 and (owner in policy.safe_owners or (owner, fname, fdesc) in PURE_STATIC_CONST_FIELDS))
                    or (op == 0xb4 and (owner, fname, fdesc) in HOST_READONLY_FIELDS)
                ):
                    blockers.append(f"foreign_field_access:{owner}.{fname}")
        elif op in (0xb6, 0xb7, 0xb8, 0xb9):  # invoke*
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner, mname, mdesc = _cp_member_ref(parsed.cp, idx)
            if (op == 0xb8, owner, mname, mdesc) in NON_REFLECTIVE_CLASS_METHODS:
                used_arena = True
            else:
                sec = _classify_symbol_security(owner)
                if sec:
                    blockers.append(sec)
                elif op == 0xb7 and mname == "<init>" and (
                    (owner in ("java/lang/Object", "java/lang/Record") and mdesc == "()V")
                    or (owner == "java/lang/Enum" and mdesc == "(Ljava/lang/String;I)V")
                    or (owner == "kotlin/jvm/internal/Lambda" and mdesc == "(I)V")
                ):
                    pass
                elif op == 0xb7 and mname == "<init>" and owner in BUILTIN_ARENA_CONSTRUCTORS:
                    if mdesc in BUILTIN_ARENA_CONSTRUCTORS[owner]:
                        used_arena = True
                    else:
                        blockers.append(f"unmapped_symbol:{owner}.{mname}")
                elif op == 0xb7 and mname == "<init>" and owner in (ARENA_VALUE_CLASSES | policy.arena_constructible_classes):
                    used_arena = True
                elif _is_pure_jdk_intrinsic(op == 0xb8, owner, mname, mdesc):
                    used_arena = used_arena or owner in (
                        _COLLECTION_OWNERS
                        | _MAP_OWNERS
                        | {
                            "java/lang/StringBuilder",
                            "java/util/Optional",
                            "java/util/Collections",
                            "java/util/Arrays",
                            "java/util/EnumSet",
                            "java/util/stream/Stream",
                            "java/util/stream/IntStream",
                            "java/util/stream/Collectors",
                            "org/slf4j/LoggerFactory",
                            "org/slf4j/Logger",
                            "org/apache/logging/log4j/LogManager",
                            "org/apache/logging/log4j/Logger",
                            "com/mojang/logging/LogUtils",
                            "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
                            "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                            "com/mojang/serialization/DataResult",
                            "com/mojang/serialization/Codec",
                            "com/mojang/serialization/MapCodec",
                            "com/mojang/serialization/codecs/RecordCodecBuilder",
                        }
                    )
                elif op in (0xb6, 0xb9) and (owner, mname, mdesc) in ALLOWLISTED_SAM_METHODS:
                    pass
                elif not _is_tier2_host_owner(owner, parsed.this_class, mod_classes, policy):
                    blockers.append(f"unmapped_symbol:{owner}.{mname}")
        elif op == 0xba:  # invokedynamic
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            if op in policy.allowed_opcodes:
                indy_blocker = _validate_invokedynamic(parsed, idx, mod_classes, policy)
                if indy_blocker is not None:
                    blockers.append(indy_blocker)
        elif op == 0xbb:  # new
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner = _cp_class_name(parsed.cp, idx)
            sec = _classify_symbol_security(owner)
            if sec:
                blockers.append(sec)
            elif owner in (ARENA_VALUE_CLASSES | policy.arena_constructible_classes):
                used_arena = True
            else:
                blockers.append(f"object_allocation:{owner}")
        elif op == 0xbc:  # newarray
            used_arena = True
        elif op in (0xbd, 0xc0, 0xc1):  # anewarray, checkcast, instanceof
            if op == 0xbd:
                used_arena = True
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            target = _cp_class_name(parsed.cp, idx)
            base = _strip_array_base_class(target)
            if base is not None:
                sec = _classify_symbol_security(base)
                if sec:
                    blockers.append(sec)

        pc += 1 + oplen

    if blockers:
        # Deduplicate preserving order
        seen: set[str] = set()
        unique = [b for b in blockers if not (b in seen or seen.add(b))]
        return (TIER3_MINIMAL_JVM, unique, used_arena)
    return (TIER2_ZERO_JVM_WASM, [], used_arena)


def compute_jlink_modules(referenced_classes: set[str]) -> list[str]:
    """Compute minimal JPMS module closure needed by Tier-3 classes."""
    modules = {"java.base"}
    for cls in referenced_classes:
        for prefix, mod_name in JDK_PACKAGE_TO_MODULE:
            if cls.startswith(prefix):
                modules.add(mod_name)
    return sorted(modules)


def _detect_client_only_metadata(
    zf: zipfile.ZipFile,
) -> tuple[bool, set[str]]:
    """Mirror `ecosystem_compat.rs` / `auto_adapter.rs` authoritative client-only detection.

    Returns `(is_client_only_jar, client_only_mixin_internal_classes)`.
    Never uses heuristic package guesses — reads only loader manifests
    (`fabric.mod.json`, `META-INF/neoforge.mods.toml`, `META-INF/mods.toml`)
    and `*.mixins.json` `"client"` arrays.
    """
    is_client_only_jar = False
    client_mixins: set[str] = set()
    common_mixins: set[str] = set()
    names = set(zf.namelist())

    if "fabric.mod.json" in names:
        try:
            doc = json.loads(zf.read("fabric.mod.json").decode("utf-8", errors="replace"))
            if isinstance(doc, dict):
                schema = doc.get("schemaVersion", 1)
                env = doc.get("environment") if schema != 0 else doc.get("side")
                if isinstance(env, str) and env.strip().lower() == "client":
                    is_client_only_jar = True
        except (ValueError, KeyError):
            pass

    for toml_name in ("META-INF/neoforge.mods.toml", "META-INF/mods.toml"):
        if toml_name not in names:
            continue
        try:
            doc = tomllib.loads(zf.read(toml_name).decode("utf-8", errors="replace"))
        except (tomllib.TOMLDecodeError, ValueError):
            continue
        if doc.get("clientSideOnly") is True:
            is_client_only_jar = True
        deps_table = doc.get("dependencies")
        if isinstance(deps_table, dict):
            for dep_list in deps_table.values():
                if not isinstance(dep_list, list):
                    continue
                for dep in dep_list:
                    if not isinstance(dep, dict):
                        continue
                    if (
                        str(dep.get("modId", "")).lower() == "minecraft"
                        and str(dep.get("side", "BOTH")).upper() == "CLIENT"
                    ):
                        is_client_only_jar = True

    for entry_name in names:
        if not entry_name.endswith(".json") or "mixin" not in entry_name.lower():
            continue
        try:
            doc = json.loads(zf.read(entry_name).decode("utf-8", errors="replace"))
        except (ValueError, KeyError):
            continue
        if not isinstance(doc, dict):
            continue
        pkg = doc.get("package")
        if not isinstance(pkg, str) or not pkg:
            continue
        prefix = pkg.replace(".", "/").rstrip("/")
        for key, target_set in (("mixins", common_mixins), ("server", common_mixins), ("client", client_mixins)):
            entries = doc.get(key)
            if isinstance(entries, list):
                for item in entries:
                    if isinstance(item, str) and item:
                        target_set.add(f"{prefix}/{item.replace('.', '/')}")

    return is_client_only_jar, client_mixins - common_mixins


def classify_jar(
    jar_path: Path,
    shim_surface: dict[str, dict[str, set[str]]] | None = None,
    policy: Tier2Policy | None = None,
) -> dict[str, Any]:
    """Classify one mod JAR without launching a JVM."""
    policy = policy if policy is not None else default_tier2_policy()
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
        is_client_only_jar, client_only_mixins = _detect_client_only_metadata(zf)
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
        if (
            is_client_only_jar
            or parsed.this_class in client_only_mixins
            or parsed.this_class.split("$", 1)[0] in client_only_mixins
            or _is_client_or_non_gameplay_class(parsed)
        ):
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
            m_tier, m_blockers, m_arena = _scan_method(parsed, method, mod_class_names, policy)
            if method.code is not None:
                has_live_code = True
            if m_arena:
                class_used_arena = True
            if m_tier == TIER3_MINIMAL_JVM:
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
    # A JAR needs the minimal JVM iff a Tier-3 class needs one, and the module
    # closure is the exact set those classes reference (audit P1-12).
    required_modules = compute_jlink_modules(tier3_jdk_refs) if tier3_classes > 0 else []
    if tier3_classes > 0:
        jar_tier = TIER3_MINIMAL_JVM
    elif tier2_classes > 0:
        jar_tier = TIER2_ZERO_JVM_WASM
    else:
        jar_tier = TIER1_DATA_DRIVEN

    return {
        "jar": str(jar_path),
        "tier": jar_tier,
        "needs_jre": bool(required_modules),
        "required_jvm_modules": required_modules,
        "loader_hints": {
            "neoforge_toml": has_neoforge_toml,
            "fabric_json": has_fabric_json,
            "client_only_jar": is_client_only_jar,
            "data_entries": data_entries,
            "asset_entries": asset_entries,
        },
        "total_classes": total_classes,
        TIER1_DATA_DRIVEN: tier1_classes,
        TIER2_ZERO_JVM_WASM: tier2_classes,
        "tier2_arena_value_objects_promoted": tier2_arena_promoted,
        TIER3_MINIMAL_JVM: tier3_classes,
        "jvm_avoidance_percent": avoid_pct,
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


def count_surface_backings(surface_path: Path) -> dict[str, int]:
    """Count classes per backing tier in one `shim-surface.json`."""
    raw = json.loads(surface_path.read_text(encoding="utf-8"))
    counts = {
        "backed_core": 0,
        "generated_pure": 0,
        "generated_delegating": 0,
        "signature_only_unbacked": 0,
    }
    for cls_name, spec in raw.get("classes", {}).items():
        backing = spec.get("backing", "backed_core")
        if backing not in VALID_SHIM_BACKINGS:
            raise ValueError(f"{surface_path}: class {cls_name} has invalid backing {backing!r}")
        counts[backing] += 1
    return counts


def classify_paths(
    inputs: list[Path],
    surface_path: Path | None = DEFAULT_SURFACE,
    policy: Tier2Policy | None = None,
) -> dict[str, Any]:
    """Classify one or more JAR files or directories of JARs."""
    shim_surface = (
        load_shim_surface(surface_path)
        if surface_path is not None and surface_path.is_file()
        else None
    )
    surface_backing_counts = (
        count_surface_backings(surface_path)
        if surface_path is not None and surface_path.is_file()
        else {}
    )
    if policy is None:
        if (
            surface_path is not None
            and surface_path.is_file()
            and surface_path.resolve() != DEFAULT_SURFACE.resolve()
        ):
            extra_surfaces = [
                p for p in SHIM_SURFACES.values() if p.resolve() != surface_path.resolve()
            ]
            policy = Tier2Policy.from_data(surface_paths=(surface_path, *extra_surfaces))
        else:
            policy = default_tier2_policy()
    jars: list[Path] = []
    for item in inputs:
        if item.is_dir():
            jars.extend(sorted(p for p in item.rglob("*.jar") if p.is_file()))
        elif item.is_file():
            jars.append(item)
        else:
            raise FileNotFoundError(f"path not found: {item}")

    reports = [classify_jar(jar, shim_surface, policy) for jar in jars]
    total_classes = sum(r["total_classes"] for r in reports)
    classes_by_tier = {
        TIER1_DATA_DRIVEN: sum(r[TIER1_DATA_DRIVEN] for r in reports),
        TIER2_ZERO_JVM_WASM: sum(r[TIER2_ZERO_JVM_WASM] for r in reports),
        TIER3_MINIMAL_JVM: sum(r[TIER3_MINIMAL_JVM] for r in reports),
    }
    tier2_arena = sum(r["tier2_arena_value_objects_promoted"] for r in reports)
    jars_by_tier = {tier: 0 for tier in TIER_RANK}
    for r in reports:
        jars_by_tier[r["tier"]] += 1
    needs_jre = jars_by_tier[TIER3_MINIMAL_JVM] > 0

    agg_modules: set[str] = set()
    agg_blockers: Counter[str] = Counter()
    agg_missing: Counter[str] = Counter()
    for r in reports:
        agg_modules.update(r["required_jvm_modules"])
        for k, v in r["top_blockers"]:
            agg_blockers[k] += v
        for k, v in r["shim_surface_diff"]["top_missing_symbols"]:
            agg_missing[k] += v

    zero_jvm_classes = classes_by_tier[TIER1_DATA_DRIVEN] + classes_by_tier[TIER2_ZERO_JVM_WASM]
    avoid_pct = (
        100.0 if total_classes == 0 else round((zero_jvm_classes / total_classes) * 100.0, 2)
    )
    return {
        "schema": REPORT_SCHEMA,
        "schema_version": SCHEMA_VERSION,
        "tier_vocabulary": dict(TIER_VOCABULARY),
        "policy": policy.summary(),
        "surface_backing_counts": surface_backing_counts,
        "jars_scanned": len(reports),
        "jars_by_tier": jars_by_tier,
        "jars_zero_jvm": jars_by_tier[TIER1_DATA_DRIVEN] + jars_by_tier[TIER2_ZERO_JVM_WASM],
        "jars_requiring_minimal_jvm": jars_by_tier[TIER3_MINIMAL_JVM],
        "needs_jre": needs_jre,
        "required_jvm_modules": sorted(agg_modules) if needs_jre else [],
        "total_classes": total_classes,
        "classes_by_tier": classes_by_tier,
        "tier2_arena_value_objects_promoted": tier2_arena,
        "jvm_avoidance_percent": avoid_pct,
        "top_blockers": agg_blockers.most_common(25),
        "top_missing_shim_symbols": agg_missing.most_common(40),
        "jars": reports,
    }


def check_vm_sync(
    vm_source: Path = VM_SOURCE,
    surface_paths: Iterable[Path] | None = None,
) -> dict[str, Any]:
    """Prove the Tier-2 classifier cannot diverge from the Rust VM (audit P0-6, P1-9).

    The classifier applies `default_tier2_policy()`, so comparing that set with
    `decode_insn` in `vm_source` catches a reintroduced literal table (or a VM
    decoder the classifier has not picked up) instead of letting it reach a mod
    at runtime.
    """
    errors: list[str] = []
    vm_ops: frozenset[int] = frozenset()
    host_families: frozenset[str] = frozenset()
    arms: list[DecodedArm] = []
    source_text = ""
    try:
        source_text = vm_source.read_text(encoding="utf-8")
        vm_ops = parse_vm_decoded_opcodes(source_text)
        host_families = parse_vm_host_class_families(source_text)
        arms = parse_vm_decoded_arms(source_text)
    except (OSError, VmSyncError) as exc:
        errors.append(f"vm source: {exc}")

    policy = default_tier2_policy()
    classifier_ops = policy.allowed_opcodes

    # The bytecode walker must step exactly as far as the VM decoder does, or it
    # desynchronizes on a method the VM accepts. Each arm's inline `width:` is
    # the VM's own statement of its instruction length.
    width_divergences: list[dict[str, Any]] = []
    delegated_arms: list[str] = []
    for arm in arms:
        if arm.width is None:
            delegated_arms.append(arm.text)
            continue
        for op in sorted(arm.opcodes):
            walker = OPCODE_OPERAND_LEN.get(op, 0) + 1
            if walker != arm.width:
                width_divergences.append(
                    {"opcode": f"0x{op:02x}", "vm_width": arm.width, "walker_width": walker}
                )
    active_reasons = sorted(policy.blocker_reasons)
    stale_reasons = sorted(op for op in BLOCKER_REASON_BY_OPCODE if op in vm_ops)
    missing_jdk_owners = sorted(
        owner for owner in JDK_TIER2_HOST_OWNERS if f'"{owner}"' not in source_text
    )
    classifier_minus_vm = sorted(classifier_ops - vm_ops)
    vm_minus_classifier = sorted(vm_ops - classifier_ops)

    ok = (
        not errors
        and not width_divergences
        and not missing_jdk_owners
        and not classifier_minus_vm
        and not vm_minus_classifier
    )
    try:
        vm_source_label = str(vm_source.relative_to(ROOT))
    except ValueError:
        vm_source_label = str(vm_source)
    return {
        "schema": "megu-mod-tier2-vm-sync-v1",
        "ok": ok,
        "vm_source": vm_source_label,
        "vm_decoded_opcode_count": len(vm_ops),
        "classifier_opcode_count": len(classifier_ops),
        "classifier_minus_vm": [f"0x{o:02x}" for o in classifier_minus_vm],
        "vm_minus_classifier": [f"0x{o:02x}" for o in vm_minus_classifier],
        "operand_width_divergences": width_divergences,
        "operand_width_delegated_arms": delegated_arms,
        "active_blocker_reasons": [f"0x{o:02x}" for o in active_reasons],
        "widened_blocker_reasons": [f"0x{o:02x}" for o in stale_reasons],
        "missing_documented_jdk_owners": missing_jdk_owners,
        "vm_host_owner_family_count": len(host_families),
        "shim_surface_owner_count": len(load_tier2_host_surface(surface_paths)),
        "tier2_safe_owner_count": len(policy.safe_owners),
        "errors": errors,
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
    parser.add_argument(
        "--check-vm-sync",
        action="store_true",
        help="verify the Tier-2 opcode/owner contract against the Rust VM decoder and exit",
    )
    parser.add_argument(
        "--vm-source",
        type=Path,
        default=VM_SOURCE,
        help="path to bytecode_subset_vm.rs (default: mod-adapter-core/src/bytecode_subset_vm.rs)",
    )
    parser.add_argument("inputs", nargs="*", type=Path, metavar="jar-or-dir")
    args = parser.parse_args(argv)

    if args.check_vm_sync:
        sync = check_vm_sync(args.vm_source)
        print(json.dumps(sync, indent=2, sort_keys=True))
        return 0 if sync["ok"] else 1

    if not args.inputs:
        print("mod_tier_classifier: no jar-or-dir given", file=sys.stderr)
        return 2

    try:
        report = classify_paths(args.inputs, args.surface)
    except (FileNotFoundError, zipfile.BadZipFile, OSError, VmSyncError) as exc:
        print(f"mod_tier_classifier: {exc}", file=sys.stderr)
        return 1

    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
        return 0

    print(
        f"Scanned {report['jars_scanned']} JAR(s): "
        f"{report['jars_zero_jvm']} zero-JVM / "
        f"{report['jars_requiring_minimal_jvm']} minimal-JVM"
    )
    classes = report["classes_by_tier"]
    print(
        f"Classes: total={report['total_classes']} "
        f"{TIER1_DATA_DRIVEN}={classes[TIER1_DATA_DRIVEN]} "
        f"{TIER2_ZERO_JVM_WASM}={classes[TIER2_ZERO_JVM_WASM]} "
        f"(arena={report['tier2_arena_value_objects_promoted']}) "
        f"{TIER3_MINIMAL_JVM}={classes[TIER3_MINIMAL_JVM]} "
        f"-> {report['jvm_avoidance_percent']}% avoid JVM"
    )
    if report["needs_jre"]:
        print(f"Required JVM modules: {', '.join(report['required_jvm_modules'])}")
        if report["top_blockers"]:
            print("Top Tier-3 blockers:")
            for reason, count in report["top_blockers"][:10]:
                print(f"  {count:4d}  {reason}")
    else:
        print("Result: ZERO JVM needed for this mod set (no jlink JRE build).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
